//! VERIFY：经 provider 发 1 条**真实请求**（max_tokens=8 的 "Say OK"），
//! 必须真实收到模型文本才算通；网络失败 → 结构化错误，不接受「无报错」弱判定。
//!
//! 端点规则（baseUrl 缺省用官方默认值；给定则作为 API 根拼接）：
//! - openrouter/openai/ollama → `{base}/chat/completions`（OpenAI 兼容）
//! - anthropic → `{base}/messages`（x-api-key + anthropic-version 头）
//! - google → `{base}/models/{model}:generateContent?key=...`
//! - claude-oauth → 由 `openclaw onboard` 完成，aibox 不代发 → 结构化错误

use serde::Serialize;
use serde_json::{json, Value};

use crate::err::{CoreError, CoreResult};

/// VerifyInput。
#[derive(Debug, Clone, Default)]
pub struct VerifyInput {
    pub provider: String,
    pub api_key: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
}

/// VerifyResult：`{ok, text?, error?}`。
#[derive(Debug, Clone, Serialize, Default)]
pub struct VerifyResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 机器可读错误码（`VERIFY_NET_FAIL` / `VERIFY_HTTP_401` …）。
    ///
    /// **为什么与 `error` 并存**：`error` 是「CODE: 人话英文」的展示串，
    /// 前端要判断「是网络问题还是 key 无效」只能靠正则嗅字符串（易漏、且 401 之外的码会掉进通用文案）。
    /// 这里给出独立 code 字段，前端就能精确映射到本地化人话。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

/// 构造好的请求。
#[derive(Debug, Clone)]
pub struct VerifyRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

const DEFAULT_MODEL: &str = "claude-sonnet-4-5";
const DEFAULT_MODELS: &[(&str, &str)] = &[
    ("openrouter", "anthropic/claude-sonnet-4"),
    ("openai", "gpt-5.1"),
    ("google", "gemini-2.5-flash"),
    ("ollama", "qwen2.5:7b"),
];

fn default_model(provider: &str) -> &'static str {
    DEFAULT_MODELS
        .iter()
        .find(|(p, _)| *p == provider)
        .map(|(_, m)| *m)
        .unwrap_or(DEFAULT_MODEL)
}

fn trim_slash(s: &str) -> &str {
    s.trim().trim_end_matches('/')
}

/// 生成请求（纯函数，单测锁端点/头/体）。
pub fn build_request(input: &VerifyInput) -> CoreResult<VerifyRequest> {
    let provider = input.provider.trim().to_ascii_lowercase();
    let model = input
        .model
        .as_deref()
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| default_model(&provider))
        .to_string();
    let key = input.api_key.as_deref().filter(|k| !k.trim().is_empty());
    let prompt = "Say OK";
    let max_tokens = 8;

    match provider.as_str() {
        "claude-oauth" => Err(CoreError::new(
            "VERIFY_UNSUPPORTED_PROVIDER",
            "Claude subscription (OAuth) is verified by `openclaw onboard` — aibox does not send this request itself",
        )),
        "openrouter" | "openai" | "ollama" => {
            let base = match input.base_url.as_deref().filter(|b| !b.trim().is_empty()) {
                Some(b) => trim_slash(b).to_string(),
                None if provider == "openrouter" => "https://openrouter.ai/api/v1".into(),
                None if provider == "openai" => "https://api.openai.com/v1".into(),
                _ => "http://127.0.0.1:11434/v1".into(),
            };
            if provider != "ollama" && key.is_none() {
                return Err(CoreError::new(
                    "VERIFY_NO_KEY",
                    format!("Missing apiKey for provider {provider}"),
                ));
            }
            let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
            if let Some(k) = key {
                headers.push(("Authorization".to_string(), format!("Bearer {k}")));
            }
            let body = json!({
                "model": model,
                "max_tokens": max_tokens,
                "messages": [{"role": "user", "content": prompt}]
            });
            Ok(VerifyRequest {
                url: format!("{base}/chat/completions"),
                headers,
                body: body.to_string(),
            })
        }
        "anthropic" => {
            let base = match input.base_url.as_deref().filter(|b| !b.trim().is_empty()) {
                Some(b) => trim_slash(b).to_string(),
                None => "https://api.anthropic.com/v1".into(),
            };
            let k = key.ok_or_else(|| {
                CoreError::new("VERIFY_NO_KEY", "Missing apiKey for provider anthropic")
            })?;
            Ok(VerifyRequest {
                url: format!("{base}/messages"),
                headers: vec![
                    ("Content-Type".to_string(), "application/json".to_string()),
                    ("x-api-key".to_string(), k.to_string()),
                    ("anthropic-version".to_string(), "2023-06-01".to_string()),
                ],
                body: json!({
                    "model": model,
                    "max_tokens": max_tokens,
                    "messages": [{"role": "user", "content": prompt}]
                })
                .to_string(),
            })
        }
        "google" => {
            let base = match input.base_url.as_deref().filter(|b| !b.trim().is_empty()) {
                Some(b) => trim_slash(b).to_string(),
                None => "https://generativelanguage.googleapis.com/v1beta".into(),
            };
            let k = key.ok_or_else(|| {
                CoreError::new("VERIFY_NO_KEY", "Missing apiKey for provider google")
            })?;
            Ok(VerifyRequest {
                url: format!("{base}/models/{model}:generateContent?key={k}"),
                headers: vec![("Content-Type".to_string(), "application/json".to_string())],
                body: json!({
                    "contents": [{"parts": [{"text": prompt}]}],
                    "generationConfig": {"maxOutputTokens": max_tokens}
                })
                .to_string(),
            })
        }
        other => Err(CoreError::new(
            "VERIFY_UNSUPPORTED_PROVIDER",
            format!("Unknown provider: {other}"),
        )),
    }
}

