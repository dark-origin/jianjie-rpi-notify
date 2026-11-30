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
    /// 通知渠道列表（settings.json `channels` 键）；空时回退旧 webhook_url 单飞书渠道。
    pub channels: Vec<crate::channel_config::ChannelConfig>,
    /// 旧版兼容：群机器人 webhook 地址；`channels` 缺失时作为唯一飞书渠道。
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
    /// 凭据与 endpoint 所属 provider（models.json providers 的键名）。
    /// 空串时兼容旧写法：`model` 用 `provider/model` 形式或裸名自动匹配。
    pub provider: String,
    /// 摘要模型 ID（models.json 中该 provider 下 models 的 id）。
    pub model: String,
    /// 摘要输出 token 上限。
    pub max_tokens: u32,
    /// 单次摘要请求超时。
    pub timeout: Duration,
    /// 送入摘要的上下文字符上限（保留开头与末尾）。
    pub max_context_chars: usize,
    /// 请求 API 时用的模型名：`provider/model` 配置剥离 provider 前缀后的裸名。
    /// 卡片展示/日志仍用完整 model 字段；此字段仅用于 chat/completions 请求体。
    pub api_model: String,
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
            provider: "zai".into(),
            model: "glm-5.3-flash".into(),
            max_tokens: 2_048,
            timeout: Duration::from_secs(120),
            max_context_chars: 16_000,
            api_model: String::new(),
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
            channels: Vec::new(),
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

/// 已加载模板覆盖的全局快照：渠道渲染时读取（Settings 本体不随 sender 克隆到渠道）。
static LAST_TEMPLATES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<String, String>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(Default::default()));

/// 敏感字段的安全 Debug 输出：webhook_url / api_key / base_url 不入日志。
impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("enabled", &self.enabled)
            .field("webhook_url", &"[redacted]")
            .field(
                "channels",
                &self
                    .channels
                    .iter()
                    .map(|c| (c.kind.as_str(), c.enabled))
                    .collect::<Vec<_>>(),
            )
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
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("max_tokens", &self.max_tokens)
            .field("timeout", &self.timeout)
            .field("max_context_chars", &self.max_context_chars)
            .field("api_model", &self.api_model)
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
    /// 通知渠道列表；未提供时回退旧 webhook_url 单飞书渠道。
    #[serde(default)]
    channels: Option<Vec<FileChannel>>,
}

/// 单个通知渠道的文件配置形态。
#[derive(Default, Clone, Deserialize)]
struct FileChannel {
    /// 渠道类型：feishu（当前唯一）；其他值构建时告警并跳过。
    #[serde(default)]
    kind: Option<String>,
    /// 渠道开关；默认启用。
    #[serde(default)]
    enabled: Option<bool>,
    /// 渠道连接凭据（webhook URL）。
    #[serde(default)]
    webhook_url: Option<String>,
}

