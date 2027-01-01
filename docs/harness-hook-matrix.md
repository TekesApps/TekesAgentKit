# 六种 Harness 的 Hooks 能力核对

2027-01-01 · [统一契约](unified-hooks.md) · [推演](hooks-p0-scenarios.md) · [#204](https://github.com/TekesApps/TekesAgentKit/issues/204)。**产品范围只有 Kernel、Pi、DSH。** 其余三者只用来检查契约假设，未排接入、依赖、适配器或发布工作。

[AgentKit 内部边界](agentkit-endpoint-boundaries.md) · [端点逐项补齐计划](hook-gap-plan.md)

**阶段安排。** 先按[Kernel 原生 Hooks 设计](https://github.com/TekesApps/TekesKernel/blob/docs/p0-agent-workflows/docs/native-hooks.md)和[Native 透传边界](agentkit-endpoint-boundaries.md#native)验证独立 Kernel 与 AgentKit 的一致性。Pi、DSH 保持现有兼容，新增补偿暂缓。下面的组件和跨端场景用于评估需求，主线通过后再决定是否需要 WorkspaceKit、WorkflowKit、ReviewKit 或其他组件。

## 结论与证据等级

CLI 是启动入口。接口语义取决于启动的是单次结构化输出、双向协议、嵌入式 SDK，还是有权限在执行前作决定的原生扩展。stdout 上一个叫 start 的事件也可能只代表预检。将它当成可以阻断的通知，会同时误报执行状态与授权强度。

- **现有映射**按本仓 [06efe20d](https://github.com/TekesApps/TekesAgentKit/tree/06efe20df641ab5175c6cc530c69ed450f177a5c) 和本轮候选源码核对，详见[端点矩阵](session-endpoints.md)。已有公开端点不自动具备提案中的新接口。
- **原生可选**按引擎源码、已发布包及原生文档核对。存在扩展点不代表相关扩展已加载、AgentKit 已桥接或故障行为已验证。
- **调研**取官方当前文档与能取得的本机帮助。未启动模型、注册扩展、向用户会话发命令或执行真实工具。线上文档可能领先本机。未证实项保持 unknown，不能据此向应用公布能力。

| 样本 | 观察来源与恢复边界 | 原生执行前的决定 | 不能从左栏推出 |
|---|---|---|---|
| Kernel | 在线 journal、固定上界、瞬时预览、actionable。文件独立读取按公开清单覆盖 | 授权 profile 的 format 1 pre。format 2 另管生命周期 | 文件读者能干预、审批流覆盖全部调用、子历史可写 |
| Pi | 每会话 RPC 进程、原生事件和当前 leaf 的祖先链 | 扩展 tool_call 可阻止或改变输入 | RPC 工具进度等于已执行、所有命令均受该扩展约束、持久游标 |
| DSH | Remote 的 follow/page、事件与实时帧，审批按本 client 关联 | Host 插件 tools/pre-execute。Remote 仅能答交给自己的请求 | 连接到 Remote 就能装策略、改参数或拥有所有子会话 |
| Codex · 调研 | exec JSONL，App Server 另有 thread/turn/item 生命周期 | 已配置 Hooks 与特定 server request | 所有 item 都需客户批准、进程退出即可证明具体效果 |
| Claude Code · 调研 | print stream-json、恢复会话、SDK 消息 | 设置或 SDK PreToolUse。权限回调另有触发条件 | canUseTool 覆盖所有工具、任一流可充当重放日志 |
| Antigravity · 调研 | agy headless 流、会话 ID 和步骤更新。SDK 是另一种运行环境 | 配置的 PreToolUse；普通用户/工作区脚本故障可放行 | 能接管桌面现有会话、Hook 总能阻断、step 是持久游标 |

<a id="kernel"></a>
## Kernel

以 [96338ef5](https://github.com/TekesApps/TekesKernel/tree/96338ef551aba0404c12f85bb0484f9f027a82eb) 及本轮候选核对。[公开端点](https://github.com/TekesApps/TekesKernel/blob/96338ef551aba0404c12f85bb0484f9f027a82eb/spec/session-endpoint.md)提供请求相关性、权威流和历史边界。用 rpcId 核对投递，按原生范围处理 durable 与 transient，审批检查原目标和 revision。可读取有界 child 的历史，不能据此单独续写或取消。完整文件目录与安全读取仍属[独立设计 #192](https://github.com/TekesApps/TekesKernel/issues/192)。

| 原生机制 | 核对依据 | 统一含义 |
|---|---|---|
| 受信指令快照 | [worker/tool_calls.rs](https://github.com/TekesApps/TekesKernel/blob/96338ef551aba0404c12f85bb0484f9f027a82eb/crates/worker/src/tool_calls.rs) 的 frozen_hook_bindings 筛选已授权来源和 format 1 | 不能从用户配置文件存在推断当前 worker 已采用 |
| 工具 pre / post | [hook.rs](https://github.com/TekesApps/TekesKernel/blob/96338ef551aba0404c12f85bb0484f9f027a82eb/crates/tools/src/hook.rs) 和 [pipeline.rs](https://github.com/TekesApps/TekesKernel/blob/96338ef551aba0404c12f85bb0484f9f027a82eb/crates/tools/src/pipeline.rs) | pre 可 allow、deny、mutate、ask。保留 tool_call，变换记录 effective_execution。post 可附注或扣留返回结果。Open 与 Closed 分别协商，扣留不能撤销副作用 |
| 生命周期 format 2 | [事件枚举](https://github.com/TekesApps/TekesKernel/blob/96338ef551aba0404c12f85bb0484f9f027a82eb/crates/tools/src/lifecycle_hook.rs) 和 [worker 调用](https://github.com/TekesApps/TekesKernel/blob/96338ef551aba0404c12f85bb0484f9f027a82eb/crates/worker/src/lifecycle_hooks.rs) | turn.before 是前置通知，context.prepare 才可补充上下文，context.before_compact 是压缩前通知。tool.completed、turn.settled 分别观察 ToolResult、Settle。崩溃窗口可能重投，按 event_id 去重 |

AgentKit 当前可消费端点事实和待答请求。上述进程钩子由 Kernel 自己拥有，不等于外部订阅者能返回同步决定。tool_execution_started 在调用 backend 之前写入，只能证明派发进入该边界。离线观察与在线监听看到同一事件应合并来源，不能补跑原生 hooks。原生程序不依赖本库也能运行。

<a id="pi"></a>
## Pi

核对 [Pi 1.12.0 发布包](https://registry.npmjs.org/@earendil-works/pi-coding-agent/1.12.0) 随包 docs/extensions.md、dist/core/extensions/runner.js 和 dist/modes/rpc/rpc-mode.js。另见[上游类型](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/src/core/extensions/types.ts)、[本仓适配器](../crates/endpoint-pi/src/lib.rs)及[已有扩展](../integrations/pi-a2ui/index.mjs)。

- RPC 的 prompt、steer、abort、get_state、get_entries 和 extension_ui_request 各有目的。根据 leafId / parentId 重建当前分支。agent_start、agent_settled、message_end、session_switch 等触发刷新。1.12.0 的 agent-session.js 发出 compaction_start / compaction_end，当前专项刷新条件仍匹配 auto_compaction_end。其他事件可经 native-event 透传，但专项刷新未对齐，见 [A12](hook-gap-plan.md#pi)。提交前保存 pending，ACK 后 accepted，重连缺 ACK 不自动发送。回答绑定原进程，请求退出后作废。
- `agent_end` 后可有重试、压缩或排队任务。`agent_settled` 更适合映射 run.idle，不能直接映射业务成功。`tool_execution_start` 在预检就可出现，映射 tool.requested。未知工具或无效参数可能绕过 tool_call，阻止或中断后可无 tool_result 而有带错误的 tool_execution_end。
- 扩展可在 before_agent_start 增补材料、在 tool_call 阻止或修改输入、在 tool_result 调整结果。后续扩展仍可能改变输入。当前 A2UI 扩展使用上下文入口，不能当作通用授权桥。1.12.0 已加载的 tool_call 处理者抛错会阻断该调用，普通 RPC bash 另走 user_bash。不能推导出缺少扩展、超时或其他进程也受保护。子运行按已安装受管扩展的目录与归属协商，不能假设裸 RPC 有同样能力。

<a id="dsh"></a>
## DSH

核对 [Remote 适配器](../crates/endpoint-dsh/src/lib.rs)、[版本探针](dsh-runtime-probe.md)、[现有系统提示插件](../integrations/dsh-a2ui/index.mjs)以及上游[架构](https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/architecture.md)和[插件示例](https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/cookbook/extension-cookbook.md)。

- 已有 Remote 用 requestId 关联提交。follow/page 展开 packed rows，按原生 seq 和边界回读。assistant-stream 以 revision/index 校验，缺口重新同步。`$events` 的 waterfall 只把 approval/request 与 user-questions/request 放进相应待答通道，按 clientId、eventId 和 agent 归属回复。cancel 使等待失效。观察目录的客户端不能代答。
- Host 内 `agent/pre-step`、`agent/turn-stopping` 与已提交的 turn/start、turn/end 属于不同阶段。停止前回调不能替代结算。`tools/pre-execute` 的决定可为 allow、deny、cancel、ask。`tools/post-execute` 可处理返回内容、值或反馈。0.4.0-alpha.1 的参数在策略前已深度冻结，pre 决定明确排除输入改写。允许后还可有单向拒绝的 ToolGuard。tools/execute 是可短路的包装层，单凭进入此层不能证明工具体已经运行。已有 A2UI 插件注册 systemPrompt.section，版本路由也不证明拦截器已安装。
- 可对已核实父子归属的目标按目录继续或取消。普通 fork 没有临时 discard 保证。外部 Host 未声明插件、版本或权限时只使用已有 Remote 能力，不能修改其 profile 来满足组件要求。

| 发布包源码复核 | 范围 |
|---|---|
| dsh-tools [0.2.1-rc.2](https://registry.npmjs.org/@deepseek-ai/dsh-tools/0.2.1-rc.2)、[0.2.2-rc.1](https://registry.npmjs.org/@deepseek-ai/dsh-tools/0.2.2-rc.1)、[0.3.0-rc.4](https://registry.npmjs.org/@deepseek-ai/dsh-tools/0.3.0-rc.4) | 核实 tools/pre-execute、tools/post-execute 名称和入口。未假定旧版完整类型相同 |
| dsh-tools [0.3.0-rc.5](https://registry.npmjs.org/@deepseek-ai/dsh-tools/0.3.0-rc.5)、[0.4.0-alpha.1](https://registry.npmjs.org/@deepseek-ai/dsh-tools/0.4.0-alpha.1) | src/events.ts、src/contracts.ts 的 waterfall 和决策形状 |
| dsh-agent-loop [0.3.0-rc.5](https://registry.npmjs.org/@deepseek-ai/dsh-agent-loop/0.3.0-rc.5)、[0.4.0-alpha.1](https://registry.npmjs.org/@deepseek-ai/dsh-agent-loop/0.4.0-alpha.1) | src/agent.ts、lib/index.js 的步骤、结算与实时流顺序 |

以上 npm 样本均以发布元数据的 SHA-512 完整性值核对压缩包后只读检查。包内有入口与部署后故障行为分别验收。Pi、DSH 均保持上游源码不变。

<a id="research"></a>
## 外部样本仅用于检验契约

### Codex

本机 codex-cli 0.164.0 的帮助可见 exec --json、resume、app-server。官方[非交互模式](https://developers.openai.com/codex/noninteractive/)用 JSONL 表达 thread、turn、item。对一次运行可从明确的 completed/failed 识别结算，不能把 stdout 关闭当成成功。[App Server](https://developers.openai.com/codex/app-server/) 提供双向线程管理、turn/start、turn/interrupt、通知和部分命令或文件变更的 requestApproval。特定批准请求映射 interaction，不能替代所有工具的 pre。若比较长期控制能力，App Server 比一次 exec 输出提供更多证据。

[原生 Hooks](https://developers.openai.com/codex/hooks/)独立配置。明确拒绝可能阻止动作，但 PreToolUse 错误、超时或无效响应可能仍放行。**设计约束**是把能返回 deny 与故障时一定拒绝分列。

### Claude Code

本机 2.1.278 帮助可见 -p、--input-format、--output-format stream-json、--include-partial-messages、--resume。按[CLI 参考](https://code.claude.com/docs/en/cli-reference)区分单次结果、流帧、部分消息和会话恢复。按[原生 Hooks](https://code.claude.com/docs/en/hooks)与[Agent SDK](https://code.claude.com/docs/en/agent-sdk/hooks)区分 PreToolUse 决定、更新输入和后置反馈。具体事件和失败行为依赖版本、配置及 SDK。

[canUseTool](https://code.claude.com/docs/en/agent-sdk/user-input) 位于权限检查链内，先前规则可能已经允许或拒绝。**设计约束**是列出可见调用子集，分别声明权限问答与执行前干预，不能只根据回调名称认定可强制只读。

### Antigravity

本机发现桌面 App 2.43.1，PATH 未找到独立 agy。以下为文档核对。[Headless CLI](https://antigravity.google/docs/cli/headless/) 支持 agy -p 和 json / stream-json。init 给出 conversation_id，step_update 是增量，最终 result 汇总。step_index 不能当作可跨重启重放的游标。[Hooks](https://antigravity.google/docs/hooks/)有 SessionStart、PreToolUse、PostToolUse 等，支持配置决定和覆盖输出。用户或工作区 hooks.json 的执行错误可能放行。

[Python SDK](https://antigravity.google/docs/sdk/overview/) 能嵌入运行循环。桌面既有会话的 Agent API、CLI 派生的进程和 SDK 内运行的实例分别辨认。本次未调用桌面 Agent API，也未验证三条路径能共享现有会话。**设计约束**是身份必须带实例及来源，CLI 输出和 SDK 功能不得推导为桌面控制权。

## 共同集合怎么取

1. 严格共有的最小服务由调用方保证：描述能力、关联自己的请求、报告本地派发及可见的结果或未知。旁观来源甚至没有派发。不能承诺六端都有同一种原生阻断 Hook。
2. 共享语义按需出现：会话和运行边界、流和消息、工具意图及结果、交互、用量和子运行。保留来源、覆盖范围及粒度。未报告的事实保持缺省。
3. 只有实际提供者能承担的能力单独声明：输入改写、上下文注入、最终权限约束、历史补读、逐项取消、独立只读与回执查询。组件依赖具体保证，不能要求所有适配器实现一个虚假的全功能接口。
