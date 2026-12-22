//! 多协议异步 LLM 客户端（OpenAI Chat / OpenAI Responses / Anthropic Messages / Google Gemini）、JSON 容错修复与请求追踪事件。

use novelvoice_domain::{LlmApiFormat, LlmProfile, ProxySettings};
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
    #[serde(default)]
    pub queue_id: String,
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
    if let Some(cap) = code_fence_re().captures(&cleaned)
        && let Some(m) = cap.get(1) {
            cleaned = m.as_str().trim().to_string();
        }

    if let Ok(v) = serde_json::from_str::<Value>(&cleaned)
        && v.is_object() {
            return Ok(v);
        }

    if let (Some(first), Some(last)) = (cleaned.find('{'), cleaned.rfind('}'))
        && last > first {
            let cand = &cleaned[first..=last];
            if let Ok(v) = serde_json::from_str::<Value>(cand)
                && v.is_object() {
                    return Ok(v);
                }
            cleaned = cand.to_string();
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
                    '}' | ']'
                        if stack.last() == Some(&ch) => {
                            stack.pop();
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
        if let Ok(v) = serde_json::from_str::<Value>(&snippet)
            && v.is_object() {
                return Ok(v);
            }
    }

    let preview: String = raw_text.chars().take(200).collect();
    Err(format!("无法将模型返回解析为合法 JSON（前 200 字）：{preview}"))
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

pub fn build_chat_url(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{base}/chat/completions")
    }
}

