//! 事件处理、卡片组装与后台 webhook 发送。
//!
//! 事件处理器只做文本抽取与入队；HTTP 请求在独立线程执行，
//! 超时与失败只记 stderr，绝不阻塞宿主事件 fan-out。
use rpi_plugin_sdk::EventTag;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender as StdSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::settings::Settings;
use crate::template::{self, TemplateVariables};

/// 发送队列条目：已渲染好的飞书卡片。
/// 队列条目：卡片与摘要所需上下文。
struct Queued {
    card: Value,
    /// 卡片类型标签，用于日志。
    kind: &'static str,
    /// 原始 assistant 正文，供任务完成卡摘要用；其余卡为空。
    raw: String,
    /// 卡片标题中的会话名，摘要成功后重建标题用。
    session: String,
}

/// 后台发送器：事件处理器持有入队端，工作线程持有 HTTP 客户端。
pub(crate) struct Sender {
    tx: StdSender<Queued>,
    /// 工作线程停止信号。
    stop: Arc<Mutex<bool>>,
    join: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// 配置副本，供处理器判断去重窗口与开关。
    settings: Settings,
}

impl Sender {
    /// 启动工作线程；webhook 未配置或总开关关闭时返回 None（静默降级）。
    pub fn start(settings: Settings) -> Option<Self> {
        if !settings.enabled || settings.webhook_url.is_empty() {
            return None;
        }
        let (tx, rx) = std::sync::mpsc::channel::<Queued>();
        let stop = Arc::new(Mutex::new(false));
        let client = reqwest::blocking::Client::builder()
            .timeout(settings.request_timeout)
            .build()
            .ok()?;
        let worker_settings = settings.clone();
        let worker_stop = Arc::clone(&stop);
        let join = std::thread::Builder::new()
            .name("jianjie-feishu-notify".into())
            .spawn(move || worker(rx, client, worker_settings, worker_stop))
            .ok()?;
        Some(Self {
            tx,
            stop,
            join: Mutex::new(Some(join)),
            settings,
        })
    }

    /// 入队一张卡片；队列关闭或已停止时静默丢弃。
    pub fn send(&self, kind: &'static str, card: Value) {
        let _ = self.tx.send(Queued {
            card,
            kind,
            raw: String::new(),
            session: String::new(),
        });
    }

    /// 入队一张带原文的任务完成卡，发送线程先做 LLM 摘要再推送。
    pub fn send_summary(&self, card: Value, raw: String, session: String) {
        let _ = self.tx.send(Queued {
            card,
            kind: "任务完成",
            raw,
            session,
        });
    }

    /// 通知工作线程尽快退出；通道内未发送的卡片直接丢弃。
    pub fn stop(&self) {
        *self.stop.lock().unwrap_or_else(|p| p.into_inner()) = true;
    }