/// 从 2xx 响应体提取模型文本（纯函数）。
pub fn parse_response(provider: &str, body: &str) -> CoreResult<String> {
    let v: Value = serde_json::from_str(body).map_err(|e| {
        // 解析器报错理论上不含响应体，但**一律走脱敏**：宁可多掩一次，
        // 也不能让某个解析器版本把输入片段带进错误串（第三轮审计 REJECT-1）。
        CoreError::new(
            "VERIFY_BAD_RESPONSE",
            format!("Response is not JSON: {}", redact_body(&e.to_string())),
        )
    })?;
    let text = match provider {
        "anthropic" => v
            .pointer("/content/0/text")
            .and_then(|t| t.as_str())
            .map(String::from),
        "google" => v
            .pointer("/candidates/0/content/parts/0/text")
            .and_then(|t| t.as_str())
            .map(String::from),
        // OpenAI 兼容族
        _ => v
            .pointer("/choices/0/message/content")
            .and_then(|t| t.as_str())
            .map(String::from),
    };
    match text {
        Some(t) if !t.trim().is_empty() => Ok(t.trim().to_string()),
        Some(_) => Err(CoreError::new(
            "VERIFY_EMPTY_TEXT",
            "Provider responded but with empty text — not accepted as success",
        )),
        None => Err(CoreError::new(
            "VERIFY_BAD_RESPONSE",
            format!(
                "Provider response missing model text: {}",
                // 响应体**必须脱敏**：部分服务商会在错误响应里回显请求内容（含 key）。
                // 这段文本会一路走到界面上的「技术细节」→ 截图/分享即泄露。
                redact_body(body)
            ),
        )),
    }
}

/// 响应体脱敏 + 截断（给错误串用；不进 key）。
/// **先脱敏后截断**：截断保尾后，跨切点的 key 可能只剩尾段（无 `sk-` 前缀，
/// 正则匹配不到）；先对全文脱敏则无论从哪切都只剩掩码。
fn redact_body(body: &str) -> String {
    let (masked, _) = crate::redact::scan_and_mask(body);
    crate::exec::truncate_utf8(&masked, 300).replace('\n', " ")
}

/// 非 2xx → 结构化错误（保留 provider 错误摘要，key 已不在 URL 之外出现）。
pub fn http_error(provider: &str, status: u16, body: &str) -> CoreError {
    let raw = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.pointer("/message"))
                .and_then(|m| m.as_str())
                .map(String::from)
        })
        .unwrap_or_else(|| {
            // 先脱敏后截断（同 redact_body：保尾后跨切点 key 可能只剩尾段）
            let (masked, _) = crate::redact::scan_and_mask(body);
            crate::exec::truncate_utf8(&masked, 200).replace('\n', " ")
        });
    // 服务端可能回显 key → 强制脱敏
    let (msg, _) = crate::redact::scan_and_mask(&raw);
    CoreError::new(
        format!("VERIFY_HTTP_{status}"),
        format!("{provider} rejected the test request (HTTP {status}): {msg}"),
    )
}

