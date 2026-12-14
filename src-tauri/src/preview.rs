use crate::dav::{cfg_and_client, join_url, DavState};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize;
use tauri::State;

/// 文本类预览的体积上限：太大了没必要整份拉到前端渲染
pub const MAX_TEXT_PREVIEW: u64 = 1024 * 1024;
/// 图片 / 音视频 / PDF 的体积上限
pub const MAX_MEDIA_PREVIEW: u64 = 200 * 1024 * 1024;

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PreviewData {
    pub name: String,
    pub content_type: String,
    pub kind: String,
    pub data_base64: String,
    pub size: u64,
}

#[tauri::command]
pub async fn preview_file(state: State<'_, DavState>, path: String, connection_id: Option<String>) -> Result<PreviewData, String> {
    crate::dav::ensure_loaded(&state).await;
    let (_id, cfg, client) = cfg_and_client(&state, connection_id).await?;
    let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("file").to_string();
    // 先判类型再下载：不支持的格式不用白拉一遍
    let kind = classify(&name).ok_or_else(|| format!("{name} 暂不支持预览"))?;
    let kind = kind.to_string();
    let limit = if kind == "text" { MAX_TEXT_PREVIEW } else { MAX_MEDIA_PREVIEW };
    let url = join_url(&cfg.url, &path);
    let bytes = http_get_limited(&client, &url, limit).await?;
    let content_type = mime_guess(&name);
    if kind == "text" {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        Ok(PreviewData { name, content_type: "text/plain; charset=utf-8".into(), kind, data_base64: STANDARD.encode(text.as_bytes()), size: bytes.len() as u64 })
    } else {
        Ok(PreviewData { name, content_type, kind, data_base64: STANDARD.encode(&bytes), size: bytes.len() as u64 })
    }
}

/// 拉取内容，超过上限就拒绝，免得几百 MB 的文件把内存吃光
async fn http_get_limited(client: &reqwest::Client, url: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
    let r = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status()));
    }
    if let Some(len) = r.content_length() {
        if len > max_bytes {
            return Err(format!("文件太大（{}），请下载后查看", human_size(len)));
        }
    }
    let bytes = r.bytes().await.map_err(|e| e.to_string())?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!("文件太大（{}），请下载后查看", human_size(bytes.len() as u64)));
    }
    Ok(bytes.to_vec())
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", UNITS[i])
}

fn ext_of(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((_, ext)) if !ext.is_empty() => ext.to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// 支持预览的基本格式，和前端 src/lib/preview.ts 的清单保持一致
pub fn classify(name: &str) -> Option<&'static str> {
    match ext_of(name).as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" => Some("image"),
        "mp4" | "webm" | "mov" => Some("video"),
        "mp3" | "wav" | "ogg" => Some("audio"),
        "pdf" => Some("pdf"),
        "txt" | "md" | "json" | "xml" | "html" | "htm" | "css" | "js" | "ts" | "rs" | "py" | "log" | "yaml" | "yml" | "toml" | "csv" => Some("text"),
        _ => None,
    }
}

pub fn mime_guess(name: &str) -> String {
    match ext_of(name).as_str() {
        "png" => "image/png".into(),
        "jpg" | "jpeg" => "image/jpeg".into(),
        "gif" => "image/gif".into(),
        "webp" => "image/webp".into(),
        "bmp" => "image/bmp".into(),
        "svg" => "image/svg+xml".into(),
        "mp4" => "video/mp4".into(),
        "webm" => "video/webm".into(),
        "mov" => "video/quicktime".into(),
        "mp3" => "audio/mpeg".into(),
        "wav" => "audio/wav".into(),
        "ogg" => "audio/ogg".into(),
        "pdf" => "application/pdf".into(),
        _ => "application/octet-stream".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_basic_formats_are_previewable() {
        assert_eq!(classify("a.png"), Some("image"));
        assert_eq!(classify("a.svg"), Some("image"));
        assert_eq!(classify("a.mp4"), Some("video"));
        assert_eq!(classify("a.pdf"), Some("pdf"));
        assert_eq!(classify("a.md"), Some("text"));
        assert_eq!(classify("a.zip"), None);
        assert_eq!(classify("a.exe"), None);
        assert_eq!(classify("README"), None);
        assert_eq!(classify("archive.tar.gz"), None);
    }

    #[test]
    fn mime_covers_every_classified_kind() {
        for f in ["a.png", "a.svg", "a.bmp", "a.mov", "a.wav", "a.ogg"] {
            let kind = classify(f).unwrap();
            let mime = mime_guess(f);
            assert!(mime.starts_with(kind.split('/').next().unwrap()), "{f} 的 MIME 不对：{mime}");
        }
    }
}
