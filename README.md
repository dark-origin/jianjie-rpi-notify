# jianjie-rpi-notify

通知扩展（Rust cdylib）。订阅 rpi 运行事件，向群机器人 webhook 推送 IM 交互卡片
（当前内置飞书渠道，后续可扩展其他通知渠道）：

| 事件 | 触发 | 卡片 |
| --- | --- | --- |
| `AgentSettled` | 一轮任务完成 | 绿色「任务完成」，摘要为最近一条 assistant 正文 |
| `MessageEnd`（assistant，`stopReason=error/aborted/length`） | 回复异常终止 | 红色「错误告警」 |

## 构建

```sh
cargo build --release
# 产物：target/release/jianjie_rpi_notify.dll
```

## 配置

动态库同目录的 `rpi-notify-config.json`（缺失时全部走默认值）：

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

webhook URL 属机密，勿提交仓库；仅通过配置文件提供，不读环境变量。

webhook 未配置或 `enabled: false` 时扩展静默降级：注册照常完成，不发送任何请求。

## 行为约束

- 事件处理器只入队，HTTP 发送在独立线程执行；失败仅写 stderr，不阻塞宿主。
- 卡片与摘要内容按 `max_result_length` 截断；本扩展不做内容脱敏，敏感信息请勿让 agent 写入会话正文。
- 相同卡片在 `dedupe_ttl_secs` 窗口内不重复推送。

## LLM 摘要（默认关闭，需显式启用）

任务完成卡的摘要通过 OpenAI 兼容接口调用模型生成，属**数据外发行为**，默认关闭。

配置位置：`~/.rpi/agent/settings.json` 的 `rpiNotify.summarizer` 键，或插件同目录
`rpi-notify-config.json` 的 `summarizer` 键：

```json
{
  "summarizer": {
    "enabled": true,
    "provider": "zai",
    "model": "glm-5.3-flash",
    "max_tokens": 2048,
    "timeout_secs": 120,
    "max_context_chars": 16000,
    "prompt": "（可选，自定义提示词；缺省用内置四段式）"
  }
}
```

`provider` 为 `~/.rpi/agent/models.json` 中 providers 的键名，`model` 为该 provider
下 models 的 id（可含 `/`，如 `auto/glm-5.3-flash`）；凭据（baseUrl / apiKey）从
provider 读取。旧合并写法（`model` 写成 `provider/model`）仍兼容：自动拆分后按
provider 定位。

- **发送的数据**：本轮最后一条 assistant 正文（不做脱敏），按 `max_result_length` 限长后截取 `max_context_chars` 送入模型；凭据不发送，仅以 Bearer 头认证。
- **凭据来源**：运行时从 `~/.rpi/agent/models.json` 按 `model` ID 解析 provider 的 `baseUrl` 与 `apiKey`，不写入日志。
- **失败回退**：`enabled: false`、凭据缺失或请求失败时，卡片直推原文截断，并在卡片分区展示失败原因；错误仅写 stderr，不阻塞宿主。
