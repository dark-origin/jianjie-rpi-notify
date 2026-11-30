//! 通知渠道 SDK：与具体 IM 协议无关的通知模型与渠道契约。
//!
//! 事件层（notify.rs）只产出 [`Notification`] 中立消息；渠道实现把消息渲染成
//! 自家协议格式后投递。新增渠道只需实现 [`NotifyChannel`]，不触碰事件层。
//! 详见 docs/DEVELOPMENT.md。

/// 与渠道无关的通知消息：字段为业务语义，渲染由各渠道自行完成。
#[derive(Clone, Debug)]
pub(crate) struct Notification {
    /// 事件类型：任务完成 / 错误告警 / 人工介入；渠道用它选模板与配色。
    pub kind: String,
    /// 卡片标题（`[类型] - 会话` 形式，事件层已组装）。
    pub title: String,
    /// 状态短语（已完成 / 异常终止 / 摘要失败等）。
    pub status: String,
    /// 事件名（对齐 OMP 固定字段区）。
    pub event: String,
    /// 触发模型（可空）。
    pub model: String,
    /// 触发工具（可空）。
    pub tool: String,
    /// 会话工作目录。
    pub cwd: String,
    /// 正文/摘要（Markdown 纯文本；渠道决定如何呈现）。
    pub summary: String,
    /// 本地时间戳字符串。
    pub timestamp: String,
}

/// 通知渠道契约：把中立消息投递到一个目的地。
///
/// 实现约定（docs/DEVELOPMENT.md「新增通知渠道」）：
/// - `deliver` 在后台工作线程同步调用，失败返回 Err 由 worker 记 stderr，
///   不重试、不阻塞宿主。
/// - 错误信息不得包含 URL / 凭据；HTTP 错误复用 [`describe_reqwest_error`]。
/// - 自带超时；不做去重/摘要等业务判断（上游已完成）。
pub(crate) trait NotifyChannel: Send {
    /// 渠道显示名（日志与配置校验用），如 "feishu"。
    fn name(&self) -> &str;

    /// 投递一条中立通知。返回 Err 时由工作线程记日志，不重试。
    fn deliver(&self, notification: &Notification) -> Result<(), String>;
}

/// 折叠空白并按字符上限截断（加省略号）。
pub(crate) fn clip(value: &str, limit: usize) -> String {
    // 保留换行结构（Markdown 分段依赖它），仅折叠行内连续空白。
    let text: String = value
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("\n");
    if text.chars().count() <= limit {
        return text;
    }
    let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 描述 reqwest 错误但剥离 URL 与请求体：webhook 凭据在 URL 中，绝不入日志。
pub(crate) fn describe_reqwest_error(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        return "请求超时".into();
    }
    if error.is_connect() {
        return "连接失败".into();
    }
    if let Some(status) = error.status() {
        return format!("HTTP {status}");
    }
    if error.is_body() || error.is_decode() {
        return "响应解析失败".into();
    }
    "请求失败".into()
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
    fn clip_truncates_multiline_content() {
        let text = "api_key: sk-123\ntoken = abc123\n普通: 保留";
        let output = clip(text, 200);
        assert!(output.contains("api_key: sk-123"), "{output}");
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
