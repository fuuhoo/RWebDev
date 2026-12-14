export type PreviewKind = "image" | "video" | "audio" | "pdf" | "text";

/** 支持预览的基础格式，和后端 preview.rs 的 classify 保持一致 */
const EXT_KIND: Record<string, PreviewKind> = {
  png: "image", jpg: "image", jpeg: "image", gif: "image", webp: "image", bmp: "image", svg: "image",
  mp4: "video", webm: "video", mov: "video",
  mp3: "audio", wav: "audio", ogg: "audio",
  pdf: "pdf",
  txt: "text", md: "text", json: "text", xml: "text", html: "text", htm: "text", css: "text",
  js: "text", ts: "text", rs: "text", py: "text", log: "text", yaml: "text", yml: "text", toml: "text", csv: "text",
};

/** 文本类预览的体积上限：太大了渲染出来会卡 */
export const MAX_TEXT_PREVIEW = 1024 * 1024;
/** 图片 / 音视频 / PDF 的体积上限 */
export const MAX_MEDIA_PREVIEW = 200 * 1024 * 1024;

export function previewKind(name: string): PreviewKind | null {
  const i = name.lastIndexOf(".");
  if (i < 0 || i === name.length - 1) return null;
  return EXT_KIND[name.slice(i + 1).toLowerCase()] ?? null;
}

/** 这个文件能不能预览：类型得支持，体积也不能超上限 */
export function canPreview(name: string, size: number): boolean {
  const kind = previewKind(name);
  if (!kind) return false;
  const limit = kind === "text" ? MAX_TEXT_PREVIEW : MAX_MEDIA_PREVIEW;
  return size <= limit;
}