/// 执行真实验证（同步；调用方放入 spawn_blocking）。
/// 网络失败 → `ok:false` + `error: "VERIFY_NET_FAIL: ..."`（结构化，绝不假成功）。
pub fn verify_send(input: &VerifyInput) -> VerifyResult {
    let provider = input.provider.trim().to_ascii_lowercase();
    let req = match build_request(&VerifyInput {
        provider: provider.clone(),
        ..input.clone()
    }) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };

    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(30))
        .timeout_connect(std::time::Duration::from_secs(10))
        .user_agent(concat!("aibox-app/", env!("CARGO_PKG_VERSION")))
        .build();

    let mut call = agent.post(&req.url);
    for (k, v) in &req.headers {
        call = call.set(k, v);
    }

    let response = match call.send_string(&req.body) {
        Ok(r) => r,
        Err(ureq::Error::Status(status, resp)) => {
            let body = resp.into_string().unwrap_or_default();
            return fail(http_error(&provider, status, &body));
        }
        Err(ureq::Error::Transport(t)) => {
            // transport 错误可能内嵌完整 URL（google 路由 key 在 query 里）→ 脱敏
            let (safe, _) = crate::redact::scan_and_mask(&t.to_string());
            return fail(CoreError::new(
                "VERIFY_NET_FAIL",
                format!("Could not reach {provider}: {safe}"),
            ));
        }
    };

    let body = match response.into_string() {
        Ok(b) => b,
        Err(e) => {
            return fail(CoreError::new(
                "VERIFY_BAD_RESPONSE",
                format!("Read body failed: {e}"),
            ));
        }
    };

    match parse_response(&provider, &body) {
        Ok(text) => VerifyResult {
            ok: true,
            text: Some(text),
            error: None,
            error_code: None,
        },
        Err(e) => fail(e),
    }
}

