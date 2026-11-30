# jianjie-feishu-notify

飞书群机器人通知扩展（Rust cdylib）。订阅 rpi 运行事件并推送飞书交互卡片：

| 事件 | 触发 | 卡片 |
| --- | --- | --- |
| `AgentSettled` | 一轮任务完成 | 绿色「任务完成」，摘要为最近一条 assistant 正文 |
| `MessageEnd`（assistant，`stopReason=error/aborted/length`） | 回复异常终止 | 红色「错误告警」 |

## 构建

```sh
cargo build -p jianjie-feishu-notify --release
# 产物：target/release/jianjie_feishu_notify.dll
```

## 配置

动态库同目录的 `feishu-notify-config.json`（缺失时全部走默认值）：

```json
{
  "enabled": true,
  "webhook_url": "https://open.feishu.cn/open-apis/bot/v2/hook/xxx",
  "request_timeout_secs": 5,
  "dedupe_ttl_secs": 10,
  "alert_dedupe_secs": 600,
  "max_field_length": 240,
  "max_result_length": 4000
}
```

环境变量 `RPI_FEISHU_WEBHOOK_URL` 优先于配置文件（用于隔离验证）。webhook URL 属机密，勿提交仓库。

webhook 未配置或 `enabled: false` 时扩展静默降级：注册照常完成，不发送任何请求。

## 行为约束

- 事件处理器只入队，HTTP 发送在独立线程执行；失败仅写 stderr，不阻塞宿主。
- 卡片摘要经脱敏处理：`api_key` / `token` / `password` / `secret` / `authorization` 等键值替换为 `[redacted]`。
- 相同卡片在 `dedupe_ttl_secs` 窗口内不重复推送。
## LLM 摘要（默认关闭，需显式启用）

任务完成卡的摘要通过 OpenAI 兼容接口调用模型生成，属**数据外发行为**，默认关闭。

配置位置：`~/.rpi/agent/settings.json` 的 `rpiFeishuNotify.summarizer` 键，或插件同目录
`feishu-notify-config.json` 的 `summarizer` 键：

```json
{
  "summarizer": {
    "enabled": true,
    "model": "glm-5.3-flash",
    "max_tokens": 2048,
    "timeout_secs": 120,
    "max_context_chars": 16000,
    "prompt": "（可选，自定义提示词；缺省用内置四段式）",
    "prompt_file": "（可选，与 prompt 二选一）"
  }
}
```

- **发送的数据**：本轮最后一条 assistant 正文，先经脱敏（`api_key` / `token` / `password` 等键值替换为 `[redacted]`）并按 `max_result_length` 限长后再截取 `max_context_chars` 送入模型；凭据不发送，仅以 Bearer 头认证。
- **凭据来源**：运行时从 `~/.rpi/agent/models.json` 按 `model` ID 解析 provider 的 `baseUrl` 与 `apiKey`，不写入日志。
- **失败回退**：`enabled: false`、凭据缺失或请求失败时，卡片直推已脱敏的原文截断，并在卡片分区展示失败原因；错误仅写 stderr，不阻塞宿主。
