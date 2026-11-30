//! 配置加载：全局 settings.json 的 rpiNotify 键优先，其次插件目录旁的 config.json。
//!
//! webhook URL 属机密，只存于配置文件，不写日志、不读环境变量。
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

/// 全部配置项；解析失败逐项回退默认值，扩展照常启动。
/// 手动实现 Debug：webhook_url / api_key / base_url 不入日志。
#[derive(Clone)]
pub(crate) struct Settings {
    /// 总开关；false 时所有通知静默。
    pub enabled: bool,
    /// 群机器人 webhook 地址；空串表示未配置，直接跳过发送。
    pub webhook_url: String,
    /// webhook 请求超时。
    pub request_timeout: Duration,
    /// 相同事件的去重窗口。
    pub dedupe_ttl: Duration,
    /// 同一错误文本的红色告警去重窗口。
    pub alert_dedupe: Duration,
    /// 卡片单字段最大长度（字符）。
    pub max_field_length: usize,
    /// 任务完成摘要最大长度（字符）。
    pub max_result_length: usize,
    /// LLM 摘要配置；disabled 或 provider 缺失时回退直推原文。
    pub summarizer: Summarizer,
    /// 卡片模板覆盖（settings.json `templates` 键，键名为事件类型；空/缺失用内置常量）。
    pub templates: std::collections::BTreeMap<String, String>,
}

/// LLM 摘要配置：模型凭据来自 rpi 的 models.json，模型名可覆盖。
#[derive(Clone)]
pub(crate) struct Summarizer {
    /// 是否启用摘要；false 时任务完成卡直推原文截断。
    pub enabled: bool,
    /// 摘要模型 ID（models.json provider 下的 model id）。
    pub model: String,
    /// 摘要输出 token 上限。
    pub max_tokens: u32,
    /// 单次摘要请求超时。
    pub timeout: Duration,
    /// 送入摘要的上下文字符上限（保留开头与末尾）。
    pub max_context_chars: usize,
    /// 解析出的 OpenAI 兼容 endpoint（…/v4，不含 /chat/completions）。
    pub base_url: String,
    /// 解析出的 API key；不写日志。
    pub api_key: String,
    /// 摘要系统提示词；空串用内置默认。
    pub prompt: String,
}

/// 内置默认摘要提示词（对齐 OMP 版：固定四段结构；用加粗而非 ## 标题，
/// 因 IM 卡片 2.0 markdown 组件不支持 # 级标题）。
pub(crate) const DEFAULT_SUMMARY_PROMPT: &str = "你是开发会话的总结助手。根据给定的执行记录，输出四段摘要，每段以加粗小节名开头：\n**任务概述**\n**主要工作**\n**结果与产出**\n**注意事项**\n只输出这四段，不要寒暄，不要复述执行记录。";

impl Default for Summarizer {
    fn default() -> Self {
        Self {
            // 默认关闭：摘要属外发行为，需显式启用。
            enabled: false,
            model: "glm-5.3-flash".into(),
            max_tokens: 2_048,
            timeout: Duration::from_secs(120),
            max_context_chars: 16_000,
            base_url: String::new(),
            api_key: String::new(),
            prompt: String::new(),
        }
    }
}

impl Summarizer {
    /// 生效中的系统提示词：配置值优先，否则内置默认。
    pub fn effective_prompt(&self) -> &str {
        let trimmed = self.prompt.trim();
        if trimmed.is_empty() {
            DEFAULT_SUMMARY_PROMPT
        } else {
            trimmed
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            webhook_url: String::new(),
            request_timeout: Duration::from_secs(30),
            dedupe_ttl: Duration::from_secs(10),
            alert_dedupe: Duration::from_secs(600),
            max_field_length: 240,
            max_result_length: 8_000,
            summarizer: Summarizer::default(),
            templates: Default::default(),
        }
    }
}

