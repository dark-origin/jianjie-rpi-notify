//! 事件处理与后台发送调度。
//!
//! 事件处理器抽取文本、组装 [`crate::sdk::Notification`] 中立消息并入队；
//! 渠道协议（飞书卡片等）由各渠道实现渲染，本模块不感知任何 IM 协议。
use rpi_plugin_sdk::EventTag;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::channels;
use crate::sdk::{clip, Notification, NotifyChannel};
use crate::settings::Settings;

/// 发送队列条目：中立通知消息与摘要所需上下文。
struct Queued {
    notification: Notification,
    /// 事件类型标签，用于日志与去重窗口选择。
    kind: &'static str,
    /// 限长后的 assistant 正文，供任务完成卡摘要用；其余卡为空。
    raw: String,
    /// 卡片标题中的会话名，摘要成功后重建标题用。
    session: String,
    /// 稳定去重键：由事件类型、会话与正文摘要构成，不含展示时间戳。
    stable_key: String,
}

/// 后台发送器：事件处理器持有入队端，工作线程持有 HTTP 客户端。
pub(crate) struct Sender {
    /// 入队端；`stop()` 时 drop 以唤醒并结束工作线程。
    tx: Mutex<Option<std::sync::mpsc::SyncSender<Queued>>>,
    /// 工作线程停止信号；置位后到达的积压条目直接丢弃。
    stop: Arc<Mutex<bool>>,
    join: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// 配置副本，供处理器判断去重窗口与开关。
    settings: Settings,
}

/// 队列容量：满时新卡片直接丢弃，保证事件处理器快速返回（P2：有界积压）。
const QUEUE_CAPACITY: usize = 16;

impl Sender {
    /// 启动工作线程；无可用渠道或总开关关闭时返回 None（静默降级）。
    pub fn start(settings: Settings) -> Option<Self> {
        if !settings.enabled || settings.channels.is_empty() {
            return None;
        }
        // 渠道构建在主线程完成：全部不可用时整体降级，不启动工作线程。
        let channels = channels::build_channels(&settings.channels);
        if channels.is_empty() {
            return None;
        }
        let (tx, rx) = std::sync::mpsc::sync_channel::<Queued>(QUEUE_CAPACITY);
        let stop = Arc::new(Mutex::new(false));
        let worker_settings = settings.clone();
        let worker_stop = Arc::clone(&stop);
        let join = std::thread::Builder::new()
            .name("jianjie-rpi-notify".into())
            .spawn(move || worker(rx, channels, worker_settings, worker_stop))
            .ok()?;
        Some(Self {
            tx: Mutex::new(Some(tx)),
            stop,
            join: Mutex::new(Some(join)),
            settings,
        })
    }

    /// 入队一张卡片；队列已关闭、已停止或满时静默丢弃（不阻塞宿主）。
    pub fn send(&self, kind: &'static str, notification: Notification, stable_key: String) {
        let _ = self
            .tx
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .and_then(|tx| {
                tx.try_send(Queued {
                    notification,
                    kind,
                    raw: String::new(),
                    session: String::new(),
                    stable_key,
                })
                .err()
                .filter(|error| !matches!(error, std::sync::mpsc::TrySendError::Disconnected(_)))
                .map(|_| {
                    eprintln!("[rpi-notify] queue full, dropped card ({kind})");
                })
            });
    }

    /// 入队一张带原文的任务完成卡，发送线程先做 LLM 摘要再推送。
    /// 原文入队前先限长，避免积压条目占用过多内存。
    pub fn send_summary(
        &self,
        notification: Notification,
        raw: String,
        session: String,
        stable_key: String,
    ) {
        let raw = clip(&raw, self.settings.max_result_length);
        let _ = self
            .tx
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .and_then(|tx| {
                tx.try_send(Queued {
                    notification,
                    kind: "任务完成",
                    raw,
                    session,
                    stable_key,
                })
                .err()
                .filter(|error| !matches!(error, std::sync::mpsc::TrySendError::Disconnected(_)))
                .map(|_| {
                    eprintln!("[rpi-notify] queue full, dropped card (任务完成)");
                })
            });
    }

