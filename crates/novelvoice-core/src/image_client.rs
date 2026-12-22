//! 多协议异步生图客户端（Google Gemini 原生多模态多参考图生图 + OpenAI Images 单/多图参考 + 预留国内协议）。

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use novelvoice_domain::{ImageApiFormat, ImageProfile, ProxySettings};
use novelvoice_infra::{ProxyTarget, ResolvedProxy, resolve_proxy_for_target};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageErrorKind {
    SafetyBlocked,
    Auth,
    InsufficientBalance,
    RateLimit,
    Network,
    Protocol,
    Unsupported,
}

#[derive(Debug, Error)]
#[error("{message}")]
pub struct ImageError {
    pub message: String,
    pub kind: ImageErrorKind,
    pub status_code: Option<u16>,
    pub retryable: bool,
}

impl ImageError {
    pub fn new(
        message: impl Into<String>,
        kind: ImageErrorKind,
        status_code: Option<u16>,
        retryable: bool,
    ) -> Self {
        Self {
            message: message.into(),
            kind,
            status_code,
            retryable,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReferenceImageInput {
    /// 语义说明，如 `"character:林风"` 或 `"scene_prev"`
    pub label: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct ImageCallMeta {
    pub queue_id: String,
    pub step_label: String,
    pub chapter_id: String,
    pub shot_id: String,
    pub character_id: String,
}

#[derive(Debug, Clone)]
pub struct ImageGenRequest {
    pub prompt: String,
    pub negative_prompt: String,
    pub aspect_ratio: String,
    pub reference_images: Vec<ReferenceImageInput>,
    pub meta: ImageCallMeta,
}

#[derive(Debug, Clone)]
pub struct ImageGenResponse {
    pub bytes: Vec<u8>,
    pub mime_type: String,
    pub ext: String,
    pub model: String,
    pub latency_ms: u64,
    pub revised_prompt: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageRequestEvent {
    #[serde(default)]
    pub queue_id: String,
    pub request_id: String,
    pub step_label: String,
    pub status: String, // sending | retrying | done | failed
    pub model: String,
    pub url: String,
    pub attempt: u32,
    pub max_attempts: u32,
    pub uses_proxy: bool,
    pub proxy_url: String,
    pub latency_ms: u64,
    pub http_status: Option<u16>,
    pub chapter_id: String,
    pub shot_id: String,
    pub character_id: String,
    pub ref_count: usize,
    pub message: String,
}

pub type ImageRequestHook = Arc<dyn Fn(ImageRequestEvent) + Send + Sync>;

/// 通过文件魔数识别图片 MIME 类型与标准扩展名。
pub fn detect_image_mime_and_ext(bytes: &[u8]) -> (&'static str, &'static str) {
    if bytes.len() >= 8 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return ("image/png", "png");
    }
    if bytes.len() >= 3 && bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return ("image/jpeg", "jpg");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return ("image/webp", "webp");
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return ("image/gif", "gif");
    }
    if bytes.len() >= 2 && bytes.starts_with(b"BM") {
        return ("image/bmp", "bmp");
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return ("image/avif", "avif");
    }
    ("image/png", "png")
}

fn has_url_path(base: &str) -> bool {
    if let Some(after_scheme) = base
        .strip_prefix("https://")
        .or_else(|| base.strip_prefix("http://"))
    {
        after_scheme.contains('/')
    } else {
        base.contains('/')
    }
}

pub fn build_gemini_image_url(base_url: &str, model: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if base.contains(":generateContent") {
        return base.to_string();
    }
    let clean_model = model.trim().trim_start_matches("models/");
    if base.ends_with("/models") {
        format!("{base}/{clean_model}:generateContent")
    } else if !has_url_path(base) {
        format!("{base}/v1beta/models/{clean_model}:generateContent")
    } else {
        format!("{base}/models/{clean_model}:generateContent")
    }
}

pub fn build_openai_image_url(base_url: &str, has_refs: bool) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let suffix = if has_refs {
        "/images/edits"
    } else {
        "/images/generations"
    };
    if base.ends_with("/images/generations") || base.ends_with("/images/edits") {
        let prefix = base
            .strip_suffix("/images/generations")
            .or_else(|| base.strip_suffix("/images/edits"))
            .unwrap_or(base);
        format!("{prefix}{suffix}")
    } else if !has_url_path(base) {
        format!("{base}/v1{suffix}")
    } else {
        format!("{base}{suffix}")
    }
}

pub fn map_aspect_ratio_to_openai_size(aspect_ratio: &str) -> &'static str {
    match aspect_ratio.trim() {
        "9:16" | "3:4" => "1024x1536",
        "1:1" => "1024x1024",
        _ => "1536x1024",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipiModelCaps {
    pub is_grok: bool,
    pub is_nsfw: bool,
    pub resolution: Option<&'static str>,
    pub max_refs: usize,
}

/// 判断当前生图配置是否指向「皮皮智绘（api.pipiwangcom.com）」或其专用模型协议。
pub fn is_pipi_profile(profile: &ImageProfile) -> bool {
    if profile.preset_id.eq_ignore_ascii_case("pipi_image") {
        return true;
    }
    let base_lower = profile.base_url.to_ascii_lowercase();
    if base_lower.contains("pipiwangcom") {
        return true;
    }
    let m = profile.model.trim().to_ascii_lowercase();
    matches!(
        m.as_str(),
        "gpt-image"
            | "grok-image"
            | "grok-image-2k"
            | "grok-image-nsfw"
            | "grok-imagine"
            | "grok-imagine-2k"
            | "grok-imagine-nsfw"
            | "image-1"
            | "image-2"
            | "image-2-2k"
    )
}

/// 按皮皮智绘官方文档解析各模型（大小写不敏感与旧名别名）的能力与参考图上限。
pub fn resolve_pipi_model_caps(model: &str, quality: &str) -> PipiModelCaps {
    let m = model.trim().to_ascii_lowercase();
    let q = quality.trim().to_ascii_lowercase();

    if m == "grok-image-nsfw" || m == "grok-imagine-nsfw" || m.ends_with("-nsfw") {
        return PipiModelCaps {
            is_grok: true,
            is_nsfw: true,
            resolution: None,
            max_refs: 0,
        };
    }

    if m == "grok-image-2k" || m == "grok-imagine-2k" || m == "image-2-2k" {
        return PipiModelCaps {
            is_grok: true,
            is_nsfw: false,
            resolution: Some("2k"),
            max_refs: 3,
        };
    }

    if m == "grok-image"
        || m == "grok-imagine"
        || m == "image-2"
        || m == "grok"
        || m.starts_with("grok-")
    {
        if q == "2k" {
            return PipiModelCaps {
                is_grok: true,
                is_nsfw: false,
                resolution: Some("2k"),
                max_refs: 3,
            };
        }
        return PipiModelCaps {
            is_grok: true,
            is_nsfw: false,
            resolution: Some("1k"),
            max_refs: 4,
        };
    }

    // gpt-image / image-1 / gpt-image-1 / gpt 等默认能力：1K、最多 4 张参考图
    PipiModelCaps {
        is_grok: false,
        is_nsfw: false,
        resolution: None,
        max_refs: 4,
    }
}

/// 皮皮智绘支持 1024x1024 / 1024x1536 / 1536x1024 或直接比例写法（如 3:4、16:9）。
pub fn map_aspect_ratio_for_pipi(aspect_ratio: &str) -> String {
    let trimmed = aspect_ratio.trim();
    if trimmed.is_empty() || trimmed == "1:1" {
        return "1024x1024".to_string();
    }
    // 支持 W:H 比例写法（如 16:9 / 9:16 / 4:3 / 3:4）
    if let Some((w, h)) = trimmed.split_once(':')
        && !w.is_empty()
            && !h.is_empty()
            && w.chars().all(|c| c.is_ascii_digit())
            && h.chars().all(|c| c.is_ascii_digit())
        {
            return format!("{w}:{h}");
        }
    // 支持 WxH 像素写法
    let lower = trimmed.to_ascii_lowercase();
    if let Some((w, h)) = lower.split_once('x')
        && !w.is_empty()
            && !h.is_empty()
            && w.chars().all(|c| c.is_ascii_digit())
            && h.chars().all(|c| c.is_ascii_digit())
        {
            return format!("{w}x{h}");
        }
    map_aspect_ratio_to_openai_size(trimmed).to_string()
}

/// 构造皮皮智绘异步任务查询地址：GET {root}/api/v1/tasks/{task_id}
pub fn build_pipi_task_url(base_url: &str, task_id: &str) -> String {
    let mut base = base_url.trim().trim_end_matches('/');
    for suffix in ["/images/generations", "/images/edits", "/api/v1", "/v1"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            base = stripped.trim_end_matches('/');
        }
    }
    format!("{base}/api/v1/tasks/{}", task_id.trim())
}

fn value_as_id_string(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    } else if let Some(n) = v.as_i64() {
        return Some(n.to_string());
    } else if let Some(n) = v.as_u64() {
        return Some(n.to_string());
    }
    None
}

/// 从接口正常响应或 502/504 超时响应 JSON 中提取 task_id。
pub fn extract_task_id(parsed: &Value) -> Option<String> {
    for ptr in [
        "/task_id",
        "/detail/task_id",
        "/error/task_id",
        "/data/task_id",
    ] {
        if let Some(v) = parsed.pointer(ptr)
            && let Some(id) = value_as_id_string(v) {
                return Some(id);
            }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenAiImageSource {
    B64(String),
    Url(String),
}

/// 兼容 OpenAI 直出响应与皮皮智绘任务轮询响应中的图片字段（b64_json / url）。
pub fn extract_openai_image_source(parsed: &Value) -> Option<OpenAiImageSource> {
    for ptr in [
        "/data/0/b64_json",
        "/result/data/0/b64_json",
        "/images/0/b64_json",
        "/output/0/b64_json",
        "/b64_json",
    ] {
        if let Some(s) = parsed.pointer(ptr).and_then(Value::as_str)
            && !s.trim().is_empty() {
                return Some(OpenAiImageSource::B64(s.trim().to_string()));
            }
    }
    for ptr in [
        "/data/0/url",
        "/result/data/0/url",
        "/result/images/0/url",
        "/result/images/0",
        "/images/0/url",
        "/images/0",
        "/output/0/url",
        "/output/0",
        "/result/url",
        "/result/image_url",
        "/image_url",
        "/url",
    ] {
        if let Some(s) = parsed.pointer(ptr).and_then(Value::as_str) {
            let t = s.trim();
            if t.starts_with("http://") || t.starts_with("https://") {
                return Some(OpenAiImageSource::Url(t.to_string()));
            }
        }
    }
    None
}

fn is_likely_image_bytes(bytes: &[u8], content_type: Option<&str>) -> bool {
    if bytes.len() < 12 {
        return false;
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || (&bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || bytes.starts_with(b"BM")
        || &bytes[4..8] == b"ftyp"
    {
        return true;
    }
    if let Some(ct) = content_type {
        let ct_lower = ct.to_ascii_lowercase();
        if ct_lower.starts_with("image/") && !bytes.starts_with(b"<") && !bytes.starts_with(b"{") {
            return true;
        }
    }
    false
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        text.chars().take(max_chars).collect()
    }
}

/// 宽容解析生图接口 JSON 响应：自动去除 UTF-8 BOM / 保活空白，并兼容部分代理/CDN 返回的 SSE `data: {...}` 包装。
pub fn parse_image_json_lenient(body: &str) -> Result<Value, serde_json::Error> {
    let trimmed = body.trim().trim_start_matches('\u{feff}').trim();
    match serde_json::from_str::<Value>(trimmed) {
        Ok(v) => Ok(v),
        Err(first_err) => {
            for line in trimmed.lines().rev() {
                let l = line.trim();
                if let Some(rest) = l.strip_prefix("data:") {
                    let payload = rest.trim();
                    if payload.is_empty() || payload == "[DONE]" {
                        continue;
                    }
                    if let Ok(v) = serde_json::from_str::<Value>(payload)
                        && v.is_object() {
                            return Ok(v);
                        }
                }
            }
            Err(first_err)
        }
    }
}

fn format_ref_caption(idx: usize, label: &str) -> String {
    if let Some(name) = label.strip_prefix("character_body:") {
        format!(
            "【参考图 {} - 角色「{}」全身素体体态参考图：请严格保持该角色的五官相貌、脸型、发型发色、肤色与身高胖瘦体态比例一致；衣着状态、装扮与动作姿态严格以「核心画面」描写为准，切勿保留参考图中的素色打底服】",
            idx + 1,
            name
        )
    } else if let Some(name) = label.strip_prefix("character:") {
        format!(
            "【参考图 {} - 角色「{}」固定定妆照：请严格保持该角色的面部五官、发型发色与标志性服饰风格一致】",
            idx + 1,
            name
        )
    } else if label == "scene_prev" {
        format!(
            "【参考图 {} - 同一场景上一镜头画面：请保持建筑环境、时间天气、主色调与光影氛围连贯自然】",
            idx + 1
        )
    } else {
        format!("【参考图 {} - {}】", idx + 1, label)
    }
}

pub fn build_gemini_image_payload(
    req: &ImageGenRequest,
    loaded_refs: &[(String, String, Vec<u8>)], // (label, mime, bytes)
) -> Value {
    let mut parts: Vec<Value> = Vec::new();
    for (idx, (label, mime, bytes)) in loaded_refs.iter().enumerate() {
        parts.push(json!({ "text": format_ref_caption(idx, label) }));
        parts.push(json!({
            "inlineData": {
                "mimeType": mime,
                "data": BASE64_STD.encode(bytes),
            }
        }));
    }

    let mut prompt_text = req.prompt.trim().to_string();
    if !req.negative_prompt.trim().is_empty() {
        prompt_text.push_str("\n\n避免出现以下元素：");
        prompt_text.push_str(req.negative_prompt.trim());
    }
    parts.push(json!({ "text": prompt_text }));

    let ar = if req.aspect_ratio.trim().is_empty() {
        "16:9"
    } else {
        req.aspect_ratio.trim()
    };

    json!({
        "contents": [{
            "role": "user",
            "parts": parts
        }],
        "generationConfig": {
            "responseModalities": ["IMAGE"],
            "imageConfig": {
                "aspectRatio": ar
            }
        }
    })
}

pub fn parse_gemini_image_response(
    body_text: &str,
    fallback_model: &str,
) -> Result<(Vec<u8>, String, String, String, Option<String>), ImageError> {
    let parsed: Value = serde_json::from_str(body_text).map_err(|e| {
        ImageError::new(
            format!("Gemini 生图响应非合法 JSON：{e}"),
            ImageErrorKind::Protocol,
            Some(200),
            false,
        )
    })?;

    if let Some(block_reason) = parsed
        .pointer("/promptFeedback/blockReason")
        .and_then(Value::as_str)
    {
        return Err(ImageError::new(
            format!("触发安全审核拦截（promptFeedback: {block_reason}）"),
            ImageErrorKind::SafetyBlocked,
            Some(200),
            false,
        ));
    }

    if let Some(finish) = parsed
        .pointer("/candidates/0/finishReason")
        .and_then(Value::as_str)
        && matches!(
            finish,
            "SAFETY" | "IMAGE_SAFETY" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "RECITATION"
        ) {
            return Err(ImageError::new(
                format!("触发安全审核拦截（finishReason: {finish}）"),
                ImageErrorKind::SafetyBlocked,
                Some(200),
                false,
            ));
        }

    let mut text_notes = Vec::new();
    if let Some(parts) = parsed
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
    {
        for part in parts {
            if let Some(t) = part.get("text").and_then(Value::as_str)
                && !t.trim().is_empty() {
                    text_notes.push(t.trim().to_string());
                }
            let inline = part.get("inlineData").or_else(|| part.get("inline_data"));
            if let Some(obj) = inline
                && let Some(b64) = obj.get("data").and_then(Value::as_str) {
                    let bytes = BASE64_STD.decode(b64.trim()).map_err(|e| {
                        ImageError::new(
                            format!("Gemini 返回图片 Base64 解码失败：{e}"),
                            ImageErrorKind::Protocol,
                            Some(200),
                            false,
                        )
                    })?;
                    let (det_mime, det_ext) = detect_image_mime_and_ext(&bytes);
                    let mime = obj
                        .get("mimeType")
                        .or_else(|| obj.get("mime_type"))
                        .and_then(Value::as_str)
                        .unwrap_or(det_mime)
                        .to_string();
                    let model = parsed
                        .get("modelVersion")
                        .and_then(Value::as_str)
                        .unwrap_or(fallback_model)
                        .to_string();
                    let note = if text_notes.is_empty() {
                        None
                    } else {
                        Some(text_notes.join(" "))
                    };
                    return Ok((bytes, mime, det_ext.to_string(), model, note));
                }
        }
    }

    let detail = if text_notes.is_empty() {
        "模型未返回图片数据".to_string()
    } else {
        format!("模型未返回图片（说明：{}）", text_notes.join(" "))
    };
    Err(ImageError::new(
        detail,
        ImageErrorKind::Protocol,
        Some(200),
        false,
    ))
}

fn classify_http_error(status: u16, body: &str) -> ImageError {
    let lower = body.to_ascii_lowercase();
    let preview: String = body.chars().take(240).collect();
    if status == 401 {
        return ImageError::new(
            format!("生图 API 鉴权失败（401）：{preview}"),
            ImageErrorKind::Auth,
            Some(status),
            false,
        );
    }
    if status == 402 {
        return ImageError::new(
            format!("生图 API 余额不足（402）：{preview}"),
            ImageErrorKind::InsufficientBalance,
            Some(status),
            false,
        );
    }
    if status == 429 {
        return ImageError::new(
            format!("生图 API 触发限流（429）：{preview}"),
            ImageErrorKind::RateLimit,
            Some(status),
            true,
        );
    }
    if lower.contains("safety")
        || lower.contains("content_policy")
        || lower.contains("moderation")
        || lower.contains("prohibited")
        || (status != 403 && lower.contains("blocked"))
    {
        return ImageError::new(
            format!("触发内容安全拦截（HTTP {status}）：{preview}"),
            ImageErrorKind::SafetyBlocked,
            Some(status),
            false,
        );
    }
    if status == 403 {
        return ImageError::new(
            format!("生图 API 权限不足或密钥未激活（403）：{preview}"),
            ImageErrorKind::Auth,
            Some(status),
            false,
        );
    }
    let retryable = status >= 500 || status == 408;
    ImageError::new(
        format!("生图接口错误（HTTP {status}）：{preview}"),
        if retryable {
            ImageErrorKind::Network
        } else {
            ImageErrorKind::Protocol
        },
        Some(status),
        retryable,
    )
}

pub struct ImageClient {
    pub profile: ImageProfile,
    api_key: String,
    proxy_settings: ProxySettings,
    client: reqwest::Client,
    resolved_proxy: ResolvedProxy,
    on_request_event: Option<ImageRequestHook>,
}

impl ImageClient {
    pub fn new(
        profile: ImageProfile,
        api_key: String,
        proxy_settings: ProxySettings,
        on_request_event: Option<ImageRequestHook>,
    ) -> Result<Self, ImageError> {
        let probe_url = match profile.api_format {
            ImageApiFormat::GeminiImage => build_gemini_image_url(&profile.base_url, &profile.model),
            ImageApiFormat::OpenaiImages => build_openai_image_url(&profile.base_url, false),
            _ => profile.base_url.clone(),
        };
        let resolved_proxy = resolve_proxy_for_target(&proxy_settings, ProxyTarget::Image, &probe_url);
        if resolved_proxy.source == "invalid_custom" {
            return Err(ImageError::new(
                format!("生图自定义代理格式错误：{}", resolved_proxy.warning),
                ImageErrorKind::Network,
                None,
                false,
            ));
        }

        let min_timeout = if profile.api_format == ImageApiFormat::OpenaiImages
            && is_pipi_profile(&profile)
        {
            300
        } else {
            30
        };
        let builder = reqwest::Client::builder()
            .user_agent("NovelVoice-Studio/2.1")
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(profile.timeout_sec.max(min_timeout)))
            .tcp_keepalive(Duration::from_secs(30))
            .tcp_keepalive_interval(Duration::from_secs(15));
        let builder = resolved_proxy.apply_to_reqwest(builder).map_err(|e| {
            ImageError::new(e, ImageErrorKind::Network, None, false)
        })?;
        let client = builder.build().map_err(|e| {
            ImageError::new(
                format!("初始化生图客户端失败：{e}"),
                ImageErrorKind::Network,
                None,
                false,
            )
        })?;

        Ok(Self {
            profile,
            api_key: api_key.trim().to_string(),
            proxy_settings,
            client,
            resolved_proxy,
            on_request_event,
        })
    }

    pub fn proxy_settings(&self) -> &ProxySettings {
        &self.proxy_settings
    }

    pub fn resolved_proxy(&self) -> &ResolvedProxy {
        &self.resolved_proxy
    }

    fn emit(&self, ev: ImageRequestEvent) {
        if let Some(cb) = &self.on_request_event {
            cb(ev);
        }
    }

    fn load_reference_images(
        refs: &[ReferenceImageInput],
    ) -> Result<Vec<(String, String, Vec<u8>)>, ImageError> {
        let mut loaded = Vec::with_capacity(refs.len());
        for r in refs {
            if !r.path.is_file() {
                continue;
            }
            let bytes = fs::read(&r.path).map_err(|e| {
                ImageError::new(
                    format!("读取参考图失败（{}）：{e}", r.path.display()),
                    ImageErrorKind::Protocol,
                    None,
                    false,
                )
            })?;
            if bytes.is_empty() {
                continue;
            }
            let (mime, _) = detect_image_mime_and_ext(&bytes);
            loaded.push((r.label.clone(), mime.to_string(), bytes));
        }
        Ok(loaded)
    }

    pub async fn generate(&self, req: &ImageGenRequest) -> Result<ImageGenResponse, ImageError> {
        if matches!(
            self.profile.api_format,
            ImageApiFormat::DoubaoSeedream | ImageApiFormat::DashscopeWanx
        ) {
            return Err(ImageError::new(
                format!(
                    "协议「{}」为预留扩展协议，当前版本请优先使用 Google Gemini 多模态生图或 OpenAI 兼容生图协议。",
                    self.profile.api_format.as_str()
                ),
                ImageErrorKind::Unsupported,
                None,
                false,
            ));
        }

        let mut loaded_refs = Self::load_reference_images(&req.reference_images)?;
        let pipi_mode = self.profile.api_format == ImageApiFormat::OpenaiImages
            && is_pipi_profile(&self.profile);
        let pipi_caps = if pipi_mode {
            Some(resolve_pipi_model_caps(
                &self.profile.model,
                &self.profile.quality,
            ))
        } else {
            None
        };
        let mut ref_adjust_note: Option<String> = None;
        if let Some(caps) = &pipi_caps {
            if caps.max_refs == 0 && !loaded_refs.is_empty() {
                let dropped = loaded_refs.len();
                loaded_refs.clear();
                ref_adjust_note = Some(format!(
                    "NSFW 纯文生图模式已自动省略 {} 张参考图",
                    dropped
                ));
            } else if loaded_refs.len() > caps.max_refs {
                let before = loaded_refs.len();
                loaded_refs.truncate(caps.max_refs);
                ref_adjust_note = Some(format!(
                    "已按模型上限将参考图从 {} 张裁切为 {} 张",
                    before, caps.max_refs
                ));
            }
        }

        let url = match self.profile.api_format {
            ImageApiFormat::GeminiImage => {
                build_gemini_image_url(&self.profile.base_url, &self.profile.model)
            }
            ImageApiFormat::OpenaiImages => {
                build_openai_image_url(&self.profile.base_url, !loaded_refs.is_empty())
            }
            _ => unreachable!(),
        };

        let request_id = format!("img_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let max_attempts = self.profile.max_retries.saturating_add(1).max(1);
        let gemini_payload = if self.profile.api_format == ImageApiFormat::GeminiImage {
            Some(build_gemini_image_payload(req, &loaded_refs))
        } else {
            None
        };
        let mut last_err: Option<ImageError> = None;

        for attempt in 1..=max_attempts {
            let send_msg = match &ref_adjust_note {
                Some(note) => format!("生成画面（参考图 {} 张 · {}）", loaded_refs.len(), note),
                None => format!("生成画面（参考图 {} 张）", loaded_refs.len()),
            };
            self.emit(ImageRequestEvent {
                queue_id: req.meta.queue_id.clone(),
                request_id: request_id.clone(),
                step_label: req.meta.step_label.clone(),
                status: if attempt == 1 {
                    "sending".to_string()
                } else {
                    "retrying".to_string()
                },
                model: self.profile.model.clone(),
                url: url.clone(),
                attempt,
                max_attempts,
                uses_proxy: self.resolved_proxy.uses_proxy,
                proxy_url: self.resolved_proxy.display_proxy(),
                latency_ms: 0,
                http_status: None,
                chapter_id: req.meta.chapter_id.clone(),
                shot_id: req.meta.shot_id.clone(),
                character_id: req.meta.character_id.clone(),
                ref_count: loaded_refs.len(),
                message: send_msg,
            });

            let t0 = Instant::now();
            let res = match self.profile.api_format {
                ImageApiFormat::GeminiImage => {
                    self.send_gemini(&url, gemini_payload.as_ref().unwrap())
                        .await
                }
                ImageApiFormat::OpenaiImages => {
                    self.send_openai(
                        &url,
                        req,
                        &loaded_refs,
                        pipi_caps.as_ref(),
                        &request_id,
                        attempt,
                        max_attempts,
                    )
                    .await
                }
                _ => unreachable!(),
            };
            let latency_ms = t0.elapsed().as_millis() as u64;

            match res {
                Ok(mut out) => {
                    out.latency_ms = latency_ms;
                    self.emit(ImageRequestEvent {
                        queue_id: req.meta.queue_id.clone(),
                        request_id: request_id.clone(),
                        step_label: req.meta.step_label.clone(),
                        status: "done".to_string(),
                        model: out.model.clone(),
                        url: url.clone(),
                        attempt,
                        max_attempts,
                        uses_proxy: self.resolved_proxy.uses_proxy,
                        proxy_url: self.resolved_proxy.display_proxy(),
                        latency_ms,
                        http_status: Some(200),
                        chapter_id: req.meta.chapter_id.clone(),
                        shot_id: req.meta.shot_id.clone(),
                        character_id: req.meta.character_id.clone(),
                        ref_count: loaded_refs.len(),
                        message: format!("成功 · {:.1} KB", out.bytes.len() as f64 / 1024.0),
                    });
                    return Ok(out);
                }
                Err(err) => {
                    let should_retry = err.retryable && attempt < max_attempts;
                    self.emit(ImageRequestEvent {
                        queue_id: req.meta.queue_id.clone(),
                        request_id: request_id.clone(),
                        step_label: req.meta.step_label.clone(),
                        status: if should_retry {
                            "retrying".to_string()
                        } else {
                            "failed".to_string()
                        },
                        model: self.profile.model.clone(),
                        url: url.clone(),
                        attempt,
                        max_attempts,
                        uses_proxy: self.resolved_proxy.uses_proxy,
                        proxy_url: self.resolved_proxy.display_proxy(),
                        latency_ms,
                        http_status: err.status_code,
                        chapter_id: req.meta.chapter_id.clone(),
                        shot_id: req.meta.shot_id.clone(),
                        character_id: req.meta.character_id.clone(),
                        ref_count: loaded_refs.len(),
                        message: err.message.clone(),
                    });
                    if should_retry {
                        let backoff_ms = 1200u64 * (1u64 << (attempt - 1).min(3));
                        tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                        last_err = Some(err);
                        continue;
                    }
                    return Err(err);
                }
            }
        }

        Err(last_err.unwrap_or_else(|| {
            ImageError::new("生图请求失败", ImageErrorKind::Network, None, false)
        }))
    }

    async fn send_gemini(
        &self,
        url: &str,
        payload: &Value,
    ) -> Result<ImageGenResponse, ImageError> {
        let mut rb = self
            .client
            .post(url)
            .header("Content-Type", "application/json");
        if !self.api_key.is_empty() {
            rb = rb.header("x-goog-api-key", &self.api_key);
        }
        for (k, v) in &self.profile.extra_headers {
            rb = rb.header(k, v);
        }
        let resp = rb.json(payload).send().await.map_err(|e| {
            ImageError::new(
                format!("连接 Gemini 生图服务失败：{e}"),
                ImageErrorKind::Network,
                None,
                true,
            )
        })?;
        let status = resp.status().as_u16();
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let raw_bytes = resp.bytes().await.map_err(|e| {
            ImageError::new(
                format!("读取 Gemini 生图响应正文失败（HTTP {status}，可能是超时或连接被代理/上游中断）：{e}"),
                ImageErrorKind::Network,
                Some(status),
                true,
            )
        })?;
        let body = String::from_utf8_lossy(&raw_bytes).into_owned();
        if status >= 400 {
            return Err(classify_http_error(status, &body));
        }
        if body.trim().is_empty() {
            return Err(ImageError::new(
                format!("Gemini 生图服务返回空响应体（HTTP {status}，Content-Type: {ct}；可能是代理中断或上游超时）"),
                ImageErrorKind::Network,
                Some(status),
                true,
            ));
        }
        let (bytes, mime_type, ext, model, revised_prompt) =
            parse_gemini_image_response(&body, &self.profile.model)?;
        Ok(ImageGenResponse {
            bytes,
            mime_type,
            ext,
            model,
            latency_ms: 0,
            revised_prompt,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_openai(
        &self,
        url: &str,
        req: &ImageGenRequest,
        loaded_refs: &[(String, String, Vec<u8>)],
        pipi_caps: Option<&PipiModelCaps>,
        request_id: &str,
        attempt: u32,
        max_attempts: u32,
    ) -> Result<ImageGenResponse, ImageError> {
        let size = if pipi_caps.is_some() {
            map_aspect_ratio_for_pipi(&req.aspect_ratio)
        } else {
            map_aspect_ratio_to_openai_size(&req.aspect_ratio).to_string()
        };

        let mut full_prompt = String::new();
        if !loaded_refs.is_empty() {
            for (idx, (label, _, _)) in loaded_refs.iter().enumerate() {
                full_prompt.push_str(&format_ref_caption(idx, label));
                full_prompt.push('\n');
            }
            full_prompt.push('\n');
        }
        full_prompt.push_str(req.prompt.trim());
        if !req.negative_prompt.trim().is_empty() {
            full_prompt.push_str("\n\nAvoid: ");
            full_prompt.push_str(req.negative_prompt.trim());
        }
        if pipi_caps.is_some() {
            // 皮皮智绘接口限制 prompt 1–4000 字符
            full_prompt = truncate_chars(&full_prompt, 4000);
        }

        let mut rb = self.client.post(url);
        if !self.api_key.is_empty() {
            rb = rb.header("Authorization", format!("Bearer {}", self.api_key));
        }
        if pipi_caps.is_some() {
            // 使用同一 request_id 作为 Idempotency-Key，防止网络抖动重试导致重复扣费
            rb = rb.header("Idempotency-Key", request_id);
        }
        for (k, v) in &self.profile.extra_headers {
            rb = rb.header(k, v);
        }

        let resp = if loaded_refs.is_empty() {
            let mut body = json!({
                "model": self.profile.model,
                "prompt": full_prompt,
                "n": 1,
                "size": size,
            });
            if let Some(caps) = pipi_caps {
                body["response_format"] = json!("url");
                if let Some(res_str) = caps.resolution {
                    body["resolution"] = json!(res_str);
                }
            } else {
                if !self.profile.quality.trim().is_empty() {
                    body["quality"] = json!(self.profile.quality.trim());
                }
                if !self.profile.output_format.trim().is_empty()
                    && !self.profile.model.starts_with("dall-e")
                {
                    body["output_format"] = json!(self.profile.output_format.trim());
                }
            }
            rb.header("Content-Type", "application/json")
                .json(&body)
                .send()
                .await
        } else {
            let mut form = reqwest::multipart::Form::new()
                .text("model", self.profile.model.clone())
                .text("prompt", full_prompt)
                .text("n", "1")
                .text("size", size);
            if let Some(caps) = pipi_caps {
                form = form.text("response_format", "url");
                if let Some(res_str) = caps.resolution {
                    form = form.text("resolution", res_str.to_string());
                }
            } else if !self.profile.quality.trim().is_empty() {
                form = form.text("quality", self.profile.quality.trim().to_string());
            }
            for (idx, (_, mime, bytes)) in loaded_refs.iter().enumerate() {
                let ext = match mime.as_str() {
                    "image/jpeg" => "jpg",
                    "image/webp" => "webp",
                    _ => "png",
                };
                let part = reqwest::multipart::Part::bytes(bytes.clone())
                    .file_name(format!("ref_{idx}.{ext}"))
                    .mime_str(mime)
                    .map_err(|e| {
                        ImageError::new(
                            format!("构造参考图 multipart 失败：{e}"),
                            ImageErrorKind::Protocol,
                            None,
                            false,
                        )
                    })?;
                let field_name = if loaded_refs.len() == 1 {
                    "image"
                } else {
                    "image[]"
                };
                form = form.part(field_name, part);
            }
            rb.multipart(form).send().await
        }
        .map_err(|e| {
            ImageError::new(
                format!("连接 OpenAI 兼容生图服务失败：{e}"),
                ImageErrorKind::Network,
                None,
                true,
            )
        })?;

        let status = resp.status().as_u16();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let req_id_hdr = resp
            .headers()
            .get("x-request-id")
            .or_else(|| resp.headers().get("cf-ray"))
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let raw_bytes = resp.bytes().await.map_err(|e| {
            let id_hint = if req_id_hdr.is_empty() {
                String::new()
            } else {
                format!("，request_id={req_id_hdr}")
            };
            ImageError::new(
                format!(
                    "读取生图响应正文中断（HTTP {status}{id_hint}；通常是生成耗时较长导致连接被代理/Cloudflare 重置或超时）：{e}"
                ),
                ImageErrorKind::Network,
                Some(status),
                true,
            )
        })?;

        // 兼容直接返回二进制图片流的生图服务（Content-Type: image/*）
        if status < 400
            && content_type.to_ascii_lowercase().starts_with("image/")
            && is_likely_image_bytes(&raw_bytes, Some(&content_type))
        {
            let (mime, ext) = detect_image_mime_and_ext(&raw_bytes);
            return Ok(ImageGenResponse {
                bytes: raw_bytes.to_vec(),
                mime_type: mime.to_string(),
                ext: ext.to_string(),
                model: self.profile.model.clone(),
                latency_ms: 0,
                revised_prompt: None,
            });
        }

        let body = String::from_utf8_lossy(&raw_bytes).into_owned();

        // 皮皮智绘 502 / 504 上游超时若返回 task_id，优先轮询 /api/v1/tasks/{task_id} 避免重复扣费
        if matches!(status, 502 | 504)
            && let Ok(err_json) = parse_image_json_lenient(&body)
                && let Some(task_id) = extract_task_id(&err_json) {
                    return self
                        .poll_pipi_task(
                            &task_id,
                            req,
                            loaded_refs.len(),
                            request_id,
                            attempt,
                            max_attempts,
                        )
                        .await;
                }

        if status >= 400 {
            return Err(classify_http_error(status, &body));
        }

        if body.trim().is_empty() {
            let id_hint = if req_id_hdr.is_empty() {
                String::new()
            } else {
                format!("，request_id={req_id_hdr}")
            };
            return Err(ImageError::new(
                format!(
                    "生图服务返回空响应体（HTTP {status}，Content-Type: {content_type}{id_hint}，0 字节；可能是上游超时断连或代理中途关闭连接，可适当调大单图超时后重试）"
                ),
                ImageErrorKind::Network,
                Some(status),
                true,
            ));
        }

        let parsed: Value = parse_image_json_lenient(&body).map_err(|e| {
            let preview: String = body.trim().chars().take(180).collect();
            let id_hint = if req_id_hdr.is_empty() {
                String::new()
            } else {
                format!("，request_id={req_id_hdr}")
            };
            ImageError::new(
                format!(
                    "生图响应非合法 JSON（HTTP {status}，Content-Type: {content_type}{id_hint}）：{e}；响应片段：{preview}"
                ),
                ImageErrorKind::Protocol,
                Some(status),
                false,
            )
        })?;

        // 兼容部分异步返回（200/202 仅返回 task_id 而尚无图片数据）
        if extract_openai_image_source(&parsed).is_none()
            && let Some(task_id) = extract_task_id(&parsed) {
                return self
                    .poll_pipi_task(
                        &task_id,
                        req,
                        loaded_refs.len(),
                        request_id,
                        attempt,
                        max_attempts,
                    )
                    .await;
            }

        self.finalize_openai_image_response(&parsed).await
    }

    async fn finalize_openai_image_response(
        &self,
        parsed: &Value,
    ) -> Result<ImageGenResponse, ImageError> {
        let revised = parsed
            .pointer("/data/0/revised_prompt")
            .or_else(|| parsed.pointer("/result/data/0/revised_prompt"))
            .and_then(Value::as_str)
            .map(String::from);

        let bytes = match extract_openai_image_source(parsed) {
            Some(OpenAiImageSource::B64(b64)) => BASE64_STD.decode(b64).map_err(|e| {
                ImageError::new(
                    format!("生图返回 b64_json 解码失败：{e}"),
                    ImageErrorKind::Protocol,
                    Some(200),
                    false,
                )
            })?,
            Some(OpenAiImageSource::Url(img_url)) => self.download_image_url(&img_url).await?,
            None => {
                return Err(ImageError::new(
                    "生图响应中缺少 data[0].b64_json 或图片 url",
                    ImageErrorKind::Protocol,
                    Some(200),
                    false,
                ));
            }
        };

        let (mime, ext) = detect_image_mime_and_ext(&bytes);
        Ok(ImageGenResponse {
            bytes,
            mime_type: mime.to_string(),
            ext: ext.to_string(),
            model: self.profile.model.clone(),
            latency_ms: 0,
            revised_prompt: revised,
        })
    }

    async fn download_image_url(&self, img_url: &str) -> Result<Vec<u8>, ImageError> {
        let dl = self.client.get(img_url).send().await.map_err(|e| {
            ImageError::new(
                format!("下载生图结果 URL 失败（{img_url}）：{e}"),
                ImageErrorKind::Network,
                None,
                true,
            )
        })?;
        let dl_status = dl.status().as_u16();
        let content_type = dl
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let raw = dl
            .bytes()
            .await
            .map_err(|e| {
                ImageError::new(
                    format!("读取下载图片字节失败：{e}"),
                    ImageErrorKind::Network,
                    Some(dl_status),
                    true,
                )
            })?
            .to_vec();

        if dl_status >= 400 {
            let preview: String = String::from_utf8_lossy(&raw).chars().take(180).collect();
            return Err(ImageError::new(
                format!("下载生图结果失败（HTTP {dl_status}）：{preview}"),
                ImageErrorKind::Network,
                Some(dl_status),
                dl_status >= 500 || dl_status == 429 || dl_status == 408,
            ));
        }

        if !is_likely_image_bytes(&raw, content_type.as_deref()) {
            let preview: String = String::from_utf8_lossy(&raw).chars().take(160).collect();
            return Err(ImageError::new(
                format!("图片分发地址返回非图片内容：{preview}"),
                ImageErrorKind::Protocol,
                Some(dl_status),
                false,
            ));
        }

        Ok(raw)
    }

    #[allow(clippy::too_many_arguments)]
    async fn poll_pipi_task(
        &self,
        task_id: &str,
        req: &ImageGenRequest,
        ref_count: usize,
        request_id: &str,
        attempt: u32,
        max_attempts: u32,
    ) -> Result<ImageGenResponse, ImageError> {
        let task_url = build_pipi_task_url(&self.profile.base_url, task_id);
        let max_polls = 24u32;

        self.emit(ImageRequestEvent {
            queue_id: req.meta.queue_id.clone(),
            request_id: request_id.to_string(),
            step_label: req.meta.step_label.clone(),
            status: "retrying".to_string(),
            model: self.profile.model.clone(),
            url: task_url.clone(),
            attempt,
            max_attempts,
            uses_proxy: self.resolved_proxy.uses_proxy,
            proxy_url: self.resolved_proxy.display_proxy(),
            latency_ms: 0,
            http_status: Some(504),
            chapter_id: req.meta.chapter_id.clone(),
            shot_id: req.meta.shot_id.clone(),
            character_id: req.meta.character_id.clone(),
            ref_count,
            message: format!("上游超时，正在轮询任务 #{task_id} 结果避免重复扣费..."),
        });

        for poll_idx in 0..max_polls {
            if poll_idx > 0 {
                tokio::time::sleep(Duration::from_secs(4)).await;
            }
            let mut rb = self.client.get(&task_url);
            if !self.api_key.is_empty() {
                rb = rb.header("Authorization", format!("Bearer {}", self.api_key));
            }
            for (k, v) in &self.profile.extra_headers {
                rb = rb.header(k, v);
            }
            let resp = match rb.send().await {
                Ok(r) => r,
                Err(_) => continue,
            };
            let st = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            if st == 401 || st == 403 {
                return Err(classify_http_error(st, &text));
            }
            if st >= 500 || st == 429 {
                continue;
            }
            let Ok(parsed) = parse_image_json_lenient(&text) else {
                continue;
            };
            if extract_openai_image_source(&parsed).is_some() {
                return self.finalize_openai_image_response(&parsed).await;
            }
            let task_status = parsed
                .get("status")
                .or_else(|| parsed.pointer("/task/status"))
                .or_else(|| parsed.pointer("/data/status"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if matches!(
                task_status.as_str(),
                "failed" | "error" | "cancelled" | "canceled" | "rejected"
            ) {
                let err_msg = parsed
                    .get("error")
                    .or_else(|| parsed.get("message"))
                    .or_else(|| parsed.get("detail"))
                    .and_then(Value::as_str)
                    .unwrap_or(&text);
                let preview: String = err_msg.chars().take(200).collect();
                return Err(ImageError::new(
                    format!("生图任务 #{task_id} 执行失败（{task_status}）：{preview}"),
                    ImageErrorKind::Protocol,
                    Some(st),
                    false,
                ));
            }
        }

        // 不设 retryable=true，防止外层重发 POST 导致重复扣费
        Err(ImageError::new(
            format!(
                "生图任务 #{task_id} 轮询超时，已停止自动重发以免重复扣费；请稍后在控制台核对任务状态或手动重试"
            ),
            ImageErrorKind::Network,
            Some(504),
            false,
        ))
    }

    /// 轻量连通性测试：生成一张极简测试小图验证 Key、模型与代理通道。
    pub async fn test_connection(&self) -> Result<(u64, usize), ImageError> {
        let resp = self
            .generate(&ImageGenRequest {
                prompt: "A minimal clean ink circle on warm off-white paper, simple icon style".to_string(),
                negative_prompt: String::new(),
                aspect_ratio: "1:1".to_string(),
                reference_images: Vec::new(),
                meta: ImageCallMeta {
                    step_label: "生图连通性测试".to_string(),
                    ..Default::default()
                },
            })
            .await?;
        Ok((resp.latency_ms, resp.bytes.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_endpoints_and_gemini_multiref_payload() {
        assert_eq!(
            build_gemini_image_url(
                "https://generativelanguage.googleapis.com/v1beta",
                "gemini-2.5-flash-image"
            ),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash-image:generateContent"
        );
        assert_eq!(
            build_openai_image_url("https://api.openai.com/v1", false),
            "https://api.openai.com/v1/images/generations"
        );
        assert_eq!(
            build_openai_image_url("https://api.openai.com/v1", true),
            "https://api.openai.com/v1/images/edits"
        );
        assert_eq!(map_aspect_ratio_to_openai_size("9:16"), "1024x1536");
        assert_eq!(map_aspect_ratio_to_openai_size("16:9"), "1536x1024");

        let req = ImageGenRequest {
            prompt: "雨夜破庙，林风持剑".into(),
            negative_prompt: "水印".into(),
            aspect_ratio: "16:9".into(),
            reference_images: Vec::new(),
            meta: ImageCallMeta::default(),
        };
        let refs = vec![
            ("character:林风".into(), "image/png".into(), vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            ("scene_prev".into(), "image/jpeg".into(), vec![0xFF, 0xD8, 0xFF, 0xE0]),
        ];
        let payload = build_gemini_image_payload(&req, &refs);
        let parts = payload["contents"][0]["parts"].as_array().unwrap();
        // 2 refs * 2 parts (caption + inlineData) + 1 final prompt = 5 parts
        assert_eq!(parts.len(), 5);
        assert!(parts[0]["text"].as_str().unwrap().contains("林风"));
        assert!(parts[2]["text"].as_str().unwrap().contains("上一镜头"));
        assert_eq!(payload["generationConfig"]["imageConfig"]["aspectRatio"], "16:9");
    }

    #[test]
    fn parses_gemini_image_and_detects_safety_block() {
        let png_bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3];
        let ok_body = json!({
            "modelVersion": "gemini-2.5-flash-image",
            "candidates": [{
                "finishReason": "STOP",
                "content": {
                    "parts": [{
                        "inlineData": {
                            "mimeType": "image/png",
                            "data": BASE64_STD.encode(&png_bytes)
                        }
                    }]
                }
            }]
        })
        .to_string();
        let (decoded, mime, ext, model, _) = parse_gemini_image_response(&ok_body, "fb").unwrap();
        assert_eq!(decoded, png_bytes);
        assert_eq!(mime, "image/png");
        assert_eq!(ext, "png");
        assert_eq!(model, "gemini-2.5-flash-image");

        let blocked_body = json!({
            "candidates": [{ "finishReason": "IMAGE_SAFETY" }]
        })
        .to_string();
        let err = parse_gemini_image_response(&blocked_body, "fb").unwrap_err();
        assert_eq!(err.kind, ImageErrorKind::SafetyBlocked);
        assert!(!err.retryable);
    }

    #[test]
    fn resolves_pipi_endpoints_model_caps_and_task_recovery_helpers() {
        assert_eq!(
            build_openai_image_url("https://api.pipiwangcom.com", false),
            "https://api.pipiwangcom.com/v1/images/generations"
        );
        assert_eq!(
            build_openai_image_url("https://api.pipiwangcom.com/v1", true),
            "https://api.pipiwangcom.com/v1/images/edits"
        );
        assert_eq!(
            build_pipi_task_url("https://api.pipiwangcom.com/v1", "12345"),
            "https://api.pipiwangcom.com/api/v1/tasks/12345"
        );
        assert_eq!(
            build_pipi_task_url("https://api.pipiwangcom.com", "12345"),
            "https://api.pipiwangcom.com/api/v1/tasks/12345"
        );
        assert_eq!(
            build_pipi_task_url("https://api.pipiwangcom.com/api/v1/images/edits", "987"),
            "https://api.pipiwangcom.com/api/v1/tasks/987"
        );

        // 比例与尺寸映射
        assert_eq!(map_aspect_ratio_for_pipi("1:1"), "1024x1024");
        assert_eq!(map_aspect_ratio_for_pipi("16:9"), "16:9");
        assert_eq!(map_aspect_ratio_for_pipi("3:4"), "3:4");
        assert_eq!(map_aspect_ratio_for_pipi("1536x1024"), "1536x1024");

        // 模型能力与别名（大小写不敏感）
        let gpt = resolve_pipi_model_caps("GPT-Image", "2k");
        assert!(!gpt.is_grok && !gpt.is_nsfw && gpt.resolution.is_none() && gpt.max_refs == 4);

        let grok1k = resolve_pipi_model_caps("grok-image", "");
        assert!(grok1k.is_grok && !grok1k.is_nsfw && grok1k.resolution == Some("1k") && grok1k.max_refs == 4);

        let grok2k_q = resolve_pipi_model_caps("image-2", "2K");
        assert!(grok2k_q.is_grok && grok2k_q.resolution == Some("2k") && grok2k_q.max_refs == 3);

        let grok2k = resolve_pipi_model_caps("grok-image-2k", "");
        assert!(grok2k.is_grok && grok2k.resolution == Some("2k") && grok2k.max_refs == 3);

        let nsfw = resolve_pipi_model_caps("Grok-Image-NSFW", "2k");
        assert!(nsfw.is_grok && nsfw.is_nsfw && nsfw.resolution.is_none() && nsfw.max_refs == 0);

        // Profile 检测
        let mut prof = ImageProfile::default();
        prof.api_format = ImageApiFormat::OpenaiImages;
        prof.preset_id = "openai_images".into();
        prof.base_url = "https://api.openai.com/v1".into();
        prof.model = "gpt-image-1".into();
        assert!(!is_pipi_profile(&prof));

        prof.base_url = "https://api.pipiwangcom.com/v1".into();
        assert!(is_pipi_profile(&prof));

        // 响应与 task_id 提取
        let pipi_resp = json!({
            "created": 1792886400,
            "data": [{ "url": "https://img.pipiwangcom.com/media/gen/20261212/example.png" }],
            "task_id": 12345,
            "requested_count": 1,
            "delivered_count": 1
        });
        assert_eq!(extract_task_id(&pipi_resp).as_deref(), Some("12345"));
        assert_eq!(
            extract_openai_image_source(&pipi_resp),
            Some(OpenAiImageSource::Url(
                "https://img.pipiwangcom.com/media/gen/20261212/example.png".into()
            ))
        );

        // 403 鉴权错误归类
        let e403 = classify_http_error(403, r#"{"detail":"account not bound"}"#);
        assert_eq!(e403.kind, ImageErrorKind::Auth);
        assert!(!e403.retryable);

        // BOM、保活空白与 SSE data: 行宽容 JSON 解析
        let padded = "\u{feff}   \n\n  {\"data\":[{\"url\":\"https://img.pipiwangcom.com/a.png\"}]}  ";
        assert!(parse_image_json_lenient(padded).is_ok());
        let sse = "data: {\"status\":\"running\"}\n\ndata: {\"data\":[{\"url\":\"https://img.pipiwangcom.com/b.png\"}]}\n\ndata: [DONE]\n";
        let sse_val = parse_image_json_lenient(sse).unwrap();
        assert_eq!(
            extract_openai_image_source(&sse_val),
            Some(OpenAiImageSource::Url(
                "https://img.pipiwangcom.com/b.png".into()
            ))
        );
    }
}