/// 敏感字段的安全 Debug 输出：webhook_url / api_key / base_url 不入日志。
impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("enabled", &self.enabled)
            .field("webhook_url", &"[redacted]")
            .field("request_timeout", &self.request_timeout)
            .field("dedupe_ttl", &self.dedupe_ttl)
            .field("alert_dedupe", &self.alert_dedupe)
            .field("max_field_length", &self.max_field_length)
            .field("max_result_length", &self.max_result_length)
            .field("summarizer", &self.summarizer)
            .field("templates_keys", &self.templates.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// 手动实现 Debug：api_key / base_url 不入日志。
impl std::fmt::Debug for Summarizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Summarizer")
            .field("enabled", &self.enabled)
            .field("model", &self.model)
            .field("max_tokens", &self.max_tokens)
            .field("timeout", &self.timeout)
            .field("max_context_chars", &self.max_context_chars)
            .field("base_url", &"[redacted]")
            .field("api_key", &"[redacted]")
            .field("prompt", &self.prompt)
            .finish()
    }
}

/// config.json / settings.json 键共用的文件结构；缺失字段逐项回退默认值。
#[derive(Default, Clone, Deserialize)]
struct FileSettings {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    webhook_url: Option<String>,
    #[serde(default)]
    request_timeout_secs: Option<u64>,
    #[serde(default)]
    dedupe_ttl_secs: Option<u64>,
    #[serde(default)]
    alert_dedupe_secs: Option<u64>,
    #[serde(default)]
    max_field_length: Option<usize>,
    #[serde(default)]
    max_result_length: Option<usize>,
    #[serde(default)]
    summarizer: Option<FileSummarizer>,
    #[serde(default)]
    templates: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Default, Clone, Deserialize)]
struct FileSummarizer {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    max_tokens: Option<u32>,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)]
    max_context_chars: Option<usize>,
    #[serde(default)]
    prompt: Option<String>,
}

impl Settings {
    /// 配置来源优先级（高→低）：settings.json 键 > DLL 旁 config.json > 默认值。
    /// settings.json 键 `rpiNotify` 是 rpi 官方统一配置方式；config.json 保留兼容。
    /// 不读环境变量，避免凭据经由进程环境泄露。
    pub fn load() -> Self {
        let mut settings = Self::default();
        // 1) DLL 旁 config.json（兼容旧部署形态）。
        if let Some(file) = Self::read_file() {
            settings.apply_file(&file);
        }
        // 2) 全局 settings.json 的 rpiNotify 键（官方统一配置方式，覆盖前者）。
        if let Some(file) = Self::read_settings_key() {
            settings.apply_file(&file);
        }
        settings.resolve_summarizer_credentials();
        settings
    }

    /// 将文件配置叠加到当前值上（仅覆盖显式提供的字段）。
    fn apply_file(&mut self, file: &FileSettings) {
        self.enabled = file.enabled.unwrap_or(self.enabled);
        self.webhook_url = file
            .webhook_url
            .clone()
            .map(|url| url.trim().to_string())
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| self.webhook_url.clone());
        self.request_timeout = Duration::from_secs(file.request_timeout_secs.unwrap_or(30));
        self.dedupe_ttl = Duration::from_secs(file.dedupe_ttl_secs.unwrap_or(10));
        self.alert_dedupe = Duration::from_secs(file.alert_dedupe_secs.unwrap_or(600));
        self.max_field_length = file.max_field_length.unwrap_or(self.max_field_length);
        self.max_result_length = file.max_result_length.unwrap_or(self.max_result_length);
        if let Some(templates) = &file.templates {
            self.templates.extend(templates.clone());
        }
        let Some(sum) = &file.summarizer else {
            return;
        };
        let s = &mut self.summarizer;
        s.enabled = sum.enabled.unwrap_or(s.enabled);
        if let Some(model) = &sum.model {
            s.model = model.clone();
        }
        s.max_tokens = sum.max_tokens.unwrap_or(s.max_tokens);
        s.timeout = Duration::from_secs(sum.timeout_secs.unwrap_or(120));
        s.max_context_chars = sum.max_context_chars.unwrap_or(s.max_context_chars);
        // prompt 仅从配置内联读取；缺失时用内置默认。
        if let Some(text) = &sum.prompt {
            s.prompt = text.clone();
        }
    }

    /// 从 rpi 的 models.json 解析摘要模型的 endpoint 与 key。
    /// 找不到 provider/model 时保持空串：发送侧视为摘要不可用，回退原文。
    fn resolve_summarizer_credentials(&mut self) {
        let Some((base_url, api_key)) = lookup_model_credentials(&self.summarizer.model) else {
            self.summarizer.enabled = false;
            return;
        };
        self.summarizer.base_url = base_url;
        self.summarizer.api_key = api_key;
    }

    /// 读取插件目录旁的 config.json；缺失或解析失败返回 None。
    fn read_file() -> Option<FileSettings> {
        let path = config_path()?;
        let source = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&source).ok()
    }

    /// 读取全局 settings.json 的 `rpiNotify` 键（官方统一配置方式）。
    fn read_settings_key() -> Option<FileSettings> {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
        let path = std::path::Path::new(&home).join(".rpi/agent/settings.json");
        let source = std::fs::read_to_string(path).ok()?;
        let value: Value = serde_json::from_str(&source).ok()?;
        let section = value.get("rpiNotify")?;
        serde_json::from_value(section.clone()).ok()
    }
}

