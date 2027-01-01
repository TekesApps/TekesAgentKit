# 三个独立 SessionEndpoint 的无 UI 闭环

Native uses TCP_NODELAY on its main multiplexed WebSocket so small control and history requests are sent without Nagle coalescing delays. Stream ownership, framing, validation, and recovery contracts are unchanged.

Native HTTP and WebSocket requests connect directly to the explicitly configured Kernel URL. HTTP requests do not inherit environment/system proxies and do not follow redirects; the connector does not install a cookie store.

日期：2026-10-17。改动只在 TekesAgentKit；ClientKit、Tekes、Kernel、Pi、DSH 作为只读来源和运行时。

## 当前共享交付边界（2026-12-26）

当前候选目标为 Kernel 0.9.27、Pi 1.12.0、DSH 0.3.0-rc.4。ClientKit 计划退役，不属于这条交付链；旧版本和历史行为参照不构成当前依赖或验收门槛。AgentKit 统一公共接口与状态，WebUI 和未来 Native App 消费它们；各 adapter 优先使用各自 Harness 的公开能力。

DSH 现有 `workspaceFiles/list/read/readBytes/stat/changes` 是真正的公开 Remote，绑定 `workspaceFileScopeId = sessionId`，由 DSH 从该会话 header 确定工作区与读权限。外部 UI 不传 root，也不把 DSH 的绝对路径转换成本机路径。共享文件面板使用独立 Harness 来源；失败不能自动转到本地同名路径。

Pi stock RPC 没有专用文件/Git方法。公开 Bash RPC 与 SDK 文件工具并不等于现成 typed 文件服务。现有 Pi 受限本地文件读取和独立 WorkspaceService 都明确属于宿主 authority。文件写入和 Git 管理仅使用显式注册的宿主工作区及 grants，不宣称是三端各自实现。DSH 的每轮 changes.summary/diff 是另一个有生命周期限制的特有能力，不等于当前 Git status/branch/commit/push。

新增共享控制面见 [host-controls.md](host-controls.md)。本轮源码、完整兼容检查和真实浏览器证据需保持各自精确身份，下面历史验收不升级为新版本结论。

### Pi 和 DSH 运行时升级（2026-12-26）

仅扩展已核对的版本集合，未知版本仍在连接前拒绝。Pi 1.3.0、1.4.0 保留普通会话，1.5.0、1.11.0、1.12.0 可在显式授权后加载 A2UI。以实际探测结果判定能力，升级运行时不会给其他会话授权。

DSH 0.3.0-rc.4（安装脚本默认）、0.3.0-rc.5 和 0.4.0-alpha.1（显式选择）保留 0.2.2-rc.1 的显式激活与附件引用语义。根据已认证探针的版本选择模型目录和子 Agent 路由。新版使用 `models/catalog` 和 `subagents/interruptByUser`，向新版发送仅含子会话标识的中断请求前仍须验证其父子关系和当前可操作性。旧版本保留原路由。不在操作失败后重试另一条写路由。官方托管环境由宿主选择，Node 需符合上游 `^24.22.3 || >=26.13.1`。安装脚本只创建新目录。macOS 安装新版时，先用临时文件和内存图片验证会话锁与图片库可以加载，再写入安装凭据。

从 0.3 起，模型不能通过 `working_directory` 改变宿主选定的目录。0.4.0-alpha.1 从 `session/events` 分页，核对冻结游标，保留环境增量。旧版继续走 `session/page`。新增事件只记录原始信息，不产生授权。macOS 上 127.0.0.1 和 [::1] 的默认超时为 150 秒，容纳首次加载 sharp 与 libvips 两个原生库的等待。其他地址仍为 30 秒，调用方可显式指定。

## 契约与路由

`NativeSessionEndpoint`、`PiSessionEndpoint`、`DshSessionEndpoint` 分别实现 `SessionEndpoint`。
Native 要求 Kernel 0.9 的 v4 wire；Pi/DSH 的标准化 HostDescription 保留 ClientKit v3 描述，**不表示它们使用 Kernel v3 wire**。
连接身份、transport locality、harness、cache policy 相互独立。

`SessionEndpointRegistry` 注册显式 connector。`SessionAddress { endpoint_id, session_id }` 是跨 harness 的稳定路由键。
`SessionLocator` 给出该地址、cwd、nativeSessionId、可用时的 nativeSessionFile，以及 historySource。
`cwd` 保留原始工作区根，`workingDirectory` 是有权威投影时的当前执行目录；两者可以不同，文件相对路径仍遵循各服务端的 scope。
原生文件指针是定位证据；历史读取仍通过对应 harness 的公开协议，不解析私有数据库或把远端路径当成本机路径。

