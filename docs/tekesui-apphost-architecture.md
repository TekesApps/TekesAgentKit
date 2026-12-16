# AgentKit × TekesUI `AppHost` 容器架构规范

状态：正式设计基线（通过精确公开提交 `5b1c6f13832da600ae76920c121fce9dd3a60785`、`pinType: exact-commit` 消费 `TekesUI` `0.5.6` 包族）。

## 原生草稿、权限和转录

- [跨连接草稿](https://github.com/TekesApps/TekesAgentKit/issues/148)由宿主通过 `set_draft_harness_hooks` 选择本地实例并准备连接。连接准备好后，宿主为接收端绑定设置项目权限、附件策略和提供方，在首次刷新前用 `set_draft_model_default` 设置新建会话的模型。仅在端点当前的供应商和模型均与草稿匹配时沿用该端点的推理档位。其他模型采用自身的可用档位，不支持推理的模型省略该参数。调用 `submit_draft_to` 时再次核对用户选择和原始草稿。目标已有内容时保留两份输入。宿主应在 `set_draft_retarget_hook` 收到迁移通知时同步转移实例选择。已发送的线程固定在原端点。
- [权限变更](https://github.com/TekesApps/TekesAgentKit/issues/146)使用协议值。交互式宿主通过 `set_full_access_confirmation` 提供确认入口。没有回调、取消或会话已切换时均放弃操作。普通会话的变更在端点确认后才生效。需要持久化的宿主可以用 `set_live_approval_hook` 保存已确认的主会话权限。该回调在后台线程执行，不应直接操作窗口。新草稿无用户设置时按目标策略选择，Pi 使用其端点默认值。
- [侧栏搜索](https://github.com/TekesApps/TekesAgentKit/issues/147)保留输入法的组合文本，只向搜索绑定提交确认的值。切换项目或语言不改变 Threads 的分组规则。
- [转录](https://github.com/TekesApps/TekesAgentKit/issues/38)隐藏推理时，在首段回复或工具调用前显示本地化的等待状态。展开推理后短内容按实际高度显示，长内容可单独滚动。工具操作和回答留在外层。

## 独立窗口与阅读样式

[Tekes 主窗口](https://github.com/TekesApps/Tekes/issues/34)为每扇窗口创建各自的工作台、RunController、Composer 草稿、侧栏绑定、面板工厂和唤醒句柄。同一端点可共享 SessionRuntime 和线程偏好，历史订阅按窗口释放。宿主负责隔离导航目录，确定前台命令目标，并在无法同步切换所有窗口时保护仍被使用的运行时。键盘区域的顺序属于宿主。侧栏按实际挂载的分组列表获取焦点，不能假定只有一个固定列表。

[阅读偏好](https://github.com/TekesApps/Tekes/issues/35)由宿主选择，转录和阅读器复用 TekesUI 的可选 Markdown 样式。主程序和原生 AgentKit 应引用相同的 TekesUI 发布提交，以保持组件类型及线程内偏好的一致性。无界面端不依赖这些窗口或排版 API。

## 0.7.0 宿主接入变更

- #46、#132：`NavigationOptions::scoped(data_root, scope)` 接收宿主数据根目录。初始条目由宿主明确提供。恢复历史不能给未选中的工作区或新会话草稿指定发送目标。新访问和轮次条目使用跨启动唯一的 ID，目标仍由 route 和 params 表达。`pick_project_folder()` 仅选目录，项目切换由宿主负责。侧栏打开其他文件夹时选择该项目独立的 NewThread 草稿，重选当前项目保留原会话，只有输入框内显式改选项目才迁移草稿。宿主注册 `set_new_thread_hook` 后，仅明确的新对话命令通过回调选择目标，宿主检查端点已注册再调用 `begin_new_thread_in_project`。默认值变更不新建或切换会话。侧栏、菜单和恢复入口通过 `trigger_open_settings()` 共用宿主回调。
- #21、#42、Tekes#36：在创建容器前调用 `workbench.set_locale(AgentLocale::ZhHans)` 选择简体中文，默认 `AgentLocale::En` 沿用既有文案。语言随当前工作区装配，不影响协议、项目名、用户输入、菜单命令值、分组或控件身份。
- #21：宿主通过 `active_session_title()` 获取当前线程标题（含待确认的重命名），通过 `active_project()` 获取项目标签。未配置端点（`unconfigured`）隐藏模型等工具栏菜单。注册设置回调后，空白对话显示可打开设置的提示。未取得目录且用户没有选择模型时，模型菜单显示为禁用的通用标签。未启用会话预设的旧宿主此时保留第四个禁用的推理占位。缺少已锁定预设时不显示虚构的预设名。
- #34：宿主用 `set_local_file_picker` 返回所选文件路径，取消时返回 `None`。选取前捕获草稿目的地，文件按 `ComposerArtifact::Reference` 编入 `user_references` 文本，文件内容仍由目标环境的访问权限决定。未提供选择器时容器禁用加号。Return 提交，Shift+Return 换行，组合输入由 TekesUI 文本控件处理。宿主可通过 `set_format_composer_text(true)` 使用 MarkdownEditorContent 实时预览，默认使用纯文本控件。格式切换避开组合输入，选择区域保持在源码 UTF-16 坐标，发送与草稿始终取 Markdown 源码。
- #133：输入框右侧依次为发送或停止和添加文件，两个按钮各占至少 28 pt。普通输入和 Markdown 输入共用 `workbench.locale().composer_label()` 作为辅助功能名称。主窗口工具栏按运行环境、审批、模型、可用时的推理强度排列，模型没有推理级别时不显示强度菜单。宿主可在末尾增加会话预设。依据 [主窗口工具栏](https://github.com/TekesApps/TekesSwift/blob/09701544d508e9601b360f9176f23c4d451e8b3b/Tekes/AppShell/MainWindowToolbar.swift#L351-L365) 与 [输入框布局](https://github.com/TekesApps/TekesClientKit/blob/c289bc9d33edcd83a782ac17927a8c65a027eccd/Sources/Composer/ComposerCardView.swift#L1733-L1777)。
- [#136](https://github.com/TekesApps/TekesAgentKit/issues/136)：工作区切换与导航恢复期间，动态面板按宿主广播的导航状态和当前工作区决定是否显示，并在动作派发时重新检查。SideChat 与只读子任务依父会话端点和目录归属，文件预览要求活动工作区与实际绑定匹配。暂时移除非当前面板的交互内容，切回原项目后复用原控件与草稿。未启用导航或未指定项目的宿主仍可独立使用面板。
- [#137](https://github.com/TekesApps/TekesAgentKit/issues/137)：未注册工作区解析器的宿主通过 `attach_workspace_binding` 绑定工作区时，使用当前项目或已选会话的端点与目录登记该绑定。首次渲染发现同一项目时使用原工作区 ID，其他端点或目录不能借用该绑定。
- #135：原生用户气泡优先显示正文，按来源分隔引文、批注和工作区文件。复用 `annotation_input_presentation` 解析已知格式，未知或损坏的输入按原文显示。只有初始标题事件、当前标题、首条用户消息经空白折叠后的前 40 个字符三者一致，且可解析该消息时，侧栏与工具栏才使用本地摘要。网络发送、日志、离线镜像和改名确认始终使用原始值。
- #38、#133：正文、输入卡和回到底部按钮共用居中列。普通宽度单侧留白 50 pt，正文最多 770 pt。低于 420 pt 先压缩边距以保留 320 pt 正文，低于 360 pt 保留双侧各 20 pt 的滚动及焦点空间。Markdown 正文、SideChat 和 Markdown 预览消费 TekesUI 的样式偏好。`set_show_reasoning` 与工具展开互相独立。更新操作提示时比较完整提示，按当前控件挂载身份、RunScope、操作 ID 和版本处理点击。
- #42：单端无本地覆盖时在同一运行时读锁内投影 Threads，路径先去重再离锁解析。多端分别取快照，避免持有不同端的嵌套读锁。局部修改使用独立快照，保持活动、归档和改名语义。

## 1. 四层所有权与边界

| 层 | Crate / 归属 | 拥有 | 明确不承担 |
|---|---|---|---|
| **TekesUI** | `tekes-ui-controls`, `tekes-ui-app-host`, `tekes-ui-settings`, `tekes-ui-render`, `tekes-ui-platform-macos` | `AppWindow`、`PresentationOptions`（`nav_bar` / `focus` / `others` / `OthersGroup` / `ContainerFactory`）、`ContentHost`、`TextFieldContent`、受控草稿事务、`ReadingController`、前插阅读锚点、窗口级 `NavigationOptions` / `SettingsWindow` / `WindowWake`、Metal/CoreText/AX 桥接 | Agent 会话生命周期、SEP/WSE 协议、草稿/提交身份归属、第二套 Run 状态机 |
| **AgentKit Headless & Presentation** | `crates/{contract,session,presentation,web}` | `SessionRuntime`、`RunController`、`RunSnapshot`、`SideChatController`、`SummaryFacts`、`AgentTask`、`ChildRun`、`WorkspaceServiceEndpoint` 契约、批注与提交幂等/陈旧防护 | UI 控件布局、窗口管理、平台原生事件 |
| **AgentKit UI Components & Bindings** | `ui/components` (`tekes-agent-components-ui`), `ui/bindings` (`tekes-agent-ui-bindings`) | 槽位无关的 Agent `Content` 组合（`TranscriptSurface`, `ComposerSurface`, `SidebarSurface`, `SummarySurface`, `TasksQueueSurface`, `FilesSurface`, `ChangesSurface`, `ArtifactSurface`, `ChildRunSurface`, `SideChatSurface`）、响应式宽度布局、Fenced Bindings、`WorkspaceBinding` | `AppWindow`、`SettingsWindow`、`objc2`、具体 `tekes_kernel` 进程启动、与 `AppHost` 竞争的自建 `SplitView + TabStrip` 外壳 |
| **AgentKit `AppHost` 适配层** | `ui/apphost` (`tekes-agent-apphost`) | `SharedAgentWorkbench`（无跨容器借用冲突的共享协调器 + 意图信箱 + `WindowWake` 分发）、`ManagedAgentContainer`（`ContainerContent` 实现）、各标准 `LocalContainer` / `ContainerFactory` 构造器、`AgentSettingsOwner`、`ComponentDefinition` V2 适配descriptor | 宿主的整体窗口布局（`PresentationOptions` 决策）、业务主视图、凭据与系统权限 |
| **Desktop Host / Consumer** | `ui/demo`（形态 A）及外部宿主如 `ui/consumer`（形态 B） | `AppWindow` 装配（决定哪些容器进 `nav_bar` / `focus` / `others`）、业务主视图、认证/端点配置、自定义领域 `ArtifactViewerProvider` 注入 | 复制 Agent 状态机或直接读取 harness 私有库 |

> **关键原则**：AgentKit **不再**交付自管的 `SidePanel(SplitView + TabStrip)` 外壳。窗口三区布局、Tab/Group 切换、`Others` 列表堆叠与 `focus ↔ others` 原位交换完全由 `TekesUI` 的 `tekes-ui-app-host` 承担；AgentKit 交付标准、可复用、槽位无关的 `Container` 单元。

## 2. 标准 `AgentKit` 容器目录

所有容器单元同时暴露底层 `Content` 视图组件与 `ui/apphost` 标准 `Container` / `ContainerFactory` 构建器：

| 容器单元 | 对齐 ClientKit 能力 | 推荐 `AppHost` 槽位 | `Others` 呈现模式 (`ContainerPresentation`) | 实例策略 (`ContainerFactory`) | 关键 `AppHost` 能力对接 |
|---|---|---|---|---|---|
| `AgentRunContainer`（亦可拆分为 `TranscriptContainer` + `ComposerContainer`） | `TranscriptRendering` + `Composer` + 内联审批/提问卡 | `focus` 或 `others`（可原位互换） | `Tab` | `Single` | `focus_switch`、`search_entry`（窗口 `Cmd+F`）、`prepare_resources`（内联图片纹理）、`WindowWake` |
| `SessionSidebarContainer` | 会话列表、多端分组组织（项目文件夹/时间/活动状态/端点/平铺）、独立置顶区、可选归档区、搜索排序、折叠偏好、Pin/Rename/Archive | `nav_bar`（或 `others`） | `Tab` | `Single` | `take_navigation_request()` 接入窗口 `NavigationOptions` 历史前进/后退 |
| `SummaryContainer` | 会话摘要、Goal/Context、Usage 统计、产出/子代理索引 | `others`（亦可换入 `focus`） | **同时支持 `Tab` 与 `List { height }`** | `Single` | 在 `OthersTab::List` 中与 `TasksQueueContainer` 纵向堆叠 |
| `TasksQueueContainer` | 排队消息（Edit/Remove）+ 后台 `AgentTask` 状态列表 | `others` | **`List { height }` 优先**，亦支持 `Tab` | `Single` | epoch/connection 防护；点击子代理投递 `OpenChildRun` |
| `WorkspaceFilesContainer` | 项目文件树、路径模糊搜索、Git 状态标记 | `others`（可换入 `focus`） | `Tab` | `Single` | 激活文件投递 `OpenArtifact` 或附加入 `Composer` |
| `WorkspaceChangesContainer` | Working Tree / Turn Changes、统一 Diff、revision 校验提交 | `others` 或 `focus` | `Tab` | `Single` | `focus_switch` 窄/宽切换；行选区回传 `ArtifactSelectionReference` |
| `ArtifactViewerContainer` | 代码/文本/Markdown/图片预览、选区批注回传、宿主领域扩展 (`ArtifactViewerProvider`) | `others`（由 `ContainerFactory` 自动形成 `OthersGroup`） | `Tab` | **`Multiple`** | 惰性按文件打开、关闭自动注销 GPU 纹理与 staging 资源 |
| `ChildRunContainer` | 只读/有界历史子代理轨迹 + 分页加载 + 缺失提示 | `others`（自动 `OthersGroup`） | `Tab` | **`Multiple`** | 按 `task_id` 创建独立只读副本，绝不伪造主运行 `Composer` |
| `SideChatContainer` | 独立草稿/IME 的侧边临时分支对话 | `others`（自动 `OthersGroup`） | `Tab` | **`Multiple`** | `ComposerDestination::SideChat` + `PaneAccess` 门控 + 关闭安全清理 |
| `AgentSettingsOwner` + `HarnessSettingsContainer` | 外观/缩放偏好 + Agent 行为偏好 + Harness 命名空间设置 | `SettingsWindow` (`SettingsOwner`) + 可选 `others` Tab | 独立设置窗 / `Tab` | 单例 `SettingsOwner` | 对接 `SettingsOwner::with_display_preferences`、`settings_undo` 与 CAS `revision` |

## 3. 跨容器共享状态与生命周期规则

1. **零兄弟借用（Zero-Sibling-Borrow）**：严禁在 `with_host`、`on_action`、`on_command` 或 `prepare_for_render` 内持有 `AgentWorkbenchState` 的可变借用跨越另一个容器的 `ContentHost` 操作；严禁直接访问兄弟容器的 `ContentHost`。
2. **共享协调器模式（`SharedAgentWorkbench`）**：
   - 容器事件（如 Sidebar 选中会话、Files 打开文件、Artifact 回传代码选区、Composer 发起发送）仅把紧凑动作写入 `SharedAgentWorkbench` 的命令队列 / 状态版本并释放 `RefCell` 借用，随后调用所有已注册 `WindowWake::wake()`。
   - [宿主轮询与窗口唤醒](https://github.com/TekesApps/TekesAgentKit/issues/144)：如果后台发布者已经唤醒相关窗口，宿主在渲染前的 `set_host_poll_hook` 回调中首次观察到该结果时调用 `advance_host_revision()`。它仅递增并返回共享版本，导航与正文容器在同一帧即可读取，无需再次唤醒。新交互、连接切换、偏好变更等仍通过 `bump_revision()` 通知所有窗口。独立后台发布保留原有唤醒流程，不按时间过滤通知。
   - 每个 `ManagedAgentContainer` 在下一次 `prepare_for_render()` 时检查版本戳：仅更新自己的 `ContentHost`。
3. **隐藏态节流（`set_active`）**：当某容器处于未选中的 `Others` Tab 或被遮盖关闭态时，仅记录最新 `source_revision`，推迟重建 UI 树直到重新激活并进入渲染前置流程。
4. **原位槽位交换与响应式布局**：
   - `focus_switch` / `PresentationState::promote` 仅移动容器 ID 槽位，绝不克隆或销毁重建 `ContentHost`。
   - 所有组件以 `width < 520.0` 为 `Compact` 断点、`width >= 520.0` 为 `Expanded` 断点，仅重排视觉控件而不更换底层 `TextFieldContent` / `ReadingController` 实例，确保槽位互换后 `mount_identity()`、滚动锚点与中文 IME `preedit` 完全保留。

## 4. 双形态桌面 `AppHost` 验收定义

- **形态 A（Agent 工作台布局 — `ui/demo`）**：
  - `nav_bar`: `SessionSidebarContainer`（提供 `NavigationOptions` 工具栏目标）
  - `focus`: `AgentRunContainer`（`Transcript + Actionables + Composer`）
  - `others`: `[SummaryContainer(List), TasksQueueContainer(List), WorkspaceFilesContainer(Tab), WorkspaceChangesContainer(Tab), HarnessSettingsContainer(Tab)]` + `ContainerFactory(Multiple)`（`ArtifactViewer`, `ChildRun`, `SideChat`）
- **形态 B（宿主业务主导布局 — 独立公开消费者 `ui/consumer`）**：
  - `nav_bar`: 宿主领域大纲树（`domain-outliner`）
  - `focus`: 宿主领域画布（`domain-canvas`）
  - `others`: `AgentRunContainer` + `SummaryContainer(List)` + `TasksQueueContainer(List)` + `WorkspaceFilesContainer` + `WorkspaceChangesContainer` + 注入自定义 `.cadspec` 查看器的 `ArtifactViewerContainer` 工厂
  - **必测项**：通过 `workspace_switch(true)` / `focus_switch` 将 `AgentRunContainer` 从 `others` 换入 `focus` 再换回，断言 `ContentHost` 挂载身份不变、滚动锚点不变、中文 IME `preedit` 组字不中断。

## 5. `nav_bar` Threads 组织与跨端点路由契约

`SessionSidebarContainer`（通过公开的 `SharedAgentWorkbench` 与可选 `SidebarWorkbenchBinding` / `ThreadPreferences` 接入宿主）负责 NavBar 内的会话组织与多端点展示：

1. **五种分组视图与分区结构**：支持 `Folder`（项目文件夹，默认）、`Time`（Today / Yesterday / Previous 7 Days / Previous 30 Days / Older）、`Activity`（Waiting for Input / Running / Queued / Failed / Idle / Not Started）、`Endpoint`（按端点聚合）及 `None`（平铺 `Threads`）；`Pinned` 作为独立分区置顶，`Archived` 由 `Show Archived` 偏好开关按需显示；自动过滤 `Subagent` 与 `Ephemeral` 临时子会话，保留 `DurableFork`。
2. **完整地址身份与单源动作状态**：选择、高亮、右键菜单、改名、置顶与归档/恢复全部携带完整的 `SessionAddress { endpoint_id, session_id }`；`SidebarWorkbenchBinding` 仅管理视图组织偏好、搜索词、置顶与应用层归档，所有 `rename` / `archive` / `unarchive` RPC、乐观投影覆盖、确认回执与会话错误隔离统一委托给 `endpoint_id` 对应的唯一 `RunWorkbenchBinding`，不存在第二套动作状态或跨端点误回退。
3. **非当前行与同 ID 跨端菜单契约**：逐行右键菜单 1-对-1 绑定在对应行的 `ComponentId` 与 `mount_identity()` 上，列表级菜单 1-对-1 绑定在各自 `Disclosure` 分组的 `KeyedSelectableListContent` 上；在当前会话保持选中且切换分组/搜索/折叠时，对非当前行或其他端点同名会话打开菜单只作用于原目标且不切换当前选中会话；通过 `Shift+F10` / `AXShowMenu` 打开列表菜单时直接按目标行完整 `SessionAddress` 与当前归档状态对齐菜单条目与动作（不依赖中间业务刷新），目标消失或变化时自动撤销陈旧菜单。
4. **v5 偏好存储兼容与回退策略**：`ThreadPreferences` 保持磁盘格式版本 `version: 5`（不升 v6），通过向后兼容的可选字段保存 `groupBy`、`collapsedGroups` 与 `showArchived`；无论是 UI setter 还是直接调用 `ThreadPreferences::set_sidebar_preferences`，都会先按 `expected` 双向归一化并同步 `groupBy`/`groupByFolder` 与 `collapsedFolders`/`collapsedGroups`（单侧修改同时落盘到两组字段，双侧同时互斥修改显式拒绝）。
   - **Sidecar 故障隔离与诊断**：`thread-preferences.archived-hints.json`（格式 `version: 1`）的 JSON 解析或版本校验失败与 v5 偏好文件完全隔离——`ThreadPreferences::open` 成功打开且不丢失有效的 `v5` `pins`、分组、sort 与后续写入；损坏或未知高版本的 sidecar 原文在磁盘保留不被静默覆写（写入被拒并返回显式错误），宿主通过 `archived_hints_diagnostic()` 记录诊断。
   - **旧版只读打开（如 `eeec3916`）**：可无错读取新版写出的 v5 文件，原磁盘字节保持不变；非 `Folder` 分组在旧版安全回退为平铺视图，并保留原有 `pins`、`applicationArchived`、`sort` 与已同步的 `collapsedFolders`。
   - **旧版修改后保存再升级**：由于旧版 `eeec3916` 结构体仅声明旧有字段，一旦在旧版上修改并保存任意偏好/置顶（例如在单个作用域改一个 pin），重新序列化会写回旧版已识别的字段（保留共同设置、`pins`、`applicationArchived`、动作回执及 `groupByFolder`/`collapsedFolders`），但会跨作用域丢弃旧版未知的新字段（如非 `Folder` `groupBy`、非文件夹 `collapsedGroups` 与 `showArchived`）；v5 格式不承诺无损回滚写入保留。
5. **Native Kernel 归档发现、校验、主点击与分页生命周期**：Native Kernel V4 无 `workspace-sync` 且活跃 `session-inventory` 会移除已归档会话。`RunWorkbenchBinding` 在发起归档前保留原摘要元数据，收到确认回执后将其纳入 `Archived` 视图并把轻量索引（`HarnessArchivedHint`）写入隔离的同级文件 `thread-preferences.archived-hints.json`（允许 `title: None` 的无标题空会话）；同组内基于最终渲染输出名称集合校验唯一性：无碰撞的唯一标题保持用户原文，同名行优先渲染尾部短标识消歧（`New conversation · <tail6> (Archived)`），当另一行原始标题恰好等于已生成的消歧名称或尾部短标识发生碰撞时，按需为冲突项补充 `· <tail6>`、`endpoint_id:` 或延长可区分后缀直至视觉名称与可访问性名称均唯一。
   - **分页检索与代数屏障**：`search_archived_threads` 按 50/页携带 `after: nextCursor` 连续翻页直至 `reachedEnd == true`（取消固定 64 页截断上限，仅保留非递增/重复游标防循环保护，并支持 `cursor-stale` / `catalogDigest` 漂移重查），并以 `archived_search_gen` + `connection_epoch` 隔绝切换搜索词、清空查询或关闭 `Show Archived` 后的过期页回落，避免串页污染结果与本地提示。
   - **左键主点击不打开归档 journal**：在 `SessionSidebarContainer` / `SharedAgentWorkbench` 中左键点击 `Archived` 行仅展示带明确 `Restore` 按钮的内联提示条，保持当前活动会话、正文可见与 `Archived` 未选中状态，不切换 `Run`、不打开 `session-journal`（保持 `#56` 语义）；通过行内右键 `Unarchive` 或提示条 `Restore` 按完整 `SessionAddress` 发送单次 `session.unarchive`。
   - **启动校验与 Kernel `v0.9.24` 已知元信息缺口**：重连或冷重启后，`reconcile_archived_records` 通过只读 `thread.search(sessionId, visibility: "archived")` 核验状态。`TekesKernel v0.9.24` 当前未提供只读按 `sessionId` 获取单条归档摘要的公开 RPC（且 `thread.search` 要求非空 `query`），因此无标题或离线期间被其他客户端恢复+改名+重归档的会话会返回 `results: []`；AgentKit 借助 `thread.search` 基于同 `sessionId`+`archived` 范围计算出的 `catalogDigest` 区分“标题查询未命中/无标题但仍处于归档态（`catalogDigest != EMPTY_THREAD_SEARCH_CATALOG_DIGEST`）”与“权威空目录/已恢复（`EMPTY_THREAD_SEARCH_CATALOG_DIGEST` 或出现在活跃 inventory）”，在不误删有效 hint 的同时保留原 `SessionAddress` 以便检索或恢复；若后续 Kernel 增加只读 `thread.get` / `session.summary`，即可在冷启动直接刷新离线改名后的最新标题而无需等待重新检索。