pub fn build_endpoint_url(base_url: &str, api_format: LlmApiFormat, model: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    match api_format {
        LlmApiFormat::OpenaiChat => build_chat_url(base),
        LlmApiFormat::OpenaiResponses => {
            if base.ends_with("/responses") {
                base.to_string()
            } else if let Some(prefix) = base.strip_suffix("/chat/completions") {
                format!("{prefix}/responses")
            } else if !has_url_path(base) {
                format!("{base}/v1/responses")
            } else {
                format!("{base}/responses")
            }
        }
        LlmApiFormat::Anthropic => {
            if base.ends_with("/messages") {
                base.to_string()
            } else if !has_url_path(base) {
                format!("{base}/v1/messages")
            } else {
                format!("{base}/messages")
            }
        }
        LlmApiFormat::Gemini => {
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
    }
}

fn split_system_and_conversation(messages: &[ChatMessage]) -> (String, Vec<ChatMessage>) {
    let mut sys_parts = Vec::new();
    let mut conv = Vec::new();
    for m in messages {
        if m.role.eq_ignore_ascii_case("system") || m.role.eq_ignore_ascii_case("developer") {
            let t = m.content.trim();
            if !t.is_empty() {
                sys_parts.push(t.to_string());
            }
        } else {
            conv.push(m.clone());
        }
    }
    if conv.is_empty() {
        conv.push(ChatMessage {
            role: "user".to_string(),
            content: "请按要求输出。".to_string(),
        });
    }
    (sys_parts.join("\n\n"), conv)
}

fn build_request_payload(
    api_format: LlmApiFormat,
    profile: &LlmProfile,
    messages: &[ChatMessage],
    json_mode: bool,
    max_tokens: Option<u32>,
    is_reasoning: bool,
) -> Value {
    let eff_max = max_tokens.unwrap_or(profile.max_tokens);
    match api_format {
        LlmApiFormat::OpenaiChat => {
            let mut payload = json!({
                "model": profile.model,
                "messages": messages,
                "max_tokens": eff_max,
            });
            if !is_reasoning {
                payload["temperature"] = json!(profile.temperature);
                if json_mode {
                    payload["response_format"] = json!({"type": "json_object"});
                }
            }
            if let Some(effort) = &profile.reasoning_effort
                && !effort.trim().is_empty() {
                    payload["reasoning_effort"] = json!(effort.trim());
                }
            payload
        }
        LlmApiFormat::OpenaiResponses => {
            let (instructions, conv) = split_system_and_conversation(messages);
            let input_items: Vec<Value> = conv
                .into_iter()
                .map(|m| {
                    let role = if m.role.eq_ignore_ascii_case("assistant") {
                        "assistant"
                    } else {
                        "user"
                    };
                    json!({
                        "role": role,
                        "content": m.content,
                    })
                })
                .collect();
            let mut payload = json!({
                "model": profile.model,
                "input": input_items,
                "max_output_tokens": eff_max.max(16),
            });
            if !instructions.is_empty() {
                payload["instructions"] = json!(instructions);
            }
            if !is_reasoning {
                payload["temperature"] = json!(profile.temperature);
                if json_mode {
                    payload["text"] = json!({ "format": { "type": "json_object" } });
                }
            }
            if let Some(effort) = &profile.reasoning_effort
                && !effort.trim().is_empty() {
                    payload["reasoning"] = json!({ "effort": effort.trim() });
                }
            payload
        }
        LlmApiFormat::Anthropic => {
            let (system, conv) = split_system_and_conversation(messages);
            // Anthropic 要求连续相同角色合并，且首条必须为 user
            let mut merged: Vec<Value> = Vec::new();
            for m in conv {
                let role = if m.role.eq_ignore_ascii_case("assistant") {
                    "assistant"
                } else {
                    "user"
                };
                if let Some(last) = merged.last_mut()
                    && last.get("role").and_then(Value::as_str) == Some(role) {
                        let prev = last
                            .get("content")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        last["content"] = json!(format!("{prev}\n\n{}", m.content));
                        continue;
                    }
                merged.push(json!({ "role": role, "content": m.content }));
            }
            if merged
                .first()
                .and_then(|v| v.get("role"))
                .and_then(Value::as_str)
                != Some("user")
            {
                merged.insert(0, json!({ "role": "user", "content": "请按要求处理以下内容。" }));
            }
            let mut payload = json!({
                "model": profile.model,
                "max_tokens": eff_max.max(64),
                "messages": merged,
            });
            if !system.is_empty() {
                // 启用 Anthropic Prompt Caching（ephemeral），跨批/跨章显著节省输入 Token 费用与首字延迟
                payload["system"] = json!([
                    {
                        "type": "text",
                        "text": system,
                        "cache_control": { "type": "ephemeral" }
                    }
                ]);
            }
            if !is_reasoning {
                payload["temperature"] = json!(profile.temperature);
            }
            payload
        }
        LlmApiFormat::Gemini => {
            let (system, conv) = split_system_and_conversation(messages);
            let contents: Vec<Value> = conv
                .into_iter()
                .map(|m| {
                    let role = if m.role.eq_ignore_ascii_case("assistant")
                        || m.role.eq_ignore_ascii_case("model")
                    {
                        "model"
                    } else {
                        "user"
                    };
                    json!({
                        "role": role,
                        "parts": [{ "text": m.content }]
                    })
                })
                .collect();
            let mut gen_cfg = json!({
                "temperature": profile.temperature,
                "maxOutputTokens": eff_max,
            });
            if json_mode {
                gen_cfg["responseMimeType"] = json!("application/json");
            }
            let mut payload = json!({
                "contents": contents,
                "generationConfig": gen_cfg,
            });
            if !system.is_empty() {
                payload["systemInstruction"] = json!({
                    "parts": [{ "text": system }]
                });
            }
            payload
        }
    }
}

struct ParsedProviderOutput {
    content: String,
    model: String,
    prompt_tokens: i64,
    completion_tokens: i64,
    cached_tokens: i64,
}

fn extract_responses_text(parsed: &Value) -> String {
    if let Some(s) = parsed.get("output_text").and_then(Value::as_str)
        && !s.is_empty() {
            return s.to_string();
        }
    let mut parts = Vec::new();
    if let Some(outputs) = parsed.get("output").and_then(Value::as_array) {
        for item in outputs {
            if let Some(content_arr) = item.get("content").and_then(Value::as_array) {
                for block in content_arr {
                    let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                    if matches!(btype, "output_text" | "text" | "")
                        && let Some(t) = block.get("text").and_then(Value::as_str) {
                            parts.push(t.to_string());
                        }
                }
            } else if let Some(t) = item.get("text").and_then(Value::as_str) {
                parts.push(t.to_string());
            }
        }
    }
    if !parts.is_empty() {
        return parts.concat();
    }
    // 兼容部分中转站返回 Chat Completions 结构
    parsed
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn parse_responses_sse_if_applicable(
    body_text: &str,
    fallback_model: &str,
) -> Option<ParsedProviderOutput> {
    let trimmed = body_text.trim_start();
    if !trimmed.starts_with("data:") && !trimmed.starts_with("event:") {
        return None;
    }
    let mut delta_buf = String::new();
    let mut completed_resp: Option<Value> = None;

    for line in body_text.lines() {
        let Some(raw) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let data = raw.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        let ev_type = v.get("type").and_then(Value::as_str).unwrap_or("");
        if ev_type == "response.output_text.delta" {
            if let Some(d) = v.get("delta").and_then(Value::as_str) {
                delta_buf.push_str(d);
            }
        } else if ev_type == "response.completed" {
            if let Some(resp_obj) = v.get("response") {
                completed_resp = Some(resp_obj.clone());
            }
        } else if let Some(d) = v.pointer("/choices/0/delta/content").and_then(Value::as_str) {
            delta_buf.push_str(d);
        }
    }

    if let Some(resp_obj) = completed_resp {
        let text = extract_responses_text(&resp_obj);
        let content = if text.is_empty() { delta_buf } else { text };
        let usage = resp_obj.get("usage");
        return Some(ParsedProviderOutput {
            content,
            model: resp_obj
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or(fallback_model)
                .to_string(),
            prompt_tokens: usage
                .and_then(|u| u.get("input_tokens").or_else(|| u.get("prompt_tokens")))
                .and_then(Value::as_i64)
                .unwrap_or(0),
            completion_tokens: usage
                .and_then(|u| u.get("output_tokens").or_else(|| u.get("completion_tokens")))
                .and_then(Value::as_i64)
                .unwrap_or(0),
            cached_tokens: usage
                .and_then(|u| {
                    u.pointer("/input_tokens_details/cached_tokens")
                        .or_else(|| u.pointer("/prompt_tokens_details/cached_tokens"))
                })
                .and_then(Value::as_i64)
                .unwrap_or(0),
        });
    }

    if !delta_buf.is_empty() {
        return Some(ParsedProviderOutput {
            content: delta_buf,
            model: fallback_model.to_string(),
            prompt_tokens: 0,
            completion_tokens: 0,
            cached_tokens: 0,
        });
    }

    None
}

fn parse_provider_response(
    api_format: LlmApiFormat,
    body_text: &str,
    fallback_model: &str,
) -> Result<ParsedProviderOutput, LlmError> {
    if api_format == LlmApiFormat::OpenaiResponses
        && let Some(sse) = parse_responses_sse_if_applicable(body_text, fallback_model) {
            return Ok(sse);
        }

    let parsed: Value = serde_json::from_str(body_text)
        .map_err(|e| LlmError::new(format!("LLM 响应非合法 JSON：{e}"), Some(200), true))?;

    match api_format {
        LlmApiFormat::OpenaiChat => {
            let content = parsed
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let model = parsed
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or(fallback_model)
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
            Ok(ParsedProviderOutput {
                content,
                model,
                prompt_tokens,
                completion_tokens,
                cached_tokens,
            })
        }
        LlmApiFormat::OpenaiResponses => {
            let content = extract_responses_text(&parsed);
            let model = parsed
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or(fallback_model)
                .to_string();
            let usage = parsed.get("usage");
            let prompt_tokens = usage
                .and_then(|u| u.get("input_tokens").or_else(|| u.get("prompt_tokens")))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let completion_tokens = usage
                .and_then(|u| u.get("output_tokens").or_else(|| u.get("completion_tokens")))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let cached_tokens = usage
                .and_then(|u| {
                    u.pointer("/input_tokens_details/cached_tokens")
                        .or_else(|| u.pointer("/prompt_tokens_details/cached_tokens"))
                })
                .and_then(Value::as_i64)
                .unwrap_or(0);
            Ok(ParsedProviderOutput {
                content,
                model,
                prompt_tokens,
                completion_tokens,
                cached_tokens,
            })
        }
        LlmApiFormat::Anthropic => {
            let mut parts = Vec::new();
            if let Some(arr) = parsed.get("content").and_then(Value::as_array) {
                for block in arr {
                    if block.get("type").and_then(Value::as_str) == Some("text")
                        && let Some(t) = block.get("text").and_then(Value::as_str) {
                            parts.push(t.to_string());
                        }
                }
            }
            let model = parsed
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or(fallback_model)
                .to_string();
            let usage = parsed.get("usage");
            let prompt_tokens = usage
                .and_then(|u| u.get("input_tokens"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let completion_tokens = usage
                .and_then(|u| u.get("output_tokens"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let cached_tokens = usage
                .and_then(|u| u.get("cache_read_input_tokens"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            Ok(ParsedProviderOutput {
                content: parts.concat(),
                model,
                prompt_tokens,
                completion_tokens,
                cached_tokens,
            })
        }
        LlmApiFormat::Gemini => {
            let mut parts = Vec::new();
            if let Some(arr) = parsed
                .pointer("/candidates/0/content/parts")
                .and_then(Value::as_array)
            {
                for part in arr {
                    if part.get("thought").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    if let Some(t) = part.get("text").and_then(Value::as_str) {
                        parts.push(t.to_string());
                    }
                }
            }
            let model = parsed
                .get("modelVersion")
                .and_then(Value::as_str)
                .unwrap_or(fallback_model)
                .to_string();
            let usage = parsed.get("usageMetadata");
            let prompt_tokens = usage
                .and_then(|u| u.get("promptTokenCount"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let completion_tokens = usage
                .and_then(|u| u.get("candidatesTokenCount"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let cached_tokens = usage
                .and_then(|u| u.get("cachedContentTokenCount"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            Ok(ParsedProviderOutput {
                content: parts.concat(),
                model,
                prompt_tokens,
                completion_tokens,
                cached_tokens,
            })
        }
    }
}

fn should_auto_switch_to_responses(status: u16, body_text: &str) -> bool {
    if !matches!(status, 400 | 404 | 405) {
        return false;
    }
    let lower = body_text.to_ascii_lowercase();
    lower.contains("chat_completions_disabled")
        || (lower.contains("/responses") && lower.contains("chat/completions"))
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
        let url = build_endpoint_url(&profile.base_url, profile.api_format, &profile.model);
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

        let is_reasoning = self.catalog.is_reasoning_model(&self.profile.model);
        let mut active_format = self.profile.api_format;
        let mut url = build_endpoint_url(&self.profile.base_url, active_format, &self.profile.model);
        let mut payload = build_request_payload(
            active_format,
            &self.profile,
            messages,
            json_mode,
            max_tokens,
            is_reasoning,
        );

        let max_attempts = self.profile.max_retries.max(1);
        let request_id = Uuid::new_v4().simple().to_string()[..12].to_string();
        let mut last_err: Option<LlmError> = None;
        let mut switched_to_responses = false;
        let mut stripped_optional_params = false;

        let mut attempt = 0u32;
        while attempt < max_attempts {
            attempt += 1;
            self.emit_req(LlmRequestEvent {
                queue_id: String::new(),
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
                match active_format {
                    LlmApiFormat::OpenaiChat | LlmApiFormat::OpenaiResponses => {
                        req = req.bearer_auth(&self.api_key);
                    }
                    LlmApiFormat::Anthropic => {
                        req = req
                            .header("x-api-key", &self.api_key)
                            .header("anthropic-version", "2023-06-01");
                    }
                    LlmApiFormat::Gemini => {
                        req = req.header("x-goog-api-key", &self.api_key);
                    }
                }
            } else if active_format == LlmApiFormat::Anthropic {
                req = req.header("anthropic-version", "2023-06-01");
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

                    let endpoint_tag = match active_format {
                        LlmApiFormat::OpenaiChat => "POST /chat/completions",
                        LlmApiFormat::OpenaiResponses => "POST /responses",
                        LlmApiFormat::Anthropic => "POST /messages",
                        LlmApiFormat::Gemini => "POST :generateContent",
                    };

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
                        detail: format!("{endpoint_tag} HTTP {status} · {ms} ms"),
                    });

                    if status == 200 {
                        match parse_provider_response(
                            active_format,
                            &body_text,
                            &self.profile.model,
                        ) {
                            Ok(out) => {
                                self.emit_req(LlmRequestEvent {
                                    queue_id: String::new(),
                                    request_id,
                                    step_label: meta.step_label,
                                    stage: meta.stage,
                                    status: "done".to_string(),
                                    model: out.model.clone(),
                                    url,
                                    attempt,
                                    max_attempts,
                                    proxy_mode: self.resolved_proxy.mode.clone(),
                                    uses_proxy: self.resolved_proxy.uses_proxy,
                                    proxy_url: self.resolved_proxy.display_proxy(),
                                    route_reason: self.resolved_proxy.reason.clone(),
                                    latency_ms: ms,
                                    http_status: Some(200),
                                    prompt_tokens: out.prompt_tokens,
                                    cached_tokens: out.cached_tokens,
                                    completion_tokens: out.completion_tokens,
                                    chapter_id: meta.chapter_id,
                                    chunk_index: meta.chunk_index,
                                    chunk_total: meta.chunk_total,
                                    message: format!("{ms} ms"),
                                });

                                return Ok(LlmResponse {
                                    content: out.content,
                                    model: out.model,
                                    prompt_tokens: out.prompt_tokens,
                                    completion_tokens: out.completion_tokens,
                                    cached_tokens: out.cached_tokens,
                                    latency_ms: ms,
                                    uses_proxy: self.resolved_proxy.uses_proxy,
                                    proxy_url: self.resolved_proxy.display_proxy(),
                                });
                            }
                            Err(parse_err) => {
                                let retryable = parse_err.retryable;
                                last_err = Some(parse_err);
                                if !retryable || attempt >= max_attempts {
                                    break;
                                }
                                tokio::time::sleep(Duration::from_millis(800 * u64::from(attempt)))
                                    .await;
                                continue;
                            }
                        }
                    }

                    // 若站点停用 /chat/completions 并要求改用 /responses，自动切换为 Responses API 重试
                    if active_format == LlmApiFormat::OpenaiChat
                        && !switched_to_responses
                        && should_auto_switch_to_responses(status, &body_text)
                    {
                        switched_to_responses = true;
                        active_format = LlmApiFormat::OpenaiResponses;
                        url = build_endpoint_url(
                            &self.profile.base_url,
                            active_format,
                            &self.profile.model,
                        );
                        payload = build_request_payload(
                            active_format,
                            &self.profile,
                            messages,
                            json_mode,
                            max_tokens,
                            is_reasoning,
                        );
                        attempt = attempt.saturating_sub(1);
                        continue;
                    }

                    // 某些模型不支持可选参数（如 response_format / reasoning_effort / temperature）时自动剥离并重试一次
                    if status == 400 && !stripped_optional_params {
                        let mut changed = false;
                        match active_format {
                            LlmApiFormat::OpenaiChat => {
                                if let Some(obj) = payload.as_object_mut() {
                                    changed |= obj.remove("response_format").is_some();
                                    changed |= obj.remove("reasoning_effort").is_some();
                                }
                            }
                            LlmApiFormat::OpenaiResponses => {
                                if let Some(obj) = payload.as_object_mut() {
                                    changed |= obj.remove("text").is_some();
                                    changed |= obj.remove("reasoning").is_some();
                                    changed |= obj.remove("temperature").is_some();
                                }
                            }
                            LlmApiFormat::Anthropic => {
                                if let Some(obj) = payload.as_object_mut() {
                                    changed |= obj.remove("temperature").is_some();
                                }
                            }
                            LlmApiFormat::Gemini => {
                                if let Some(gc) = payload
                                    .get_mut("generationConfig")
                                    .and_then(Value::as_object_mut)
                                {
                                    changed |= gc.remove("responseMimeType").is_some();
                                }
                            }
                        }
                        if changed {
                            stripped_optional_params = true;
                            attempt = attempt.saturating_sub(1);
                            continue;
                        }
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
                    if !retryable || attempt >= max_attempts {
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
            queue_id: String::new(),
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
                Some(256),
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

    #[test]
    fn builds_endpoints_for_all_four_api_formats() {
        assert_eq!(
            build_endpoint_url("https://api.deepseek.com", LlmApiFormat::OpenaiChat, "deepseek-chat"),
            "https://api.deepseek.com/chat/completions"
        );
        assert_eq!(
            build_endpoint_url("https://relay.example.com/v1", LlmApiFormat::OpenaiResponses, "gpt-5"),
            "https://relay.example.com/v1/responses"
        );
        assert_eq!(
            build_endpoint_url("https://api.openai.com", LlmApiFormat::OpenaiResponses, "gpt-5"),
            "https://api.openai.com/v1/responses"
        );
        assert_eq!(
            build_endpoint_url("https://relay.example.com/v1/chat/completions", LlmApiFormat::OpenaiResponses, "gpt-5"),
            "https://relay.example.com/v1/responses"
        );
        assert_eq!(
            build_endpoint_url("https://api.anthropic.com", LlmApiFormat::Anthropic, "claude-sonnet-4-5"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            build_endpoint_url("https://api.anthropic.com/v1", LlmApiFormat::Anthropic, "claude-sonnet-4-5"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            build_endpoint_url("https://generativelanguage.googleapis.com/v1beta", LlmApiFormat::Gemini, "gemini-2.5-flash"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent"
        );
        assert_eq!(
            build_endpoint_url("https://generativelanguage.googleapis.com", LlmApiFormat::Gemini, "models/gemini-2.5-pro"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-pro:generateContent"
        );
    }

    #[test]
    fn parses_responses_anthropic_and_gemini_outputs() {
        // OpenAI Responses JSON
        let resp_json = r#"{
            "model": "gpt-5-mini",
            "output": [
                {"type": "reasoning", "summary": []},
                {"type": "message", "content": [{"type": "output_text", "text": "{\"ok\":true}"}]}
            ],
            "usage": {"input_tokens": 120, "output_tokens": 18, "input_tokens_details": {"cached_tokens": 40}}
        }"#;
        let out = parse_provider_response(LlmApiFormat::OpenaiResponses, resp_json, "fallback").unwrap();
        assert_eq!(out.content, r#"{"ok":true}"#);
        assert_eq!(out.prompt_tokens, 120);
        assert_eq!(out.cached_tokens, 40);
        assert_eq!(out.completion_tokens, 18);

        // OpenAI Responses SSE fallback
        let resp_sse = "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\nevent: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"model\":\"gpt-5.2-codex\",\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\"}]}],\"usage\":{\"input_tokens\":10,\"output_tokens\":2}}}\n";
        let sse_out = parse_provider_response(LlmApiFormat::OpenaiResponses, resp_sse, "fallback").unwrap();
        assert_eq!(sse_out.content, "ok");
        assert_eq!(sse_out.model, "gpt-5.2-codex");

        // Anthropic Messages JSON
        let anth_json = r#"{
            "model": "claude-sonnet-4-5",
            "content": [{"type": "text", "text": "hello claude"}],
            "usage": {"input_tokens": 80, "output_tokens": 12, "cache_read_input_tokens": 30}
        }"#;
        let a_out = parse_provider_response(LlmApiFormat::Anthropic, anth_json, "fallback").unwrap();
        assert_eq!(a_out.content, "hello claude");
        assert_eq!(a_out.cached_tokens, 30);

        // Google Gemini JSON (skips thought parts)
        let gem_json = r#"{
            "modelVersion": "gemini-2.5-flash",
            "candidates": [{
                "content": {
                    "parts": [
                        {"thought": true, "text": "internal thought"},
                        {"text": "{\"status\":\"ok\"}"}
                    ]
                }
            }],
            "usageMetadata": {"promptTokenCount": 55, "candidatesTokenCount": 9, "cachedContentTokenCount": 15}
        }"#;
        let g_out = parse_provider_response(LlmApiFormat::Gemini, gem_json, "fallback").unwrap();
        assert_eq!(g_out.content, r#"{"status":"ok"}"#);
        assert_eq!(g_out.prompt_tokens, 55);
        assert_eq!(g_out.cached_tokens, 15);
    }
}
