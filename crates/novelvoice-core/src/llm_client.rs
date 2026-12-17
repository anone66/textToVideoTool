//! DeepSeek 优先 + OpenAI 兼容异步 LLM 客户端、JSON 容错修复与请求追踪事件。

use novelvoice_domain::{LlmProfile, ProxySettings};
use novelvoice_infra::{
    ProxyTarget, ResolvedProxy, ResourceCatalog, RouteStatusReport, resolve_proxy_for_target,
};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use thiserror::Error;
use uuid::Uuid;

fn think_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        RegexBuilder::new(r"<think>.*?</think>")
            .dot_matches_new_line(true)
            .build()
            .unwrap()
    })
}

fn code_fence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        RegexBuilder::new(r"```(?:json)?\s*(.*?)```")
            .dot_matches_new_line(true)
            .case_insensitive(true)
            .build()
            .unwrap()
    })
}

fn trailing_comma_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r",\s*$").unwrap())
}

#[derive(Debug, Error)]
#[error("{message}")]
pub struct LlmError {
    pub message: String,
    pub status_code: Option<u16>,
    pub retryable: bool,
}

impl LlmError {
    pub fn new(message: impl Into<String>, status_code: Option<u16>, retryable: bool) -> Self {
        Self {
            message: message.into(),
            status_code,
            retryable,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LlmResponse {
    pub content: String,
    pub model: String,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cached_tokens: i64,
    pub latency_ms: u64,
    pub uses_proxy: bool,
    pub proxy_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmRequestEvent {
    pub request_id: String,
    pub step_label: String,
    pub stage: String,
    pub status: String, // sending | retrying | done | failed
    pub model: String,
    pub url: String,
    pub attempt: u32,
    pub max_attempts: u32,
    pub proxy_mode: String,
    pub uses_proxy: bool,
    pub proxy_url: String,
    pub route_reason: String,
    pub latency_ms: u64,
    pub http_status: Option<u16>,
    pub prompt_tokens: i64,
    pub cached_tokens: i64,
    pub completion_tokens: i64,
    pub chapter_id: String,
    pub chunk_index: usize,
    pub chunk_total: usize,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct LlmCallMeta {
    pub step_label: String,
    pub stage: String,
    pub chapter_id: String,
    pub chunk_index: usize,
    pub chunk_total: usize,
}

/// 从 LLM 输出中提取并尽可能修复 JSON 对象（去除 <think>、Markdown 代码块与截断括号补全）。
pub fn extract_and_repair_json(raw_text: &str) -> Result<Value, String> {
    let mut cleaned = think_tag_re().replace_all(raw_text, "").trim().to_string();
    if let Some(cap) = code_fence_re().captures(&cleaned) {
        if let Some(m) = cap.get(1) {
            cleaned = m.as_str().trim().to_string();
        }
    }

    if let Ok(v) = serde_json::from_str::<Value>(&cleaned) {
        if v.is_object() {
            return Ok(v);
        }
    }

    if let (Some(first), Some(last)) = (cleaned.find('{'), cleaned.rfind('}')) {
        if last > first {
            let cand = &cleaned[first..=last];
            if let Ok(v) = serde_json::from_str::<Value>(cand) {
                if v.is_object() {
                    return Ok(v);
                }
            }
            cleaned = cand.to_string();
        }
    }

    if let Some(first) = cleaned.find('{') {
        let mut snippet = cleaned[first..].trim_end().to_string();
        snippet = trailing_comma_re().replace(&snippet, "").into_owned();
        let mut stack: Vec<char> = Vec::new();
        let mut in_str = false;
        let mut escaped = false;
        for ch in snippet.chars() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' && in_str {
                escaped = true;
                continue;
            }
            if ch == '"' {
                in_str = !in_str;
                continue;
            }
            if !in_str {
                match ch {
                    '{' => stack.push('}'),
                    '[' => stack.push(']'),
                    '}' | ']' => {
                        if stack.last() == Some(&ch) {
                            stack.pop();
                        }
                    }
                    _ => {}
                }
            }
        }
        if in_str {
            snippet.push('"');
        }
        snippet = trailing_comma_re().replace(&snippet, "").into_owned();
        for ch in stack.into_iter().rev() {
            snippet.push(ch);
        }
        if let Ok(v) = serde_json::from_str::<Value>(&snippet) {
            if v.is_object() {
                return Ok(v);
            }
        }
    }

    let preview: String = raw_text.chars().take(200).collect();
    Err(format!("无法将模型返回解析为合法 JSON（前 200 字）：{preview}"))
}

pub fn build_chat_url(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{base}/chat/completions")
    }
}

pub type RequestEventHook = Arc<dyn Fn(LlmRequestEvent) + Send + Sync>;
pub type RouteEventHook = Arc<dyn Fn(RouteStatusReport) + Send + Sync>;

pub struct LlmClient {
    pub profile: LlmProfile,
    api_key: String,
    catalog: ResourceCatalog,
    proxy_settings: ProxySettings,
    client: reqwest::Client,
    resolved_proxy: ResolvedProxy,
    on_request_event: Option<RequestEventHook>,
    on_route_event: Option<RouteEventHook>,
}

impl LlmClient {
    pub fn new(
        profile: LlmProfile,
        api_key: String,
        catalog: ResourceCatalog,
        proxy_settings: ProxySettings,
        on_request_event: Option<RequestEventHook>,
        on_route_event: Option<RouteEventHook>,
    ) -> Result<Self, LlmError> {
        let url = build_chat_url(&profile.base_url);
        let resolved_proxy = resolve_proxy_for_target(&proxy_settings, ProxyTarget::Llm, &url);
        if resolved_proxy.source == "invalid_custom" {
            return Err(LlmError::new(
                format!("LLM 自定义代理格式错误：{}", resolved_proxy.warning),
                None,
                false,
            ));
        }
        let is_thinking = profile
            .reasoning_effort
            .as_deref()
            .is_some_and(|e| !e.eq_ignore_ascii_case("none"))
            || catalog.is_reasoning_model(&profile.model);
        let timeout_sec = if is_thinking {
            profile.timeout_sec.max(180)
        } else {
            profile.timeout_sec.max(30)
        };

        let builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(timeout_sec));
        let builder = resolved_proxy
            .apply_to_reqwest(builder)
            .map_err(|e| LlmError::new(e, None, false))?;
        let client = builder
            .build()
            .map_err(|e| LlmError::new(format!("初始化 LLM 客户端失败：{e}"), None, false))?;

        Ok(Self {
            profile,
            api_key: api_key.trim().to_string(),
            catalog,
            proxy_settings,
            client,
            resolved_proxy,
            on_request_event,
            on_route_event,
        })
    }

    pub fn resolved_proxy(&self) -> &ResolvedProxy {
        &self.resolved_proxy
    }

    pub fn proxy_settings(&self) -> &ProxySettings {
        &self.proxy_settings
    }

    fn emit_req(&self, ev: LlmRequestEvent) {
        if let Some(hook) = &self.on_request_event {
            hook(ev);
        }
    }

    fn emit_route(&self, report: RouteStatusReport) {
        if let Some(hook) = &self.on_route_event {
            hook(report);
        }
    }

    pub async fn chat_json(
        &self,
        messages: &[ChatMessage],
        max_tokens: Option<u32>,
        meta: LlmCallMeta,
    ) -> Result<(Value, LlmResponse), LlmError> {
        let resp = self
            .chat(messages, self.profile.use_json_mode, max_tokens, meta)
            .await?;
        let parsed = extract_and_repair_json(&resp.content)
            .map_err(|e| LlmError::new(e, Some(200), true))?;
        Ok((parsed, resp))
    }

    pub async fn chat(
        &self,
        messages: &[ChatMessage],
        json_mode: bool,
        max_tokens: Option<u32>,
        meta: LlmCallMeta,
    ) -> Result<LlmResponse, LlmError> {
        if self.api_key.is_empty()
            && !self.profile.base_url.contains("127.0.0.1")
            && !self.profile.base_url.contains("localhost")
        {
            return Err(LlmError::new(
                "尚未配置 LLM API Key，请先在设置页填写。",
                Some(401),
                false,
            ));
        }

        let url = build_chat_url(&self.profile.base_url);
        let is_reasoning = self.catalog.is_reasoning_model(&self.profile.model);
        let mut payload = json!({
            "model": self.profile.model,
            "messages": messages,
            "max_tokens": max_tokens.unwrap_or(self.profile.max_tokens),
        });
        if !is_reasoning {
            payload["temperature"] = json!(self.profile.temperature);
            if json_mode {
                payload["response_format"] = json!({"type": "json_object"});
            }
        }
        if let Some(effort) = &self.profile.reasoning_effort {
            if !effort.trim().is_empty() {
                payload["reasoning_effort"] = json!(effort.trim());
            }
        }

        let max_attempts = self.profile.max_retries.max(1);
        let request_id = Uuid::new_v4().simple().to_string()[..12].to_string();
        let mut last_err: Option<LlmError> = None;

        for attempt in 1..=max_attempts {
            self.emit_req(LlmRequestEvent {
                request_id: request_id.clone(),
                step_label: meta.step_label.clone(),
                stage: meta.stage.clone(),
                status: if attempt == 1 {
                    "sending".to_string()
                } else {
                    "retrying".to_string()
                },
                model: self.profile.model.clone(),
                url: url.clone(),
                attempt,
                max_attempts,
                proxy_mode: self.resolved_proxy.mode.clone(),
                uses_proxy: self.resolved_proxy.uses_proxy,
                proxy_url: self.resolved_proxy.display_proxy(),
                route_reason: self.resolved_proxy.reason.clone(),
                latency_ms: 0,
                http_status: None,
                prompt_tokens: 0,
                cached_tokens: 0,
                completion_tokens: 0,
                chapter_id: meta.chapter_id.clone(),
                chunk_index: meta.chunk_index,
                chunk_total: meta.chunk_total,
                message: String::new(),
            });

            let mut req = self.client.post(&url).json(&payload);
            if !self.api_key.is_empty() {
                req = req.bearer_auth(&self.api_key);
            }
            for (k, v) in &self.profile.extra_headers {
                req = req.header(k, v);
            }

            let t0 = Instant::now();
            match req.send().await {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let body_text = resp.text().await.unwrap_or_default();
                    let ms = t0.elapsed().as_millis() as u64;

                    self.emit_route(RouteStatusReport {
                        target: ProxyTarget::Llm,
                        mode: self.resolved_proxy.mode.clone(),
                        uses_proxy: self.resolved_proxy.uses_proxy,
                        proxy_url: self.resolved_proxy.display_proxy(),
                        verified_via_proxy: Some(self.resolved_proxy.uses_proxy),
                        peer_addr: String::new(),
                        latency_ms: ms,
                        ok: status == 200,
                        reason: self.resolved_proxy.reason.clone(),
                        detail: format!("POST /chat/completions HTTP {status} · {ms} ms"),
                    });

                    if status == 200 {
                        let parsed: Value = serde_json::from_str(&body_text).map_err(|e| {
                            LlmError::new(format!("LLM 响应非合法 JSON：{e}"), Some(200), true)
                        })?;
                        let content = parsed
                            .pointer("/choices/0/message/content")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let model = parsed
                            .get("model")
                            .and_then(Value::as_str)
                            .unwrap_or(&self.profile.model)
                            .to_string();
                        let usage = parsed.get("usage");
                        let prompt_tokens = usage
                            .and_then(|u| u.get("prompt_tokens"))
                            .and_then(Value::as_i64)
                            .unwrap_or(0);
                        let completion_tokens = usage
                            .and_then(|u| u.get("completion_tokens"))
                            .and_then(Value::as_i64)
                            .unwrap_or(0);
                        let cached_tokens = usage
                            .and_then(|u| {
                                u.get("prompt_cache_hit_tokens")
                                    .or_else(|| u.pointer("/prompt_tokens_details/cached_tokens"))
                            })
                            .and_then(Value::as_i64)
                            .unwrap_or(0);

                        self.emit_req(LlmRequestEvent {
                            request_id,
                            step_label: meta.step_label,
                            stage: meta.stage,
                            status: "done".to_string(),
                            model: model.clone(),
                            url,
                            attempt,
                            max_attempts,
                            proxy_mode: self.resolved_proxy.mode.clone(),
                            uses_proxy: self.resolved_proxy.uses_proxy,
                            proxy_url: self.resolved_proxy.display_proxy(),
                            route_reason: self.resolved_proxy.reason.clone(),
                            latency_ms: ms,
                            http_status: Some(200),
                            prompt_tokens,
                            cached_tokens,
                            completion_tokens,
                            chapter_id: meta.chapter_id,
                            chunk_index: meta.chunk_index,
                            chunk_total: meta.chunk_total,
                            message: format!("{ms} ms"),
                        });

                        return Ok(LlmResponse {
                            content,
                            model,
                            prompt_tokens,
                            completion_tokens,
                            cached_tokens,
                            latency_ms: ms,
                            uses_proxy: self.resolved_proxy.uses_proxy,
                            proxy_url: self.resolved_proxy.display_proxy(),
                        });
                    }

                    // 某些模型不支持 response_format / reasoning_effort 时自动回退
                    if status == 400
                        && (payload.get("response_format").is_some()
                            || payload.get("reasoning_effort").is_some())
                    {
                        if let Some(obj) = payload.as_object_mut() {
                            obj.remove("response_format");
                            obj.remove("reasoning_effort");
                        }
                        continue;
                    }

                    let preview: String = body_text.chars().take(240).collect();
                    let err = match status {
                        401 => LlmError::new("LLM API Key 无效或未授权（401）。", Some(401), false),
                        402 => LlmError::new("LLM 账户余额不足（402）。", Some(402), false),
                        429 => LlmError::new(format!("LLM 触发限流（429）：{preview}"), Some(429), true),
                        500..=599 => LlmError::new(
                            format!("LLM 服务端异常（HTTP {status}）：{preview}"),
                            Some(status),
                            true,
                        ),
                        _ => LlmError::new(
                            format!("LLM 请求失败（HTTP {status}）：{preview}"),
                            Some(status),
                            false,
                        ),
                    };

                    let retryable = err.retryable;
                    last_err = Some(err);
                    if !retryable || attempt == max_attempts {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(800 * u64::from(attempt))).await;
                }
                Err(e) => {
                    let ms = t0.elapsed().as_millis() as u64;
                    let msg = format!("LLM 网络/超时异常：{e}");
                    self.emit_route(RouteStatusReport {
                        target: ProxyTarget::Llm,
                        mode: self.resolved_proxy.mode.clone(),
                        uses_proxy: self.resolved_proxy.uses_proxy,
                        proxy_url: self.resolved_proxy.display_proxy(),
                        verified_via_proxy: Some(self.resolved_proxy.uses_proxy),
                        peer_addr: String::new(),
                        latency_ms: ms,
                        ok: false,
                        reason: self.resolved_proxy.reason.clone(),
                        detail: msg.clone(),
                    });
                    last_err = Some(LlmError::new(msg, None, true));
                    if attempt < max_attempts {
                        tokio::time::sleep(Duration::from_millis(800 * u64::from(attempt))).await;
                    }
                }
            }
        }

        let final_err = last_err.unwrap_or_else(|| LlmError::new("LLM 调用失败", None, false));
        self.emit_req(LlmRequestEvent {
            request_id,
            step_label: meta.step_label,
            stage: meta.stage,
            status: "failed".to_string(),
            model: self.profile.model.clone(),
            url,
            attempt: max_attempts,
            max_attempts,
            proxy_mode: self.resolved_proxy.mode.clone(),
            uses_proxy: self.resolved_proxy.uses_proxy,
            proxy_url: self.resolved_proxy.display_proxy(),
            route_reason: self.resolved_proxy.reason.clone(),
            latency_ms: 0,
            http_status: final_err.status_code,
            prompt_tokens: 0,
            cached_tokens: 0,
            completion_tokens: 0,
            chapter_id: meta.chapter_id,
            chunk_index: meta.chunk_index,
            chunk_total: meta.chunk_total,
            message: final_err.message.clone(),
        });
        Err(final_err)
    }

    pub async fn test_connection(&self) -> Result<(bool, String), LlmError> {
        let msgs = vec![ChatMessage {
            role: "user".to_string(),
            content: "请只回复 ok".to_string(),
        }];
        let resp = self
            .chat(
                &msgs,
                false,
                Some(32),
                LlmCallMeta {
                    step_label: "连通性测试".to_string(),
                    stage: "test".to_string(),
                    ..Default::default()
                },
            )
            .await?;
        let route = if resp.uses_proxy {
            format!("经由代理 {}", resp.proxy_url)
        } else {
            format!("直连（{}）", self.resolved_proxy.reason)
        };
        Ok((
            true,
            format!("连接成功 · 模型 {} · {} ms · {route}", resp.model, resp.latency_ms),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repairs_fenced_and_truncated_llm_json() {
        let raw = "<think>reasoning</think>\n```json\n{\"summary\":\"测试\",\"segments\":[{\"id\":\"c1\",\"speaker\":\"narrator\"}]";
        let v = extract_and_repair_json(raw).expect("should repair truncated json");
        assert_eq!(v["summary"], "测试");
        assert_eq!(v["segments"][0]["id"], "c1");
    }
}