#[derive(Default, Clone, Deserialize)]
struct FileSummarizer {
    #[serde(default)]
    enabled: Option<bool>,
    /// provider 键名；显式配置时 model 即裸模型 ID（推荐写法）。
    #[serde(default)]
    provider: Option<String>,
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
        *LAST_TEMPLATES.lock().unwrap_or_else(|p| p.into_inner()) = settings.templates.clone();
        settings
    }

    /// 秒数转 Duration：None 或 0 回退默认值（0 会让请求无超时、去重失效）。
    fn positive_secs(secs: Option<u64>, default: u64) -> Duration {
        Duration::from_secs(match secs {
            Some(v) if v > 0 => v,
            _ => default,
        })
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
        // 超时/去重窗口：显式 0 会让 reqwest 变成无超时、去重完全失效，回退默认值。
        self.request_timeout = Self::positive_secs(file.request_timeout_secs, 30);
        self.dedupe_ttl = Self::positive_secs(file.dedupe_ttl_secs, 10);
        self.alert_dedupe = Self::positive_secs(file.alert_dedupe_secs, 600);
        self.max_field_length = file.max_field_length.unwrap_or(self.max_field_length);
        self.max_result_length = file.max_result_length.unwrap_or(self.max_result_length);
        // 渠道列表：显式 channels 优先；缺失时回退旧 webhook_url 单飞书渠道。
        if let Some(file_channels) = &file.channels {
            self.channels = file_channels
                .iter()
                .map(|c| crate::channel_config::ChannelConfig {
                    kind: c.kind.clone().unwrap_or_else(|| "feishu".into()),
                    enabled: c.enabled.unwrap_or(true),
                    webhook_url: c
                        .webhook_url
                        .clone()
                        .map(|url| url.trim().to_string())
                        .unwrap_or_default(),
                })
                .collect();
        } else {
            // 旧配置形态：webhook_url 直接作为唯一飞书渠道。
            self.channels = vec![crate::channel_config::ChannelConfig {
                kind: "feishu".into(),
                enabled: true,
                webhook_url: self.webhook_url.clone(),
            }];
        }
        if let Some(templates) = &file.templates {
            // 键名须精确匹配事件类型（任务完成/错误告警/人工介入）；拼错的键静默不生效，提示定位。
            const KNOWN: [&str; 3] = crate::channels::KNOWN_TEMPLATE_KINDS;
            for key in templates.keys() {
                if !KNOWN.contains(&key.as_str()) {
                    eprintln!(
                        "[rpi-notify] templates 键 “{key}” 不匹配任何事件类型（可选：{KNOWN:?}），该模板不会生效"
                    );
                }
            }
            self.templates.extend(templates.clone());
        }
        let Some(sum) = &file.summarizer else {
            return;
        };
        let s = &mut self.summarizer;
        s.enabled = sum.enabled.unwrap_or(s.enabled);
        if let Some(provider) = &sum.provider {
            s.provider = provider.trim().to_string().to_string();
        }
        if let Some(model) = &sum.model {
            // model 不再承担 provider 前缀职责：provider/model 合并写法在 resolve 时兼容。
            s.model = model.clone();
        }
        s.max_tokens = sum.max_tokens.unwrap_or(s.max_tokens);
        s.timeout = Self::positive_secs(sum.timeout_secs, 120);
        s.max_context_chars = sum.max_context_chars.unwrap_or(s.max_context_chars);
        // prompt 仅从配置内联读取；缺失时用内置默认。
        if let Some(text) = &sum.prompt {
            s.prompt = text.clone();
        }
    }

    /// 从 rpi 的 models.json 解析摘要模型的 endpoint 与 key。
    /// `provider` 显式配置时 model 即裸 ID（推荐）；provider 缺失时兼容旧
    /// `provider/model` 合并写法与裸名遍历。找不到时禁用摘要，回退原文。
    fn resolve_summarizer_credentials(&mut self) {
        let mut provider = self.summarizer.provider.clone();
        let mut model = self.summarizer.model.clone();
        // 兼容旧合并写法：model 含 "/" 且未显式配 provider 时拆出 provider。
        if provider.is_empty() {
            if let Some((split_provider, bare)) = model.split_once('/') {
                if provider_exists(split_provider) {
                    provider = split_provider.to_string();
                    model = bare.to_string();
                }
            }
        }
        let Some((base_url, api_key, api_model)) = lookup_model_credentials(&provider, &model)
        else {
            self.summarizer.enabled = false;
            return;
        };
        let merged_display = provider.is_empty() || self.summarizer.model.contains('/');
        self.summarizer.provider = provider.clone();
        // 合并写法来源：展示统一为 provider/model；显式 provider 时 model 保持裸 ID。
        self.summarizer.model = if merged_display {
            format!("{provider}/{model}")
        } else {
            model
        };
        self.summarizer.base_url = base_url;
        self.summarizer.api_key = api_key;
        self.summarizer.api_model = api_model;
    }

    /// 读取插件目录旁的 config.json；缺失或解析失败返回 None。
    fn read_file() -> Option<FileSettings> {
        let path = config_path()?;
        let source = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&source).ok()
    }

    /// 渠道渲染时读取事件类型对应的模板覆盖文本；缺失返回 None。
    /// 模板内容是渠道协议格式（如飞书卡片 JSONC），由渠道自行解析。
    pub fn channel_templates(kind: &str) -> Option<String> {
        LAST_TEMPLATES
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(kind)
            .cloned()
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

/// 在 rpi 的 models.json 中查找摘要模型的 endpoint 与 key。
/// `provider` 非空时按键定位、`model` 即该 provider 下的完整模型 ID；
/// `provider` 为空时遍历全部 provider 按 model id 匹配。找不到返回 None。
fn lookup_model_credentials(provider: &str, model: &str) -> Option<(String, String, String)> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    lookup_model_credentials_in(std::path::Path::new(&home), provider, model)
}