    /// 通知工作线程尽快退出：置停止标志并关闭通道（唤醒空队列上的 recv），
    /// 通道内未发送的卡片由工作线程丢弃。
    pub fn stop(&self) {
        *self.stop.lock().unwrap_or_else(|p| p.into_inner()) = true;
        self.tx.lock().unwrap_or_else(|p| p.into_inner()).take();
    }

    /// 等待工作线程退出；仅在宿主 shutdown 阶段调用。
    pub fn join(&self) {
        let handle = self.join.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

/// 摘要失败原因的卡片摘要：只保留类别与 HTTP 状态码，
/// 详细的响应体/错误链路写 stderr 日志，不在卡片展开。
fn summarize_failure_reason(reason: &str) -> String {
    if let Some(rest) = reason.strip_prefix("HTTP ") {
        let status = rest.split([':', ' ']).next().unwrap_or(rest);
        return format!("模型请求返回 HTTP {status}");
    }
    let brief = match reason {
        r if r.contains("请求超时") => "模型请求超时",
        r if r.contains("连接失败") => "模型服务连接失败",
        r if r.contains("凭据缺失") => "模型凭据缺失",
        r if r.contains("响应解析失败") || r.contains("响应无正文") => {
            "模型响应格式异常"
        }
        _ => "摘要请求失败",
    };
    brief.to_string()
}

/// 任务完成通知的 LLM 摘要：成功改写正文与标题；失败时改为错误告警消息
/// （含失败原因与原始正文），同时写 stderr（TUI 会显示）。
fn summarize_notification(mut queued: Queued, settings: &Settings) -> Queued {
    // 入队时已限长，这里直接取用。
    let raw = std::mem::take(&mut queued.raw);
    if raw.trim().is_empty() {
        return queued;
    }
    match llm_summarize(&raw, settings) {
        Ok(summary) => {
            queued.notification.summary = clip(&summary, settings.max_result_length);
            queued.notification.title = title("任务完成·摘要", &queued.session);
        }
        Err(reason) => {
            // 摘要请求失败（含非 200）：转错误告警消息，正文含失败原因与原文；
            // 详情仅写 stderr（TUI 可查）。
            eprintln!(
                "[rpi-notify] 摘要失败（model={}）：{reason}",
                settings.summarizer.model
            );
            queued.notification = Notification {
                kind: "错误告警".into(),
                title: title("任务完成·摘要失败", &queued.session),
                status: "摘要失败".into(),
                event: "AgentSettled".into(),
                model: settings.summarizer.model.clone(),
                tool: String::new(),
                cwd: queued.session.clone(),
                summary: format!(
                    "**摘要失败**：{}（详情见宿主日志）
---
以下为原始 agent 信息：

{}",
                    summarize_failure_reason(&reason),
                    raw
                ),
                timestamp: chrono_like_now(),
            };
            queued.kind = "错误告警";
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
        "model": sum.api_model,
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
        .map_err(|error| crate::sdk::describe_reqwest_error(&error))?;
    let status = response.status();
    if !status.is_success() {
        // 只报状态码：响应体可能回显请求内容，不进任何日志/卡片。
        return Err(format!("HTTP {status}"));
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
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let half = limit / 2;
    let head_end = text
        .char_indices()
        .nth(half)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    let tail_start = text
        .char_indices()
        .rev()
        .nth(half.saturating_sub(1))
        .map(|(i, _)| i)
        .unwrap_or(0);
    format!(
        "{}\n……（中间省略）……\n{}",
        &text[..head_end],
        &text[tail_start..]
    )
}

/// 工作线程主循环：收卡片、去重、发 webhook。
fn worker(
    rx: Receiver<Queued>,
    channels: Vec<Box<dyn NotifyChannel>>,
    settings: Settings,
    stop: Arc<Mutex<bool>>,
) {
    let dedupe = Arc::new(Mutex::new(HashMap::<String, Instant>::new()));
    // 不用 while let：recv 成功后仍需检查 stop 标志（收到条目时可能已请求停止），
    // while let 形式无法在收到值后再退出。
    #[allow(clippy::while_let_loop)]
    loop {
        let queued = match rx.recv() {
            Ok(queued) => queued,
            Err(_) => break, // 通道关闭（stop）：立即退出，积压丢弃。
        };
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
            summarize_notification(queued, &settings)
        } else {
            queued
        };
        if is_duplicate(&dedupe, &queued.stable_key, ttl) {
            continue;
        }
        // 同一条卡片投递到全部可用渠道；单渠道失败不影响其他渠道。
        for channel in &channels {
            if let Err(error) = channel.deliver(&queued.notification) {
                eprintln!(
                    "[rpi-notify] send failed via {} ({}/{}): {error}",
                    channel.name(),
                    queued.kind,
                    clip(&queued.stable_key, 60)
                );
            }
        }
    }
}

/// 稳定去重键：事件类型 + 会话 + 正文内容摘要，不含展示时间戳，
/// 因此同窗口内仅时间戳不同的重复告警会被正确拦截。
fn stable_dedupe_key(kind: &str, session: &str, content: &str) -> String {
    format!("{kind}|{session}|{}", clip(content, 200))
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
        (None, None) => value.get("stopReason").is_some() || value.get("stop_reason").is_some(),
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
/// 组装中立通知消息：status/event/model/tool 对齐 OMP 版固定字段区；
/// 渠道协议渲染由各渠道实现完成。
fn notification(
    kind: &'static str,
    session: &str,
    summary: String,
    model: &str,
    tool: &str,
    status: &str,
) -> Notification {
    Notification {
        kind: kind.into(),
        title: title(kind, session),
        status: status.into(),
        event: kind.into(),
        model: model.into(),
        tool: tool.into(),
        cwd: session.into(),
        summary,
        timestamp: chrono_like_now(),
    }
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
    // AgentSettled 无正文载荷；摘要取本轮最后一次 assistant 文本由 MessageEnd 缓存，
    // 缓存键含 owner 与会话：跨注册/跨会话不串用；取后即消费。
    let summary = take_cached_assistant(owner as usize, &session)
        .unwrap_or_else(|| "任务已完成（无可用正文摘要）".into());
    let notification = notification(
        "任务完成",
        &session,
        clip(&summary, sender.settings.max_result_length),
        "",
        "",
        "已完成",
    );
    let key = stable_dedupe_key("任务完成", &session, &summary);
    sender.send_summary(notification, summary, session, key);
    0
}
}

/// 最近一次 assistant 正文缓存：按 (owner, 会话) 归属，结算时消费。
type AssistantCache = std::collections::HashMap<(usize, String), String>;
static LAST_ASSISTANT: std::sync::LazyLock<Mutex<AssistantCache>> =
    std::sync::LazyLock::new(|| Mutex::new(AssistantCache::new()));

/// 写入当前注册 + 会话的缓存；结算时由 take_cached_assistant 取走。
fn cache_assistant(owner: usize, session: &str, text: String, max_len: usize) {
    // 写入前限长，避免超长 assistant 正文全文驻留内存。
    let text = clip(&text, max_len);
    LAST_ASSISTANT
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert((owner, session.to_string()), text);
}

/// 取走并移除当前注册 + 会话的缓存正文（结算消费，避免重复使用旧正文）。
fn take_cached_assistant(owner: usize, session: &str) -> Option<String> {
    LAST_ASSISTANT
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&(owner, session.to_string()))
}

/// 宿主 shutdown 时清理指定注册的全部正文缓存，避免长期驻留内存。
pub(crate) fn clear_cache_for_owner(owner: usize) {
    LAST_ASSISTANT
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .retain(|(cached_owner, _), _| *cached_owner != owner);
}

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
    let session = std::env::current_dir()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| "未知目录".into());
    cache_assistant(
        owner as usize,
        &session,
        text.clone(),
        registration
            .sender
            .as_ref()
            .map(|s| s.settings.max_result_length)
            .unwrap_or(8_000),
    );
    // stopReason=error 时补发红色告警卡（独立告警去重窗口）。
    if is_error_stop(&value) {
        if let Some(sender) = &registration.sender {
            let stop = value
                .get("stopReason")
                .or_else(|| value.get("stop_reason"))
                .and_then(Value::as_str)
                .unwrap_or("error");
            let key = stable_dedupe_key("错误告警", &session, &format!("{stop}|{text}"));
            sender.send(
                "错误告警",
                notification(
                    "错误告警",
                    &session,
                    clip(&format!("停止原因：{stop}\n\n{text}"), sender.settings.max_result_length),
                    "",
                    "",
                    "异常终止",
                ),
                key,
            );
        }
    }
    0
}
}

