# 通知扩展接口文档

版本：0.3.0（错误告警重构 + 结算统一出卡）

## 1. 对外行为接口（0.3.0）

| 项 | 说明 |
|---|---|
| 订阅事件 | `AgentSettled`（卡投递：任务完成 / 错误告警）、`MessageEnd`（仅缓存本轮最后一条 assistant 终态：正文、`stopReason`、`errorMessage`、`model`） |
| 出卡规则 | 结算时无缓存终态则不出任何卡；终态 `stopReason=error/aborted/length` 出错误告警，否则出任务完成。同一轮最多一张卡；重试中的失败尝试不单独告警 |
| 错误告警正文 | 先报 `停止原因`，再从 `errorMessage` 拆出 `HTTP 状态` / `错误类型` / `错误信息` / 限额与工作区，并附 provider 原始响应 JSON（结构化解析失败则原文回退） |
| 告警后过滤 | 发出错误告警后，下一张摘要是空或占位的「任务完成」卡直接丢弃（标记按 `(owner, 会话)` 记录，5 分钟窗口；新一轮 `MessageEnd` 到达即清除） |
| 卡片渲染 | `templates/*.jsonc`，键 `任务完成` / `错误告警` / `人工介入`；缺失回退内置骨架 |
| 去重 | 稳定键 = 事件类型 + 会话 + 正文摘要；窗口 `dedupe_ttl_secs`（告警用 `alert_dedupe_secs`） |
| LLM 摘要 | OpenAI 兼容 endpoint，模型 `provider/model` 形式；失败回退原文并分区展示原因 |
| 降级策略 | 总开关关闭 / 无可用渠道 → 注册照常完成，处理器静默跳过；渠道发送失败只记 stderr |

## 2. SDK：渠道抽象接口（`src/sdk.rs` + `src/channels/`）

### 2.1 中立消息模型 `Notification`

```rust
pub(crate) struct Notification {
    pub kind: String,       // 任务完成 / 错误告警 / 人工介入
    pub title: String,      // "[类型] - 会话" 形式
    pub status: String,     // 已完成 / 异常终止 / 摘要失败 …
    pub event: String,      // 事件名（AgentSettled / MessageEnd）
    pub model: String,      // 触发模型，可空
    pub tool: String,       // 触发工具，可空
    pub cwd: String,        // 会话工作目录
    pub summary: String,    // Markdown 正文/摘要
    pub timestamp: String,  // 本地时间字符串
}
```

事件层只产出此模型；各渠道把它渲染成自家协议格式。

### 2.2 渠道契约 `NotifyChannel`

```rust
pub(crate) trait NotifyChannel: Send {
    /// 渠道显示名（日志与配置校验用），如 "feishu"。
    fn name(&self) -> &str;
    /// 投递一条中立通知。Err 由 worker 记 stderr；实现内自带超时，错误不含凭据。
    fn deliver(&self, notification: &Notification) -> Result<(), String>;
}
```

### 2.3 渠道工厂（`src/channels/mod.rs`）

```rust
// 位于 src/channels/mod.rs
pub(crate) fn build_channels(configs: &[ChannelConfig]) -> Vec<Box<dyn NotifyChannel>>
```

`ChannelConfig { kind, enabled, webhook_url }`（`src/channel_config.rs`）；enabled=false 跳过，未知 kind 告警并跳过。

### 2.4 已实现渠道

| kind | 实现文件 | 投递格式 |
|---|---|---|
| `feishu` | `channels/feishu.rs` | 飞书交互卡片（schema 2.0，`msg_type:"interactive"` 信封）；模板支持 settings `templates` 覆盖与 `templates/*.jsonc` 文件 |

### 2.5 SDK 共用工具（`src/sdk.rs`）

| 符号 | 用途 |
|---|---|
| `sdk::clip` | 折叠空白并限长（Markdown 分段保留换行） |
| `sdk::describe_reqwest_error` | reqwest 错误脱敏（剥 URL/请求体） |

## 3. 配置接口（`rpiNotify` 键）

### 3.1 新配置：`channels` 数组（多渠道）

```jsonc
{
  "rpiNotify": {
    "enabled": true,
    // 渠道列表：同一条卡片会投递到全部启用的渠道
    "channels": [
      {
        "kind": "feishu",              // 渠道类型；未知类型启动时告警并跳过
        "enabled": true,               // 渠道级开关，默认 true
        "webhook_url": "https://open.feishu.cn/open-apis/bot/v2/hook/xxxx"
      }
      // 未来渠道在此追加，如 {"kind": "dingtalk", "webhook_url": "..."}
    ],
    "summarizer": { /* 同旧版，略 */ }
  }
}
```

### 3.2 旧配置兼容

`channels` 缺失时，`webhook_url` 自动映射为单个启用状态的 `feishu` 渠道——旧配置无需任何改动即继续工作。两者同时存在时 `channels` 优先，`webhook_url` 忽略。

### 3.3 其余配置项（不变）

| 键 | 默认 | 说明 |
|---|---|---|
| `enabled` | `true` | 总开关 |
| `request_timeout_secs` | `30` | 单渠道请求超时（0 回退默认） |
| `dedupe_ttl_secs` | `10` | 去重窗口 |
| `alert_dedupe_secs` | `600` | 错误告警去重窗口 |
| `max_field_length` | `240` | 卡片单字段限长 |
| `max_result_length` | `8000` | 摘要正文限长 |
| `summarizer.provider` | `zai` | 凭据所属 provider（models.json providers 键名） |
| `summarizer.model` | `glm-5.3-flash` | 该 provider 下的模型 ID；旧 `provider/model` 合并写法兼容 |
| `summarizer.*` | 见 README | 摘要输出上限/超时/提示词等 |

## 4. Rust 模块布局

```
src/
├── lib.rs            注册生命周期（Registration、shutdown 清理）
├── sdk.rs            渠道 SDK：Notification 中立消息、NotifyChannel trait、clip/错误脱敏
├── channels/
│   ├── mod.rs        渠道注册与工厂（build_channels）
│   └── feishu.rs     飞书专属：卡片模板渲染 + 信封 + webhook 投递
├── notify.rs         事件处理器、队列 Sender、去重、LLM 摘要、worker
├── settings.rs       配置加载（settings.json > config.json > 默认）、models.json 凭据解析
├── channel_config.rs ChannelConfig 结构（settings 与渠道工厂共用）
└── lifecycle.rs      C ABI 清理入口
```

## 5. 内部函数速查（跨模块可见）

| 符号 | 位置 | 用途 |
|---|---|---|
| `channels::build_channels` | channels/mod.rs | 配置 → 渠道实例列表 |
| `channels::KNOWN_TEMPLATE_KINDS` | channels/mod.rs（re-export 自 feishu） | 模板覆盖键名校验（settings 用） |
| `settings::Settings::channel_templates` | settings.rs | 渠道读取事件类型对应的模板覆盖文本 |
| `sdk::{Notification, NotifyChannel}` | sdk.rs | 中立消息模型与渠道契约 |
| `sdk::{clip, describe_reqwest_error}` | sdk.rs | 限长与错误脱敏 |
| `notify::Sender::{start, send, send_summary, stop, join}` | notify.rs | 事件处理器入口与生命周期 |
| `notify::clear_cache_for_owner` | notify.rs | shutdown 清理正文缓存 |
| `notify::registrations` | notify.rs | 事件订阅清单（注册与测试共用） |
