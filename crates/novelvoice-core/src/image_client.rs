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

fn format_ref_caption(idx: usize, label: &str) -> String {
    if let Some(name) = label.strip_prefix("character:") {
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
    {
        if matches!(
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
    }

    let mut text_notes = Vec::new();
    if let Some(parts) = parsed
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
    {
        for part in parts {
            if let Some(t) = part.get("text").and_then(Value::as_str) {
                if !t.trim().is_empty() {
                    text_notes.push(t.trim().to_string());
                }
            }
            let inline = part.get("inlineData").or_else(|| part.get("inline_data"));
            if let Some(obj) = inline {
                if let Some(b64) = obj.get("data").and_then(Value::as_str) {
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
        || lower.contains("blocked")
    {
        return ImageError::new(
            format!("触发内容安全拦截（HTTP {status}）：{preview}"),
            ImageErrorKind::SafetyBlocked,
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

        let builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(profile.timeout_sec.max(30)));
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

        let loaded_refs = Self::load_reference_images(&req.reference_images)?;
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
        let mut last_err: Option<ImageError> = None;

        for attempt in 1..=max_attempts {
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
                message: format!("生成画面（参考图 {} 张）", loaded_refs.len()),
            });

            let t0 = Instant::now();
            let res = match self.profile.api_format {
                ImageApiFormat::GeminiImage => self.send_gemini(&url, req, &loaded_refs).await,
                ImageApiFormat::OpenaiImages => self.send_openai(&url, req, &loaded_refs).await,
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
        req: &ImageGenRequest,
        loaded_refs: &[(String, String, Vec<u8>)],
    ) -> Result<ImageGenResponse, ImageError> {
        let payload = build_gemini_image_payload(req, loaded_refs);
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
        let resp = rb.json(&payload).send().await.map_err(|e| {
            ImageError::new(
                format!("连接 Gemini 生图服务失败：{e}"),
                ImageErrorKind::Network,
                None,
                true,
            )
        })?;
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        if status >= 400 {
            return Err(classify_http_error(status, &body));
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

    async fn send_openai(
        &self,
        url: &str,
        req: &ImageGenRequest,
        loaded_refs: &[(String, String, Vec<u8>)],
    ) -> Result<ImageGenResponse, ImageError> {
        let size = map_aspect_ratio_to_openai_size(&req.aspect_ratio);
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

        let mut rb = self.client.post(url);
        if !self.api_key.is_empty() {
            rb = rb.header("Authorization", format!("Bearer {}", self.api_key));
        }
        for (k, v) in &self.profile.extra_headers {
            rb = rb.header(k, v);
        }

        let resp = if loaded_refs.is_empty() {
            let mut body = json!({
                "model": self.profile.model,
                "prompt": full_prompt,
                "size": size,
            });
            if !self.profile.quality.trim().is_empty() {
                body["quality"] = json!(self.profile.quality.trim());
            }
            if !self.profile.output_format.trim().is_empty()
                && !self.profile.model.starts_with("dall-e")
            {
                body["output_format"] = json!(self.profile.output_format.trim());
            }
            rb.header("Content-Type", "application/json")
                .json(&body)
                .send()
                .await
        } else {
            let mut form = reqwest::multipart::Form::new()
                .text("model", self.profile.model.clone())
                .text("prompt", full_prompt)
                .text("size", size.to_string());
            if !self.profile.quality.trim().is_empty() {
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
                format!("连接 OpenAI 生图服务失败：{e}"),
                ImageErrorKind::Network,
                None,
                true,
            )
        })?;

        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        if status >= 400 {
            return Err(classify_http_error(status, &body));
        }
        let parsed: Value = serde_json::from_str(&body).map_err(|e| {
            ImageError::new(
                format!("OpenAI 生图响应非合法 JSON：{e}"),
                ImageErrorKind::Protocol,
                Some(200),
                false,
            )
        })?;
        let revised = parsed
            .pointer("/data/0/revised_prompt")
            .and_then(Value::as_str)
            .map(String::from);

        let bytes = if let Some(b64) = parsed.pointer("/data/0/b64_json").and_then(Value::as_str) {
            BASE64_STD.decode(b64.trim()).map_err(|e| {
                ImageError::new(
                    format!("OpenAI 返回 b64_json 解码失败：{e}"),
                    ImageErrorKind::Protocol,
                    Some(200),
                    false,
                )
            })?
        } else if let Some(img_url) = parsed.pointer("/data/0/url").and_then(Value::as_str) {
            let dl = self.client.get(img_url).send().await.map_err(|e| {
                ImageError::new(
                    format!("下载 OpenAI 生图结果 URL 失败：{e}"),
                    ImageErrorKind::Network,
                    None,
                    true,
                )
            })?;
            dl.bytes()
                .await
                .map_err(|e| {
                    ImageError::new(
                        format!("读取下载图片字节失败：{e}"),
                        ImageErrorKind::Network,
                        None,
                        true,
                    )
                })?
                .to_vec()
        } else {
            return Err(ImageError::new(
                "OpenAI 生图响应中缺少 data[0].b64_json 或 url",
                ImageErrorKind::Protocol,
                Some(200),
                false,
            ));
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
}
