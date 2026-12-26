# TekesAgentKit

[![Rust headless](https://github.com/TekesApps/TekesAgentKit/actions/workflows/ci.yml/badge.svg)](https://github.com/TekesApps/TekesAgentKit/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**A Rust Agent client suite for multiple Harnesses — independent SessionEndpoints, memory projection, and renderer-free Run / Transcript / Composer state.**

面向多个 Harness 的共享 Rust Agent 客户端库。没有 Swift，不依赖 TekesUI、SQLite 或 harness 的内部数据库；本地连接不需要客户端磁盘 Mirror。

## SessionEndpoints + 共享 Web 服务

`v0.4.0` 已发布 Native 与现有 [TekesWebUI](https://github.com/TekesApps/TekesWebUI) 的交付。
`0.5.0` 代码扩展三端适配、共享控制接口及宿主 WorkspaceService；精确验收范围以
对应发布附件为准，不把历史 tag 的结果升级为新版本结果。浏览器应用与认证/凭证/进程宿主仍在
TekesWebUI，AgentKit 的 `tekes-agent-web` 仅提供私有 JSON-lines 桥接，不另建 HTTP 服务。

共享权限 DTO、Run/Transcript/Composer、任务/子代理与观察生命周期通过该服务消费。
[共享宿主控制接口](docs/host-controls.md)、[Web 服务契约](crates/web/README.md)、[任务/子代理契约](docs/web-family-contract.md) 和
[本期范围与门禁](docs/headless-web-delivery-scope.md) 记录精确边界。Native/Pi/DSH 的实际
协议、性能和浏览器验收仍须绑定最终程序；已知失败不改列 Unsupported。
Rust 原生 TekesUI 的非必要扩展延后，既有代码和原生专属门禁保留，不作为隔离 Web
版本的依赖。当前已有本机入口由现有 WebUI 的 setup/start/stop/status/open 复用。

## 当前阶段

`v0.1.0` 保存三个 SEP 与无 UI presentation 的阶段成果；`v0.1.1` 增加公开仓库的 MIT 授权、包元数据和使用文档；`v0.2.0` 冻结任务、子代理、SideChat 与 Summary 的无 UI 状态层；`v0.3.0` 补齐 Pi 子代理与 Native 有界子历史，见 [说明](docs/child-history.md)。API 仍处于早期阶段，crate 尚未发布到 crates.io（`publish = false`）。宿主应固定 tag/完整 commit，升级前检查变更。

以下表格保留早期协议验证版本，不代表本轮完整验收；本轮目标为 Kernel 0.9.27、Pi 1.12.0、DSH 0.3.0-rc.4。

| Endpoint | 历史验证版本 | 权威数据路径 |
|---|---|---|
| `NativeSessionEndpoint` | Kernel **0.9.1 / v4**（兼容 0.9.0；子历史需 0.9.1） | bearer HTTP、WebSocket mux、journal 与 frozen-cut history |
| `PiSessionEndpoint` | Pi **1.3.0** | 每会话原生 stdio RPC、native entry tree 活动分支 |
| `DshSessionEndpoint` | DSH **0.2.1-rc.2**，兼容 **0.2.0-rc.2** | 认证 Remote HTTP/mux、journal/page、multipart 文件 |

已实现会话地址/指针、历史恢复、文件读取/观察、附件、交互回传和显式能力检查；独立 presentation 层提供 Run、Transcript、Composer 和连接状态。Pi 保留原生 entry ID，不伪造 journal sequence。DSH 官方未提供的 ephemeral fork/discard 明确返回 Unsupported。

历史投影在内存中。Pi 的宿主指针、receipt、队列及 Goal 元数据用于会话恢复和提交去重，不是 transcript Mirror。可选远端 durable cache、正式 UI 控件、生产 launcher 和大历史性能验收尚未交付。独立 [UI 试点 workspace](ui/README.md) 已接入 TekesUI 开发快照，复用现有 presentation；不属于 v0.3.0 发布 API，也不影响默认 headless 构建。

## 开始使用

需要 Rust **1.95.0**（由 `rust-toolchain.toml` 固定）与 Python 3。普通构建/单测不需要 Kernel、Pi、DSH、Node、Swift 或模型凭证。

```sh
git clone https://github.com/TekesApps/TekesAgentKit.git
cd TekesAgentKit
cargo build --workspace --locked
cargo test --workspace --locked
```

Git 消费示例（多个包位于同一 workspace）：

```toml
[dependencies]
tekes-agent-contract = { git = "https://github.com/TekesApps/TekesAgentKit", tag = "v0.3.0" }
tekes-agent-session = { git = "https://github.com/TekesApps/TekesAgentKit", tag = "v0.3.0" }
tekes-agent-presentation = { git = "https://github.com/TekesApps/TekesAgentKit", tag = "v0.3.0" }
tekes-agent-endpoint-kernel = { git = "https://github.com/TekesApps/TekesAgentKit", tag = "v0.3.0" }
```

本项目的已推送版本 tag 不移动；对审计要求严格的构建可改用 tag 对应的完整 `rev` 并提交 Cargo.lock。开发期 `path` override 应显式配置，不依赖隐式 sibling checkout。

连接流程是：宿主启动/配置 harness → 创建 connector → 启动 `SessionRuntime` 并等待 ready → 创建/打开 session → 选配 `RunController`。完整示例和配置见 [快速入门](docs/getting-started.md)。

## 包与边界

| Crate | 职责 |
|---|---|
| `tekes-agent-contract` | wire DTO、SessionEndpoint、能力、HostServices 和文件/历史契约 |
| `tekes-agent-session` | registry、SessionRuntime、内存投影、重连、分页及公开会话 API |
| `tekes-agent-endpoint-kernel` | 独立 Native / Kernel v4 adapter |
| `tekes-agent-endpoint-pi` | 独立 Pi adapter，含基于官方 extension API 的小型 JS companion |
| `tekes-agent-endpoint-dsh` | 独立 DSH Remote adapter |
| `tekes-agent-presentation` | 无渲染器的 Run / Transcript / Composer / 连接状态及观察 API |
| `tekes-agent-headless` | 从 stdin JSON 配置的批处理 consumer，适合协议验收 |
| `tekes-agent-components` | 未来控件入口，当前仅骨架，未接 TekesUI |

宿主拥有凭证、安装、路径授权、模型/权限配置、窗口及产品能力；通过配置或 `HostServices` / `SubmissionPreparation` 显式注入。库不读取用户全局凭证，也不自动安装或切换其他产品的 runtime。

## 验证

与 GitHub Actions 相同的检查：

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
python3 scripts/check-headless-boundaries.py
```

Rust 回归覆盖协议、投影和状态层。真实运行时验收使用临时 HOME、独立状态目录和本地合成 provider，不调用付费模型；任选已经安装好的 runtime：

```sh
python3 scripts/test-real-session-endpoints.py \
  --kernel-root /absolute/kernel-0.9.0-checkout \
  --pi-root /absolute/pi-1.3.0-installation \
  --dsh-root /absolute/dsh-0.2.1-rc.2-installation
```

Kernel root 需已有兼容的 supervisor/worker/helper/workspace-service；Pi/DSH root 需包含脚本约定的 Node/CLI 布局。此验证不能由没有这些运行时的公共 CI 替代。另有 `scripts/test-real-kernel.py` 验证取消结算和冻结分页。

DSH 可安装到专用新目录，安装器记录精确包版本、integrity 与 lockfile 哈希：

```sh
python3 scripts/install-dsh-runtime.py \
  --node-root /absolute/node-24-runtime \
  --destination /absolute/new-dsh-0.2.1-rc.2-runtime
```

## 文档

- [TekesUI 短接入契约](docs/tekesui-integration-contract.md) · [消费侧缺口](docs/tekesui-gaps.md) · [Rust UI demo](ui/README.md)
- [快速入门与 Rust API](docs/getting-started.md)
- [Headless JSON 配置与命令](docs/headless-cli.md)
- [三端能力、session pointer 与验收](docs/session-endpoints.md)
- [Run / Transcript / Composer / 连接状态](docs/headless-presentation.md)
- [Kernel v4 同步、历史及恢复](docs/headless-kernel.md)
- [路线与交付边界](docs/roadmap.md)
- [阶段变更](CHANGELOG.md) · [贡献说明](CONTRIBUTING.md)
- [SEP 源码/运行时基准](docs/headless-source-baseline.json) · [presentation 参考基准](docs/presentation-source-baseline.json)

[初始评估](docs/assessment.md) 是历史记录，其中旧 Kernel v3/workspace 和当时私有仓库的描述不代表当前实现。

## License

[MIT](LICENSE)，Copyright © 2026 TekesApps。Kernel、Pi、DSH、ClientKit 参考实现和第三方依赖分别保留各自的许可证；本仓库的 MIT License 不替代它们的授权。

Tasks、Subagents、SideChat 与 Summary 的无 UI 状态、宿主输入及能力边界见 [headless-agent-panels](docs/headless-agent-panels.md)。
