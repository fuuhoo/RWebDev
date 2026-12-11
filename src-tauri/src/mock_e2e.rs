// 端到端验证：起一个只懂 PROPFIND 的假服务器，走真实的 reqwest 往返。
// 服务器行为照抄群晖：挂载点是中文共享名，href 用百分号编码（且是小写 hex）。
#[cfg(test)]
mod mock_e2e {
    use crate::dav::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    const SHARE: &str = "%e4%bb%98%e6%b4%aa%e5%bd%ac"; // 付洪彬

    /// 按请求目录拼一份群晖（Apache mod_dav）风格的响应
    fn body_for(dir: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:ns0="DAV:">
<D:response xmlns:lp1="DAV:" xmlns:lp2="http://apache.org/dav/props/" xmlns:g0="DAV:">
<D:href>{dir}/</D:href>
<D:propstat><D:prop>
<lp1:getlastmodified>Fri, 13 Nov 2026 02:00:48 GMT</lp1:getlastmodified>
<D:getcontenttype>httpd/unix-directory</D:getcontenttype>
<lp1:resourcetype><D:collection/></lp1:resourcetype>
</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>
<D:propstat><D:prop><g0:displayname/><g0:getcontentlength/></D:prop><D:status>HTTP/1.1 404 Not Found</D:status></D:propstat>
</D:response>
<D:response xmlns:lp1="DAV:" xmlns:g0="DAV:">
<D:href>{dir}/photo/</D:href>
<D:propstat><D:prop>
<lp1:getlastmodified>Fri, 13 Nov 2026 02:00:48 GMT</lp1:getlastmodified>
<D:getcontenttype>httpd/unix-directory</D:getcontenttype>
<lp1:resourcetype><D:collection/></lp1:resourcetype>
</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>
</D:response>
<D:response xmlns:lp1="DAV:" xmlns:g0="DAV:">
<D:href>{dir}/readme.md</D:href>
<D:propstat><D:prop>
<lp1:getlastmodified>Fri, 13 Nov 2026 02:00:48 GMT</lp1:getlastmodified>
<D:getcontenttype>text/plain</D:getcontenttype>
<lp1:resourcetype/>
<g0:getcontentlength>12</g0:getcontentlength>
</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>
</D:response>
</D:multistatus>"#,
            dir = dir
        )
    }

    fn spawn_server() -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let target = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                seen2.lock().unwrap().push(target.clone());
                let body = body_for(target.trim_end_matches('/'));
                let resp = format!(
                    "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        (format!("http://{}/{SHARE}", addr), seen)
    }

    // 和 list_dir 一样的流程
    async fn fake_list_dir(cfg: &DavConfig, path: &str) -> Vec<FileEntry> {
        let client = build_client(cfg);
        let url = join_url(&cfg.url, path);
        let resp = client
            .request(reqwest::Method::from_bytes(b"PROPFIND").unwrap(), &url)
            .header("Depth", "1")
            .body("<?xml version=\"1.0\"?><propfind xmlns=\"DAV:\"><prop><displayname/><getcontentlength/><getlastmodified/><getcontenttype/><resourcetype/></prop></propfind>")
            .send()
            .await
            .unwrap();
        let text = resp.text().await.unwrap();
        let norm = if path.is_empty() { "/".to_string() } else { path.to_string() };
        parse_propfind(&text, &norm, &base_path_prefix(&cfg.url)).unwrap()
    }

    #[test]
    fn end_to_end_against_a_synology_like_server() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (url, seen) = spawn_server();
        let cfg = DavConfig { url, username: String::new(), password: String::new() };
        rt.block_on(async {
            let entries = fake_list_dir(&cfg, "").await;
            // 根目录：photo 是文件夹，readme.md 是 12 字节的文件，共享目录自身不出现
            assert_eq!(entries.len(), 2, "{:?}", entries);
            assert!(entries[0].is_dir, "文件夹必须被识别成目录");
            assert_eq!(entries[0].name, "photo");
            assert_eq!(entries[0].path, "/photo/");
            assert!(!entries[1].is_dir);
            assert_eq!(entries[1].size, 12);
            assert_eq!(entries[1].path, "/readme.md");

            // 进到 photo 里：请求地址不能出现 /%e4%bb%98…/%e4%bb%98…
            let entries = fake_list_dir(&cfg, "/photo/").await;
            assert_eq!(entries.len(), 2, "{:?}", entries);
            assert!(entries[0].is_dir);
            assert_eq!(entries[0].path, "/photo/photo/");
            assert_eq!(entries[1].path, "/photo/readme.md");

            let targets = seen.lock().unwrap().clone();
            assert_eq!(targets[0], format!("/{SHARE}/"), "第一次请求：{:?}", targets);
            assert_eq!(targets[1], format!("/{SHARE}/photo/"), "第二次请求：{:?}", targets);
        });
    }
}
