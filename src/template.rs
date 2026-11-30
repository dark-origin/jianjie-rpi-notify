//! 卡片模板：同目录 `templates/*.jsonc`，`{{变量}}` 占位渲染。
//!
//! 模板缺失或解析失败时回退内置默认骨架，发送链路不受影响。
use serde_json::{json, Map, Value};
use std::path::PathBuf;

/// 模板变量集：与 OMP 版字段命名对齐。
pub(crate) struct TemplateVariables {
    pub title: String,
    pub status: String,
    pub event: String,
    pub model: String,
    pub tool: String,
    pub cwd: String,
    pub summary: String,
    pub timestamp: String,
}

/// 按事件类型取模板文件名。
pub(crate) fn template_file(kind: &str) -> &'static str {
    match kind {
        "任务完成" => "task-completed.jsonc",
        "错误告警" => "error-alert.jsonc",
        "人工介入" => "human-input.jsonc",
        _ => "task-completed.jsonc",
    }
}

/// 内置默认卡片模板（与 OMP 版结构一致）；settings.json 的 `templates` 键可覆盖。
/// 变量：{{title}} {{status}} {{event}} {{model}} {{tool}} {{cwd}} {{summary}} {{timestamp}}。
pub(crate) const DEFAULT_TEMPLATE_TASK_COMPLETED: &str = r#"{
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

pub(crate) const DEFAULT_TEMPLATE_ERROR_ALERT: &str = r#"{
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

pub(crate) const DEFAULT_TEMPLATE_HUMAN_INPUT: &str = r#"{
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
pub(crate) fn default_template(kind: &str) -> &'static str {
    match kind {
        "错误告警" => DEFAULT_TEMPLATE_ERROR_ALERT,
        "人工介入" => DEFAULT_TEMPLATE_HUMAN_INPUT,
        _ => DEFAULT_TEMPLATE_TASK_COMPLETED,
    }
}

/// 加载并渲染模板：优先 settings.json `templates` 覆盖，其次 templates/*.jsonc 文件，
/// 最后内置常量；任何解析失败回退内置。
pub(crate) fn render_card(
    kind: &str,
    variables: &TemplateVariables,
    settings: &crate::settings::Settings,
) -> Value {
    let source = settings
        .templates
        .get(kind)
        .cloned()
        .or_else(|| load_template(kind))
        .unwrap_or_else(|| default_template(kind).to_string());
    match serde_json::from_str::<Value>(&strip_jsonc_comments(&source)) {
        Ok(template) => render_value(&template, &variables_map(variables)),
        Err(_) => fallback_card(kind, variables),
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

/// 变量集 → 占位符查找表。
fn variables_map(variables: &TemplateVariables) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("title".into(), json!(variables.title));
    map.insert("status".into(), json!(variables.status));
    map.insert("event".into(), json!(variables.event));
    map.insert("model".into(), json!(variables.model));
    map.insert("tool".into(), json!(variables.tool));
    map.insert("cwd".into(), json!(variables.cwd));
    map.insert("summary".into(), json!(variables.summary));
    map.insert("timestamp".into(), json!(variables.timestamp));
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
fn fallback_card(kind: &str, variables: &TemplateVariables) -> Value {
    let color = match kind {
        "错误告警" => "red",
        "人工介入" => "orange",
        _ => "green",
    };
    json!({
        "schema": "2.0",
        "header": {
            "template": color,
            "title": { "tag": "plain_text", "content": variables.title }
        },
        "body": {
            "elements": [
                { "tag": "markdown", "content": format!("**工作目录** {}", variables.cwd) },
                { "tag": "hr" },
                { "tag": "markdown", "content": format!("**摘要**\n\n{}", variables.summary) },
                { "tag": "div", "text": {
                    "tag": "lark_md",
                    "content": format!("<font color=grey>rpi 通知 · {}</font>", variables.timestamp)
                } }
            ]
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let variables = TemplateVariables {
            title: "t".into(),
            status: "s".into(),
            event: "e".into(),
            model: "m".into(),
            tool: String::new(),
            cwd: "c".into(),
            summary: "x".into(),
            timestamp: "ts".into(),
        };
        let card = fallback_card("错误告警", &variables);
        assert_eq!(card.pointer("/header/template"), Some(&json!("red")));
    }

    #[test]
    fn template_files_parse_as_jsonc() {
        for kind in ["任务完成", "错误告警", "人工介入"] {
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
}

#[cfg(test)]
mod dump_tests {
    use super::*;

    #[test]
    fn dump_rendered_task_completed() {
        let variables = TemplateVariables {
            title: r"[任务完成·摘要] - C:\dir".into(),
            status: "已完成".into(),
            event: "任务完成".into(),
            model: String::new(),
            tool: String::new(),
            cwd: r"C:\Users\n0tf0\.rpi\rpi-extension-local".into(),
            summary: "**任务概述**\n内容一段\n\n**主要工作**\n内容二段".into(),
            timestamp: "2026-11-29 14:47:53".into(),
        };
        let settings = crate::settings::Settings::default();
        let card = render_card("任务完成", &variables, &settings);
        let body = serde_json::json!({ "msg_type": "interactive", "card": card });
        println!("DUMP{}", body);
    }
}