`SessionRuntime` 合并 inventory/control/actionables/workspaces 和只观察的 endpoint events，按需打开会话窗口，提供订阅、snapshot、前页、定位和只读文件 API。
慢 unary / prompt / actionable 响应以最多 64 个在途操作运行，流仍能投影；重连会中止旧连接操作，不自动重发 mutation。
公开 peer 返回的单会话 journal 错误只终止该次读取，不立即重开失败历史，也不使健康会话或整个 endpoint 重连。最后的完整投影可保留，但必须同时暴露读取错误并降级 freshness；显式重开可再次尝试。物理传输断线继续采用原有恢复流程。 Native mux 收到 peer 的流错误后，该流已结束，本地释放不能再次发送 Close；本地主动释放正常流仍恰好发送一次 Close。
历史 lease 只拥有本地观察。最后一个观察者离开时，已就绪且仍运行的 journal 由
SessionRuntime actor 继续接收；重开复用其内存投影。权威终态到达且没有观察者后再释放，
显式 stop/drop 仍结束 runtime。这不保证服务重启后恢复尚未持久化的流式内容。
`Earlier` 的网络取页仍串行，底层 transport 保持有界读取。主连接与单会话流均有有限恢复预算。

## 能力矩阵

| 能力 | Native | Pi | DSH |
|---|---|---|---|
| [A2UI 1.0 可选指令](a2ui-transcript.md)（2026-12-25 隔离候选） | 0.9.26 本机托管，显式 Coding 经 preset 预检 | 1.5.0、1.11.0、1.12.0，前台会话授权与显式扩展 | 0.2.2-rc.1、0.3.0-rc.4、0.3.0-rc.5、0.4.0-alpha.1，Managed Local 的独立 Cordis 插件。外部实例默认关闭 |
| 生命周期 | 显式 URL / bearer，host 启动 Kernel | 显式可执行文件/参数/env，每会话一个 stdio 子进程 | 显式 URL / cookie 或 header，host 启动 DSH |
| 版本证据 | v4 host description | CLI `--version`，只接受配置允许版本 | `/api/agentkit/harness-version` 官方 runtime version probe |
| 会话 inventory/control | 权威原生流 | 宿主指针 inventory；原生 state 保存在 conversation；共享 control 基线为空 | `$events` + 分页 list；session/control |
| 创建与模型 | 原生 unary | 显式 cwd；原生 model catalog / set_model | session/create；session/modelCatalog、模型选择 |
| Prompt/取消 | 原生 unary / rpcId | text/image/file、持久化 queue/steer、abort | session/prompt、cancel |
| Prompt 重复提交 | 服务端 rpcId | 磁盘 receipt：pending 先落盘、ACK 后 accepted；不确定结果拒绝自动重发 | 服务端 requestId |
| 历史 | journal / frozen cut | get_entries，按 leafId/parentId 重建当前分支 | follow/page，展开 packed chunk row，保留 seq/time/tool view |
| 前页 | 固定 throughSequence 的页 | 扩大原生 ancestry 窗口并刷新 | 固定 throughSeq 的页 |
| 实时数据 | durable event + transient preview | native-event 有界队列 + 关键事件刷新原生 conversation | durable event + assistant-stream revision/index 校验 |
| 实时 output tokens | 透传 provider 的 `assistant/chunk` usage 累计报告 | 当前 conversation 路径无实时 usage，保持缺省 | assistant-stream 原样透传 usage chunk；仅上游报告时可用 |
| 每步结算与历史 output tokens | 真实消息 / 回合 usage 投影 | 未提供时保持缺省 | 公开 follow/page 的消息与完成 stream usage；统一 reportedUsage，支持恢复和分页覆盖标记 |
| Actionables | 权威 sync/revision | 原生 confirm/select/input/editor 转换，回答绑定原进程 | waterfall clientId/eventId 关联及取消；inventory 流不抢答 |
| Rename/archive | 原生调用 | 原生 rename；宿主 archive/unarchive 指针 | 原生 rename/fork/archive/unarchive；fork 清理继承的未消费 inbox |
| 既有 session | 服务端 inventory | 显式 `session.adopt`，原生 RPC 验证文件；不全盘扫描 | 服务端 inventory |
| Session 工作区文件 | session.files.* | cwd 内 capability 限定只读文件 | workspaceFiles，二进制 multipart |
| fork / discard | 原生普通/临时 fork、临时 discard | 原生克隆/精确 entry fork；临时分支及 discard | 普通 fork；临时 fork/discard 明确 Unsupported |
| 工作区 | v4 未声明 workspace-sync | 宿主工作区与移动/重命名、会话关联 | 原生 workspace/follow，replace/reorder/archive/pin |
| 附件 | 原生策略/上传/读取 | 限额校验、图片/文件上传、会话隔离及历史附件读取 | 原生策略、raw binary 上传和读取 |
| 文件观察 | 认证 WS changes | 有界轮询 ready/change/absent | workspaceFiles/changes |
| 扩展 | 服务端公开方法 | 模型/命令/skills/tools/settings 读取、Goal/反馈 CAS | ClientKit 对应公开服务路由及规范化参数 |
| 子代理 | 原生 catalog；扩展只读子历史；bounded child 控制不可用 | create/list/prompt/read/cancel，官方扩展模型工具 | projection catalog + 父拥有的 prompt/cancel；child 地址历史与重连 |
| 产品服务 | 服务端或显式宿主能力 | 显式 HostServices | 服务端部署或显式 HostServices |

