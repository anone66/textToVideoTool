//! Fish Audio REST API 异步客户端（严格模型枚举校验、s3-pro-free 护栏、音色市场检索与代理上报）。

use novelvoice_domain::{FishSettings, ProxySettings};
use novelvoice_infra::{
    ProxyTarget, ResolvedProxy, ResourceCatalog, RouteStatusReport, resolve_proxy_for_target,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;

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
        }
    }
}

pub type FishRouteHook = Arc<dyn Fn(RouteStatusReport) + Send + Sync>;

pub struct FishAudioClient {
    api_key: String,
    pub settings: FishSettings,
    catalog: ResourceCatalog,
    resolved_proxy: ResolvedProxy,
    client: reqwest::Client,
    on_route_event: Option<FishRouteHook>,
}

impl FishAudioClient {
    pub fn new(
        api_key: String,
        settings: FishSettings,
        catalog: ResourceCatalog,
        proxy_settings: ProxySettings,
        on_route_event: Option<FishRouteHook>,
    ) -> Result<Self, FishError> {
        let tts_url = format!("{}/v1/tts", settings.base_url.trim_end_matches('/'));
        let resolved_proxy = resolve_proxy_for_target(&proxy_settings, ProxyTarget::Fish, &tts_url);
        if resolved_proxy.source == "invalid_custom" {
            return Err(FishError::new(
                format!("Fish 自定义代理格式错误：{}", resolved_proxy.warning),
                None,
                FishErrorKind::Network,
            ));
        }

        let builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(120));
        let builder = resolved_proxy
            .apply_to_reqwest(builder)
            .map_err(|e| FishError::new(e, None, FishErrorKind::Network))?;
        let client = builder
            .build()
            .map_err(|e| FishError::new(format!("初始化 Fish 客户端失败：{e}"), None, FishErrorKind::Network))?;

