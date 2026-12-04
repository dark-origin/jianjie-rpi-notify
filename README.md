# jianjie-rpi-notify

通知扩展（Rust cdylib）。订阅 rpi 运行事件，向群机器人 webhook 推送 IM 交互卡片
（当前内置飞书渠道，后续可扩展其他通知渠道）：

| 事件 | 触发 | 卡片 |
| --- | --- | --- |
| `AgentSettled` | 一轮任务正常结束 | 绿色「任务完成」，摘要为最近一条 assistant 正文 |
| `AgentSettled` | 一轮任务以 `stopReason=error/aborted/length` 结束 | 红色「错误告警」，正文含完整模型错误（HTTP 状态 / 错误类型 / 错误信息 / 限额 / 工作区）＋ provider 原始响应 JSON ＋本轮已产生的输出 |

`MessageEnd` 只缓存本轮最终 assistant 消息的终态（正文、停止原因、`errorMessage`、模型），
卡片统一在 `AgentSettled` 出一次：同一轮不会出现「错误告警 + 任务完成」两条相互矛盾的通知，
重试过程中的失败尝试也不会单独告警。

发出错误告警后，紧跟的下一张「任务完成」卡若没有任何实际内容（摘要空或仅为占位文案），
则直接丢弃，不再推送。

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

## Changelog

### 0.2.0（2026-12-04）

- **错误告警携带完整模型错误**：从 `MessageEnd` 载荷的 `errorMessage` 提取 provider 错误原文，
  卡片展示 HTTP 状态 / 错误类型 / 错误信息 / 限额类型 / 工作区，并附原始响应 JSON
  （结构化解析失败时整体原文回退）。
- **结算统一出卡**：卡片只在 `AgentSettled` 发一次。`MessageEnd` 仅缓存本轮最终 assistant
  终态（正文 / `stopReason` / `errorMessage` / `model`）；无终态不出卡；重试中的失败尝试
  不再单独告警；同一轮不会出现「错误告警 + 任务完成」两条相互矛盾的通知。
- **告警后过滤**：发出错误告警后，下一张摘要为空或仅为占位文案的「任务完成」卡直接丢弃
  （标记按 owner+会话记录，5 分钟窗口；新一轮 `MessageEnd` 到达即清除）。
- **完成卡补齐模型字段**：卡片「模型」栏显示 `provider/model`（如 `opencode-go/gpt-6-luna`）。
- 新增回归测试覆盖错误提取、原始 JSON 保留、重复结算与告警标记生命周期（共 43 项）。

### 0.1.3（2026-11-30）

- 支持人工介入工具（`ask_user`）通知卡。
- summarizer 拆分 `provider` 与 `model` 配置项，修复含斜杠模型 ID 404。