    /// 等待工作线程退出；仅在宿主 shutdown 阶段调用。
    pub fn join(&self) {
        let handle = self.join.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

/// 任务完成卡 LLM 摘要：成功替换正文；失败时卡片分区展示错误与原文，
/// 同时写 stderr（TUI 会显示）。
fn summarize_card(mut queued: Queued, settings: &Settings) -> Queued {
    let raw = std::mem::take(&mut queued.raw);
    if raw.trim().is_empty() {
        return queued;
    }
    match llm_summarize(&raw, settings) {
        Ok(summary) => {
            // 摘要成功：找到「**摘要**」元素，替换其 content；标题加·摘要后缀。
            if let Some(elements) = queued
                .card
                .pointer_mut("/body/elements")
                .and_then(Value::as_array_mut)
            {
                for element in elements.iter_mut() {
                    if element.get("tag").and_then(Value::as_str) == Some("markdown")
                        && element
                            .get("content")
                            .and_then(Value::as_str)
                            .is_some_and(|text| text.starts_with("**摘要**"))
                    {
                        if let Some(content) = element.get_mut("content") {
                            *content = Value::String(format!(
                                "**摘要**\n\n{}",
                                redact(&summary, settings.max_result_length)
                            ));
                        }
                        break;
                    }
                }
            }
            if let Some(slot) = queued.card.pointer_mut("/header/title/content") {
                *slot = Value::String(title("任务完成·摘要", &queued.session));
            }
        }
        Err(reason) => {
            eprintln!("[feishu-notify] 摘要失败（model={}）：{reason}", settings.summarizer.model);
            // 失败：换用错误模板重建卡片（红色头部 + 字段区），摘要区展示错误与原文分区。
            let variables = TemplateVariables {
                title: title("任务完成·摘要失败", &queued.session),
                status: "摘要失败".into(),
                event: "AgentSettled".into(),
                model: settings.summarizer.model.clone(),
                tool: String::new(),
                cwd: queued.session.clone(),
                summary: format!(
                    "**摘要失败**：{}\n---\n以下为原始 agent 信息：\n\n{}",
                    redact(&reason, 400),
                    redact(&raw, settings.max_result_length)
                ),
                timestamp: chrono_like_now(),
            };
            queued.card = template::render_card("错误告警", &variables, settings);
        }
    }
    queued
}

/// 调用 OpenAI 兼容 endpoint 生成摘要；任何失败返回 None。
fn llm_summarize(raw: &str, settings: &Settings) -> Result<String, String> {
    let sum = &settings.summarizer;
    if !sum.enabled {
        return Err("摘要未启用（summarizer.enabled=false）".into());
    }
    if sum.base_url.is_empty() || sum.api_key.is_empty() {
        return Err("凭据缺失：models.json 未找到该模型的 provider".into());
    }
    let context = bound_context(raw, sum.max_context_chars);
    let body = serde_json::json!({
        "model": sum.model,
        "max_tokens": sum.max_tokens,
        "messages": [
            {"role": "system", "content": sum.effective_prompt()},
            {"role": "user", "content": context}
        ]
    });
    let client = reqwest::blocking::Client::builder()
        .timeout(sum.timeout)
        .build()
        .map_err(|e| format!("HTTP 客户端构建失败：{e}"))?;
    let response = client
        .post(format!("{}/chat/completions", sum.base_url))
        .bearer_auth(&sum.api_key)
        .json(&body)
        .send()
        .map_err(|e| format!("请求失败：{e}"))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().unwrap_or_default();
        return Err(format!("HTTP {status}: {}", clip(&body, 200)));
    }
    let value: Value = response.json().map_err(|e| format!("响应解析失败：{e}"))?;
    let text = value
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| "响应无正文（choices/0/message/content 缺失）".to_string())?
        .to_string();
    Ok(text)
}

/// 上下文截断：保留开头与末尾各一半，中间省略。
fn bound_context(text: &str, limit: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= limit {
        return text.to_string();
    }
    let half = limit / 2;
    let head: String = chars[..half].iter().collect();
    let tail: String = chars[chars.len() - half..].iter().collect();
    format!("{head}\n……（中间省略）……\n{tail}")
}

/// 工作线程主循环：收卡片、去重、发 webhook。
fn worker(rx: Receiver<Queued>, client: reqwest::blocking::Client, settings: Settings, stop: Arc<Mutex<bool>>) {
    let dedupe = Arc::new(Mutex::new(HashMap::<String, Instant>::new()));
    while let Ok(queued) = rx.recv() {
        if *stop.lock().unwrap_or_else(|p| p.into_inner()) {
            break;
        }
        let ttl = if queued.kind == "错误告警" {
            settings.alert_dedupe
        } else {
            settings.dedupe_ttl
        };
        // 任务完成卡在发送前做 LLM 摘要（同步在 worker 线程；失败时卡片分区展示错误与原文）。
        let queued = if queued.kind == "任务完成" {
            summarize_card(queued, &settings)
        } else {
            queued
        };
        let key = dedupe_key(&queued.card);
        if is_duplicate(&dedupe, &key, ttl) {
            continue;
        }
        if let Err(error) = post(&client, &settings.webhook_url, &queued.card) {
            eprintln!("[feishu-notify] send failed ({}/{}): {error}", queued.kind, key);
        }
    }
}

/// webhook POST；失败原样返回错误，由调用方记 stderr。
fn post(client: &reqwest::blocking::Client, url: &str, card: &Value) -> Result<(), String> {
    let response = client
        .post(url)
        .json(&envelope(card))
        .send()
        .map_err(|error| error.to_string())?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().unwrap_or_default();
        // 响应体可能带敏感信息，只取前 200 字符。
        return Err(format!("HTTP {status}: {}", clip(&body, 200)));
    }
    Ok(())
}

/// 飞书机器人信封：交互卡片固定 `msg_type: interactive`。
pub(crate) fn envelope(card: &Value) -> Value {
    json!({ "msg_type": "interactive", "card": card })
}

/// 去重键：卡片标题（事件类型 + 会话）与摘要的组合摘要。
fn dedupe_key(card: &Value) -> String {
    let title = card
        .pointer("/header/title/content")
        .and_then(Value::as_str)
        .unwrap_or("");
    let summary = card
        .pointer("/body/elements")
        .map(|elements| elements.to_string())
        .unwrap_or_default();
    format!("{title}|{summary}")
}

