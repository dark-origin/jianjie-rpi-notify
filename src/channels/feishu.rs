//! 飞书群机器人渠道：模板渲染（卡片 schema 2.0）+ 交互卡片信封 + webhook 投递。
//!
//! 全部飞书协议细节集中在本文件：卡片模板（JSONC）、`{{变量}}` 渲染、
//! `msg_type: interactive` 信封。其他渠道不引用本文件内容。

use serde_json::{json, Map, Value};
use std::path::PathBuf;

use super::NotifyChannel;
use crate::sdk::{describe_reqwest_error, Notification};

/// 渠道级模板覆盖键（settings.json `templates`，键名为事件类型）。
pub(crate) const KNOWN_TEMPLATE_KINDS: [&str; 3] = ["任务完成", "错误告警", "人工介入"];

/// 飞书群机器人渠道：交互卡片固定 `msg_type: interactive` 信封，
/// POST 到自定义机器人 webhook。
pub(crate) struct FeishuChannel {
    client: reqwest::blocking::Client,
    webhook_url: String,
}

impl FeishuChannel {
    /// webhook 为空或客户端构建失败时返回 None（该渠道静默不可用）。
    pub fn new(webhook_url: &str) -> Option<Self> {
        if webhook_url.trim().is_empty() {
            return None;
        }
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .ok()?;
        Some(Self {
            client,
            webhook_url: webhook_url.to_string(),
        })
    }
}

impl NotifyChannel for FeishuChannel {
    fn name(&self) -> &str {
        "feishu"
    }

    /// 把中立通知渲染为飞书交互卡片后 POST 到群机器人 webhook。
    fn deliver(&self, notification: &Notification) -> Result<(), String> {
        let card = render_card(notification);
        let response = self
            .client
            .post(&self.webhook_url)
            .json(&envelope(&card))
            .send()
            .map_err(|error| describe_reqwest_error(&error))?;
        let status = response.status();
        if !status.is_success() {
            // 只报状态码：响应体可能回显请求内容，不进任何日志/卡片。
            return Err(format!("HTTP {status}"));
        }
        Ok(())
    }
}

/// 群机器人信封：交互卡片固定 `msg_type: interactive`。
pub(crate) fn envelope(card: &Value) -> Value {
    json!({ "msg_type": "interactive", "card": card })
}

// ---------------------------------------------------------------------------
// 卡片模板：同目录 templates/*.jsonc，`{{变量}}` 占位渲染。
// 模板缺失或解析失败时回退内置默认骨架，发送链路不受影响。
// ---------------------------------------------------------------------------

/// 按事件类型取模板文件名。
fn template_file(kind: &str) -> &'static str {
    match kind {
        "任务完成" => "task-completed.jsonc",
        "错误告警" => "error-alert.jsonc",
        "人工介入" => "human-input.jsonc",
        _ => "task-completed.jsonc",
    }
}

/// 内置默认卡片模板（与 OMP 版结构一致）；settings.json 的 `templates` 键可覆盖。
/// 变量：{{title}} {{status}} {{event}} {{model}} {{tool}} {{cwd}} {{summary}} {{timestamp}}。
const DEFAULT_TEMPLATE_TASK_COMPLETED: &str = r#"{
  "schema": "2.0",
  "header": {
    "template": "green",
    "title": { "tag": "plain_text", "content": "{{title}}" }
  },
  "body": {
    "elements": [
      { "tag": "markdown", "content": "**状态** {{status}}\n**事件** {{event}}\n**模型** {{model}}\n**工具** {{tool}}" },
      { "tag": "hr" },
      { "tag": "markdown", "content": "**工作目录** {{cwd}}" },
      { "tag": "hr" },
      { "tag": "markdown", "content": "**摘要**\n\n{{summary}}" },
      { "tag": "div", "text": { "tag": "lark_md", "content": "<font color=grey>rpi 通知 · {{timestamp}}</font>" } }
    ]
  }
}"#;

const DEFAULT_TEMPLATE_ERROR_ALERT: &str = r#"{
  "schema": "2.0",
  "header": {
    "template": "red",
    "title": { "tag": "plain_text", "content": "{{title}}" }
  },
  "body": {
    "elements": [
      { "tag": "markdown", "content": "**状态** {{status}}\n**事件** {{event}}\n**模型** {{model}}" },
      { "tag": "hr" },
      { "tag": "markdown", "content": "**工作目录** {{cwd}}" },
      { "tag": "hr" },
      { "tag": "markdown", "content": "{{summary}}" },
      { "tag": "div", "text": { "tag": "lark_md", "content": "<font color=grey>rpi 通知 · {{timestamp}}</font>" } }
    ]
  }
}"#;

