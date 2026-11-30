# 通知渠道开发文档

面向后续维护者：说明通知发送的分层设计、新增通知渠道的步骤，以及各层职责边界。

## 1. 分层架构

```
事件处理器（notify.rs，event_handler! 宏）
    │  只做文本抽取、缓存、组装 Notification 中立消息、入队
    ▼
Sender（notify.rs）
    │  有界队列（容量 16）+ 后台工作线程；去重窗口、LLM 摘要在此层
    ▼
sdk.rs：Notification 中立消息模型 + NotifyChannel trait   ← 渠道抽象边界（SDK 层）
    │  deliver(&Notification) -> Result<(), String>
    ▼
channels/（各渠道一个文件）
    ├── mod.rs     渠道注册与工厂（配置 → 渠道实例）
    └── feishu.rs  飞书专属：卡片模板渲染 + msg_type 信封 + webhook 投递
```

各层职责：

| 层 | 职责 | 禁止事项 |
|---|---|---|
| 事件处理器 | 抽取 assistant 正文、组装 `Notification`、计算去重键、入队 | 不做 HTTP、不感知渠道协议 |
| Sender / worker | 队列、去重（`dedupe_ttl`/`alert_dedupe`）、LLM 摘要、逐渠道投递 | 不解析具体渠道协议 |
| `sdk::Notification` | 中立消息模型（kind/title/status/event/model/tool/cwd/summary/timestamp） | 不含任何 IM 协议字段 |
| 渠道实现 | 把 `Notification` 渲染成自家协议格式并投递 | 不做去重/摘要等业务判断 |

关键约束（新渠道实现必须遵守）：

- `deliver` 在后台工作线程**同步**调用，失败返回 `Err`，由 worker 记 stderr，**不重试、不阻塞宿主**。
- 错误信息**不得包含 webhook URL 或凭据**；HTTP 错误复用 `sdk::describe_reqwest_error`。
- HTTP 响应体可能回显请求内容，失败时只报状态码（`HTTP {status}`），响应体不进任何日志。
- 渠道客户端必须设置超时。
- 渠道专属协议细节（模板、信封、字段格式）**只放在渠道文件内**，禁止上移到 sdk/notify。

## 2. 配置流

配置来源优先级（高→低）：全局 `~/.rpi/agent/settings.json` 的 `rpiNotify` 键 > DLL 旁 `rpi-notify-config.json` > 默认值。

```
FileSettings.channels: Option<Vec<FileChannel>>
        │  显式 channels 优先
        │  缺失时回退：webhook_url → 单个 feishu 渠道（旧配置兼容）
        ▼
Settings.channels: Vec<ChannelConfig> { kind, enabled, webhook_url }
        ▼
channels::build_channels(&configs) -> Vec<Box<dyn NotifyChannel>>
        │  enabled=false 跳过；未知 kind 告警并跳过；全部失败 → Sender 返回 None（整体降级）
        ▼
worker 循环内逐渠道 deliver
```

## 3. 新增通知渠道（步骤）

以钉钉（`dingtalk`）为例：

1. **定义配置**：`settings.rs` 无需改动——`FileChannel` 的 `kind`/`enabled`/`webhook_url` 已泛化；若渠道需要额外凭据（如 token/secret），在 `FileChannel` 加 `Option<T>` 字段并透传进 `ChannelConfig`（新增字段注意 Debug 脱敏）。
2. **实现 trait**：在 `channels/` 下新建 `dingtalk.rs`，把 `Notification` 渲染成钉钉消息格式后投递：

   ```rust
   pub(crate) struct DingtalkChannel { /* client + 凭据 */ }

   impl DingtalkChannel {
       pub fn new(webhook_url: &str) -> Option<Self> { /* 凭据无效返回 None */ }
   }

   impl NotifyChannel for DingtalkChannel {
       fn name(&self) -> &str { "dingtalk" }
       fn deliver(&self, notification: &Notification) -> Result<(), String> {
           // 按钉钉协议包装 notification 并 POST；脱敏错误；带超时
       }
   }
   ```

3. **注册工厂**：在 `channels/mod.rs` 顶部加 `mod dingtalk;`，在 `build_channels` 的 `match config.kind.as_str()` 增加 `"dingtalk" => ...` 分支。
4. **测试**：至少覆盖——凭据缺失返回 `None`、`build_channels` 能产出该渠道、错误信息不含凭据（参照 `sdk::tests::reqwest_error_description_hides_url` 用回环地址触发真实失败）。
5. **文档**：更新 `docs/INTERFACE.md` 的渠道表与配置示例。

不需要改动的部分：事件处理器、Sender/worker、去重、摘要、sdk 模型——渠道层之前的一切对新渠道透明。

## 4. SDK 契约（接口稳定承诺）

`sdk.rs`（`Notification` + `NotifyChannel`）是渠道层的唯一抽象边界。只要两者签名不变，worker、去重、摘要逻辑无需感知新渠道。若未来需要：

- **渠道级开关/优先级**：扩展 `ChannelConfig`，工厂按序构建即得投递顺序。
- **按事件类型路由**（如告警只进某渠道）：在 worker 投递循环处按 `queued.kind` 过滤，trait 不变。
- **渠道级重试**：在 `deliver` 实现内部做，worker 保持「失败即记日志」语义。
- **新消息字段**：`Notification` 加字段属破坏性变更，全部渠道实现需同步处理；优先用现有 `summary` 承载组合内容。