/// ask_user 工具的注册名（rpi-ask-user 扩展 `register_tool` 固定名称）。
/// 仅按工具名过滤：`UiPromptStart` 等弹窗事件会被所有 TUI 选择器共用，无法区分来源。
const ASK_USER_TOOL: &str = "ask_user";

/// 从 ask_user 调用参数中提取问题文本（取第一条 question，可含多条顺序问题）。
fn ask_user_question(params: &str, max_len: usize) -> String {
    let parsed = serde_json::from_str::<Value>(params).ok();
    let question = parsed
        .as_ref()
        .and_then(|v| v.get("questions"))
        .and_then(Value::as_array)
        .and_then(|qs| qs.first())
        .and_then(|q| q.get("question"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .unwrap_or("（参数中未包含问题文本）");
    clip(question, max_len)
}

rpi_plugin_sdk::event_handler! {
fn on_tool_execution_start(event, owner) {
    let Some(registration) = crate::lookup(owner) else { return 0; };
    let Some(sender) = &registration.sender else { return 0; };
    // 精确过滤：只处理 ask_user 工具，其他扩展/内置功能的弹窗不触发通知。
    let Some(tool) = event.tool_call() else { return 0 };
    if tool.tool_name != ASK_USER_TOOL {
        return 0;
    }
    let session = std::env::current_dir()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| "未知目录".into());
    let summary = ask_user_question(&tool.params, sender.settings.max_result_length);
    let key = stable_dedupe_key("人工介入", &session, &tool.tool_call_id);
    sender.send(
        "人工介入",
        notification(
            "人工介入",
            &session,
            summary,
            "",
            ASK_USER_TOOL,
            "等待输入",
        ),
        key,
    );
    0
}
}

/// 事件订阅清单：`(tag, handler)`，注册与测试共用一份，防止漂移。
pub(crate) fn registrations() -> Vec<(EventTag, rpi_plugin_sdk::EventHandlerFn)> {
    vec![
        (EventTag::AgentSettled, on_agent_settled),
        (EventTag::MessageEnd, on_message_end),
        (EventTag::ToolExecutionStart, on_tool_execution_start),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk::describe_reqwest_error;
    use serde_json::json;

    #[test]
    fn clip_folds_whitespace_and_truncates() {
        // 换行保留（Markdown 分段依赖），行内空白折叠。
        assert_eq!(clip("a  b\n c", 10), "a b\nc");
        assert_eq!(clip("x\n\ny", 10), "x\n\ny");
        assert_eq!(clip("hello world", 5), "hell…");
        assert_eq!(clip("短文本", 100), "短文本");
    }

    #[test]
    fn clip_truncates_multiline_content() {
        let text = "api_key: sk-123\ntoken = abc123\n普通: 保留";
        let output = clip(text, 200);
        assert!(output.contains("api_key: sk-123"), "{output}");
    }

    #[test]
    fn ask_user_question_extracts_first_question_and_clips() {
        let params = r#"{"questions":[{"id":"q1","question":"选哪个方案？","options":["A","B"]},{"id":"q2","question":"第二个"}]}"#;
        assert_eq!(ask_user_question(params, 100), "选哪个方案？");
        // 缺 questions 字段或非 JSON 时回退到占位文案。
        assert_eq!(ask_user_question("{}", 100), "（参数中未包含问题文本）");
        assert_eq!(
            ask_user_question("not-json", 100),
            "（参数中未包含问题文本）"
        );
        // 超长问题被限长截断。
        let long = ask_user_question(
            r#"{"questions":[{"question":"x"}]}"#.replace("x", &"长".repeat(500)).as_str(),
            50,
        );
        assert!(long.chars().count() <= 50);
    }

    #[test]
    fn ask_user_tool_name_is_exact_match_target() {
        // 过滤依赖精确工具名；与 rpi-ask-user 注册名保持一致。
        assert_eq!(ASK_USER_TOOL, "ask_user");
    }

    #[test]
    fn summarize_failure_reason_is_brief_and_hides_response_body() {
        // HTTP 错误只保留状态码，不携带响应体（响应体可能回显请求内容）。
        assert_eq!(
            summarize_failure_reason("HTTP 401 Unauthorized: {\"error\":{\"msg\":\"bad key\"}}"),
            "模型请求返回 HTTP 401"
        );
        assert_eq!(summarize_failure_reason("请求超时"), "模型请求超时");
        assert_eq!(
            summarize_failure_reason("凭据缺失：models.json 未找到该模型的 provider"),
            "模型凭据缺失"
        );
        assert_eq!(summarize_failure_reason("其他奇怪错误"), "摘要请求失败");
    }

    #[test]
    fn clear_cache_for_owner_removes_only_that_owner() {
        // 用独立键避免与其他测试并行共享全局 static 的交叉干扰。
        cache_assistant(101, "T1", "A".into(), 100);
        cache_assistant(102, "T1", "B".into(), 100);
        clear_cache_for_owner(101);
        assert_eq!(take_cached_assistant(101, "T1"), None);
        assert_eq!(take_cached_assistant(102, "T1").as_deref(), Some("B"));
    }

    #[test]
    fn cached_assistant_is_length_bounded() {
        cache_assistant(9, "C:\\c", "x".repeat(500), 100);
        let cached = take_cached_assistant(9, "C:\\c").expect("cached");
        assert!(
            cached.chars().count() <= 100,
            "len={}",
            cached.chars().count()
        );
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

    #[test]
    fn stable_key_ignores_timestamp_display() {
        // 同事件内容两次（展示时间戳不同）生成同一去重键。
        let k1 = stable_dedupe_key("错误告警", "C:\\demo", "error|boom");
        let k2 = stable_dedupe_key("错误告警", "C:\\demo", "error|boom");
        assert_eq!(k1, k2);
    }

    #[test]
    fn assistant_cache_is_per_owner_and_session_and_consumed() {
        cache_assistant(201, "T2", "A 的正文".into(), 8000);
        cache_assistant(202, "T2", "B 的正文".into(), 8000);
        // 不同 owner 不串用。
        assert_eq!(
            take_cached_assistant(202, "T2").as_deref(),
            Some("B 的正文")
        );
        // 消费后不残留（同一会话重复结算不再拿到旧正文）。
        assert_eq!(take_cached_assistant(202, "T2"), None);
        assert_eq!(
            take_cached_assistant(201, "T2").as_deref(),
            Some("A 的正文")
        );
    }

    #[test]
    fn reqwest_error_description_hides_url() {
        // 真实连接失败（回环保留端口）：描述不得包含 URL 与凭据。
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_millis(500))
            .build()
            .expect("client");
        let text = describe_reqwest_error(
            &client
                .post("https://127.0.0.1:1/open-apis/bot/v2/hook/SECRET-TOKEN")
                .send()
                .unwrap_err(),
        );
        assert!(!text.contains("SECRET-TOKEN"), "{text}");
        assert!(!text.contains("127.0.0.1"), "{text}");
    }
}