/// 按指定 home 目录查找，便于测试注入临时 models.json。
fn lookup_model_credentials_in(
    home: &std::path::Path,
    provider: &str,
    model: &str,
) -> Option<(String, String, String)> {
    let path = home.join(".rpi/agent/models.json");
    let source = std::fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&source).ok()?;
    let providers = value.get("providers")?.as_object()?;

    // 显式 provider：直接定位，model 即该 provider 下的完整 ID（可含 "/"）。
    if !provider.is_empty() {
        match providers.get(provider) {
            Some(found) => return credentials_for(found, model),
            None => eprintln!("[rpi-notify] models.json 无 provider “{provider}”"),
        }
        return None;
    }

    // 未配 provider：遍历全部 provider 按 model id 匹配（兼容旧行为）。
    for found in providers.values() {
        if let Some(credentials) = credentials_for(found, model) {
            return Some(credentials);
        }
    }
    None
}

/// 判断 models.json 是否存在指定 provider 键（合并写法拆分前的校验）。
fn provider_exists(provider: &str) -> bool {
    let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) else {
        return false;
    };
    let path = std::path::Path::new(&home).join(".rpi/agent/models.json");
    let Ok(source) = std::fs::read_to_string(path) else {
        return false;
    };
    serde_json::from_str::<Value>(&source)
        .ok()
        .and_then(|value| {
            value
                .get("providers")?
                .as_object()?
                .contains_key(provider)
                .then_some(())
        })
        .is_some()
}

/// 在单个 provider 配置中查模型，命中则返回 (baseUrl, apiKey, 裸模型名)。
fn credentials_for(provider: &Value, model_id: &str) -> Option<(String, String, String)> {
    let base = provider.get("baseUrl")?.as_str()?;
    let key = provider
        .get("apiKey")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let models = provider.get("models")?.as_array()?;
    models
        .iter()
        .any(|m| m.get("id").and_then(Value::as_str) == Some(model_id))
        .then(|| {
            (
                base.trim().trim_end_matches('/').to_owned(),
                key.to_owned(),
                model_id.to_owned(),
            )
        })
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
        assert_eq!(s.provider, "zai");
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
    fn lookup_credentials_supports_provider_prefix() {
        // 测试不依赖本机 models.json：写入临时目录后用可注入 home 的内部函数验证。
        let dir = std::env::temp_dir().join(format!("rpi-notify-test-{}", std::process::id()));
        let rpi_dir = dir.join(".rpi/agent");
        std::fs::create_dir_all(&rpi_dir).unwrap();
        std::fs::write(
            rpi_dir.join("models.json"),
            r#"{"providers":{"zai":{"baseUrl":"https://open.bigmodel.cn/api/paas/v4","apiKey":"test-key","models":[{"id":"glm-5.3-flash"}]}}}"#,
        )
        .unwrap();
        // 推荐：显式 provider + 裸模型 ID。
        let found = lookup_model_credentials_in(&dir, "zai", "glm-5.3-flash");
        assert!(found.is_some(), "provider+model 显式形式应能解析");
        let (base, _key, api_model) = found.unwrap();
        assert!(!base.is_empty());
        assert!(base.starts_with("https://"), "{base}");
        // api_model 必须是裸名（API 请求体用）。
        assert_eq!(api_model, "glm-5.3-flash");
        // 模型 ID 含 "/" 时在显式 provider 下完整匹配。
        std::fs::write(
            dir.join(".rpi/agent/models.json"),
            r#"{"providers":{"magpie":{"baseUrl":"https://m.example/v1","apiKey":"k","models":[{"id":"auto/glm-5.3-flash"}]}}}"#,
        )
        .unwrap();
        let found = lookup_model_credentials_in(&dir, "magpie", "auto/glm-5.3-flash");
        assert!(found.is_some(), "含斜杠的模型 ID 应完整匹配");
        assert_eq!(found.unwrap().2, "auto/glm-5.3-flash");
        // 裸名兼容路径也应命中（provider 为空时遍历；恢复 zai 数据供匹配）。
        std::fs::write(
            rpi_dir.join("models.json"),
            r#"{"providers":{"zai":{"baseUrl":"https://open.bigmodel.cn/api/paas/v4","apiKey":"test-key","models":[{"id":"glm-5.3-flash"}]}}}"#,
        )
        .unwrap();
        assert!(lookup_model_credentials_in(&dir, "", "glm-5.3-flash").is_some());
        // 不存在的 provider 应返回 None。
        assert!(lookup_model_credentials_in(&dir, "no-such-provider", "glm-5.3-flash").is_none());
        let _ = std::fs::remove_dir_all(&dir);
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
