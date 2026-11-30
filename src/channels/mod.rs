//! 渠道注册与工厂：把配置转换为渠道实例列表。
//!
//! 共用契约与工具在 [`crate::sdk`]；本模块只做「配置 → 渠道实例」的装配。
//! 新增渠道：在 `channels/` 下新建实现文件，在此注册 `mod` 与 match 分支。
//! 详见 docs/DEVELOPMENT.md。

mod feishu;

pub(crate) use feishu::KNOWN_TEMPLATE_KINDS;

use crate::channel_config::ChannelConfig;
pub(crate) use crate::sdk::NotifyChannel;

/// 根据配置构建可用渠道列表；未启用的渠道被跳过。
/// 已启用的渠道全部构建失败时返回空列表（调用方视为通知整体降级）。
pub(crate) fn build_channels(configs: &[ChannelConfig]) -> Vec<Box<dyn NotifyChannel>> {
    let mut channels: Vec<Box<dyn NotifyChannel>> = Vec::new();
    for config in configs {
        if !config.enabled {
            continue;
        }
        match config.kind.as_str() {
            "feishu" => match feishu::FeishuChannel::new(&config.webhook_url) {
                Some(channel) => channels.push(Box::new(channel)),
                None => eprintln!(
                    "[rpi-notify] feishu 渠道构建失败（webhook 未配置或客户端初始化失败）"
                ),
            },
            other => {
                // 未知渠道：配置先行、实现未跟上时给出定位提示。
                eprintln!("[rpi-notify] 未知通知渠道 “{other}”，已跳过（当前支持：feishu）");
            }
        }
    }
    channels
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel_config::ChannelConfig;

    #[test]
    fn build_channels_skips_disabled_and_unknown() {
        let configs = vec![
            ChannelConfig {
                kind: "feishu".into(),
                enabled: false,
                webhook_url: "https://hook/x".into(),
            },
            ChannelConfig {
                kind: "dingtalk".into(),
                enabled: true,
                webhook_url: "https://hook/y".into(),
            },
            ChannelConfig {
                kind: "feishu".into(),
                enabled: true,
                webhook_url: "https://hook/z".into(),
            },
        ];
        let channels = build_channels(&configs);
        assert_eq!(channels.len(), 1, "禁用与未知渠道应被跳过");
        assert_eq!(channels[0].name(), "feishu");
    }
}