const DEFAULT_TEMPLATE_HUMAN_INPUT: &str = r#"{
  "schema": "2.0",
  "header": {
    "template": "orange",
    "title": { "tag": "plain_text", "content": "{{title}}" }
  },
  "body": {
    "elements": [
      { "tag": "markdown", "content": "**状态** {{status}}\n**事件** {{event}}\n**模型** {{model}}\n**工具** {{tool}}" },
      { "tag": "hr" },
      { "tag": "markdown", "content": "**工作目录** {{cwd}}" },
      { "tag": "hr" },
      { "tag": "markdown", "content": "**问题摘要**\n\n{{summary}}" },
      { "tag": "div", "text": { "tag": "lark_md", "content": "<font color=grey>rpi 通知 · {{timestamp}}</font>" } }
    ]
  }
}"#;

/// 按类型取内置默认模板 JSON。
fn default_template(kind: &str) -> &'static str {
    match kind {
        "错误告警" => DEFAULT_TEMPLATE_ERROR_ALERT,
        "人工介入" => DEFAULT_TEMPLATE_HUMAN_INPUT,
        _ => DEFAULT_TEMPLATE_TASK_COMPLETED,
    }
}

/// 加载并渲染模板：优先 settings.json `templates` 覆盖，其次 templates/*.jsonc 文件，
/// 最后内置常量；任何解析失败回退内置。
fn render_card(notification: &Notification) -> Value {
    let kind = notification.kind.as_str();
    let source = crate::settings::Settings::channel_templates(kind)
        .or_else(|| load_template(kind))
        .unwrap_or_else(|| default_template(kind).to_string());
    match serde_json::from_str::<Value>(&strip_jsonc_comments(&source)) {
        Ok(template) => render_value(&template, &variables_map(notification)),
        Err(_) => fallback_card(notification),
    }
}

/// 读取动态库同目录 / 宿主 exe 目录旁的 templates/*.jsonc。
fn load_template(kind: &str) -> Option<String> {
    let path = template_path(kind)?;
    std::fs::read_to_string(path).ok()
}

/// 模板查找：exe 同目录 templates/ → exe 上一级 templates/（rpi install / dev 形态）。
fn template_path(kind: &str) -> Option<PathBuf> {
    let name = template_file(kind);
    let mut path = std::env::current_exe().ok()?;
    path.set_file_name("templates");
    path.push(name);
    if path.exists() {
        return Some(path);
    }
    path.pop();
    path.pop();
    path.push("templates");
    path.push(name);
    path.exists().then_some(path)
}

/// 去掉 JSONC 行注释（保守处理：仅移除不在字符串内的 // 注释）。
fn strip_jsonc_comments(source: &str) -> String {
    let mut output = String::with_capacity(source.len());
    let mut in_string = false;
    let mut chars = source.chars().peekable();
    while let Some(current) = chars.next() {
        if in_string {
            output.push(current);
            if current == '\\' {
                if let Some(next) = chars.next() {
                    output.push(next);
                }
            } else if current == '"' {
                in_string = false;
            }
            continue;
        }
        match current {
            '"' => {
                in_string = true;
                output.push(current);
            }
            '/' if chars.peek() == Some(&'/') => {
                // 行注释：吞到行尾。
                for skipped in chars.by_ref() {
                    if skipped == '\n' {
                        output.push('\n');
                        break;
                    }
                }
            }
            _ => output.push(current),
        }
    }
    output
}

/// 通知 → 占位符查找表。
fn variables_map(notification: &Notification) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("title".into(), json!(notification.title));
    map.insert("status".into(), json!(notification.status));
    map.insert("event".into(), json!(notification.event));
    map.insert("model".into(), json!(notification.model));
    map.insert("tool".into(), json!(notification.tool));
    map.insert("cwd".into(), json!(notification.cwd));
    map.insert("summary".into(), json!(notification.summary));
    map.insert("timestamp".into(), json!(notification.timestamp));
    map
}

/// 递归渲染：字符串里的 `{{key}}` 替换为变量值；未知变量替换为空串。
fn render_value(value: &Value, variables: &Map<String, Value>) -> Value {
    match value {
        Value::String(text) => Value::String(replace_placeholders(text, variables)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| render_value(item, variables))
                .collect(),
        ),
        Value::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, item)| (key.clone(), render_value(item, variables)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn replace_placeholders(text: &str, variables: &Map<String, Value>) -> String {
    let mut output = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'{' && index + 1 < bytes.len() && bytes[index + 1] == b'{' {
            if let Some(end) = text[index + 2..].find("}}") {
                let key = text[index + 2..index + 2 + end].trim();
                let rendered = variables
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                output.push_str(&rendered);
                index += 2 + end + 2;
                continue;
            }
        }
        let character = text[index..].chars().next().unwrap_or('{');
        output.push(character);
        index += character.len_utf8();
    }
    output
}