公开类型化 API 提供 create/submit/fork/discard/rename/archive/unarchive/queue/upload/goal；其他公开扩展经能力检查后调用。`EndpointCapabilities` 区分方法、归档、临时 fork 和文件观察；不支持的方法明确失败。Web 服务仅在 endpoint 声明 `session.updateQueue` 时发布 `agent.queue.remove`。该调用需携带当前 `connectionEpoch`，并由共享 Run presentation 暴露 `canUpdateQueue`；服务在调用前及通道背压后的本地接纳点复核会话 journal、归档/历史只读状态和权威队列项，actor 分派继续验证连接 epoch，不乐观移除、不自动重试，等待 Harness 的权威队列投影更新。Native 有界子历史为只读，明确禁用队列编辑。
Pi 不提供虚构 journal、durable cursor 或 task/job。队列是宿主持久化的提交意图，支持编辑/移除和结算后自动派发；超时不重试不确定的派发。旧进程事件不能驱动新进程。
Runtime 在 archive/discard 前退订对应会话内容流，失败则恢复；其他会话保持连接。archive 只隐藏指针，不删除原生文件。
Pi Goal 支持 CAS、暂停/恢复、原生工具记录完成/阻塞及有界自动执行；每轮先持久化预算，达到上限后停止。激活只存在于当前连接，重连不会自动继续。反馈以原生 entry ID 和版本进行 CAS。
Pi 使用小型 JavaScript companion 调用 Pi 官方 extension API（fork、设置/工具读取、自定义元数据），没有 Swift、私有 RPC 或日志解析。凭证、安装、Git、系统权限及产品插件后端由 `HostServices` 显式注入；只增加宿主声明的方法，不伪造产品实现。默认 Pi preset 明确限定，未知 preset 被拒绝。
Endpoint events 是有界观察数据，不会变成 actionable authority；DSH 观察 waterfall 显式 next，不抢占交互处理。
DSH version probe 需要宿主提供和 ClientKit 相同的版本桥接；测试用临时 JS plugin 调用官方 `getDshRuntimeVersion`，不信任自填版本。

## Session 指针与文件

Pi 数据根由宿主显式配置，注册表 `agentkit-sessions.json` 保存稳定地址到原生文件的映射与提交 receipt。
注册表用私有文件权限、临时文件、fsync + rename 持久化。它只保存指针、工作区、队列提交意图和 Goal/反馈元数据，不复制 transcript。数据根独占锁防止双连接覆盖；重启清理宿主拥有的临时分支与附件。
`session.adopt { cwd, sessionFile, sessionId? }` 只接受 `PiConfiguration.session_roots` 显式授权目录下的现存文件；
通过 `get_state` 验证实际恢复的文件，后续历史仍使用 `get_entries`。注册表重启时也校验授权根。

Native/DSH 的会话存储格式和物理日志路径由服务端拥有；不直接读取内部 ledger/JSONL。
Pi 可通过 locator 返回实际原生文件路径，并通过 `session.history.export` 返回原生 entry tree；它们不混同于 cwd 文件资源。