/// 窗口内出现过相同键则视为重复；顺带清理过期条目。
fn is_duplicate(seen: &Mutex<HashMap<String, Instant>>, key: &str, ttl: Duration) -> bool {
    let mut seen = seen.lock().unwrap_or_else(|p| p.into_inner());
    let now = Instant::now();
    seen.retain(|_, seen_at| now.duration_since(*seen_at) < ttl);
    if seen.contains_key(key) {
        return true;
    }
    seen.insert(key.to_string(), now);
    if seen.len() > 256 {
        // 简单防膨胀：清掉最早的一半。
        let mut keys: Vec<_> = seen.keys().cloned().collect();
        keys.sort_by_key(|k| seen.get(k).copied());
        for k in keys.into_iter().take(128) {
            seen.remove(&k);
        }
    }
    false
}

/// 折叠空白并按字符上限截断（加省略号）。
pub(crate) fn clip(value: &str, limit: usize) -> String {
    // 保留换行结构（Markdown 分段依赖它），仅折叠行内连续空白。
    let text: String = value
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("
");
    if text.chars().count() <= limit {
        return text;
    }
    let mut text: String = text.chars().take(limit.saturating_sub(1)).collect();
    text.push('…');
    text
}

/// 截断并清理常见凭据形态（api key / token / password）；先按行脱敏再截断。
pub(crate) fn redact(value: &str, limit: usize) -> String {
    let lines: Vec<&str> = value.lines().collect();
    let output = lines
        .iter()
        .map(|line| redact_line(line))
        .collect::<Vec<_>>()
        .join("\n");
    clip(&output, limit)
}

/// 单行脱敏：`key: value` / `key=value` 且 key 为敏感键名时替换值。
fn redact_line(line: &str) -> String {
    const KEYS: [&str; 8] = [
        "api_key", "apikey", "authorization", "password", "passwd", "secret", "token", "api-key",
    ];
    for separator in [": ", ":"] {
        if let Some((key, _rest)) = line.split_once(separator) {
            let bare = key.trim().trim_matches('"').to_lowercase();
            let bare = bare.rsplit(' ').next().unwrap_or("");
            if KEYS.contains(&bare) {
                return format!("{key}{separator}[redacted]");
            }
        }
    }
    for separator in ["= ", "="] {
        if let Some((key, _)) = line.split_once(separator) {
            let bare = key.trim().trim_matches('"').to_lowercase();
            if KEYS.contains(&bare.as_str()) {
                return format!("{key}{separator}[redacted]");
            }
        }
    }
    line.to_string()
}

/// 从 MessageEnd 的 `AgentMessage` JSON 里抽 assistant 文本（text 块拼接）。
pub(crate) fn assistant_text(value: &Value) -> String {
    let mut text = String::new();
    if let Some(blocks) = value.get("content").and_then(Value::as_array) {
        for block in blocks {
            if block.get("type").and_then(Value::as_str) == Some("text") {
                if let Some(part) = block.get("text").and_then(Value::as_str) {
                    text.push_str(part);
                }
            }
        }
    }
    text
}

/// MessageEnd 载荷是否为 assistant 消息（兼容带 kind / 裸 role 两种序列化）。
fn is_assistant(value: &Value) -> bool {
    match (
        value.get("kind").and_then(Value::as_str),
        value.get("role").and_then(Value::as_str),
    ) {
        (Some("assistant"), _) | (_, Some("assistant")) => true,
        (None, None) => {
            value.get("stopReason").is_some() || value.get("stop_reason").is_some()
        }
        _ => false,
    }
}

/// 停止原因是否为错误（rpi 归一化前的原始值或 snake_case）。
fn is_error_stop(value: &Value) -> bool {
    ["stopReason", "stop_reason"].iter().any(|key| {
        matches!(
            value.get(*key).and_then(Value::as_str),
            Some("error") | Some("aborted") | Some("length")
        )
    })
}

/// 生成 `[类型] 标题` 形式的卡片标题。
fn title(kind: &'static str, session: &str) -> String {
    format!("[{kind}] - {}", clip(session, 60))
}

/// 卡片骨架：schema 2.0，头部着色 + 正文元素。
/// 卡片：渲染同目录 templates/*.jsonc；缺失时模板模块内部回退内置骨架。
/// status/event/model/tool 对齐 OMP 版固定字段区。
fn card(
    kind: &'static str,
    session: &str,
    summary: String,
    model: &str,
    tool: &str,
    status: &str,
    settings: &Settings,
) -> Value {
    let variables = TemplateVariables {
        title: title(kind, session),
        status: status.into(),
        event: kind.into(),
        model: model.into(),
        tool: tool.into(),
        cwd: session.into(),
        summary,
        timestamp: chrono_like_now(),
    };
    template::render_card(kind, &variables, settings)
}

/// 本地时间字符串（jiff 取系统本地时区，失败回退 UTC）。
fn chrono_like_now() -> String {
    let now = jiff::Zoned::now();
    format!(
        "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}",
        year = now.year(),
        month = now.month(),
        day = now.day(),
        hour = now.hour(),
        minute = now.minute(),
        second = now.second(),
    )
}

rpi_plugin_sdk::event_handler! {
fn on_agent_settled(event, owner) {
    let Some(registration) = crate::lookup(owner) else { return 0; };
    let Some(sender) = &registration.sender else { return 0; };
    let _ = event;
    let session = std::env::current_dir()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| "未知目录".into());
    // AgentSettled 无正文载荷；摘要取本轮最后一次 assistant 文本由 MessageEnd 缓存。
    let summary = LAST_ASSISTANT
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .unwrap_or_else(|| "任务已完成（无可用正文摘要）".into());
    let card = card(
        "任务完成",
        &session,
        redact(&summary, sender.settings.max_result_length),
        "",
        "",
        "已完成",
        &sender.settings,
    );
    sender.send_summary(card, summary, session);
    0
}
}