        Ok(Self {
            api_key: api_key.trim().to_string(),
            settings,
            catalog,
            resolved_proxy,
            client,
            on_route_event,
        })
    }

    pub fn resolved_proxy(&self) -> &ResolvedProxy {
        &self.resolved_proxy
    }

    fn emit_route(&self, report: RouteStatusReport) {
        if let Some(hook) = &self.on_route_event {
            hook(report);
        }
    }

    pub fn resolve_safe_latency(&self, model_id: &str, requested: &str) -> String {
        if let Some(info) = self.catalog.get_fish_model_info(model_id) {
            if let Some(arr) = info.get("allowed_latencies").and_then(Value::as_array) {
                if arr.iter().any(|v| v.as_str() == Some(requested)) {
                    return requested.to_string();
                }
            }
        }
        "normal".to_string()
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
        // 严格枚举校验，绝不允许拼写错误导致静默回退到付费模型
        if !self.catalog.valid_fish_model_ids().contains(chosen_model) {
            return Err(FishError::new(
                format!("非法的 Fish 模型名：{chosen_model}"),
                Some(400),
                FishErrorKind::BadRequest,
            ));
        }

        let safe_latency = self.resolve_safe_latency(
            chosen_model,
            req.latency.as_deref().unwrap_or(&self.settings.latency),
        );
        let fmt = req.audio_format.as_deref().unwrap_or(&self.settings.format);
        let eff_temp = req.temperature.unwrap_or(self.settings.temperature).clamp(0.1, 1.0);
        let eff_top_p = req.top_p.unwrap_or(self.settings.top_p).clamp(0.1, 1.0);

        let mut payload = json!({
            "text": req.text,
            "format": fmt,
            "latency": safe_latency,
            "normalize": req.normalize.unwrap_or(self.settings.normalize),
            "language": req.language.as_deref().unwrap_or(if self.settings.language.is_empty() { "zh" } else { &self.settings.language }),
            "temperature": (eff_temp * 100.0).round() / 100.0,
            "top_p": (eff_top_p * 100.0).round() / 100.0,
            "prosody": {
                "speed": req.speed.clamp(0.5, 2.0),
                "volume": req.volume_db,
            }
        });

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

        let url = format!("{}/v1/tts", self.settings.base_url.trim_end_matches('/'));
        let t0 = Instant::now();
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.api_key)
            .header("model", chosen_model)
            .json(&payload)
            .send()
            .await
            .map_err(|e| {
                let ms = t0.elapsed().as_millis() as u64;
                self.emit_route(RouteStatusReport {
                    target: ProxyTarget::Fish,
                    mode: self.resolved_proxy.mode.clone(),
                    uses_proxy: self.resolved_proxy.uses_proxy,
                    proxy_url: self.resolved_proxy.display_proxy(),
                    verified_via_proxy: Some(self.resolved_proxy.uses_proxy),
                    peer_addr: String::new(),
                    latency_ms: ms,
                    ok: false,
                    reason: self.resolved_proxy.reason.clone(),
                    detail: format!("TTS 网络异常：{e}"),
                });
                FishError::new(format!("Fish Audio 网络异常：{e}"), None, FishErrorKind::Network)
            })?;

        let status = resp.status().as_u16();
        let ms = t0.elapsed().as_millis() as u64;
        self.emit_route(RouteStatusReport {
            target: ProxyTarget::Fish,
            mode: self.resolved_proxy.mode.clone(),
            uses_proxy: self.resolved_proxy.uses_proxy,
            proxy_url: self.resolved_proxy.display_proxy(),
            verified_via_proxy: Some(self.resolved_proxy.uses_proxy),
            peer_addr: String::new(),
            latency_ms: ms,
            ok: status == 200,
            reason: self.resolved_proxy.reason.clone(),
            detail: format!("POST /v1/tts HTTP {status} · {ms} ms"),
        });

        if status == 200 {
            let bytes = resp.bytes().await.map_err(|e| {
                FishError::new(format!("读取音频响应失败：{e}"), Some(200), FishErrorKind::Network)
            })?;
            if bytes.is_empty() {
                return Err(FishError::new(
                    "Fish Audio 返回了空音频内容",
                    Some(200),
                    FishErrorKind::Server,
                ));
            }
            return Ok(bytes.to_vec());
        }

        let err_text: String = resp.text().await.unwrap_or_default().chars().take(300).collect();
        match status {
            401 => Err(FishError::new(
                "Fish Audio API Key 无效或已过期（401），请检查设置。",
                Some(401),
                FishErrorKind::Auth,
            )),
            402 => Err(FishError::new(
                "Fish Audio 账户余额不足（402）。请充值，或在设置中切换为免费模型 s3-pro-free。",
                Some(402),
                FishErrorKind::InsufficientBalance,
            )),
            429 => Err(FishError::new(
                format!("Fish Audio 触发并发或免费层限流（429）：{err_text}"),
                Some(429),
                FishErrorKind::RateLimit,
            )),
            400 => Err(FishError::new(
                format!("Fish Audio 请求参数错误（400）：{err_text}"),
                Some(400),
                FishErrorKind::BadRequest,
            )),
            _ => Err(FishError::new(
                format!("Fish Audio 服务异常（HTTP {status}）：{err_text}"),
                Some(status),
                FishErrorKind::Server,
            )),
        }
    }

    pub async fn list_models(
        &self,
        title: &str,
        tag: &str,
        language: &str,
        page_size: usize,
        page_number: usize,
    ) -> Result<Vec<FishVoiceModel>, FishError> {
        let url = format!("{}/model", self.settings.base_url.trim_end_matches('/'));
        let mut req = self.client.get(&url).query(&[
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
            FishError::new(format!("拉取 Fish 音色库失败：{e}"), None, FishErrorKind::Network)
        })?;
        let status = resp.status().as_u16();
        if status != 200 {
            let txt = resp.text().await.unwrap_or_default();
            return Err(FishError::new(
                format!("音色库返回 HTTP {status}: {}", &txt[..txt.len().min(200)]),
                Some(status),
                if status == 401 {
                    FishErrorKind::Auth
                } else {
                    FishErrorKind::Server
                },
            ));
        }

        let data: Value = resp
            .json()
            .await
            .map_err(|e| FishError::new(format!("音色库 JSON 解析失败：{e}"), Some(200), FishErrorKind::Server))?;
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
                    .and_then(|s| s.first())
                    .and_then(|s| s.get("audio"))
                    .and_then(Value::as_str)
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

    pub async fn test_connection(&self) -> Result<(bool, String), FishError> {
        let t0 = Instant::now();
        let audio = self
            .synthesize(&SynthesizeRequest {
                text: "测试".to_string(),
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
                self.resolved_proxy.short_label()
            ),
        ))
    }
}
