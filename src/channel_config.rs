//! 渠道连接配置：settings 层与渠道工厂共用的数据结构。

/// 单个通知渠道实例的连接配置（已从 Settings 解析）。
#[derive(Clone, Debug)]
pub(crate) struct ChannelConfig {
    /// 渠道类型标识，如 "feishu"；未实现的类型在构建时告警并跳过。
    pub kind: String,
    /// 渠道是否启用。
    pub enabled: bool,
    /// 渠道连接凭据（webhook URL 等）；各渠道自行解读，不写日志。
    pub webhook_url: String,
}