/// 最近一次 assistant 正文缓存：MessageEnd 记录，AgentSettled 消费。
static LAST_ASSISTANT: Mutex<Option<String>> = Mutex::new(None);

rpi_plugin_sdk::event_handler! {
fn on_message_end(event, owner) {
    let Some(registration) = crate::lookup(owner) else { return 0; };
    let raw = match event.message_text() {
        Some(text) => text,
        None => return 0,
    };
    let Ok(value) = serde_json::from_str::<Value>(&raw) else {
        return 0;
    };
    if !is_assistant(&value) {
        return 0;
    }
    let text = assistant_text(&value);
    *LAST_ASSISTANT.lock().unwrap_or_else(|p| p.into_inner()) = Some(text.clone());
    // stopReason=error 时补发红色告警卡（走 sender 的独立告警去重窗口由调用方判断）。
    if is_error_stop(&value) {
        if let Some(sender) = &registration.sender {
            let session = std::env::current_dir()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|_| "未知目录".into());
            let stop = value
                .get("stopReason")
                .or_else(|| value.get("stop_reason"))
                .and_then(Value::as_str)
                .unwrap_or("error");
            sender.send(
                "错误告警",
                card(
                    "错误告警",
                    &session,
                    redact(&format!("停止原因：{stop}\n\n{text}"), sender.settings.max_result_length),
                    "",
                    "",
                    "异常终止",
                    &sender.settings,
                ),
            );
        }
    }
    0
}
}

/// 事件订阅清单：`(tag, handler)`，注册与测试共用一份，防止漂移。
pub(crate) fn registrations() -> Vec<(EventTag, rpi_plugin_sdk::EventHandlerFn)> {
    vec![
        (EventTag::AgentSettled, on_agent_settled),
        (EventTag::MessageEnd, on_message_end),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_folds_whitespace_and_truncates() {
        // 换行保留（Markdown 分段依赖），行内空白折叠。
        assert_eq!(clip("a  b\n c", 10), "a b\nc");
        assert_eq!(clip("x\n\ny", 10), "x\n\ny");
        assert_eq!(clip("hello world", 5), "hell…");
        assert_eq!(clip("短文本", 100), "短文本");
    }

    #[test]
    fn redact_hides_sensitive_values() {
        let text = "api_key: sk-123\ntoken = abc123\n普通: 保留";
        let output = redact(text, 200);
        assert!(output.contains("api_key: [redacted]"), "{output}");
        assert!(output.contains("token = [redacted]"), "{output}");
        assert!(output.contains("普通: 保留"), "{output}");
        assert!(!output.contains("sk-123"));
    }

    #[test]
    fn assistant_text_joins_text_blocks() {
        let value = json!({
            "kind": "assistant",
            "content": [
                { "type": "text", "text": "第一段" },
                { "type": "text", "text": "第二段" }
            ]
        });
        assert_eq!(assistant_text(&value), "第一段第二段");
    }

    #[test]
    fn error_stop_detection_matches_reason_field() {
        assert!(is_error_stop(&json!({ "stopReason": "error" })));
        assert!(!is_error_stop(&json!({ "stopReason": "stop" })));
    }

    #[test]
    fn duplicate_detection_is_windowed() {
        let seen = Mutex::new(HashMap::new());
        assert!(!is_duplicate(&seen, "k", Duration::from_secs(10)));
        assert!(is_duplicate(&seen, "k", Duration::from_secs(10)));
    }
}