文件 API 提供 stat、按行 UTF-8 预览、按字节分页及 `file_read_all(maximum)`。
完整文件获取逐页校验路径、版本、总长、offset、base64、eof 和进度；文件改变就失败，避免把不同版本拼起来。
Pi 用目录 capability 打开文件，拒绝 cwd 外路径和 symlink 逃逸；文本预览限 4 MiB，单字节页限 4 MiB。
Native/DSH 的授权和文件版本由服务端决定；DSH multipart 校验部件、重复 slot、codec 和边界。

## 验收证据

三个真实运行时在临时 HOME / 独立数据目录及本地合成 provider 上均通过：
connect → list → create → select model → open → prompt → assistant 回传 / settle → 同 rpcId 重试 → locator → stat / text / bytes → reconnect / reopen → 历史保持。
检查实际用户输入只有一条；DSH runtime-context、time-context 和 working-directory 的 user/message 按 source 区分，只有 source.kind=user 计为用户提交。

Pi 额外通过原生 extension command 等待 select、在 prompt 尚未完成时回答、答案写入 native entry，
再复制该临时测试 session 到显式授权目录，用新的指针注册表恢复并读取原历史。
Kernel 另有 frozen-cut 分页和取消后的第二次 turn/end 验收脚本。

Rust 回归覆盖契约 fixtures、原生分支/坏树、文件路径与分页、DSH packed chunks / assistant gap / multipart，
共享 native conversation 与 journal 隔离、重连不重试 mutation，以及 pending prompt 不阻塞 actionable response。
依赖边界检查覆盖 contract/session/三个 adapter/headless，拒绝 UI、SQLite、服务端内部与隐式 sibling 依赖，并禁止 Swift 源码。

这些证据不代表真实付费 provider、TLS 远端部署、生产 launcher、大历史/RSS/吞吐、Linux 或 UI 的验收。
远端 durable cache、完整 UI projector 和产品专属后端不属于本轮非 UI SEP 交付。

## DSH 0.2.1 升级验收

当前固定版本为 **0.2.1-rc.2**（官方 tag `dsh-v0.2.1-rc.2` / `687f282e8625c6b8d11ff58211a90524be2e4317`），同时保留 0.2.0-rc.2 兼容。
版本 allowlist 不接受未验证的后续版本；读取到官方 runtime 证据才允许连接。安装器、source archive、npm integrity、runtime/lockfile 哈希见源码基准文件。

- 新增 log-only `job/registered`、`job/settled`、`working-directory/change` 被明确登记并无损保留。它们是从 DSH 新目录核对出的契约扩展，不伪称已在当前 ClientKit 的旧事件表中。
- 未知必需事件仍拒绝；实验性 `plugin:` ignorable 记录保持原始载荷。
- `session/projections` 的 `kind=sequenced` 才是带切点的权威值；`migration-required` 的缓存提示不用于当前工作目录。inventory 的 formatStatus 仍保留。
- session/discard 在两个官方验证版本均未提供，明确 Unsupported。ephemeral fork 会被拒绝，避免留下无法丢弃的耐久会话。
- 普通 fork 与 ClientKit 一样尝试移除继承 inbox；失败时返回已创建的 sessionId 和 queueCleanupWarning，不隐藏新指针、不自动重试 fork。

**两个版本均已真实验证**：基础回传/重连/文件链路，rename、普通 fork 及子会话历史、cancel、archive/unarchive；28 次合成 turn 后以新客户端打开裁剪窗口，再取前页且冻结切点不变。
**0.2.1-rc.2 额外真实验证**：合成 provider 触发官方 working_directory 工具，把 cwd 切到测试子目录，观察新事件、独立的原始根/当前目录，并重连保持。
Pi 1.3.0 和 Native Kernel 0.9.0 的原验收也重新通过。上述模型输出均来自本地合成 provider，没有请求 DeepSeek 或其他真实付费模型。

## 本轮新增验收

三个真实版本均通过模型/命令/skills/设置读取、附件上传与文件观察的 ready 握手。Native 验证临时 fork/discard、归档恢复；Pi 额外验证精确原生 entry fork、临时分支实际删除、工作区同步、队列编辑/移除/自动派发、附件隔离、Goal/反馈 CAS，以及模型完成、轮数预算耗尽、重连不激活。DSH 验证服务端扩展、含加号文件名上传和工作区同步。

42 项 Rust 回归通过 fmt、Clippy -D warnings 和依赖边界检查；回归另外覆盖能力和显式宿主服务边界、文件观察变化/删除/关闭、工作区基线替换/排序、观察事件有界与非权威、活动内容流的 discard。`tekes-agent-headless` 是独立的公开 API consumer，与 adapter 一同构建并执行上述联调。合成 provider 证明协议闭环，不代表真实模型质量或生产部署验收。


