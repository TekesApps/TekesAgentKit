# 模型回复中的 A2UI 1.0 与 Transcript

2026-12-25 · 隔离开发中 · 尚未发布。上级为 [Rust Agent UI #14](https://github.com/TekesApps/TekesAgentKit/issues/14) 和 [Transcript #17](https://github.com/TekesApps/TekesAgentKit/issues/17)。宿主接入见 [Tekes 设计](https://github.com/TekesApps/Tekes/blob/docs/a2ui-transcript/docs/design-a2ui-transcript-host.md)。试验范围见[端点能力矩阵](session-endpoints.md)。

## 候选实现入口

原生消费者向 `tekes_agent_components_ui::native_reply_prompt` 传入字节上限。当前采用已注册的 basic-core-v3、16 KiB 预算和本地交互策略。无原生渲染能力时不调用此入口。字体、布局、主题、组件树和事件执行完全沿用 TekesUI。根工作区只接触数据，`contract::a2ui` 负责指令、摘要和预设校验，`presentation::a2ui` 保留原始消息范围，适配器和进程扩展由各 endpoint 维护。

宿主通过 `RunWorkbenchBinding::set_a2ui` 给一个连接提供可选 Kernel 指令和授权回调。仅本窗口新建的前台会话可以匹配 `a2ui_scope`。AppHost 在同步 Transcript 和提交前检查目标，bindings 再核对连接代次、会话和动作身份。离开会话、换连接、归档和撤销都会失去操作权。旧记录缺少可信授权时按普通文字保留。已进入模型上下文的提示词不会被追溯删除。

流式关闭标签直到换行或终态才能确定独占一行。分段上限是单条回复 64 块、单块 1 MiB，原生挂载再收紧到 128 KiB，嵌套和总资源另受 TekesUI 配额限制。单块只处理一个完整的 v1.0 信封。格式错误不执行，已确认的文字与原始消息仍保留。动作经可见的后续输入回原会话，禁止直接执行工具。重复提交不自动重发。

开发验收使用 `ui/consumer/tests/apphost_topology_b.rs` 中的独立工单及 `a2ui_capture.rs` 中的宽、窄 Transcript。后者需可用的 Metal 窗口和独立输出目录 `TEKES_A2UI_CAPTURE_DIR`。程序化事件不代表物理输入法、VoiceOver 或性能验收。

## 用户路径

用户请求登记工单。模型可以先用一句话解释，再给出原生表单，最后补充说明。用户提交之后，创建表单的 Agent 收到动作并继续回复。问答只需文字时依旧输出 Markdown。展示 A2UI 源码时使用代码围栏，示例保持文本。模型无需调用渲染工具。

## 归属与依赖方向

| 所属位置 | 唯一职责 | 边界 |
| --- | --- | --- |
| [TekesUI v0.6.0](https://github.com/TekesApps/TekesUI/blob/v0.6.0/docs/design/dynamic-ui.md) | 可选动态运行时和 A2UI 适配器，注册表、目录定义、协议校验、数据绑定、原生控件、出站事件 | 不认识 Transcript、模型、Harness、连接、账号或 Prompt |
| AgentKit 的 contract、session、presentation | 接收能力快照，生成一份模型指令，处理消息分段、作用域、投影、恢复与动作路由 | 只依赖数据和显式接口，不能从根工作区引入原生控件、AppHost、平台或 Swift |
| AgentKit 的 endpoint-kernel、endpoint-pi、endpoint-dsh 及配套扩展 | 把同一指令接入各自公开机制，报告能力和失败 | 不能自行维护组件清单或访问 Harness 私有数据库 |
| AgentKit 的 ui/components、ui/bindings、ui/apphost | 通过 TekesUI 公开 API 提供实际目录，挂载 Transcript 内的动态内容并绑定会话意图 | 不复制 Gallery，不给通用 Markdown 解析器加入 Agent 协议 |
| Tekes | 确定当前窗口能否承载，管理用户策略、部署、进程、授权、版本和扩展资源 | 不在产品里另写回复解析器、控件工厂或 Prompt 模板 |

通用消息顺序和动态内容槽位只识别内容种类、协议标识、原始范围和来源。A2UI 版本、标签语法和指令由可选适配层解释。后续增加协议时沿用同一宿主及端点通道。未提供渲染器的 Web、CLI 和其他消费者保持现状。

## 从渲染能力到模型

1. UI 侧根据实际注册结果调用 [build_renderer_capabilities](https://github.com/TekesApps/TekesUI/blob/v0.6.0/crates/tekes-ui-a2ui/src/capabilities.rs#L842)。按偏好给出 `a2uiRendererCapabilities["1.0"].supportedCatalogIds` 及对应的公开目录定义。自有 basic-core-v3 最多 16 个组件，v2/v1 只在已注册时提供。不宣告完整官方 Basic。ID 用作标识，不在线加载 Schema。仅对接受内联目录的对端发送 inlineCatalogs。
2. 取实际渲染能力、宿主授权、生成端已知目录与可用注入通道的交集。绑定到连接实例、会话、回复目的地和能力代次。会话尚未分配时使用一次性创建关联，收到权威会话 ID 后再绑定。共享会话无法区分发起方与接收方时，使用共同能力或关闭。无交集时不增加 Prompt，也不激活文字中的标记。
3. AgentKit 依据选定目录生成确定性的短指令、必需属性、允许的消息种类、正确绑定语法及少量受校验例子。相同输入在三端使用相同正文，模板、目录和策略摘要可核对。按字节预算先删示例和可选说明，再收窄可生成的组件集合，保留引用闭包。禁止截断 JSON、虚构目录或将未授权功能写入 Prompt。仍超限时保留普通对话并报告原因。
4. 能力元数据用于客户端与 Agent 协商。模型只接收整理后的指令。不得将陌生字段直接加到供应商请求或 session.prompt，不把指令伪装成用户发言。Prompt 只能引导，真正执行前仍需校验。仅将经批准的本地目录信息放入指令，排除用户输入、凭据、路径和会话私有状态。

[协议的能力声明](https://github.com/a2ui-project/a2ui/blob/main/specification/v1_0/docs/a2ui_protocol.md#capabilities-and-metadata)与 [Agent SDK 的模型输出格式](https://github.com/a2ui-project/a2ui/blob/main/python/a2ui_agent/agent_development.md)是两个层次。首期采用 Direct JSON 的标签习惯。以下“单块单对象”是本产品的首期约定，标签不属于 A2UI JSON 字段。Express、MCP 渲染工具和供应商专有输出模式均不作为依赖。

### 模型指令示意

> 简单回答使用 Markdown。用户需要选择、确认或提交结构化信息时，可在正文中单独成行输出 <code>&lt;a2ui-json&gt;</code> 和 <code>&lt;/a2ui-json&gt;</code>，中间仅放一条完整的 1.0 消息。仅使用附录中的目录、组件和事件。介绍语法时请放进代码围栏。不得要求输入密码或直接执行外部操作。

例如已注册 v3 时，一条最小回复可以是

```text
请填写工单摘要。
<a2ui-json>
{"version":"1.0","createSurface":{"surfaceId":"ticket-1","catalogId":"https://tekes.app/a2ui/v1_0/catalogs/basic-core-v3/catalog.json","dataModel":{"summary":""},"components":[{"id":"root","component":"TextField","label":"工单摘要","value":{"@path":"/summary"}}]}}
</a2ui-json>
```

此例只演示绑定。实施时以[工单消费端](https://github.com/TekesApps/TekesUI/blob/v0.6.0/examples/a2ui-consumer/src/fixtures.rs)派生含提交按钮的完整夹具，验证创建、修改、提交、回执与删除。生成示例须通过相同版本的适配器。

## 三种公开接入点

### Native Kernel

由 [bindings](../ui/bindings/src/run.rs) 保留用户原有的 Auto、IdentityProfile 或结构化选择语义，在 [endpoint-kernel](../crates/endpoint-kernel/src/lib.rs) 的创建边界组合已有 preset 和一个有版本、有唯一 ID 的 inline duty。不得把 identityProfile 和 preset 同传，不能将 Auto 强制变成 Coding。无法等价保留原身份、默认模型、工具、权限或选择时，保持原请求并明确报告未启用。用 session.presets.resolve 检查合成结果。

[Kernel 契约](https://github.com/TekesApps/TekesKernel/blob/456f802964c49c0152515b37e0144b6f2afab7a4/spec/session-endpoint.md#session-presets)限定最多 8 层、单层 duty 16 KiB、预设文本合计 32 KiB。计入已有内容。创建后指令冻结，撤销时立即停用本地交互，已有模型上下文不会被清除。需要改变指令时由用户新建会话或显式 fork。委派会继承预设，指令要求仅面向最终用户，子 Agent 内容不自动挂载或获得动作权限。若必须保证不向子 Agent 提供目录，则该路径关闭。无需改 Kernel。

### Pi

由 AgentKit 提供独立扩展，沿 [已有 RPC 启动路径](../crates/endpoint-pi/src/rpc.rs) 显式以 `-e` 加载，保持 `--no-extensions`、控制扩展及用户授权扩展顺序。Pi 1.5.0、1.11.0、1.12.0 的 `before_agent_start` 在本轮向 `event.systemPromptOptions.sections.tekes_a2ui` 写入受控片段，保留其他 sections。每次以当前会话核对，失效时移除自己的贡献。避免替换整个 systemPrompt，检测强制完整提示词、冲突和版本不兼容。验证排队、继续、压缩后与新进程恢复。无钩子运行不得推定已刷新。仅固定能力且独占进程可选 [--append-system-prompt](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/cli.md)，两种路径互斥。

### DeepSeek DSH

由 AgentKit 维护独立 Cordis 插件，注册 [ctx.systemPrompt.section](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/core/system-prompt/README.md)，使用唯一名称和 `interpolate: false`。组装时以 agent.id 核对当前授权，无 Agent、诊断、过期、未知上下文时贡献空串。0.2.2-rc.1 的 standard 预设内 [dsh-persona](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/preset/persona/README.md) 会遮蔽全局 personaSuffix。minimal 使用 complete，外部 section 不生效。不得暗改预设、替换其工具集或绕过 complete。

托管实例使用 0.2.2-rc.1、0.3.0-rc.4、0.3.0-rc.5 或 0.4.0-alpha.1，由宿主显式加载插件。新版的版本桥接需声明连接认证服务，匿名探测仍拒绝。外部实例必须由服务持有者提供可信的协商通道，或预置能力固定、可核验的专用预设，在创建时显式选择 agentPreset。仅列出预设名不证明其内容。现有 session.prompt 无任意系统指令参数。不能证明支持时关闭，不篡改用户消息。Pi 和 DSH 使用上游原包，禁止 Fork、改源码、覆盖安装目录或改全局配置。

## Transcript 的收发与恢复

| 阶段 | 处理与可见结果 |
| --- | --- |
| 接收 | 原始消息为事实来源。只处理已有授权、来自面向用户的 assistant 正文的独立标记行。代码围栏、行内代码、引用、工具结果、思考、系统、用户及历史导入文本不执行。保留 Markdown 的原始顺序和复制语义。 |
| 分块 | 按消息维护有界增量解析状态，支持 UTF-8、CRLF、标签、字符串和转义跨分片。流中先显示完整文字，封闭块校验前不挂载控件。一次回复可有多块。避免用正则扫描整段历史。 |
| 校验 | 将原始 JSON 交给 TekesUI 适配器以保留重复键诊断。实施时明确分块字节数、深度、表面数量与超限策略，结合框架限额。拒绝未知目录、非法引用、意外消息与未经授权的 URL、媒体和函数。首期不开放敏感输入、自动外部调用和远程加载。 |
| 异常 | 未闭合、取消、超限、非法消息均不得留下可操作的半成品。保留前后文字及最后有效状态，原位显示可读提示和可查看的静态源文。错误保留路径与原因，不自动向模型发送修复请求。 |
| 更新 | 按端点、会话、创建者和 surfaceId 查找对应表面，代次隔离重建实例。创建消息锚定原位置，后续更新只修改已知目标。删除或换会话释放交互权。流与终态按来源消息、修订和块位置去重，终态重写时撤销失效投影。 |
| 交互 | 在原 Transcript 列宽内使用原生组件。保持阅读位置与跟随最新状态，流式布局变化不抢 Composer 或表单焦点。输入法组字优先，Enter 不穿透到 Composer。窄窗、键盘顺序、错误定位、选中复制、禁用与等待状态沿用既有契约。 |
| 恢复 | 仅在来源、能力和版本可重建时按序重放已验证内容。只读回放不得触发网络、函数、提交或重新授权。缺创建帧、旧历史无可信元数据、跨窗口换端点或 fork 时保持静态，不能借同名 ID 绑定当前会话。 |

### 点击之后

TekesUI 产生标准 action 等出站消息。AgentKit 捕获原 SessionEndpoint、发起者、Surface 代次、事件身份和触发时的授权；发送前重新核对。动作名称只作数据，不据此授予执行命令、付款或文件权限。默认只送显式绑定的上下文。只有 sendDataModel 为真且宿主允许时才向同一创建者携带允许的快照，绝不记录敏感值。

先验证各端能否使用专门的结构化回传通道。没有该通道时，拟将用户明确触发的动作作为可见的结构化后续输入，经既有提交路径发往原会话，保留来源与动作身份。这属于产品的传输约定。不得伪造系统角色或把模型返回当作新的用户确认。不能可靠绑定时只读并说明原因，Prompt 能力同步收窄。未确认、断线或结果未知时不自动重发。重试前需用户核对，避免重复业务动作。

## 验收与交付边界

- 合同与端点在先。以同一工单验证有无能力、提示词预算、目录不匹配、冲突和撤销。各端分别捕获脱敏的实际模型入参和真实回复，单元测试不替代真实协议验收。
- 对同一混排样本逐字切分，含多块、围栏源码、取消、重复键、错误后续文字、终态更正、历史分页与并发同名表面。断线、重复点击、旧回执、跨窗口和 fork 均不串发。普通 Markdown、工具、推理和无 UI 构建回归。
- [原生 UI 工作区](../ui/README.md) 与 Tekes 使用同一已发布 TekesUI 修订。AgentKit 根工作区保持独立。更新 [session-endpoints.md](session-endpoints.md) 时只填实测能力。真实 Tekes 和第二个公开 API 消费端分别验证，保留 Web 兼容性。
- 依据 [Gold7](https://github.com/TekesApps/TekesUI/blob/v0.6.0/docs/design/gold7.md) 的 G1–G7，分列设计契约、接入与实际体验。回放、离屏、原生键鼠、中文 IME、辅助功能与性能各自记录。实现、验收、合并和发版分别记账。本次实施授权限隔离候选与验收。

## 关联任务

- [Tekes #118](https://github.com/TekesApps/Tekes/issues/118) Tekes 宿主接入与跨仓交付跟踪
- [TekesAgentKit #188](https://github.com/TekesApps/TekesAgentKit/issues/188) 按客户端能力生成可复用的模型提示词
- [TekesAgentKit #189](https://github.com/TekesApps/TekesAgentKit/issues/189) 混合回复、原生表面与会话动作回传
- [TekesAgentKit #190](https://github.com/TekesApps/TekesAgentKit/issues/190) 通过现有 Session Preset 注入独立指令层
- [TekesAgentKit #191](https://github.com/TekesApps/TekesAgentKit/issues/191) 用受控扩展按会话注入 System Prompt Section
- [TekesAgentKit #192](https://github.com/TekesApps/TekesAgentKit/issues/192) 独立 Cordis 提示词插件与外部端点能力确认
- [Tekes #119](https://github.com/TekesApps/Tekes/issues/119) 实际模型生成、Transcript 交互和历史恢复