/// 在 rpi 的 models.json 中按模型 ID 查找 OpenAI 兼容 endpoint 与 key。
/// 兼容 providers 为对象（id → 配置）的当前格式；找不到返回 None。
fn lookup_model_credentials(model_id: &str) -> Option<(String, String)> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let path = std::path::Path::new(&home).join(".rpi/agent/models.json");
    let source = std::fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&source).ok()?;
    let providers = value.get("providers")?.as_object()?;
    for provider in providers.values() {
        let base = provider.get("baseUrl")?.as_str()?;
        let key = provider
            .get("apiKey")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let models = provider.get("models")?.as_array()?;
        if models
            .iter()
            .any(|m| m.get("id").and_then(Value::as_str) == Some(model_id))
        {
            return Some((
                base.trim().trim_end_matches('/').to_string(),
                key.to_string(),
            ));
        }
    }
    None
}

/// 插件自身的动态库路径 → 同目录 config.json。
fn config_path() -> Option<PathBuf> {
    let mut path = std::env::current_exe().ok()?;
    // 安装形态下动态库与宿主同目录；配置文件允许放在该目录旁。
    path.set_file_name("rpi-notify-config.json");
    if path.exists() {
        return Some(path);
    }
    // 回退：宿主可执行文件目录上一级的 config.json（rpi install 的扩展目录形态）。
    path.pop();
    path.set_file_name("rpi-notify-config.json");
    path.exists().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let settings = Settings::default();
        assert!(settings.enabled);
        assert!(settings.webhook_url.is_empty());
        assert_eq!(settings.max_field_length, 240);
    }

    #[test]
    fn summarizer_defaults_reference_flash_model() {
        let s = Summarizer::default();
        assert!(!s.enabled);
        assert_eq!(s.model, "glm-5.3-flash");
        assert!(s.base_url.is_empty());
        // 空提示词回退内置默认。
        assert_eq!(s.effective_prompt(), DEFAULT_SUMMARY_PROMPT);
        let custom = Summarizer {
            prompt: " 自定义 ".into(),
            ..s
        };
        assert_eq!(custom.effective_prompt(), "自定义");
    }

    #[test]
    fn debug_output_never_contains_secrets() {
        let settings = Settings {
            webhook_url: "https://hook/SECRET-TOKEN".into(),
            summarizer: Summarizer {
                base_url: "https://api.example.com/v4".into(),
                api_key: "sk-VERY-SECRET".into(),
                ..Summarizer::default()
            },
            ..Settings::default()
        };
        let text = format!("{settings:?}");
        assert!(!text.contains("SECRET-TOKEN"), "{text}");
        assert!(!text.contains("VERY-SECRET"), "{text}");
        assert!(!text.contains("example.com"), "{text}");
        assert!(text.contains("[redacted]"));
    }
}
