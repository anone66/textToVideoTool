//! Fish Audio REST API 异步客户端（严格模型枚举校验、s3-pro-free 护栏、实时请求追踪、动态代理刷新与音色库检索）。

use novelvoice_domain::{FishSettings, ProxySettings, resolve_fish_timeout_sec};
use novelvoice_infra::{
    ProxyTarget, ResolvedProxy, ResourceCatalog, RouteStatusReport, resolve_proxy_for_target,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::error::Error as StdError;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use thiserror::Error;
use uuid::Uuid;

use crate::renderer::InlineDictItem;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FishErrorKind {
    Auth,
    InsufficientBalance,
    RateLimit,
    BadRequest,
    Server,
    Network,
}

#[derive(Debug, Error)]
#[error("{message}")]
pub struct FishError {
    pub message: String,
    pub status_code: Option<u16>,
    pub kind: FishErrorKind,
}

impl FishError {
    pub fn new(message: impl Into<String>, status_code: Option<u16>, kind: FishErrorKind) -> Self {
        Self {
            message: message.into(),
            status_code,
            kind,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FishRequestEvent {
    #[serde(default)]
    pub queue_id: String,
    pub request_id: String,
    pub chapter_id: String,
    pub clip_id: String,
    pub step_label: String,
    pub text_preview: String,
    pub model: String,
    pub status: String, // sending | retrying | done | failed
    pub attempt: u32,
    pub max_attempts: u32,
    pub uses_proxy: bool,
    pub proxy_url: String,
    pub route_reason: String,
    pub latency_ms: u64,
    pub http_status: Option<u16>,
    pub audio_bytes: usize,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FishVoiceModel {
    pub id: String,
    pub title: String,
    pub description: String,
    pub author: String,
    pub languages: Vec<String>,
    pub tags: Vec<String>,
    pub like_count: i64,
    pub task_count: i64,
    pub sample_audio_url: String,
}

#[derive(Debug, Clone)]
pub struct SynthesizeRequest {
    pub text: String,
    pub reference_id: String,
    pub model_id: Option<String>,
    pub speed: f64,
    pub volume_db: f64,
    pub audio_format: Option<String>,
    pub mp3_bitrate: Option<u32>,
    pub sample_rate: Option<u32>,
    pub latency: Option<String>,
    pub normalize: Option<bool>,
    pub language: Option<String>,
    pub inline_dict_items: Vec<InlineDictItem>,
    pub quality_guard: Option<bool>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    // 实时追踪元数据
    pub chapter_id: String,
    pub clip_id: String,
    pub step_label: String,
    pub attempt: u32,
    pub max_attempts: u32,
}

impl Default for SynthesizeRequest {
    fn default() -> Self {
        Self {
            text: String::new(),
            reference_id: String::new(),
            model_id: None,
            speed: 1.0,
            volume_db: 0.0,
            audio_format: None,
            mp3_bitrate: None,
            sample_rate: None,
            latency: None,
            normalize: None,
            language: None,
            inline_dict_items: Vec::new(),
            quality_guard: None,
            temperature: None,
            top_p: None,
            chapter_id: String::new(),
            clip_id: String::new(),
            step_label: String::new(),
            attempt: 1,
            max_attempts: 5,
        }
    }
}

pub type FishRouteHook = Arc<dyn Fn(RouteStatusReport) + Send + Sync>;
pub type FishRequestHook = Arc<dyn Fn(FishRequestEvent) + Send + Sync>;

struct ClientBundle {
    client: reqwest::Client,
    resolved_proxy: ResolvedProxy,
    timeout_sec: u64,
}

pub struct FishAudioClient {
    api_key: String,
    pub settings: FishSettings,
    catalog: ResourceCatalog,
    proxy_settings: ProxySettings,
    shared_timeout_sec: Option<Arc<AtomicU64>>,
    bundle: RwLock<ClientBundle>,
    on_route_event: Option<FishRouteHook>,
    on_request_event: Option<FishRequestHook>,
}

fn format_reqwest_error_chain(err: &reqwest::Error) -> String {
    let mut parts = vec![err.to_string()];
    let mut cur: Option<&(dyn StdError + 'static)> = err.source();
    while let Some(src) = cur {
        let s = src.to_string();
        if !s.is_empty() && !parts.iter().any(|p| p == &s) {
            parts.push(s);
        }
        cur = src.source();
    }
    parts.join(" -> ")
}

fn summarize_response_headers(headers: &reqwest::header::HeaderMap) -> String {
    let mut items = Vec::new();
    for (label, name) in [
        ("ct", reqwest::header::CONTENT_TYPE),
        ("ce", reqwest::header::CONTENT_ENCODING),
        ("cl", reqwest::header::CONTENT_LENGTH),
        ("te", reqwest::header::TRANSFER_ENCODING),
    ] {
        if let Some(val) = headers.get(name).and_then(|v| v.to_str().ok()) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                items.push(format!("{label}={trimmed}"));
            }
        }
    }
    items.join(", ")
}

impl FishAudioClient {
    fn build_bundle(
        base_url: &str,
        proxy_settings: &ProxySettings,
        timeout_sec: u64,
    ) -> Result<ClientBundle, FishError> {
        let timeout_sec = resolve_fish_timeout_sec(timeout_sec);
        let connect_timeout_sec = timeout_sec.min(20);
        let tts_url = format!("{}/v1/tts", base_url.trim_end_matches('/'));
        let resolved_proxy = resolve_proxy_for_target(proxy_settings, ProxyTarget::Fish, &tts_url);
        if resolved_proxy.source == "invalid_custom" {
            return Err(FishError::new(
                format!("Fish 自定义代理格式错误：{}", resolved_proxy.warning),
                None,
                FishErrorKind::Network,
            ));
        }

        // 二进制音频流强制 HTTP/1.1 + 关闭自动压缩解码 + 短空闲池 + TCP keepalive：
        // 避免代理/Cloudflare 下 HTTP/2 流重置（RST_STREAM/GOAWAY）、gzip/br 帧不匹配或陈旧长连接半关闭导致
        // `error decoding response body` 截断。
        let builder = reqwest::Client::builder()
            .http1_only()
            .no_gzip()
            .no_deflate()
            .no_brotli()
            .connect_timeout(Duration::from_secs(connect_timeout_sec))
            .read_timeout(Duration::from_secs(timeout_sec))
            .timeout(Duration::from_secs(timeout_sec))
            .pool_idle_timeout(Duration::from_secs(20))
            .pool_max_idle_per_host(4)
            .tcp_keepalive(Duration::from_secs(20));
        let builder = resolved_proxy
            .apply_to_reqwest(builder)
            .map_err(|e| FishError::new(e, None, FishErrorKind::Network))?;
        let client = builder.build().map_err(|e| {
            FishError::new(
                format!("初始化 Fish 客户端失败：{e}"),
                None,
                FishErrorKind::Network,
            )
        })?;

        Ok(ClientBundle {
            client,
            resolved_proxy,
            timeout_sec,
        })
    }

    pub fn new(
        api_key: String,
        settings: FishSettings,
        catalog: ResourceCatalog,
        proxy_settings: ProxySettings,
        on_route_event: Option<FishRouteHook>,
        on_request_event: Option<FishRequestHook>,
    ) -> Result<Self, FishError> {
        let timeout_sec = settings.effective_timeout_sec();
        let bundle = Self::build_bundle(&settings.base_url, &proxy_settings, timeout_sec)?;
        Ok(Self {
            api_key: api_key.trim().to_string(),
            settings,
            catalog,
            proxy_settings,
            shared_timeout_sec: None,
            bundle: RwLock::new(bundle),
            on_route_event,
            on_request_event,
        })
    }

    /// 绑定全局共享超时原子值，使运行中/暂停恢复的队列在保存设置后立即采用最新超时时间。
    pub fn with_shared_timeout(mut self, shared: Arc<AtomicU64>) -> Self {
        self.shared_timeout_sec = Some(shared);
        self
    }

    pub fn effective_timeout_sec(&self) -> u64 {
        let raw = self
            .shared_timeout_sec
            .as_ref()
            .map(|a| a.load(Ordering::Relaxed))
            .unwrap_or(self.settings.timeout_sec);
        resolve_fish_timeout_sec(raw)
    }

    fn current_client_and_proxy(&self) -> Result<(reqwest::Client, ResolvedProxy, u64), FishError> {
        let desired_timeout = self.effective_timeout_sec();
        {
            let guard = self.bundle.read();
            if guard.timeout_sec == desired_timeout {
                return Ok((
                    guard.client.clone(),
                    guard.resolved_proxy.clone(),
                    guard.timeout_sec,
                ));
            }
        }
        let next = Self::build_bundle(&self.settings.base_url, &self.proxy_settings, desired_timeout)?;
        let out = (
            next.client.clone(),
            next.resolved_proxy.clone(),
            next.timeout_sec,
        );
        *self.bundle.write() = next;
        Ok(out)
    }

    /// 重新探测最新系统代理并重建 HTTP 连接池（用于中途开关代理软件或网络恢复后继续任务）。
    pub fn refresh_proxy_client(&self) -> Result<ResolvedProxy, FishError> {
        let timeout_sec = self.effective_timeout_sec();
        let next = Self::build_bundle(&self.settings.base_url, &self.proxy_settings, timeout_sec)?;
        let resolved = next.resolved_proxy.clone();
        *self.bundle.write() = next;
        Ok(resolved)
    }

    pub fn resolved_proxy(&self) -> ResolvedProxy {
        self.bundle.read().resolved_proxy.clone()
    }

    fn emit_route(&self, report: RouteStatusReport) {
        if let Some(hook) = &self.on_route_event {
            hook(report);
        }
    }

    fn emit_request(&self, ev: FishRequestEvent) {
        if let Some(hook) = &self.on_request_event {
            hook(ev);
        }
    }

    pub fn resolve_safe_latency(&self, model_id: &str, requested: &str) -> String {
        if let Some(info) = self.catalog.get_fish_model_info(model_id)
            && let Some(arr) = info.get("allowed_latencies").and_then(Value::as_array)
                && arr.iter().any(|v| v.as_str() == Some(requested)) {
                    return requested.to_string();
                }
        "normal".to_string()
    }

    pub fn build_tts_payload(&self, chosen_model: &str, req: &SynthesizeRequest) -> Value {
        let safe_latency = self.resolve_safe_latency(
            chosen_model,
            req.latency.as_deref().unwrap_or(&self.settings.latency),
        );
        let fmt = req.audio_format.as_deref().unwrap_or(&self.settings.format);
        let eff_temp = req
            .temperature
            .unwrap_or(self.settings.temperature)
            .clamp(0.1, 1.0);
        let eff_top_p = req.top_p.unwrap_or(self.settings.top_p).clamp(0.1, 1.0);

        let mut payload = json!({
            "text": req.text,
            "format": fmt,
            "latency": safe_latency,
            "normalize": req.normalize.unwrap_or(self.settings.normalize),
            "language": req.language.as_deref().unwrap_or(if self.settings.language.is_empty() { "zh" } else { &self.settings.language }),
            "temperature": (eff_temp * 100.0).round() / 100.0,
            "top_p": (eff_top_p * 100.0).round() / 100.0,
        });

        // 免费模型（如 s3-pro-free）不支持自定义 prosody.speed / prosody.volume，直接省略 prosody 字段以使用服务端默认值
        if self.catalog.fish_model_supports_custom_prosody(chosen_model) {
            payload["prosody"] = json!({
                "speed": req.speed.clamp(0.5, 2.0),
                "volume": req.volume_db,
            });
        }

        if !req.reference_id.trim().is_empty() {
            payload["reference_id"] = json!(req.reference_id.trim());
        }
        if fmt == "mp3" {
            payload["mp3_bitrate"] = json!(req.mp3_bitrate.unwrap_or(self.settings.mp3_bitrate));
        } else if fmt == "wav" {
            payload["sample_rate"] = json!(req.sample_rate.unwrap_or(self.settings.sample_rate));
        }
        if !req.inline_dict_items.is_empty() {
            payload["pronunciation_dictionary"] = json!([{"items": req.inline_dict_items}]);
        }
        if req.quality_guard.unwrap_or(self.settings.quality_guard) {
            payload["features"] = json!(["quality-guard"]);
        }

        payload
    }

    pub async fn synthesize(&self, req: &SynthesizeRequest) -> Result<Vec<u8>, FishError> {
        if self.api_key.is_empty() {
            return Err(FishError::new(
                "尚未配置 Fish Audio API Key，请先在设置页填写。",
                Some(401),
                FishErrorKind::Auth,
            ));
        }
        let chosen_model = req.model_id.as_deref().unwrap_or(&self.settings.model);
        if !self.catalog.valid_fish_model_ids().contains(chosen_model) {
            return Err(FishError::new(
                format!("非法的 Fish 模型名：{chosen_model}"),
                Some(400),
                FishErrorKind::BadRequest,
            ));
        }

        let payload = self.build_tts_payload(chosen_model, req);

        let (client, resolved_proxy, timeout_sec) = self.current_client_and_proxy()?;

        let request_id = if req.clip_id.is_empty() {
            Uuid::new_v4().simple().to_string()[..12].to_string()
        } else {
            format!("{}-a{}", req.clip_id, req.attempt)
        };
        let text_preview: String = req.text.chars().take(48).collect();
        let step_label = if req.step_label.is_empty() {
            "单句合成".to_string()
        } else {
            req.step_label.clone()
        };

        self.emit_request(FishRequestEvent {
            queue_id: String::new(),
            request_id: request_id.clone(),
            chapter_id: req.chapter_id.clone(),
            clip_id: req.clip_id.clone(),
            step_label: step_label.clone(),
            text_preview: text_preview.clone(),
            model: chosen_model.to_string(),
            status: if req.attempt > 1 {
                "retrying".to_string()
            } else {
                "sending".to_string()
            },
            attempt: req.attempt.max(1),
            max_attempts: req.max_attempts.max(1),
            uses_proxy: resolved_proxy.uses_proxy,
            proxy_url: resolved_proxy.display_proxy(),
            route_reason: resolved_proxy.reason.clone(),
            latency_ms: 0,
            http_status: None,
            audio_bytes: 0,
            message: format!("POST /v1/tts ({})", resolved_proxy.short_label()),
        });

        let url = format!("{}/v1/tts", self.settings.base_url.trim_end_matches('/'));
        // 单次调用（试听/单句重合成/连通性测试）在 HTTP 200 流式读包中途断流时自动换新连接重试 1 次；
        // 批量队列由外层 SynthesisScheduler 控制多次重试，且 attempt > 1 自动附带 Connection: close 避开陈旧连接。
        let allow_inline_body_retry = req.attempt <= 1 && req.max_attempts <= 1;
        let mut inline_try = 0u8;

        let (status, ms, resp) = loop {
            let t0 = Instant::now();
            let mut req_builder = client
                .post(&url)
                .bearer_auth(&self.api_key)
                .header("model", chosen_model)
                .header(reqwest::header::ACCEPT_ENCODING, "identity");
            if req.attempt > 1 || inline_try > 0 {
                req_builder = req_builder.header(reqwest::header::CONNECTION, "close");
            }
            let resp = req_builder
                .json(&payload)
                .send()
                .await
                .map_err(|e| {
                    let ms = t0.elapsed().as_millis() as u64;
                    let detail = format_reqwest_error_chain(&e);
                    let msg = if e.is_timeout() {
                        format!(
                            "Fish Audio 请求超时（当前超时 {timeout_sec} 秒，可在设置 → Fish Audio 合成中调大）：{detail}"
                        )
                    } else {
                        format!("Fish Audio 网络异常：{detail}")
                    };
                    self.emit_route(RouteStatusReport {
                        target: ProxyTarget::Fish,
                        mode: resolved_proxy.mode.clone(),
                        uses_proxy: resolved_proxy.uses_proxy,
                        proxy_url: resolved_proxy.display_proxy(),
                        verified_via_proxy: Some(resolved_proxy.uses_proxy),
                        peer_addr: String::new(),
                        latency_ms: ms,
                        ok: false,
                        reason: resolved_proxy.reason.clone(),
                        detail: msg.clone(),
                    });
                    self.emit_request(FishRequestEvent {
                        queue_id: String::new(),
                        request_id: request_id.clone(),
                        chapter_id: req.chapter_id.clone(),
                        clip_id: req.clip_id.clone(),
                        step_label: step_label.clone(),
                        text_preview: text_preview.clone(),
                        model: chosen_model.to_string(),
                        status: "failed".to_string(),
                        attempt: req.attempt.max(1),
                        max_attempts: req.max_attempts.max(1),
                        uses_proxy: resolved_proxy.uses_proxy,
                        proxy_url: resolved_proxy.display_proxy(),
                        route_reason: resolved_proxy.reason.clone(),
                        latency_ms: ms,
                        http_status: None,
                        audio_bytes: 0,
                        message: msg.clone(),
                    });
                    FishError::new(msg, None, FishErrorKind::Network)
                })?;

            let status = resp.status().as_u16();
            let ms = t0.elapsed().as_millis() as u64;
            self.emit_route(RouteStatusReport {
                target: ProxyTarget::Fish,
                mode: resolved_proxy.mode.clone(),
                uses_proxy: resolved_proxy.uses_proxy,
                proxy_url: resolved_proxy.display_proxy(),
                verified_via_proxy: Some(resolved_proxy.uses_proxy),
                peer_addr: String::new(),
                latency_ms: ms,
                ok: status == 200,
                reason: resolved_proxy.reason.clone(),
                detail: format!("POST /v1/tts HTTP {status} · {ms} ms"),
            });

            if status != 200 {
                break (status, ms, resp);
            }

            let hdr_summary = summarize_response_headers(resp.headers());
            match resp.bytes().await {
                Ok(bytes) => {
                    if bytes.is_empty() {
                        if allow_inline_body_retry && inline_try == 0 {
                            inline_try += 1;
                            tokio::time::sleep(Duration::from_millis(400)).await;
                            continue;
                        }
                        let err = FishError::new(
                            "Fish Audio 返回了空音频内容",
                            Some(200),
                            FishErrorKind::Server,
                        );
                        self.emit_request(FishRequestEvent {
                            queue_id: String::new(),
                            request_id,
                            chapter_id: req.chapter_id.clone(),
                            clip_id: req.clip_id.clone(),
                            step_label,
                            text_preview,
                            model: chosen_model.to_string(),
                            status: "failed".to_string(),
                            attempt: req.attempt.max(1),
                            max_attempts: req.max_attempts.max(1),
                            uses_proxy: resolved_proxy.uses_proxy,
                            proxy_url: resolved_proxy.display_proxy(),
                            route_reason: resolved_proxy.reason.clone(),
                            latency_ms: ms,
                            http_status: Some(200),
                            audio_bytes: 0,
                            message: err.message.clone(),
                        });
                        return Err(err);
                    }
                    let total_ms = t0.elapsed().as_millis() as u64;
                    self.emit_request(FishRequestEvent {
                        queue_id: String::new(),
                        request_id,
                        chapter_id: req.chapter_id.clone(),
                        clip_id: req.clip_id.clone(),
                        step_label,
                        text_preview,
                        model: chosen_model.to_string(),
                        status: "done".to_string(),
                        attempt: req.attempt.max(1),
                        max_attempts: req.max_attempts.max(1),
                        uses_proxy: resolved_proxy.uses_proxy,
                        proxy_url: resolved_proxy.display_proxy(),
                        route_reason: resolved_proxy.reason.clone(),
                        latency_ms: total_ms,
                        http_status: Some(200),
                        audio_bytes: bytes.len(),
                        message: format!("{total_ms} ms · {:.1} KB", bytes.len() as f64 / 1024.0),
                    });
                    return Ok(bytes.to_vec());
                }
                Err(e) => {
                    if allow_inline_body_retry && inline_try == 0 {
                        inline_try += 1;
                        tokio::time::sleep(Duration::from_millis(400)).await;
                        continue;
                    }
                    let detail = format_reqwest_error_chain(&e);
                    let msg = if hdr_summary.is_empty() {
                        format!("读取音频响应失败：{detail}")
                    } else {
                        format!("读取音频响应失败：{detail}（{hdr_summary}）")
                    };
                    let total_ms = t0.elapsed().as_millis() as u64;
                    self.emit_request(FishRequestEvent {
                        queue_id: String::new(),
                        request_id: request_id.clone(),
                        chapter_id: req.chapter_id.clone(),
                        clip_id: req.clip_id.clone(),
                        step_label: step_label.clone(),
                        text_preview: text_preview.clone(),
                        model: chosen_model.to_string(),
                        status: "failed".to_string(),
                        attempt: req.attempt.max(1),
                        max_attempts: req.max_attempts.max(1),
                        uses_proxy: resolved_proxy.uses_proxy,
                        proxy_url: resolved_proxy.display_proxy(),
                        route_reason: resolved_proxy.reason.clone(),
                        latency_ms: total_ms,
                        http_status: Some(200),
                        audio_bytes: 0,
                        message: msg.clone(),
                    });
                    // 已收到 HTTP 200 后流式读包截断属于瞬态服务端/代理流中断，记为 Server 以便队列重试而不误触发整队列“断网暂停”
                    return Err(FishError::new(msg, Some(200), FishErrorKind::Server));
                }
            }
        };

        let err_text: String = resp.text().await.unwrap_or_default().chars().take(300).collect();
        let err = match status {
            401 => FishError::new(
                "Fish Audio API Key 无效或已过期（401），请检查设置。",
                Some(401),
                FishErrorKind::Auth,
            ),
            402 => FishError::new(
                "Fish Audio 账户余额不足（402）。请充值，或在设置中切换为免费模型 s3-pro-free。",
                Some(402),
                FishErrorKind::InsufficientBalance,
            ),
            429 => FishError::new(
                format!("Fish Audio 触发并发或免费层限流（429）：{err_text}"),
                Some(429),
                FishErrorKind::RateLimit,
            ),
            400 => FishError::new(
                format!("Fish Audio 请求参数错误（400）：{err_text}"),
                Some(400),
                FishErrorKind::BadRequest,
            ),
            _ => FishError::new(
                format!("Fish Audio 服务异常（HTTP {status}）：{err_text}"),
                Some(status),
                FishErrorKind::Server,
            ),
        };
        self.emit_request(FishRequestEvent {
            queue_id: String::new(),
            request_id,
            chapter_id: req.chapter_id.clone(),
            clip_id: req.clip_id.clone(),
            step_label,
            text_preview,
            model: chosen_model.to_string(),
            status: "failed".to_string(),
            attempt: req.attempt.max(1),
            max_attempts: req.max_attempts.max(1),
            uses_proxy: resolved_proxy.uses_proxy,
            proxy_url: resolved_proxy.display_proxy(),
            route_reason: resolved_proxy.reason.clone(),
            latency_ms: ms,
            http_status: Some(status),
            audio_bytes: 0,
            message: err.message.clone(),
        });
        Err(err)
    }

    pub async fn list_models(
        &self,
        title: &str,
        tag: &str,
        language: &str,
        page_size: usize,
        page_number: usize,
    ) -> Result<Vec<FishVoiceModel>, FishError> {
        let client = self.bundle.read().client.clone();
        let url = format!("{}/model", self.settings.base_url.trim_end_matches('/'));
        let mut req = client.get(&url).query(&[
            ("page_size", page_size.to_string()),
            ("page_number", page_number.to_string()),
            ("sort_by", "task_count".to_string()),
        ]);
        if !self.api_key.is_empty() {
            req = req.bearer_auth(&self.api_key);
        }
        if !title.trim().is_empty() {
            req = req.query(&[("title", title.trim())]);
        }
        if !tag.trim().is_empty() {
            req = req.query(&[("tag", tag.trim())]);
        }
        if !language.trim().is_empty() {
            req = req.query(&[("language", language.trim())]);
        }

        let resp = req.send().await.map_err(|e| {
            FishError::new(
                format!("拉取 Fish 音色库失败：{e}"),
                None,
                FishErrorKind::Network,
            )
        })?;
        let status = resp.status().as_u16();
        if status != 200 {
            let txt = resp.text().await.unwrap_or_default();
            let preview: String = txt.chars().take(200).collect();
            return Err(FishError::new(
                format!("音色库返回 HTTP {status}: {preview}"),
                Some(status),
                if status == 401 {
                    FishErrorKind::Auth
                } else {
                    FishErrorKind::Server
                },
            ));
        }

        let data: Value = resp.json().await.map_err(|e| {
            FishError::new(
                format!("音色库 JSON 解析失败：{e}"),
                Some(200),
                FishErrorKind::Server,
            )
        })?;
        let items = data
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        Ok(items
            .into_iter()
            .filter_map(|it| {
                let id = it
                    .get("_id")
                    .or_else(|| it.get("id"))
                    .and_then(Value::as_str)?
                    .to_string();
                let sample_audio_url = it
                    .get("samples")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter()
                            .filter_map(|s| s.get("audio").and_then(Value::as_str))
                            .map(str::trim)
                            .find(|u| !u.is_empty())
                    })
                    .unwrap_or("")
                    .to_string();
                Some(FishVoiceModel {
                    id,
                    title: it.get("title").and_then(Value::as_str).unwrap_or("").to_string(),
                    description: it
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    author: it
                        .pointer("/author/nickname")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    languages: it
                        .get("languages")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(String::from)
                                .collect()
                        })
                        .unwrap_or_default(),
                    tags: it
                        .get("tags")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(String::from)
                                .collect()
                        })
                        .unwrap_or_default(),
                    like_count: it.get("like_count").and_then(Value::as_i64).unwrap_or(0),
                    task_count: it.get("task_count").and_then(Value::as_i64).unwrap_or(0),
                    sample_audio_url,
                })
            })
            .collect())
    }

    /// 通过当前配置的 Fish 代理下载音色官方示例音频到本地缓存文件（不消耗 TTS 额度）。
    pub async fn download_sample_audio(
        &self,
        sample_url: &str,
        dest_path: &Path,
    ) -> Result<PathBuf, FishError> {
        let raw_url = sample_url.trim();
        if raw_url.is_empty() {
            return Err(FishError::new(
                "该音色未提供官方示例音频链接，请改用「台词试听」",
                Some(400),
                FishErrorKind::BadRequest,
            ));
        }
        if dest_path.is_file()
            && fs::metadata(dest_path)
                .map(|m| m.len() > 200)
                .unwrap_or(false)
        {
            return Ok(dest_path.to_path_buf());
        }

        let url = if raw_url.starts_with("http://") || raw_url.starts_with("https://") {
            raw_url.to_string()
        } else {
            format!(
                "{}/{}",
                self.settings.base_url.trim_end_matches('/'),
                raw_url.trim_start_matches('/')
            )
        };

        let _ = self.refresh_proxy_client();
        let client = self.bundle.read().client.clone();
        let resp = client
            .get(&url)
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send()
            .await
            .map_err(|e| {
                FishError::new(
                    format!("下载官方示例音频失败：{}", format_reqwest_error_chain(&e)),
                    None,
                    FishErrorKind::Network,
                )
            })?;
        let status = resp.status().as_u16();
        if status != 200 {
            return Err(FishError::new(
                format!("官方示例音频无法下载（HTTP {status}），请改用「台词试听」"),
                Some(status),
                FishErrorKind::Server,
            ));
        }
        let bytes = resp.bytes().await.map_err(|e| {
            FishError::new(
                format!("读取官方示例音频失败：{}", format_reqwest_error_chain(&e)),
                Some(status),
                FishErrorKind::Server,
            )
        })?;
        if bytes.len() < 128 {
            return Err(FishError::new(
                "官方示例音频内容为空或损坏，请改用「台词试听」",
                Some(status),
                FishErrorKind::Server,
            ));
        }
        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                FishError::new(
                    format!("创建试听缓存目录失败：{e}"),
                    None,
                    FishErrorKind::Server,
                )
            })?;
        }
        let tmp = dest_path.with_extension("tmp");
        fs::write(&tmp, &bytes).map_err(|e| {
            FishError::new(
                format!("写入试听缓存失败：{e}"),
                None,
                FishErrorKind::Server,
            )
        })?;
        if dest_path.exists() {
            let _ = fs::remove_file(dest_path);
        }
        fs::rename(&tmp, dest_path).map_err(|e| {
            FishError::new(
                format!("保存试听缓存失败：{e}"),
                None,
                FishErrorKind::Server,
            )
        })?;
        Ok(dest_path.to_path_buf())
    }

    pub async fn test_connection(&self) -> Result<(bool, String), FishError> {
        let _ = self.refresh_proxy_client();
        let t0 = Instant::now();
        let audio = self
            .synthesize(&SynthesizeRequest {
                text: "好".to_string(),
                step_label: "连通性测试".to_string(),
                attempt: 1,
                max_attempts: 1,
                ..Default::default()
            })
            .await?;
        let ms = t0.elapsed().as_millis();
        Ok((
            true,
            format!(
                "连接成功 · 模型 {} · 返回 {} 字节 · {ms} ms · {}",
                self.settings.model,
                audio.len(),
                self.resolved_proxy().short_label()
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use novelvoice_infra::PortablePaths;

    fn build_test_client() -> FishAudioClient {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let paths = PortablePaths::resolve(Some(&root), Some(&root.join("data")));
        let catalog = ResourceCatalog::load(paths).unwrap();
        FishAudioClient::new(
            "test-key".to_string(),
            FishSettings::default(),
            catalog,
            ProxySettings::default(),
            None,
            None,
        )
        .unwrap()
    }

    #[test]
    fn free_model_omits_prosody_while_paid_models_include_it() {
        let client = build_test_client();
        let req = SynthesizeRequest {
            text: "测试台词".to_string(),
            speed: 1.25,
            volume_db: 3.0,
            ..Default::default()
        };

        let free_payload = client.build_tts_payload("s3-pro-free", &req);
        assert!(
            free_payload.get("prosody").is_none(),
            "s3-pro-free 必须省略 prosody 字段以避免 HTTP 400"
        );

        let paid_payload = client.build_tts_payload("s3-pro", &req);
        assert_eq!(paid_payload["prosody"]["speed"], json!(1.25));
        assert_eq!(paid_payload["prosody"]["volume"], json!(3.0));

        let drama_payload = client.build_tts_payload("drama-3", &req);
        assert_eq!(drama_payload["prosody"]["speed"], json!(1.25));
        assert_eq!(drama_payload["prosody"]["volume"], json!(3.0));
    }

    #[tokio::test]
    async fn synthesize_uses_identity_encoding_retries_truncated_body_and_surfaces_source_chain() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let captured_headers = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
        let headers_srv = Arc::clone(&captured_headers);

        let srv = tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let req_head = String::from_utf8_lossy(&buf[..n]).to_string();
                headers_srv.lock().push(req_head);

                let idx = hits_srv.fetch_add(1, Ordering::SeqCst);
                match idx {
                    // 第 1 次：声明 Content-Length: 100 但只写 8 字节后立即断连 -> 触发真实 error decoding response body
                    0 => {
                        let _ = socket
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: 100\r\nConnection: close\r\n\r\nID3trunc",
                            )
                            .await;
                    }
                    // 第 2 次（自动重试）：返回完整音频
                    1 => {
                        let body = b"ID3valid-audio-payload";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                        let _ = socket.write_all(body).await;
                    }
                    // 第 3、4 次：持续截断，用于验证最终报错保留底层原因链与响应头摘要
                    _ => {
                        let _ = socket
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: 500\r\nConnection: close\r\n\r\npartial",
                            )
                            .await;
                    }
                }
                let _ = socket.shutdown().await;
            }
        });

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let paths = PortablePaths::resolve(Some(&root), Some(&root.join("data")));
        let catalog = ResourceCatalog::load(paths).unwrap();
        let settings = FishSettings {
            base_url: format!("http://{addr}"),
            ..Default::default()
        };
        let proxy = ProxySettings {
            mode: "direct".to_string(),
            ..Default::default()
        };
        let client =
            FishAudioClient::new("test-key".to_string(), settings, catalog, proxy, None, None)
                .unwrap();

        // 1) 单次请求遇 HTTP 200 响应体截断：应自动用 Connection: close 重试 1 次并成功
        let audio = client
            .synthesize(&SynthesizeRequest {
                text: "测试".to_string(),
                attempt: 1,
                max_attempts: 1,
                ..Default::default()
            })
            .await
            .expect("single-shot call should recover on 1st body truncation");
        assert_eq!(audio, b"ID3valid-audio-payload");
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // 2) 连续截断时报错必须包含底层 source 链与响应头摘要，且归类为 Server（不误暂停整队列）
        let err = client
            .synthesize(&SynthesizeRequest {
                text: "测试2".to_string(),
                attempt: 1,
                max_attempts: 1,
                ..Default::default()
            })
            .await
            .expect_err("persistent truncation must fail");
        assert_eq!(err.status_code, Some(200));
        assert_eq!(err.kind, FishErrorKind::Server);
        assert!(
            err.message.contains("读取音频响应失败：")
                && err.message.contains("->")
                && err.message.contains("ct=audio/mpeg")
                && err.message.contains("cl=500"),
            "unexpected error detail: {}",
            err.message
        );

        // 3) 校验请求头：必须为 HTTP/1.1 + accept-encoding: identity，且重试带 connection: close
        let reqs = captured_headers.lock();
        assert!(reqs[0].starts_with("POST /v1/tts HTTP/1.1"));
        assert!(reqs[0].to_ascii_lowercase().contains("accept-encoding: identity"));
        assert!(reqs[1].to_ascii_lowercase().contains("connection: close"));

        srv.abort();
    }

    #[tokio::test]
    async fn test_connection_uses_short_few_byte_text() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured_body = Arc::new(parking_lot::Mutex::new(String::new()));
        let captured_srv = Arc::clone(&captured_body);

        let srv = tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0u8; 8192];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let raw = String::from_utf8_lossy(&buf[..n]).to_string();
                if let Some((_, body)) = raw.split_once("\r\n\r\n") {
                    *captured_srv.lock() = body.to_string();
                }
                let body = b"ID3ok";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.write_all(body).await;
                let _ = socket.shutdown().await;
            }
        });

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let paths = PortablePaths::resolve(Some(&root), Some(&root.join("data")));
        let catalog = ResourceCatalog::load(paths).unwrap();
        let settings = FishSettings {
            base_url: format!("http://{addr}"),
            ..Default::default()
        };
        let proxy = ProxySettings {
            mode: "direct".to_string(),
            ..Default::default()
        };
        let client =
            FishAudioClient::new("test-key".to_string(), settings, catalog, proxy, None, None)
                .unwrap();

        let (ok, _msg) = client.test_connection().await.expect("test_connection should succeed");
        assert!(ok);
        let parsed: Value = serde_json::from_str(&captured_body.lock()).expect("valid JSON body");
        let text = parsed["text"].as_str().unwrap_or("");
        assert_eq!(text, "好");
        assert!(text.len() <= 6, "连通性测试文本应仅占几个字节，当前为 {} 字节", text.len());

        srv.abort();
    }

    #[tokio::test]
    async fn configurable_and_hot_updated_timeout_controls_fish_request_deadline() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        // 模拟 Fish 接口延迟 1300ms 后返回音频
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let _ = socket.read(&mut buf).await;
                    tokio::time::sleep(Duration::from_millis(1300)).await;
                    let body = b"ID3slow-ok";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.write_all(body).await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let paths = PortablePaths::resolve(Some(&root), Some(&root.join("data")));
        let catalog = ResourceCatalog::load(paths).unwrap();
        let shared_timeout = Arc::new(AtomicU64::new(1));
        let settings = FishSettings {
            base_url: format!("http://{addr}"),
            timeout_sec: 1,
            ..Default::default()
        };
        let proxy = ProxySettings {
            mode: "direct".to_string(),
            ..Default::default()
        };
        let client = FishAudioClient::new(
            "test-key".to_string(),
            settings,
            catalog,
            proxy,
            None,
            None,
        )
        .unwrap()
        .with_shared_timeout(Arc::clone(&shared_timeout));

        // 1) 超时设为 1s 时，1.3s 延迟的请求必须超时失败并提示当前超时秒数
        let err = client
            .synthesize(&SynthesizeRequest {
                text: "好".to_string(),
                attempt: 1,
                max_attempts: 1,
                ..Default::default()
            })
            .await
            .expect_err("1s timeout should fail on 1.3s slow server");
        assert_eq!(err.kind, FishErrorKind::Network);
        assert!(
            err.message.contains("当前超时 1 秒"),
            "timeout error should surface configured seconds, got: {}",
            err.message
        );

        // 2) 热调大共享超时至 5s 后，同一个 client 立即重建连接池并成功收到音频
        shared_timeout.store(5, Ordering::Relaxed);
        let audio = client
            .synthesize(&SynthesizeRequest {
                text: "好".to_string(),
                attempt: 1,
                max_attempts: 1,
                ..Default::default()
            })
            .await
            .expect("hot-updated 5s timeout should succeed on 1.3s slow server");
        assert_eq!(audio, b"ID3slow-ok");

        srv.abort();
    }
}