## 2026-10-18 对照复查

当前 ClientKit 的 SEP 参考文件哈希均与基准一致（HEAD `c289bc9`）。复查修复了 Pi 原生文件缺失/替换后的恢复保护、ClientKit `atSeq` 完整 entry 顺序及已完成 turn 校验、失效 pointer 的单会话隔离，以及 Native/Pi 在无文件观察者时的 close 状态持久化。详情及验证边界见 [复查记录](sep-review-2026-10-18.md)。

### Native legacy read-only history (Kernel #93 candidate)

A Native journal can explicitly publish a `historyAccess` projection with
`mode: "read-only"`, `reason: "legacy-tool-catalog-unavailable"` and the frozen
`sourceDigest` (`sha256-` plus 64 lowercase hex digits). This identifies historical
records whose old writer did not persist the execution tool catalog. It is not
an endpoint-wide Unsupported capability and must not disable other sessions.

Shared Run/Composer presentation keeps the received transcript readable and
fresh, reports the access reason, and disables execution controls. An unknown or
malformed historyAccess marker fails closed for writes. Kernel retains its strict
execution/continuation checks; displaying history never authorizes a mutation.
This extension is a candidate until the exact Kernel reader and consumer have
passed public protocol and integration gates; it is not present in Kernel 0.9.7.

### Question cancellation presentation (#73)

`EndpointCapabilities.supportsQuestionCancellation` advertises that `respond`
accepts the canonical question-only outcome `{sessionId, cancelQuestion: true}`.
It defaults to false when absent. Native advertises this public Kernel contract;
Pi and DSH do not advertise it until their adapters normalize the same contract.
This does not imply either endpoint lacks every upstream cancellation mechanism.

For a live question, shared Run presentation supplies optional `cancelOutcome`
with that exact scoped outcome only when the adapter advertises it. Hosts submit
it verbatim with the existing actionable ID and revision; they must not derive a
Harness-specific cancellation shape or cancel the whole Run instead. Remote raw
`cancelOutcome` extension data is not authority and is replaced or removed.
Disconnected and historical-read-only views keep their existing actionable
suppression; archived questions do not offer the cancellation outcome. The public
TypeScript `QuestionCancellationOutcome` describes this optional field.

## Pi 1.5.0 / DSH 0.2.2-rc.1 upgrade candidate (2026-11-08)

Tracked under #55 and #58. The base is published AgentKit 0.4.0 source
`f1351e855634b20f05c360a3f1eab2a59208a131`; this section describes a new
unpublished candidate, not a re-label of previous runtime evidence.

Pi 1.5.0 keeps the companion extension APIs used here. Its official extension
loader retains TypeBox import compatibility; the existing companion tools use
standard JSON Schema supported by the new pi-schema validator. The candidate
retains 1.3.0/1.4.0 support and adds 1.5.0 after source/API review. Actual runtime
acceptance and Web consumer evidence are recorded separately.

DSH 0.2.2-rc.1 changes control projections to atomic `changes` batches. The adapter
normalizes the complete batch at its single sequence instead of splitting it into
separate authority updates. Old key/value projections remain supported. The
authenticated runtime-probe companion must be installed together with the adapter.
Normal `SessionJournal` opening on 0.2.2-rc.1 explicitly sends `activate: true`,
matching the official Web client and the old runtime's automatic cold-Agent
restoration on ordinary session opens. Restoration may repair interrupted turns
and initialize Agent plugins; it is not a guarantee of a model request. Attachment
reference lookup remains a passive, bounded history observation with no activation
flag. Older runtime requests retain their original shape.


The acceptance runner accepts an explicit frozen headless executable and a new
private evidence directory. With that option, fixture data and consumer request,
stdout/stderr and exit receipts remain available after success or failure. Real
runtime tests use a local synthetic provider; they do not establish paid-model
or browser interaction acceptance. Daily instances and original data stay separate.

### Cross-Harness product rule

The shared contract unifies common user operations, not the lowest supported
feature set. Kernel public product capabilities remain fully in scope. Pi and
DSH must cover capabilities normally available in their mainstream clients; an
upstream-supported but unimplemented adapter/host path is an integration gap,
not Unsupported. Harness-specific capabilities remain discoverable through
explicit capability declarations and dedicated UI where applicable.