/// 模板缺失时的内置骨架（与 OMP 降级形态一致）。
fn fallback_card(notification: &Notification) -> Value {
    let color = match notification.kind.as_str() {
        "错误告警" => "red",
        "人工介入" => "orange",
        _ => "green",
    };
    json!({
        "schema": "2.0",
        "header": {
            "template": color,
            "title": { "tag": "plain_text", "content": notification.title }
        },
        "body": {
            "elements": [
                { "tag": "markdown", "content": format!("**工作目录** {}", notification.cwd) },
                { "tag": "hr" },
                { "tag": "markdown", "content": format!("**摘要**\n\n{}", notification.summary) },
                { "tag": "div", "text": {
                    "tag": "lark_md",
                    "content": format!("<font color=grey>rpi 通知 · {}</font>", notification.timestamp)
                } }
            ]
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(kind: &str) -> Notification {
        Notification {
            kind: kind.into(),
            title: format!("[{kind}] - C:\\dir"),
            status: "已完成".into(),
            event: kind.into(),
            model: String::new(),
            tool: String::new(),
            cwd: r"C:\demo\workspace".into(),
            summary: "**任务概述**\n内容一段".into(),
            timestamp: "2026-11-29 14:47:53".into(),
        }
    }

    #[test]
    fn placeholders_replace_known_keys_and_blank_unknown() {
        let mut map = Map::new();
        map.insert("title".into(), json!("标题"));
        let rendered = replace_placeholders("[{{title}}] {{missing}}", &map);
        assert_eq!(rendered, "[标题] ");
    }

    #[test]
    fn jsonc_comments_are_stripped_outside_strings() {
        let source = "{\n  // 注释\n  \"a\": \"字符串 // 不删\",\n  \"b\": 1\n}";
        let stripped = strip_jsonc_comments(source);
        let value: Value = serde_json::from_str(&stripped).expect("strip should keep valid JSON");
        assert_eq!(value.get("b"), Some(&json!(1)));
    }

    #[test]
    fn fallback_card_uses_color_by_kind() {
        let card = fallback_card(&sample("错误告警"));
        assert_eq!(card.pointer("/header/template"), Some(&json!("red")));
    }

    #[test]
    fn template_files_parse_as_jsonc() {
        for kind in KNOWN_TEMPLATE_KINDS {
            let Some(path) = template_path(kind) else {
                // 测试环境无 templates 目录时跳过（DLL 旁才会存在）。
                continue;
            };
            let source = std::fs::read_to_string(&path).expect("template readable");
            let value: Value = serde_json::from_str(&strip_jsonc_comments(&source))
                .unwrap_or_else(|error| panic!("{path:?}: {error}"));
            assert_eq!(value.get("schema"), Some(&json!("2.0")));
        }
    }

    #[test]
    fn envelope_uses_msg_type() {
        let body = serde_json::to_string(&envelope(&json!({"schema": "2.0"}))).unwrap();
        assert!(body.contains("\"msg_type\":\"interactive\""));
        assert!(body.contains("\"card\""));
    }

    #[test]
    fn feishu_channel_requires_webhook() {
        assert!(FeishuChannel::new("").is_none());
        assert!(FeishuChannel::new("   ").is_none());
    }

    /// 人工验证：向真实 webhook 发送测试卡片。运行：
    /// cargo test feishu_manual_deliver -- --ignored --nocapture
    /// webhook 取自 settings.json（本机配置）；无配置时跳过。
    #[test]
    #[ignore]
    fn feishu_manual_deliver() {
        let Some(url) = crate::settings::Settings::load()
            .channels
            .iter()
            .find(|c| c.kind == "feishu")
            .map(|c| c.webhook_url.clone())
            .filter(|u| !u.is_empty())
        else {
            eprintln!("未配置 feishu webhook，跳过人工测试");
            return;
        };
        let channel = FeishuChannel::new(&url).expect("channel");
        let notification = Notification {
            kind: "任务完成".into(),
            title: "[测试] - 渠道 SDK 分层验证".into(),
            status: "测试消息".into(),
            event: "ManualTest".into(),
            model: String::new(),
            tool: String::new(),
            cwd: std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            summary: "渠道 SDK 分层重构后的人工验证消息。收到即代表飞书链路正常。".into(),
            timestamp: "manual-test".into(),
        };
        channel.deliver(&notification).expect("deliver");
        println!("已投递测试卡片到 feishu webhook");
    }

    #[test]
    fn render_card_replaces_variables() {
        let card = render_card(&sample("任务完成"));
        let title = card
            .pointer("/header/title/content")
            .and_then(Value::as_str);
        assert_eq!(title, Some("[任务完成] - C:\\dir"));
        assert!(card.pointer("/body/elements").is_some());
    }
}
