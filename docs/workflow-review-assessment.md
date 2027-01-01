# 从一次实施与复核判断 WorkflowKit 和 ReviewKit 是否必要

**设计复评，未实施。** [P0 总览](p0-component-boundaries.md) · [运行操作 #199](https://github.com/TekesApps/TekesAgentKit/issues/199) · [审阅 #200](https://github.com/TekesApps/TekesAgentKit/issues/200) · [协作 #202](https://github.com/TekesApps/TekesAgentKit/issues/202) · [Hooks #204](https://github.com/TekesApps/TekesAgentKit/issues/204)

**结论。** 当前无需把 WorkflowKit 或 ReviewKit 做成独立框架、crate 或仓库。通常的实施、人工交接、查看差异、带批注追问，都能基于现有 AgentKit 组合。完整 P0 还要求关闭客户端后恢复跨运行决定，以及对指定版本作可核对的接收。保留这两项职责，按需在 AgentKit 内补小范围的无 UI 操作。它们不进入每个 Session，也不要求普通对话创建新文件。

## 判断方法和证据

1. 同一会话的事实能否从原端查询或重放。如果能，复用原端。现有 Hooks 有观察、决定、显式动作、查询与恢复能力。收到事件本身没有派发授权。
2. 能否把用户意图直接表达成已有的目标、会话动作、选区或反馈。如果能，复用现有契约。需要展示时才使用展示层。
3. 关掉第一个客户端后，另一个客户端是否必须知道某个原端未记录的决定。如果必须，先查已有权威来源。确有缺口才保存最小记录。记录的存在本身不要求建立框架。

核对基线为本地 Kernel `4832f2b6ee33` 和 AgentKit `9b6003cb5708`。沿用[上次 Native 对照](https://github.com/TekesApps/TekesAgentKit/issues/204)的事件证据，另查候选 `crates/session/src/hooks.rs` 的 act、query 和 recover，以及下列源码。表内“直接”指已有 SessionHooks API，“组合”需要其他现有接口或显式调用者操作，“缺口”指原 P0 仍需新增逻辑或执行端保证。本轮为源码与契约复评，未运行完整产品链路，未外推到 Pi、DSH。

<a id="workflow"></a>
## 1　Workflow 的最小范围

| 用户要做什么 | 现有入口和边界 | 判定 |
|---|---|---|
| 发起任务、跟踪排队、继续、停止原运行 | `act` 提供 SessionCreate、SessionPrompt、SessionUpdateQueue、SessionCancel 等。以 dispatch.resolved、run.*、turn.settled 核对执行。取消请求仍需查终态 | 直接 |
| 观察委派、查子运行历史、处理等待与用量 | child.changed、interaction.*、usage.reported，按能力 query Subagents、BoundedChildHistory、PendingInteractions、Usage。Native 有界 child 无独立 prompt / cancel 权限 | 直接，限原端能力 |
| 控制本次提交或工具调用 | dispatch.prepare / guard 对已绑定的请求做准入检查，tool.beforeExecute 可按协商决定。一个决定点只有一个有效决定者。不能靠事后观察阻止已发生的动作 | 直接，条件由调用者提供 |
| 保持一个目标多轮推进、暂停及恢复 | [Kernel goals.v1](https://github.com/TekesApps/TekesKernel/blob/docs/p0-agent-workflows/spec/session-endpoint.md#goals) 每会话一个目标，按 revision 修改。复用 [GoalFacts](../crates/presentation/src/goal.rs) 与[现有目标操作](../crates/web/src/goals.rs)。读取展示不会驱动执行 | 组合，无需自建任务引擎 |
| 人工指定另一位 Agent 审查，再手工发回意见 | 明确选择已获授权的材料、模型与新根会话，再分别创建、发送、查看。可配置受限 execution。不能只凭新会话或角色名承诺独立与只读 | 组合，无需编排器 |
| 同一任务跨会话自动交接、失败后返工、重启继续或停派 | 两次原生运行都存在，仍无法知道它们是否属于同一次委派、上一轮是否已发、是否允许自动发下一步 | 缺口，按需补跨运行关联与意图核对 |
| 多角色共享硬预算、持续强制只读、保证停派后在途队列不执行 | usage 是已知用量，guard 是某次检查。上下文追加无法裁剪继承历史，工具检查也不覆盖所有外部路径 | 缺口，须有执行端强制保证。独立 Kit 也不能补造 |

**最小新增记录只服务受管交接。** 若现有外部任务系统已保存关系，使用其公开引用。否则由可选协作逻辑记录目标和条件版本、角色与原端引用、尝试、下一步意图键、目标及输入摘要、停派版本、结果引用。仅有跨运行限额时才记录预留和结算依据。每次明确派发前以预期版本取得唯一执行权，先存意图再发送。收到重复通知只查原结果。停止先禁止后续派发，再针对可控运行取消。缺授权、身份或费用上界时保持人工路径。

**特别注意恢复。** 当前 `HookQuerySubject::Operation` 查询的是本运行时内存中的回执。进程重启后要查原端有证据的请求、历史或原生操作，不能把所有提示的 operationId 当作可持久查询的外部 operationKey。查不到时保留待核。没有常驻执行者时不承诺自动继续。

<a id="review"></a>
## 2　Review 的最小范围

| 用户要做什么 | 现有入口和边界 | 判定 |
|---|---|---|
| 发现可阅读的回答、工具和操作结果 | message.committed、turn.settled、tool.resolved、operation.changed，结合历史、文件和原生事实查询。消息和资产引用仅是材料线索 | 直接 |
| 查看轮次修改、Git Diff 或产物 | 复用[工作区服务](../crates/contract/src/workspace.rs)的 TurnChanges、GitDiff 和[既有审阅绑定](../ui/bindings/src/workspace.rs)。会话文件按可用权限读取。无 UI 消费者直接调用底层接口 | 组合，无需新审阅运行时 |
| 针对具体文本或文档片段提出意见 | [ArtifactSelectionReference](../crates/contract/src/artifact_selection.rs) 核对文档、版本、摘要、字段和 UTF-16 范围，返回 Exact、Stale 或 Unavailable。材料快照由来源提供。用 [ComposerAnnotation](../crates/contract/src/annotations.rs) 和[编译入口](../crates/presentation/src/annotations.rs)组成一次明确的定向提示 | 组合，发送前重查原版本和目标 |
| 给某条回复打分或写备注 | [消息反馈](https://github.com/TekesApps/TekesKernel/blob/docs/p0-agent-workflows/spec/session-endpoint.md#message-feedback)按消息版本写入。它不会成为模型输入。需要 Agent 修改时另行显式发送批注 | 组合，评分不能代替返工或接收 |
| 批注删除行、区分旧侧与新侧、保留跨版本问题 | 已有文档选区不能独自表达 Git 树、路径、diff 版本和侧别。按需扩展现有定位与批注契约。变更后保留旧定位，不按相似文本自动重绑 | 缺口，局部扩展即可 |
| 确认同一提交下具体哪次构建通过、谁接收，以及哪些条件需要重验 | 文件摘要、退出码和运行结算均无法表示人工决定。若有现成的构建、检查或评审系统，引用其版本和结果 | 缺口，按需补候选、证据关联与接收记录 |

**不能把正常轮次结束当成独立复核。** 候选 [validation_runtime.rs](https://github.com/TekesApps/TekesKernel/blob/docs/p0-agent-workflows/crates/worker/src/validation_runtime.rs#L868-L887) 中新的根回答直接 settle。只有已经进入旧验证循环的轮次继续原流程。历史 `validationOutcome` 按原范围展示，不能据此宣布新候选已验收。当前也没有通用 `artifact.created` 保证。

**最小新增记录只服务版本验收。** 有正式验收要求时，固定候选身份、实际输入与产物版本、条件版本。检查记录引用执行来源、方法、结果和证据。用户接收或退回只绑定一个候选和一组证据。原件由授权来源保留，缺件单列。旧版本失败不可擦除，换构建后不自动沿用旧决定。没有这一要求时，查看、批注、发送直接走现有能力。

<a id="cases"></a>
## 3　用同一个场景验证分界

| 操作 | 最小方案 | 反例和验收条件 |
|---|---|---|
| A 修复，用户选择材料交给 B，查看 B 的意见后发回 A | 两个已有目标、一次明确的材料提交、一次明确的定向反馈。无需新任务或验收表 | 重新打开历史时新增派发为零。用户写评分，A 不应收到提示 |
| 改为 B 失败后自动发回 A，断线后由第二客户端接手 | 增加交接意图和结果引用。可直接引用外部任务记录 | 发送后丢回执不自动重发。两个消费者不能分别发送同一批次。已停止任务不继续 |
| 用户要确认“这次接收的是构建 C1 还是 C2” | 增加或引用版本化验收记录。可脱离自动交接单独使用 | 相同 HEAD 不同构建保持独立。C1 的通过不会接收 C2。用户接收不触发合并或发布 |

两类能力组合时，反馈直接发送与自动返工只能有一个发送方。协作逻辑引用验收决定，验收逻辑引用交接结果。均不依赖桌面窗口、不扩展 Kernel 领域概念、不在 NativeSessionEndpoint 保留额外业务副本。

## 4　何时再独立

- **WorkflowKit** 仅在不同流程持续复用同一套可恢复的跨运行调度、并发所有权和停派规则，且这些能力需要独立部署或演进时考虑。先用一个完整交接场景验证必要性。
- **ReviewKit** 仅在多个独立消费者需要脱离 Agent 会话，针对代码、文档等不同材料共用版本验收和证据管理时考虑。先验证一个真实候选的重建与接收。
- 独立接口、独立 crate、独立仓库分别决策。即使出现可复用逻辑，也优先留在现有仓库。原 [P0 详细方案](p0-component-boundaries.md) 保留为完整需求的候选设计，不预先承诺拆包。