Track each feature as shared support, Harness-specific support, adapter/host gap,
or genuine upstream absence. Backend support, Web entry, and live acceptance are
separate columns. Protocol tests alone never establish all three. In particular,
Pi native ancestry paging implements the common earlier-history operation without
inventing a durable raw journal cursor. DSH ordinary forks and continuable
subagents retain different authority; Kernel bounded children remain read-only.

Upgrade candidate verification: workspace tests 488 passed, strict all-targets
Clippy, formatting and headless/Web builds passed. Pi official 1.5.0 runtime
completed the existing lifecycle/protocol matrix with a local synthetic provider;
the actual Web HTTP consumer reopened old Pi ancestry without duplicate items.
DSH official 0.2.2-rc.1 completed the lifecycle/protocol matrix including both
legacy image ID and full-reference reads. Its Web HTTP consumer paginated 236
entries across 30 pages at one frozen cut, with repeat-identical content. Both
HTTP consumers checked authentication, page assets and owned-process retirement.
The first DSH image fixture failed because its synthetic model omitted image
capability; that failure is retained separately from the corrected fixture pass.
There were no paid model requests, daily-instance changes, GUI acceptance, main
merge or release in this candidate batch. This does not close the broader Web
capability gaps or re-label historical performance failures.

## 统一 Hooks 的适配边界（设计，2027-01-01）

以上矩阵记录现有能力。[契约 #204](unified-hooks.md) 及[三端源码核对与外部样本](harness-hook-matrix.md)是拟议的增量映射，未向现有端点、Web 或原生客户端开放新方法。

| 来源 | 可作为统一语义的现有依据 | 须另证实的引擎内干预 |
|---|---|---|
| Native | 在线 journal、固定上界、原生 actionable。公开文件来源按独立清单评估 | 授权 profile 中实际启用的 pre/post 和生命周期 binding、故障策略与最终入参。单有读取权不够 |
| Pi | RPC 事件及 get_entries、原进程 UI 请求、提交 receipt | 当前进程已加载的扩展、工具覆盖范围与顺序。tool_execution_start 只证明进入预检 |
| DSH | follow/page、实时 revision/index、本 client 的 waterfall | Host 内 tools/pre-execute 与 tools/post-execute 插件及权限。版本探针不证明插件安装 |

[运行操作 #199](https://github.com/TekesApps/TekesAgentKit/issues/199) 后续逐端记录预设、缺口、查询边界和不可用原因。现有 ProjectionSubscription 的合并刷新继续用于展示。重放不驱动外部效果，未支持的严格要求不得以观察模式代替。

### 当前主线

**阶段安排。** 先按[Kernel 原生 Hooks 设计](https://github.com/TekesApps/TekesKernel/blob/docs/p0-agent-workflows/docs/native-hooks.md)和[Native 透传边界](agentkit-endpoint-boundaries.md#native)验证独立 Kernel 与 AgentKit 的一致性。Pi、DSH 保持现有兼容，新增补偿暂缓。下面的组件和跨端场景用于评估需求，主线通过后再决定是否需要 WorkspaceKit、WorkflowKit、ReviewKit 或其他组件。

Native 端复用公开原生身份、游标、决策和错误，任何新增执行事实或持久记录先由 Kernel 提供。下表中 Native 的对接范围仅指连接期的协议映射，持久权威归 Kernel。

### 内部边界补充

[AgentKit 内部边界](agentkit-endpoint-boundaries.md) · [端点逐项补齐计划](hook-gap-plan.md)。以上现状与下列目标分开记录。新保证通过可选扩展协商，旧 connector 无需新增必填字段。

| 端点 | 端点对接范围 | 不得向应用保证 |
|---|---|---|
| NativeSessionEndpoint | 原生 journal 与公开文件边界、worker 绑定、调用和服务收据引用。详见 [A01–A06](hook-gap-plan.md#kernel) | 可单独控制有界 child 或以调用前标记证明工具体已执行 |
| PiSessionEndpoint | 原 Manifest、Row、Receipt、queue、受管扩展及可选分支锚点。详见 [A07–A16](hook-gap-plan.md#pi) | 全量事件重放、跨进程续答或 ACK 能证明外部效果 |
| DshSessionEndpoint | 远端 follow、投影版本、client 等待和策略证明。详见 [A17–A20](hook-gap-plan.md#dsh) | 改写已冻结的工具输入、任意临时分支销毁或控制不可见的 Host |

能力有缺口时，端点提供真实原因及可以安全提供的较小范围。只读历史和普通会话仍然可用。
