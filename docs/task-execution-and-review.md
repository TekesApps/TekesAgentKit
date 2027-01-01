# 任务执行、工作区和版本化审阅的共享契约

2027-01-01 · 提案 · [Epic #14](https://github.com/TekesApps/TekesAgentKit/issues/14) · 状态为待办。本文是后续实现及验收依据，未改变现有协议、发布版本或能力声明。

## 依赖和分层

[端点能力](session-endpoints.md)、[任务和子代理](headless-agent-panels.md)、[Review](design-changes-git-review.md) 与 [UI 集成](tekesui-integration-contract.md) 继续生效。保留现有 AgentTask 的 id、scope、name、status、kind。用户长期任务可能关联多个端点的多次运行，一个引擎产生的 todo 也可能没有可导航的独立会话。因此新增宿主关联记录，避免修改上游 task 的含义。

| 层 | 负责 | 排除 |
|---|---|---|
| contract / session | 可选类型、能力、目的地、关联键和公开端点操作 | 产品任务库、读取上游私有存储、推测支持 |
| 各 endpoint | 从公开协议得到事实，原样保留实错和未知值 | 擅自换引擎、默认转父会话、猜测费用 |
| presentation | 无渲染器的执行、证据及审阅投影，稳定身份与意图 | UI、持久化策略、文件和凭据权限 |
| ui/bindings、components、apphost | 对接宿主服务，在现有 Tasks、Summary、ChildRun、Review 与 Artifact 中消费 | Git 子进程、跨供应商数据授权、自动验收 |
| 宿主 | 任务 ID、存储、选择角色、资源占用、项目和授权、投递与最终决定 | 用缓存授予写权限 |

实现前先写语言无关的输入与期望输出样例，Rust 无 UI 和第二消费者共用。名称为拟议的客户端类型，不把宿主字段直接塞进任一现有 Harness 的 JSON。旧客户端可继续使用原路径。

<a id="execution"></a>
## 1　执行关联与角色能力

对应 [#199](https://github.com/TekesApps/TekesAgentKit/issues/199)，复用 [#23](https://github.com/TekesApps/TekesAgentKit/issues/23) 和 [#43](https://github.com/TekesApps/TekesAgentKit/issues/43)。

### 引用与更新

- `ExecutionRef` 包含宿主提供的 taskId、scopeRevision、attemptId、role、dispatchId、原端点实例和项目身份。目标分为尚未绑定、根会话、同会话有界 child、独立 child。已绑定目标保存 [RunScope](../crates/presentation/src/scope.rs) 和可选 turnId。有界 child 另含父 scope 与 catalog childId。不能靠拆字符串构造地址。
- `ExecutionObservation` 带原端点、连接代次、本地请求代次、来源路径、可选上游序号、状态、新鲜度和错误。请求模型、服务端选中值、实际调用报告分列，保留供应商、模型、强度和权限的来源。上下文占用和计费用量分别显示。不存在的值为未知。
- `ExecutionCapabilities` 按当前目标返回查看、创建、继续、停止、查询投递、隔离工作区和强制只读的独立判定。每项为 supported、unsupported 或 unknown，附来源及原因。能取消不能推出能创建，能列目录不能推出能强制只读。网络错误保持错误，不能转写为 unsupported。
- `ExecutionIntent` 表示宿主希望执行的动作，带预期任务版本、尝试、目标、代次和操作键。先由宿主记录意图，再检查当前目录与权限，经既有端点路径提交。提交结果区分未发送、已接纳、确定拒绝和结果未知。已接纳不表示已完成。

| 场景 | 映射与边界 |
|---|---|
| Native Kernel | 按目录和公开 history 读取有界子历史，不能直接续写或单独取消。独立复核由宿主显式建立新根会话 |
| Pi | 公开扩展支持时按父子归属创建、读取、继续和取消，使用既有 receipt。队列等待与引擎执行分列 |
| DSH | 只可对当前 catalog 表明可继续的目标走父拥有的控制通道。重新连接后刷新。普通 fork 不自动具有临时 discard 能力 |
| 其他或旧端点 | 只读显示已有信息。缺少独立上下文证明或实际只读约束时拒绝相应自动角色，保留人工查阅 |

**顺序与恢复。** 先比 taskId、attemptId、project、endpoint 和目标，再比 connectionEpoch 与加载 token。A→B→A 后旧 A 不得写入新一轮。重连新建观察，旧代次只供追溯。只有权威关联键能把待绑定尝试转成已绑定。无相应回执时提示核对，通过公开历史查询，不按时间或最后一个会话猜测，不补发。结束观察仅释放本观察者。取消不是关闭面板，取消 child 必须重读目录且始终指向原 child。若已消失或只读则显示原因。

**必要样例。** 两端共享 sessionId 时仍隔离。发出后崩溃只恢复一次。过期目录、连接丢失、队列已撤回及 child 停止分别保留原因。只读者拿到父执行者动作不能提交。保存失败的草稿仍可在原目的地继续编辑。

<a id="workspace"></a>
## 2　工作树服务适配

对应 [#201](https://github.com/TekesApps/TekesAgentKit/issues/201)，服务端见 [Workspace Service 提案](https://github.com/TekesApps/TekesKernel/blob/docs/p0-agent-workflows/docs/workspace-and-mcp-operations.md#git)。

1. 由 WorkspaceServiceEndpoint 独立声明受管工作树能力。已有 SessionEndpoint 文件读取、Git 分支列表、Shell 或本机路径均不构成该能力。宿主通过已核验的服务版本或能力协商注入支持列表，老 helper 不接收未知变更请求。
2. 提供类型化的 `gitWorktreeInspect`、`gitWorktreePrepare`、`gitWorktreeOperation`、`gitWorktreeRelease`。请求使用 workspaceId、repositoryPath、可选 treeId、operationId 和方法特定字段，受管根仅由服务端授权。查询回执不能隐式 prepare。释放发生在用户确认后，需先重新 inspect 取得新鲜状态。
3. 回执保留 host、服务实例、repo、源 baseOid、treeId、分支、实际工作区引用、generation、状态与具体阻塞。远端返回的路径只在对应远端有意义。切换服务后旧回执可展示给原任务，不绑定当前面板。无法访问或结果待核，保持原目录，不能改走本地。
4. 复用 WorkspaceBinding 的异步刷新与 git_load_gen。UI 线程仅投递意图和消费不可变快照。准备完成后将目标交给宿主重新绑定，原会话、草稿与 Review 留在原连接。新工作区核对身份后刷新 Files 和 Review。未就绪时禁用依赖新树的写入。
5. 样例要覆盖 capability 缺失、基线冲突、有忽略文件、同键不同参数、提交已完成而进程退出、查询直到明确结果，以及两个窗口同时释放。核对原有只读 Git 与可选提交能力无回归。

<a id="review"></a>
## 3　交付物、定位与批注回传

对应 [#200](https://github.com/TekesApps/TekesAgentKit/issues/200)。沿用 [#36](https://github.com/TekesApps/TekesAgentKit/issues/36) 精确引用、[#62](https://github.com/TekesApps/TekesAgentKit/issues/62) Changes 和 [#64](https://github.com/TekesApps/TekesAgentKit/issues/64) Artifact。

| 提案 | 数据和行为 |
|---|---|
| ArtifactVersion | 宿主提供 artifactId、revision、candidateId、来源 attempt、类型、摘要、大小、可用性。按需请求受限内容，预览截断必须标明 |
| ReviewAnchor | 原端点、workspace、仓库、候选、路径、diffRevision、旧侧或新侧、1 起算闭区间行号，加已有 ArtifactSelectionReference。字段内部选区沿用 UTF-16，禁止用显示行号代替源行 |
| Finding | findingId、版本、锚点、说明、期望、状态、来源与答复。支持整件、逐文件和行范围，无法定位时保留原引文 |
| CheckResult | 条件、候选、执行者、方法、证据、通过或失败或未测或不适用、原因、新鲜度和复用来源。宿主给出最终可接收性 |
| ReviewBatch | batchId、目标 ExecutionRef、预期版本、选中的 findingId 与内容摘要、投递状态。一次显式发送才进入原会话 |

解析顺序为来源权限、候选与版本、字段路径、原始范围和摘要。旧侧删除行不能落到新侧相同行号。版本变化后保留原批注为待核，用户确认新位置才另建关联。批量发送前展示目的地及内容，二次检查失效时保留草稿。未收到接纳确认不能标已送达。答复不会自动关闭问题。文本中不得泄露内部引用 JSON、绝对路径或凭据。

任务概览先呈现待处理问题、缺失证据和下一动作。打开具体项才加载详情。共享 UI 复用现有选区和列表，可用时接 [TekesUI 行标记](https://github.com/TekesApps/TekesUI/blob/docs/p0-agent-workflows/docs/design/diff-annotations.md#range)。标记缺失仍能从列表定位精确引用。选择批注不改变 hunk 决定，无文件写入。重排、换语言、窄宽和新消息不能抢走中文输入、焦点、草稿或阅读锚点。

## 验收与交接

三项能力可分开交付，分别保留契约样例、真实 Native/Pi/DSH 或服务结果及不支持原因。先验证 headless，再核对现有 Web 消费路径的兼容性。共享 UI 用真实宿主和第二个公开 API 消费者验证。当前未暴露给 Web 的动作必须保持不可调用。原生场景另测普通会话、同名文件跨仓、批注重定位、断线回到原面板、键盘及输入法。无障碍与性能按相应计划单列，未测项不得当通过。集成、验收、发布分别回填对应 Issue。

## 变更位置与兼容验证

- [WorkspaceServiceEndpoint](../crates/contract/src/workspace.rs) 负责公开能力，现有 [subprocess 实现](../crates/web/src/workspace_subprocess.rs) 持有启动策略和受限 authority 文件。后续扩展不得让 Web 客户端绕过宿主授权。原有公开构造方式保留，优先加入可选的扩展输入。未知字段不能直传旧 helper。
- [工作区绑定](../ui/bindings/src/workspace.rs) 负责跨连接和异步加载隔离，[AgentTask](../crates/presentation/src/task.rs) 保留端点的原始归属，[引用契约](../crates/contract/src/artifact_selection.rs) 保留精确选区。宿主数据源不可用时，原面板照常消费原始事件。
- 首批共用向量为「相同 ID 不同端点」「同一 child 在重连后转只读」「已接纳未收到响应」「旧版本第 8 行已删除且新侧第 8 行同名」「不同工作树同路径」。每个向量核对初始能力、输入事件、可见结果、外发目的地及调用次数。三端可以得到不同能力结果，不能用一份成功录制替代另外两端。