/// 失败结果构造（`error` 展示串 + `error_code` 机器码同源）。
fn fail(e: CoreError) -> VerifyResult {
    VerifyResult {
        ok: false,
        text: None,
        error: Some(e.to_string()),
        error_code: Some(e.code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inp(provider: &str) -> VerifyInput {
        VerifyInput {
            provider: provider.into(),
            api_key: Some("sk-test-key-123".into()),
            model: None,
            base_url: None,
        }
    }

    #[test]
    fn response_body_in_error_is_redacted() {
        // 服务商在错误响应里回显 key → 该文本会走到界面「技术细节」→ 必须脱敏
        let body = r#"{"error":{"message":"bad key sk-ant-SECRET1234"}}"#;
        let e = parse_response("openai", body).unwrap_err();
        assert_eq!(e.code, "VERIFY_BAD_RESPONSE");
        assert!(!e.human.contains("sk-ant-SECRET1234"), "响应体未脱敏: {}", e.human);
        assert!(e.human.contains("sk-****1234"), "应保留脱敏标记: {}", e.human);
    }

    #[test]
    fn long_body_key_at_tail_is_redacted_before_truncation() {
        // 截断改为「掠头去尾」后，尾部的 key 会进入截断窗口；
        // 必须先对全文脱敏再截断，否则跨切点的 key 只剩无前缀尾段、正则匹配不到
        let key = "sk-ant-SECRET1234";
        let body = format!("{}bad {} {}", "A".repeat(400), key, "B".repeat(400));
        let cut = redact_body(&body);
        assert!(cut.len() <= 300, "len={}", cut.len());
        assert!(!cut.contains(key), "尾部 key 泄露: {cut}");
        assert!(!cut.contains("SECRET1234"), "key 片段泄露: {cut}");
    }

    #[test]
    fn no_failure_path_leaks_the_key() {
        // 逐条走遍会进入界面「技术细节」的失败路径，断言 key 不出现
        let key = "sk-ant-SECRET1234";

        // 1) HTTP 错误（服务商在错误体里回显 key）
        let e = http_error("openai", 401, &format!(r#"{{"error":{{"message":"bad {key}"}}}}"#));
        assert!(!e.human.contains(key), "http_error 泄露 key: {}", e.human);

        // 2) 2xx 但响应体不是 JSON（响应体里含 key）
        let e = parse_response("openai", &format!("not json {key}")).unwrap_err();
        assert_eq!(e.code, "VERIFY_BAD_RESPONSE");
        assert!(e.human.contains("not JSON"), "应有可读说明: {}", e.human);
        assert!(!e.human.contains(key), "parse_response 非 JSON 泄露 key: {}", e.human);

        // 3) 2xx 但没有模型文本（响应体里含 key）
        let e = parse_response("openai", &format!(r#"{{"error":"{key}"}}"#)).unwrap_err();
        assert!(!e.human.contains(key), "parse_response 缺文本泄露 key: {}", e.human);

        // 4) 建请求阶段（缺 key）——错误串里只该有 provider 名
        let e = build_request(&VerifyInput {
            provider: "openrouter".into(),
            api_key: None,
            model: None,
            base_url: None,
        })
        .unwrap_err();
        assert!(!e.human.contains(key), "build_request 泄露 key: {}", e.human);
    }

    #[test]
    fn failure_carries_machine_code() {
        // 前端要区分「网络不通」与「key 无效」，靠的是 error_code 而不是正则嗅 error 串
        let r = verify_send(&inp("nope-not-a-provider"));
        assert!(!r.ok);
        assert_eq!(r.error_code.as_deref(), Some("VERIFY_UNSUPPORTED_PROVIDER"));
        assert!(r.error.as_deref().unwrap_or("").contains("VERIFY_UNSUPPORTED_PROVIDER"));

        // 无 key → 建请求阶段就失败（不发网络）
        let no_key = VerifyInput {
            provider: "openrouter".into(),
            api_key: None,
            model: None,
            base_url: None,
        };
        let r = verify_send(&no_key);
        assert!(!r.ok);
        assert_eq!(r.error_code.as_deref(), Some("VERIFY_NO_KEY"));
    }

    #[test]
    fn endpoints_and_bodies_per_provider() {
        let r = build_request(&inp("openrouter")).unwrap();
        assert_eq!(r.url, "https://openrouter.ai/api/v1/chat/completions");
        assert!(r
            .headers
            .iter()
            .any(|(k, v)| k == "Authorization" && v == "Bearer sk-test-key-123"));
        let body: Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(body["max_tokens"], 8);
        assert_eq!(body["messages"][0]["content"], "Say OK");
        assert_eq!(body["model"], "anthropic/claude-sonnet-4", "default model");

        let r = build_request(&inp("anthropic")).unwrap();
        assert_eq!(r.url, "https://api.anthropic.com/v1/messages");
        assert!(r.headers.iter().any(|(k, _)| k == "x-api-key"));

        let r = build_request(&inp("google")).unwrap();
        assert!(r.url.contains("generativelanguage.googleapis.com"));
        assert!(r.url.contains(":generateContent?key=sk-test-key-123"));

        let r = build_request(&VerifyInput {
            provider: "ollama".into(),
            api_key: None,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(r.url, "http://127.0.0.1:11434/v1/chat/completions");
        assert!(!r.headers.iter().any(|(k, _)| k == "Authorization"));

        // baseUrl 覆盖
        let r = build_request(&VerifyInput {
            provider: "openai".into(),
            api_key: Some("k".into()),
            base_url: Some("https://proxy.example/v1/".into()),
            model: None,
        })
        .unwrap();
        assert_eq!(r.url, "https://proxy.example/v1/chat/completions");
    }

    #[test]
    fn missing_key_and_unknown_provider_are_structured() {
        let e = build_request(&VerifyInput {
            provider: "openai".into(),
            api_key: None,
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(e.code, "VERIFY_NO_KEY");
        let e = build_request(&VerifyInput {
            provider: "deepseek".into(),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(e.code, "VERIFY_UNSUPPORTED_PROVIDER");
        let e = build_request(&inp("claude-oauth")).unwrap_err();
        assert_eq!(e.code, "VERIFY_UNSUPPORTED_PROVIDER");
    }

    #[test]
    fn parse_response_shapes() {
        let openai = r#"{"choices":[{"message":{"content":"OK"}}]}"#;
        assert_eq!(parse_response("openrouter", openai).unwrap(), "OK");
        let anthropic = r#"{"content":[{"type":"text","text":"OK"}]}"#;
        assert_eq!(parse_response("anthropic", anthropic).unwrap(), "OK");
        let google = r#"{"candidates":[{"content":{"parts":[{"text":"OK"}]}}]}"#;
        assert_eq!(parse_response("google", google).unwrap(), "OK");
        // 空文本 = 不算成功
        let empty = r#"{"choices":[{"message":{"content":""}}]}"#;
        assert_eq!(
            parse_response("openai", empty).unwrap_err().code,
            "VERIFY_EMPTY_TEXT"
        );
        // 缺字段
        let weird = r#"{"foo":1}"#;
        assert_eq!(
            parse_response("openai", weird).unwrap_err().code,
            "VERIFY_BAD_RESPONSE"
        );
        assert!(parse_response("openai", "not json").is_err());
    }

    #[test]
    fn http_error_carries_status_code() {
        let e = http_error("openai", 401, r#"{"error":{"message":"invalid api key"}}"#);
        assert_eq!(e.code, "VERIFY_HTTP_401");
        assert!(e.human.contains("invalid api key"));
        assert!(!e.human.contains("sk-test"), "不回显 key");
    }

    #[test]
    fn verify_send_local_unreachable_is_structured_not_success() {
        // 本地不存在的端口 → 必须 ok:false + VERIFY_NET_FAIL（绝不弱判定）
        let r = verify_send(&VerifyInput {
            provider: "ollama".into(),
            api_key: None,
            model: None,
            base_url: Some("http://127.0.0.1:1/v1".into()),
        });
        assert!(!r.ok);
        let err = r.error.expect("error must be present");
        assert!(err.contains("VERIFY_NET_FAIL"), "{err}");
    }
}
