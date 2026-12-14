use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use quick_xml::events::Event;
use quick_xml::Reader;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
use tokio::sync::RwLock;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DavConfig {
    pub url: String,
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionProfile {
    pub id: String,
    pub name: String,
    pub url: String,
    pub username: String,
    pub password: String,
    pub last_used: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionSummary {
    pub id: String,
    pub name: String,
    pub url: String,
    pub username: String,
    pub last_used: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<String>,
    pub content_type: Option<String>,
}

#[derive(Clone, Default)]
pub struct DavState {
    pub profiles: Arc<RwLock<Vec<ConnectionProfile>>>,
    pub sessions: Arc<RwLock<HashMap<String, DavConfig>>>,
    pub clients: Arc<RwLock<HashMap<String, reqwest::Client>>>,
    pub disconnected: Arc<RwLock<HashSet<String>>>,
}

impl DavState {
    pub async fn get_profile(&self, id: &str) -> Option<ConnectionProfile> {
        self.profiles.read().await.iter().find(|p| p.id == id).cloned()
    }
    pub async fn get_session(&self, id: &str) -> Option<DavConfig> {
        self.sessions.read().await.get(id).cloned()
    }
    pub async fn get_client(&self, id: &str, cfg: &DavConfig) -> reqwest::Client {
        if let Some(c) = self.clients.read().await.get(id).cloned() {
            return c;
        }
        let c = build_client(cfg);
        self.clients.write().await.insert(id.to_string(), c.clone());
        c
    }
    pub async fn upsert_profile(&self, cfg: DavConfig, id: Option<String>, name: Option<String>) -> ConnectionProfile {
        let now = now_millis();
        let mut profiles = self.profiles.write().await;
        let existing = id.as_ref().and_then(|id| profiles.iter().position(|p| &p.id == id));
        let profile = if let Some(i) = existing {
            let p = &mut profiles[i];
            p.url = cfg.url.clone();
            p.username = cfg.username.clone();
            p.password = cfg.password.clone();
            if let Some(n) = name { p.name = n; }
            p.last_used = Some(now);
            profiles[i].clone()
        } else {
            let id = id.unwrap_or_else(new_id);
            let name = name.unwrap_or_else(|| {
                let u = cfg.url.trim_end_matches('/');
                u.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(u).to_string()
            });
            let p = ConnectionProfile { id, name, url: cfg.url.clone(), username: cfg.username.clone(), password: cfg.password.clone(), last_used: Some(now) };
            profiles.push(p.clone());
            p
        };
        drop(profiles);
        self.disconnected.write().await.remove(&profile.id);
        self.sessions.write().await.insert(profile.id.clone(), cfg);
        save_persist(&self.profiles.read().await);
        profile
    }
    pub async fn touch_last_used(&self, id: &str) {
        if let Some(p) = self.profiles.write().await.iter_mut().find(|p| p.id == id) {
            p.last_used = Some(now_millis());
        }
        save_persist(&self.profiles.read().await);
    }
    pub async fn list_summaries(&self) -> Vec<ConnectionSummary> {
        self.profiles.read().await.iter().map(|p| ConnectionSummary { id: p.id.clone(), name: p.name.clone(), url: p.url.clone(), username: p.username.clone(), last_used: p.last_used }).collect()
    }
    pub async fn remove_profile(&self, id: &str) -> bool {
        let mut profiles = self.profiles.write().await;
        let before = profiles.len();
        profiles.retain(|p| p.id != id);
        let removed = profiles.len() != before;
        drop(profiles);
        if removed {
            self.sessions.write().await.remove(id);
            self.clients.write().await.remove(id);
            save_persist(&self.profiles.read().await);
        }
        removed
    }
}

pub fn now_millis() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}
fn new_id() -> String {
    format!("c{:x}-{:x}", now_millis(), std::process::id())
}

const LEGACY_PERSIST: &str = "webdav_config.json";
const PERSIST: &str = "webdav_connections.json";

fn persist_path() -> std::path::PathBuf {
    dirs::data_dir().unwrap_or_else(|| std::path::PathBuf::from(".")).join("webdav-client").join(PERSIST)
}
fn legacy_persist_path() -> std::path::PathBuf {
    dirs::data_dir().unwrap_or_else(|| std::path::PathBuf::from(".")).join("webdav-client").join(LEGACY_PERSIST)
}
fn save_persist(profiles: &[ConnectionProfile]) {
    let path = persist_path();
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(s) = serde_json::to_string_pretty(profiles) {
        let _ = std::fs::write(path, s);
    }
}
fn load_persist() -> Vec<ConnectionProfile> {
    let path = persist_path();
    if let Ok(s) = std::fs::read_to_string(&path) {
        if let Ok(v) = serde_json::from_str::<Vec<ConnectionProfile>>(&s) {
            return v;
        }
        if let Ok(v) = serde_json::from_str::<ConnectionProfile>(&s) {
            return vec![v];
        }
    }
    if let Ok(s) = std::fs::read_to_string(legacy_persist_path()) {
        if let Ok(cfg) = serde_json::from_str::<DavConfig>(&s) {
            let p = ConnectionProfile { id: new_id(), name: cfg.url.trim_end_matches('/').rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(&cfg.url).to_string(), url: cfg.url, username: cfg.username, password: cfg.password, last_used: Some(now_millis()) };
            return vec![p];
        }
    }
    Vec::new()
}

pub async fn ensure_loaded(state: &DavState) {
    if state.profiles.read().await.is_empty() {
        let loaded = load_persist();
        if !loaded.is_empty() {
            let mut profiles = state.profiles.write().await;
            if profiles.is_empty() {
                *profiles = loaded;
            }
        }
    }
}

/// WebDAV base URL from the connection URL. Handles URLs that contain a path
/// (e.g. http://host:5244/dav or http://host/dav/webdav) so uploaded files
/// land at {base}/{path}/{name} instead of appending to the base URL itself.
pub fn dav_root_base(connection_url: &str, _upload_root: Option<&str>) -> String {
    let b = connection_url.trim_end_matches('/').to_string();
    b
}

fn join_upload_url(base: &str, _upload_root: Option<&str>, name: &str) -> String {
    if base.is_empty() {
        return format!("/{}", name);
    }
    join_url(base, name)
}

fn join_upload_name(base: &str, upload_path: Option<&str>, name: &str) -> String {
    let base = base.trim_end_matches('/');
    let p = upload_path.unwrap_or("").trim_matches('/');
    if p.is_empty() {
        return join_url(base, name);
    }
    // upload_path is relative to the DAV root (e.g. "webdav" or "/webdav")
    let joined = if name.is_empty() { p.to_string() } else { format!("{p}/{name}") };
    join_url(base, &joined)
}

pub fn join_url(base: &str, sub: &str) -> String {
    let b = base.trim_end_matches('/');
    let s = sub.trim_start_matches('/');
    if s.is_empty() {
        return format!("{b}/");
    }
    let enc: String = s
        .split('/')
        .map(|seg| {
            if seg.is_empty() {
                String::new()
            } else {
                utf8_percent_encode(seg, NON_ALPHANUMERIC).to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("/");
    format!("{b}/{enc}")
}

pub(crate) fn build_client(cfg: &DavConfig) -> reqwest::Client {
    let mut b = reqwest::Client::builder().timeout(std::time::Duration::from_secs(30));
    if !cfg.username.is_empty() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let token = STANDARD.encode(format!("{}:{}", cfg.username, cfg.password));
        b = b.default_headers({
            let mut h = reqwest::header::HeaderMap::new();
            h.insert(reqwest::header::AUTHORIZATION, format!("Basic {token}").parse().unwrap());
            h
        });
    }
    b.build().unwrap_or_else(|_| reqwest::Client::new())
}

async fn resolve_cfg(state: &DavState, connection_id: Option<String>) -> Result<(String, DavConfig), String> {
    ensure_loaded(state).await;
    if let Some(id) = connection_id {
        if state.disconnected.read().await.contains(&id) {
            return Err("not connected".to_string());
        }
        if let Some(cfg) = state.get_session(&id).await {
            return Ok((id, cfg));
        }
        if let Some(p) = state.get_profile(&id).await {
            let cfg = DavConfig { url: p.url.clone(), username: p.username.clone(), password: p.password.clone() };
            state.sessions.write().await.insert(id.clone(), cfg.clone());
            return Ok((id, cfg));
        }
        return Err("connection not found".to_string());
    }
    let disconnected = state.disconnected.read().await.clone();
    for s in state.list_summaries().await.into_iter().filter(|s| !disconnected.contains(&s.id)) {
        if let Some(cfg) = state.get_session(&s.id).await {
            return Ok((s.id, cfg));
        }
        if let Some(p) = state.get_profile(&s.id).await {
            let cfg = DavConfig { url: p.url.clone(), username: p.username.clone(), password: p.password.clone() };
            state.sessions.write().await.insert(s.id.clone(), cfg.clone());
            return Ok((s.id, cfg));
        }
    }
    Err("not connected".to_string())
}

// ---- Connection management commands ----

#[tauri::command]
pub async fn list_connections(state: State<'_, DavState>) -> Result<Vec<ConnectionSummary>, String> {
    ensure_loaded(&state).await;
    Ok(state.list_summaries().await)
}

#[tauri::command]
pub async fn get_connection(state: State<'_, DavState>, id: String) -> Result<Option<ConnectionProfile>, String> {
    ensure_loaded(&state).await;
    Ok(state.get_profile(&id).await)
}

#[tauri::command]
pub async fn save_connection(state: State<'_, DavState>, config: DavConfig, id: Option<String>, name: Option<String>) -> Result<ConnectionProfile, String> {
    ensure_loaded(&state).await;
    Ok(state.upsert_profile(config, id, name).await)
}

#[tauri::command]
pub async fn delete_connection(state: State<'_, DavState>, id: String) -> Result<bool, String> {
    ensure_loaded(&state).await;
    Ok(state.remove_profile(&id).await)
}

#[tauri::command]
pub async fn disconnect(state: State<'_, DavState>, id: String) -> Result<bool, String> {
    ensure_loaded(&state).await;
    state.sessions.write().await.remove(&id);
    state.clients.write().await.remove(&id);
    state.disconnected.write().await.insert(id.clone());
    Ok(true)
}

#[tauri::command]
pub async fn test_connection(state: State<'_, DavState>, config: DavConfig) -> Result<bool, String> {
    ensure_loaded(&state).await;
    let c = build_client(&config);
    let resp = c
        .request(reqwest::Method::from_bytes(b"PROPFIND").unwrap(), join_url(&config.url, ""))
        .header("Depth", "0")
        .body("<?xml version=\"1.0\"?><propfind xmlns=\"DAV:\"><prop><displayname/></prop></propfind>")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let code = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    let is_xml = !body.trim_start().is_empty() && body.trim_start().starts_with('<') && !body.to_lowercase().starts_with("<!doctype") && !body.to_lowercase().contains("<html");
    if ((200..300).contains(&code) || code == 207) && is_xml {
        Ok(true)
    } else if (200..300).contains(&code) && !is_xml {
        Err("服务器返回的不是 WebDAV XML（HTTP 200 但返回了网页）。请检查连接地址是否为 WebDAV 端点，AList 需用 /dav/ 地址而非 /webdav。".to_string())
    } else {
        Err(format!("HTTP {}", code))
    }
}

#[tauri::command]
pub async fn connect(state: State<'_, DavState>, id: String) -> Result<bool, String> {
    ensure_loaded(&state).await;
    let p = state.get_profile(&id).await.ok_or("connection not found")?;
    let cfg = DavConfig { url: p.url.clone(), username: p.username.clone(), password: p.password.clone() };
    let c = build_client(&cfg);
    let resp = c
        .request(reqwest::Method::from_bytes(b"PROPFIND").unwrap(), join_url(&cfg.url, ""))
        .header("Depth", "0")
        .body("<?xml version=\"1.0\"?><propfind xmlns=\"DAV:\"><prop><displayname/></prop></propfind>")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let code = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    let is_xml = !body.trim_start().is_empty() && body.trim_start().starts_with('<') && !body.to_lowercase().starts_with("<!doctype") && !body.to_lowercase().contains("<html");
    if ((200..300).contains(&code) || code == 207) && is_xml {
        state.disconnected.write().await.remove(&id);
        state.sessions.write().await.insert(id.clone(), cfg.clone());
        state.clients.write().await.insert(id.clone(), c);
        state.touch_last_used(&id).await;
        Ok(true)
    } else if (200..300).contains(&code) && !is_xml {
        Err("服务器返回的不是 WebDAV XML（HTTP 200 但返回了网页）。请检查连接地址是否为 WebDAV 端点，AList 需用 /dav/ 地址而非 /webdav。".to_string())
    } else {
        Err(format!("HTTP {}", code))
    }
}

// ---- Backward-compat single-config commands ----

#[tauri::command]
pub async fn set_config(state: State<'_, DavState>, config: DavConfig) -> Result<ConnectionProfile, String> {
    ensure_loaded(&state).await;
    let profile = state.upsert_profile(config, None, None).await;
    Ok(profile)
}

#[tauri::command]
pub async fn get_config(state: State<'_, DavState>, connection_id: Option<String>) -> Result<Option<DavConfig>, String> {
    ensure_loaded(&state).await;
    let (_, cfg) = resolve_cfg(&state, connection_id).await?;
    Ok(Some(cfg))
}

fn local(tag: &str) -> &str {
    tag.rsplit(':').next().unwrap_or(tag)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn href_to_path(href: &str) -> String {
    let h = href.split('?').next().unwrap_or(href).split('#').next().unwrap_or(href);
    let p = if h.starts_with("http://") || h.starts_with("https://") {
        url::Url::parse(h).map(|u| u.path().to_string()).unwrap_or_else(|_| h.to_string())
    } else {
        h.to_string()
    };
    let decoded = percent_decode(&p);
    // 有些服务器会返回 //photo 这种带重复斜杠的路径，统一压成一个
    let mut collapsed = String::with_capacity(decoded.len());
    let mut prev_slash = false;
    for ch in decoded.chars() {
        if ch == '/' {
            if prev_slash {
                continue;
            }
            prev_slash = true;
        } else {
            prev_slash = false;
        }
        collapsed.push(ch);
    }
    let trimmed = collapsed.trim_end_matches('/').to_string();
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed
    }
}

/// 连接地址里的路径前缀，例如 http://host:5000/webdav 的 "/webdav"。
/// 服务器（群晖 / Apache mod_dav）返回的 href 通常带这个前缀，剥掉之后
/// 条目路径才是相对 DAV 根的，才能和请求地址对上。
pub fn base_path_prefix(connection_url: &str) -> String {
    match url::Url::parse(connection_url) {
        Ok(u) => {
            // Url::parse 会把中文路径编码成 %E4%BB%98…，而 href 是解码后比较的，
            // 这里统一解码成明文，两边形式一致才剥得掉前缀。
            let p = percent_decode(u.path().trim_end_matches('/'));
            if p.is_empty() { String::new() } else { p }
        }
        Err(_) => String::new(),
    }
}

/// 目录路径带结尾斜杠：群晖 / Apache 对集合 URL 必须带 /，否则 PROPFIND 会 404。
pub fn with_dir_slash(path: &str, is_dir: bool) -> String {
    if !is_dir || path.ends_with('/') {
        path.to_string()
    } else {
        format!("{path}/")
    }
}

/// 把 href 路径里的挂载前缀去掉，返回相对 DAV 根的路径。
pub fn strip_base_prefix(path: &str, prefix: &str) -> String {
    if prefix.is_empty() {
        return path.to_string();
    }
    if path == prefix {
        return "/".to_string();
    }
    match path.strip_prefix(prefix) {
        Some(rest) if rest.starts_with('/') => rest.to_string(),
        _ => path.to_string(),
    }
}

pub(crate) fn parse_propfind(text: &str, base_path: &str, base_prefix: &str) -> Result<Vec<FileEntry>, String> {
    if !text.trim_start().starts_with('<') {
        return Err("服务器返回的不是 WebDAV XML（HTTP 200 但返回了网页）。请检查连接地址是否为 WebDAV 端点，AList 需用 /dav/ 地址而非 /webdav。".to_string());
    }
    let base_norm = base_path.trim_end_matches('/').to_string();
    let mut r = Reader::from_str(text);
    let mut buf = vec![];
    let mut cur: Option<FileEntry> = None;
    let mut field: Option<String> = None;
    // 目录判定有三条独立来源：
    //   1) resourcetype 里的 <collection/>；
    //   2) href 以 "/" 结尾（群晖等服务器对目录就是这么写的）；
    //   3) content-type 是目录类型（httpd/unix-directory）。
    // 注意 <D:collection/> 是自闭合标签，quick-xml 给的是 Empty 事件而不是 Start，
    // 漏掉 Empty 分支的话所有文件夹都会被当成 0 字节的普通文件。
    let mut pending_collection = false;
    // 每个条目同时记下服务器返回的原始 href 路径（剥前缀之前），
    // 用来判断哪一条是「被列目录自己」。
    let mut out: Vec<(FileEntry, String)> = Vec::new();
    let mut cur_raw = String::new();
    loop {
        match r.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let t = local(&tag).to_string();
                match t.as_str() {
                    "href" => field = Some("href".into()),
                    "displayname" => field = Some("displayname".into()),
                    "getcontentlength" => field = Some("len".into()),
                    "getlastmodified" => field = Some("modified".into()),
                    "getcontenttype" => field = Some("ctype".into()),
                    "collection" => {
                        pending_collection = true;
                        if let Some(c) = &mut cur {
                            c.is_dir = true;
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let t = local(&tag).to_string();
                match t.as_str() {
                    "collection" => {
                        pending_collection = true;
                        if let Some(c) = &mut cur {
                            c.is_dir = true;
                        }
                    }
                    "href" | "displayname" | "getcontentlength" | "getlastmodified" | "getcontenttype" => field = None,
                    _ => {}
                }
            }
            Ok(Event::Text(e)) => {
                if let Some(f) = &field {
                    let v = e.unescape().unwrap_or_default().to_string();
                    match f.as_str() {
                        "href" => {
                            let raw_path = href_to_path(&v);
                            let is_dir = pending_collection || v.trim_end().ends_with('/');
                            pending_collection = false;
                            let p = strip_base_prefix(&raw_path, base_prefix);
                            cur_raw = raw_path;
                            cur = Some(FileEntry { name: String::new(), path: with_dir_slash(&p, is_dir), is_dir, size: 0, modified: None, content_type: None });
                        }
                        "displayname" => {
                            if let Some(c) = &mut cur {
                                c.name = v;
                            }
                        }
                        "len" => {
                            if let Some(c) = &mut cur {
                                c.size = v.trim().parse().unwrap_or(0);
                            }
                        }
                        "modified" => {
                            if let Some(c) = &mut cur {
                                c.modified = Some(v);
                            }
                        }
                        "ctype" => {
                            if let Some(c) = &mut cur {
                                if v.to_ascii_lowercase().contains("directory") {
                                    c.is_dir = true;
                                }
                                c.content_type = Some(v);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let t = local(&tag).to_string();
                if t == "response" {
                    if let Some(mut c) = cur.take() {
                        if c.name.is_empty() {
                            c.name = c.path.rsplit('/').filter(|s| !s.is_empty()).next().unwrap_or(&c.path).to_string();
                        }
                        if c.path.trim_end_matches('/') != base_norm {
                            out.push((c, cur_raw.clone()));
                        }
                    }
                    pending_collection = false;
                }
                if ["href", "displayname", "getcontentlength", "getlastmodified", "getcontenttype"].contains(&t.as_str()) {
                    field = None;
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(e.to_string()),
            _ => {}
        }
        buf.clear();
    }
    // 有些服务器（连接地址没写挂载前缀时）返回的 href 路径和请求路径对不上，
    // 上面按 base_norm 去掉不了「被列目录自己」这条。这种情况下如果第一条是
    // 其余所有条目的上级，那它就是集合自身，同样不该出现在列表里。
    let first_is_self = out.len() >= 2 && {
        let root = out[0].1.trim_end_matches('/');
        !root.is_empty() && out[1..].iter().all(|(_, raw)| raw.starts_with(&format!("{root}/")))
    };
    let mut entries: Vec<FileEntry> = Vec::with_capacity(out.len());
    for (i, (entry, _)) in out.into_iter().enumerate() {
        if i == 0 && first_is_self {
            continue;
        }
        entries.push(entry);
    }
    Ok(entries)
}

pub async fn http_get(cfg: &DavConfig, url: &str) -> Result<Vec<u8>, String> {
    let c = build_client(cfg);
    let r = c.get(url).send().await.map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status()));
    }
    Ok(r.bytes().await.map_err(|e| e.to_string())?.to_vec())
}

pub(crate) async fn cfg_and_client(state: &DavState, connection_id: Option<String>) -> Result<(String, DavConfig, reqwest::Client), String> {
    let (id, cfg) = resolve_cfg(state, connection_id).await?;
    let c = state.get_client(&id, &cfg).await;
    Ok((id, cfg, c))
}

#[tauri::command]
pub async fn list_dir(state: State<'_, DavState>, path: String, connection_id: Option<String>) -> Result<Vec<FileEntry>, String> {
    let (_id, cfg, c) = cfg_and_client(&state, connection_id).await?;
    let url = join_url(&cfg.url, &path);
    let mut resp = propfind(&c, &url).await?;
    if resp.status().as_u16() == 404 && !url.ends_with('/') {
        // 集合 URL 必须带结尾斜杠（群晖 / Apache 就是这样），补一次再试
        let retry = format!("{url}/");
        eprintln!("[dav] {url} -> 404，改用 {retry} 重试");
        resp = propfind(&c, &retry).await?;
    }
    let status = resp.status();
    eprintln!("[dav] PROPFIND {url} -> {status}");
    if !status.is_success() && status.as_u16() != 207 {
        return Err(format!("HTTP {status}"));
    }
    let is_xml = resp
        .headers()
        .get("content-type")
        .map(|v| v.to_str().unwrap_or("").contains("xml"))
        .unwrap_or(false);
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !is_xml && !text.trim_start().starts_with('<') {
        return Err("服务器返回的不是 WebDAV XML（HTTP 200 但返回了网页）。请检查连接地址是否为 WebDAV 端点，AList 需用 /dav/ 地址而非 /webdav。".to_string());
    }
    eprintln!("[dav] 响应 {} 字节：{}", text.len(), &text.chars().take(600).collect::<String>());
    let norm = if path.is_empty() { "/".to_string() } else { path.clone() };
    let prefix = base_path_prefix(&cfg.url);
    let mut entries = parse_propfind(&text, &norm, &prefix)?;
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(entries)
}

async fn propfind(c: &reqwest::Client, url: &str) -> Result<reqwest::Response, String> {
    c.request(reqwest::Method::from_bytes(b"PROPFIND").unwrap(), url)
        .header("Depth", "1")
        .body("<?xml version=\"1.0\"?><propfind xmlns=\"DAV:\"><prop><displayname/><getcontentlength/><getlastmodified/><getcontenttype/><resourcetype/></prop></propfind>")
        .send()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn create_folder(state: State<'_, DavState>, path: String, connection_id: Option<String>) -> Result<(), String> {
    let (_id, cfg, c) = cfg_and_client(&state, connection_id).await?;
    let url = join_url(&cfg.url, &path);
    eprintln!("[dav] MKCOL {url}");
    let r = c.request(reqwest::Method::from_bytes(b"MKCOL").unwrap(), &url).send().await.map_err(|e| e.to_string())?;
    let status = r.status();
    eprintln!("[dav] MKCOL -> {status}");
    if r.status().is_success() || r.status().as_u16() == 405 {
        Ok(())
    } else {
        Err(format!("HTTP {status}"))
    }
}

#[tauri::command]
pub async fn delete_entry(state: State<'_, DavState>, path: String, connection_id: Option<String>) -> Result<(), String> {
    let (_id, cfg, c) = cfg_and_client(&state, connection_id).await?;
    let url = join_url(&cfg.url, &path);
    eprintln!("[dav] DELETE {url}");
    let r = c.delete(&url).send().await.map_err(|e| e.to_string())?;
    let status = r.status();
    eprintln!("[dav] DELETE -> {status}");
    if r.status().is_success() || r.status().as_u16() == 200 || r.status().as_u16() == 204 {
        Ok(())
    } else {
        Err(format!("HTTP {status}"))
    }
}

/// 重命名后的目标路径：同级的兄弟路径。目录路径带结尾斜杠，算父目录前要去掉，
/// 否则父目录会算成它自己，变成「把文件夹移进它自己」（服务器回 403）。
pub fn rename_dest_path(old_path: &str, new_name: &str) -> String {
    let is_dir = old_path.ends_with('/');
    let old_clean = old_path.trim_end_matches('/');
    let parent = old_clean.rsplit_once('/').map(|(p, _)| p.to_string()).unwrap_or_default();
    let mut dest = if parent.is_empty() { new_name.to_string() } else { format!("{parent}/{new_name}") };
    if is_dir && !dest.ends_with('/') {
        dest.push('/');
    }
    dest
}

#[tauri::command]
pub async fn rename_entry(state: State<'_, DavState>, old_path: String, new_name: String, connection_id: Option<String>) -> Result<(), String> {
    let (_id, cfg, c) = cfg_and_client(&state, connection_id).await?;
    let from_url = join_url(&cfg.url, &old_path);
    let dest_path = rename_dest_path(&old_path, &new_name);
    let dest_url = join_url(&cfg.url, &dest_path);
    eprintln!("[dav] MOVE {from_url} -> {dest_url}");
    let r = c
        .request(reqwest::Method::from_bytes(b"MOVE").unwrap(), &from_url)
        .header("Destination", &dest_url)
        .header("Overwrite", "T")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = r.status();
    eprintln!("[dav] MOVE -> {status}");
    if r.status().is_success() || r.status().as_u16() == 201 || r.status().as_u16() == 204 {
        Ok(())
    } else {
        Err(format!("HTTP {status}"))
    }
}

#[tauri::command]
pub async fn download_file(state: State<'_, DavState>, path: String, connection_id: Option<String>) -> Result<String, String> {
    let (_id, cfg, _c) = cfg_and_client(&state, connection_id).await?;
    let bytes = http_get(&cfg, &join_url(&cfg.url, &path)).await?;
    let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("download").to_string();
    let save = dirs::download_dir().map(|d| d.join(&name)).unwrap_or_else(|| std::path::PathBuf::from(&name));
    if let Some(p) = save.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    std::fs::write(&save, &bytes).map_err(|e| e.to_string())?;
    Ok(save.to_string_lossy().to_string())
}

#[tauri::command]
pub async fn upload_file(state: State<'_, DavState>, name: String, data: Vec<u8>, connection_id: Option<String>, upload_root: Option<String>, upload_path: Option<String>) -> Result<String, String> {
    let (_id, cfg, c) = cfg_and_client(&state, connection_id).await?;
    let base = dav_root_base(&cfg.url, upload_root.as_deref());
    let url = join_upload_name(&base, upload_path.as_deref(), &name);
    let r = c.put(&url).body(data).send().await.map_err(|e| e.to_string())?;
    if r.status().is_success() || r.status().as_u16() == 201 || r.status().as_u16() == 204 {
        Ok(url)
    } else {
        Err(format!("HTTP {}", r.status()))
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ProgressEvent {
    pub transfer_id: String,
    pub file_name: String,
    pub uploaded: u64,
    pub total: u64,
}

#[tauri::command]
pub async fn upload_local_file(app: AppHandle, state: State<'_, DavState>, local_path: String, transfer_id: String, connection_id: Option<String>, upload_root: Option<String>, upload_path: Option<String>) -> Result<String, String> {
    let (id, cfg, c) = cfg_and_client(&state, connection_id).await?;
    let lp = std::path::PathBuf::from(&local_path);
    let meta = tokio::fs::metadata(&lp).await.map_err(|e| e.to_string())?;
    if meta.is_dir() {
        // 拖进来的是文件夹：先建同名目录，再把里面的文件按相对路径逐个传上去
        let name = lp.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "folder".into());
        let base = dav_root_base(&cfg.url, upload_root.as_deref());
        let dir_path = join_upload_name(&base, upload_path.as_deref(), &name);
        let _ = app.emit("upload-progress", ProgressEvent { transfer_id: transfer_id.clone(), file_name: name.clone(), uploaded: 0, total: 0 });
        let mk = c.request(reqwest::Method::from_bytes(b"MKCOL").unwrap(), &dir_path).send().await.map_err(|e| e.to_string())?;
        if !mk.status().is_success() && mk.status().as_u16() != 405 {
            return Err(format!("HTTP {}", mk.status()));
        }
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        collect_tree(&lp, &lp, &mut files, &mut dirs).await?;
        // 先建所有子目录，空目录才不会丢
        for (rel, _) in &dirs {
            let rel_path = rel.to_string_lossy().replace('\\', "/");
            let url = join_url(&dir_path, &rel_path);
            let mk = c.request(reqwest::Method::from_bytes(b"MKCOL").unwrap(), &url).send().await.map_err(|e| e.to_string())?;
            if !mk.status().is_success() && mk.status().as_u16() != 405 {
                return Err(format!("创建目录 {rel_path} 失败：HTTP {}", mk.status()));
            }
        }
        for (rel, abs) in files {
            let bytes = tokio::fs::read(&abs).await.map_err(|e| e.to_string())?;
            let size = bytes.len() as u64;
            let rel_path = rel.to_string_lossy().replace('\\', "/");
            let url = join_url(&dir_path, &rel_path);
            let _ = app.emit("upload-progress", ProgressEvent { transfer_id: transfer_id.clone(), file_name: rel_path.clone(), uploaded: 0, total: size });
            let r = c.put(&url).body(bytes).send().await.map_err(|e| e.to_string())?;
            if !r.status().is_success() && r.status().as_u16() != 201 && r.status().as_u16() != 204 {
                return Err(format!("上传 {rel_path} 失败：HTTP {}", r.status()));
            }
            let _ = app.emit("upload-progress", ProgressEvent { transfer_id: transfer_id.clone(), file_name: rel_path, uploaded: size, total: size });
        }
        return Ok(dir_path);
    }
    let total = meta.len();
    let name = lp.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
    let base = dav_root_base(&cfg.url, upload_root.as_deref());
    let url = join_upload_name(&base, upload_path.as_deref(), &name);
    let _ = &id;
    let bytes = tokio::fs::read(&lp).await.map_err(|e| e.to_string())?;
    let _ = app.emit("upload-progress", ProgressEvent { transfer_id: transfer_id.clone(), file_name: name.clone(), uploaded: bytes.len() as u64, total });
    let r = c.put(&url).body(bytes).send().await.map_err(|e| e.to_string())?;
    if r.status().is_success() || r.status().as_u16() == 201 || r.status().as_u16() == 204 {
        let _ = app.emit("upload-progress", ProgressEvent { transfer_id: transfer_id.clone(), file_name: name.clone(), uploaded: total, total });
        Ok(url)
    } else {
        Err(format!("HTTP {}", r.status()))
    }
}

/// 递归收集文件夹里的内容和子目录，返回 (相对根目录的路径, 绝对路径)
fn collect_tree<'a>(
    root: &'a std::path::Path,
    dir: &'a std::path::Path,
    files: &'a mut Vec<(std::path::PathBuf, std::path::PathBuf)>,
    dirs: &'a mut Vec<(std::path::PathBuf, std::path::PathBuf)>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
    Box::pin(async move {
        let mut rd = tokio::fs::read_dir(dir).await.map_err(|e| e.to_string())?;
        while let Some(entry) = rd.next_entry().await.map_err(|e| e.to_string())? {
            let p = entry.path();
            if p.is_dir() {
                let rel = p.strip_prefix(root).unwrap_or(&p).to_path_buf();
                dirs.push((rel, p.clone()));
                collect_tree(root, &p, files, dirs).await?;
            } else {
                let rel = p.strip_prefix(root).unwrap_or(&p).to_path_buf();
                files.push((rel, p));
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 群晖（Apache mod_dav）风格的 PROPFIND 响应：目录用自闭合的 <D:collection/>。
    const SYNOLOGY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:">
  <D:response>
    <D:href>/webdav/</D:href>
    <D:propstat><D:prop>
      <D:displayname>/webdav</D:displayname>
      <D:resourcetype><D:collection/></D:resourcetype>
      <D:getcontentlength>0</D:getcontentlength>
      <D:getlastmodified>Mon, 08 Dec 2025 10:00:00 GMT</D:getlastmodified>
      <D:getcontenttype>httpd/unix-directory</D:getcontenttype>
    </D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>
  </D:response>
  <D:response>
    <D:href>/webdav/photo/</D:href>
    <D:propstat><D:prop>
      <D:displayname>photo</D:displayname>
      <D:resourcetype><D:collection/></D:resourcetype>
      <D:getcontentlength>0</D:getcontentlength>
      <D:getlastmodified>Mon, 08 Dec 2025 10:00:00 GMT</D:getlastmodified>
      <D:getcontenttype>httpd/unix-directory</D:getcontenttype>
    </D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>
  </D:response>
  <D:response>
    <D:href>/webdav/readme.md</D:href>
    <D:propstat><D:prop>
      <D:displayname>readme.md</D:displayname>
      <D:resourcetype/>
      <D:getcontentlength>12</D:getcontentlength>
      <D:getlastmodified>Mon, 08 Dec 2025 10:00:00 GMT</D:getlastmodified>
      <D:getcontenttype>text/plain</D:getcontenttype>
    </D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>
  </D:response>
</D:multistatus>"#;

    #[test]
    fn synology_collection_is_a_directory_not_a_zero_byte_file() {
        let entries = parse_propfind(SYNOLOGY, "/", "/webdav").unwrap();
        assert_eq!(entries.len(), 2, "目录自身不该出现在列表里：{:?}", entries);

        let dir = &entries[0];
        assert_eq!(dir.name, "photo");
        assert!(dir.is_dir, "<D:collection/> 是自闭合标签，必须按目录处理");
        assert_eq!(dir.path, "/photo/", "目录路径要带结尾斜杠，否则集合请求会 404");

        let file = &entries[1];
        assert_eq!(file.name, "readme.md");
        assert!(!file.is_dir);
        assert_eq!(file.size, 12);
        assert_eq!(file.path, "/readme.md");
    }

    #[test]
    fn nested_listing_keeps_children_of_the_current_directory() {
        let xml = r#"<D:multistatus xmlns:D="DAV:">
  <D:response>
    <D:href>/webdav/photo/</D:href>
    <D:propstat><D:prop>
      <D:displayname>photo</D:displayname>
      <D:resourcetype><D:collection/></D:resourcetype>
    </D:prop></D:propstat>
  </D:response>
  <D:response>
    <D:href>/webdav/photo/a.txt</D:href>
    <D:propstat><D:prop>
      <D:displayname>a.txt</D:displayname>
      <D:resourcetype/>
      <D:getcontentlength>3</D:getcontentlength>
    </D:prop></D:propstat>
  </D:response>
</D:multistatus>"#;
        let entries = parse_propfind(xml, "/photo", "/webdav").unwrap();
        assert_eq!(entries.len(), 1, "只剩子文件：{:?}", entries);
        assert_eq!(entries[0].path, "/photo/a.txt");
        assert!(!entries[0].is_dir);
    }

    #[test]
    fn directory_without_resourcetype_is_detected_by_href() {
        let xml = r#"<D:multistatus xmlns:D="DAV:">
  <D:response>
    <D:href>/dav/</D:href>
    <D:propstat><D:prop><D:displayname>dav</D:displayname></D:prop></D:propstat>
  </D:response>
  <D:response>
    <D:href>/dav/sub/</D:href>
    <D:propstat><D:prop><D:displayname>sub</D:displayname></D:prop></D:propstat>
  </D:response>
</D:multistatus>"#;
        let entries = parse_propfind(xml, "/", "").unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].is_dir, "href 以 / 结尾就是目录");
    }

    #[test]
    fn base_prefix_is_stripped_only_when_it_matches() {
        assert_eq!(base_path_prefix("http://nas:5000/webdav"), "/webdav");
        assert_eq!(base_path_prefix("http://nas:5000"), "");
        assert_eq!(base_path_prefix("http://nas:5000/"), "");
        assert_eq!(strip_base_prefix("/webdav/photo", "/webdav"), "/photo");
        assert_eq!(strip_base_prefix("/webdav", "/webdav"), "/");
        assert_eq!(strip_base_prefix("/photo", "/webdav"), "/photo");
        assert_eq!(strip_base_prefix("/webdavish", "/webdav"), "/webdavish");
    }

    /// 群晖的共享名是中文：配置地址里的路径是编码形式，href 解码后是明文，
    /// 两者形式不一致就剥不掉前缀，进子目录会拼成 /共享名/共享名/子目录 → 404。
    #[test]
    fn chinese_share_prefix_is_decoded_before_comparing() {
        assert_eq!(base_path_prefix("http://172.16.0.110:5005/%E4%BB%98%E6%B4%AA%E5%BD%AC/"), "/付洪彬");
        assert_eq!(base_path_prefix("http://172.16.0.110:5005/付洪彬/"), "/付洪彬");
        assert_eq!(strip_base_prefix("/付洪彬/照片", "/付洪彬"), "/照片");
    }

    /// 重命名要走同级：目录路径带尾斜杠时，父目录不能算成它自己。
    #[test]
    fn rename_targets_a_sibling_not_a_child() {
        assert_eq!(rename_dest_path("/a.txt", "b.txt"), "b.txt");
        assert_eq!(rename_dest_path("/照片/", "新照片"), "新照片/");
        assert_eq!(rename_dest_path("/吴金峰/照片/", "新照片"), "/吴金峰/新照片/");
        assert_eq!(rename_dest_path("/吴金峰/a.txt", "b.txt"), "/吴金峰/b.txt");
    }
}


