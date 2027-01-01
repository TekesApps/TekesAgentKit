# Changelog

## Unreleased

## 1.2.0 — 2027-01-01

- Group models by provider and expose context usage, per-model effort levels and compact toolbar controls. Existing sessions show locked harness and mode choices.
- Use a rotating progress indicator for running threads and pin and menu actions for idle threads.
- Reveal incoming text using the shared TekesUI transition while preserving transcript navigation. Refs #203.

## 1.1.2 — 2026-12-26

- The native UI now uses [TekesUI v1.0.1](https://github.com/TekesApps/TekesUI/releases/tag/v1.0.1). Single-line fields and search fields inherit the compact circular clear button while retaining their original hit area and edit behavior.

## 1.1.1 — 2026-12-26

- [#195](https://github.com/TekesApps/TekesAgentKit/issues/195) prevents a new draft from sending a stale reasoning effort to a model whose session catalog exposes no reasoning controls.

## 1.1.0 — 2026-12-26

- [#195](https://github.com/TekesApps/TekesAgentKit/issues/195) adds Pi 1.11.0 and 1.12.0, DSH 0.3.0-rc.4, 0.3.0-rc.5 and opt-in 0.4.0-alpha.1. The DSH adapter selects authenticated model, child and history routes per version. The independent extensions preserve per-session A2UI authorization. The DSH installer creates a new directory and defaults to rc.4.

## 1.0.0 — 2026-12-26

- [#150](https://github.com/TekesApps/TekesAgentKit/issues/150): Reuse persistent `tekes-workspace-service --serve` NDJSON worker sessions (with automatic one-shot fallback and cached confined git-root discovery) in `SubprocessWorkspaceServiceEndpoint`, and eliminate main-thread `block_on` on interactive UI click paths across `ui/bindings` and `ui/apphost` via async dispatch with monotonic generation fencing.
- [#151](https://github.com/TekesApps/TekesAgentKit/issues/151): Skip idle `AgentRunAdapter::handle_actions` snapshot locks, cache `AgentRunAdapter::toolbar_items()` across unchanged revisions, and inspect `RichContent::has_link_actions()` read-only before mutating `ContentHost`.
- [#152](https://github.com/TekesApps/TekesAgentKit/issues/152): Split the Run toolbar capsule into orthogonal Harness, Approval, Model + Effort, and Preset controls; upgrade native buttons, Gold7 Composer icon controls + delegated focus ring, and non-modal `FloatingSurface` `ShortcutLayer`.
- [#153](https://github.com/TekesApps/TekesAgentKit/issues/153): Upgrade transcript tool cards (`TranscriptToolCardModel`), reasoning chrome, `BannerContent` notices, right-aligned user attachment previews, compact composer attachment pills, `EmptyStateContent` empty states, and on-demand sidebar slot mounting + badge counts.
- [#154](https://github.com/TekesApps/TekesAgentKit/issues/154): Replace hardcoded Simplified Chinese strings in `crates/presentation` with language-neutral reason/choice/action codes and host formatters; add neutral defaults plus configurable `SharedAgentWorkbench::set_brand_name` / `set_show_brand_header` and localized approval / search-fallback wiring across `ui/bindings`, `ui/apphost`, and `ui/components`.
- Pin native consumers to `TekesUI` `0.5.6` at `5b1c6f13832da600ae76920c121fce9dd3a60785`.

## 0.7.4 — 2026-12-14

- [#146](https://github.com/TekesApps/TekesAgentKit/issues/146) requires an explicit host confirmation for the native Full Access menu item. A denied live change leaves the last confirmed value in place. Use `set_live_approval_hook` to save an acknowledged session preference. New drafts recover the target project's own permission.
- [#147](https://github.com/TekesApps/TekesAgentKit/issues/147) publishes committed search text. Sidebar queries no longer run on unfinished input method composition.
- [#148](https://github.com/TekesApps/TekesAgentKit/issues/148) lets a host route a new draft to another local harness, keep its model default and move a choice with a transferred draft. A busy destination, an occupied draft or incompatible attachment policy prevents transfer. Existing sessions retain their endpoint.
- [#38](https://github.com/TekesApps/TekesAgentKit/issues/38) shows a temporary waiting indicator when reasoning is hidden. Long expanded reasoning has a separate scrolling region.
- Pin native consumers to [TekesUI 0.5.5](https://github.com/TekesApps/TekesUI/releases/tag/v0.5.5) at `3b736ec96c45260438d8834f27dd7db3677982f1`. Threads grouping and the Web contract remain unchanged. See the [native host guide](docs/tekesui-apphost-architecture.md). Tests with controlled endpoints do not verify every live provider, VoiceOver or physical input source.

## 0.7.3 — 2026-12-13

- [#143](https://github.com/TekesApps/TekesAgentKit/issues/143) — Pin native consumers to [TekesUI 0.5.4](https://github.com/TekesApps/TekesUI/releases/tag/v0.5.4) at `f61b82721e4884c5b5eb34ea9c189b81337aebb0` for window headers and switch activation. Restore the saved Harness switch value when a retry returns the same rejection. Each click or Space activation sends one intent.
- [#144](https://github.com/TekesApps/TekesAgentKit/issues/144) — During a host poll, use `SharedAgentWorkbench::advance_host_revision()` for a result whose publisher already woke the windows. New events still use `bump_revision()` to wake them.
- Threads grouping and headless and Web contracts are unchanged. Framework tests do not measure signed-window draw counts, presentation timing or VoiceOver behavior.

## 0.7.2 — 2026-12-13

- [#34](https://github.com/TekesApps/TekesAgentKit/issues/34) — Register `set_local_files_picker` before mounting the native composer to accept selected files, dropped files and pasted images. Attachments stay with their draft. Send resolves the active session’s policy and receipts, retains failed inputs for explicit retry or removal, and offers authorized previews in history. The legacy picker still adds path references. See the [attachment guide](docs/native-attachments.md).
- [#61](https://github.com/TekesApps/TekesAgentKit/issues/61) — Localize the Files panel in English and Simplified Chinese and display the bound project and current directory. Keep the existing Threads grouping.
- [#66](https://github.com/TekesApps/TekesAgentKit/issues/66) — Discover session commands, skills and workspace files from the native composer. Selecting a command leaves it in the draft until submission. Escape dismisses the panel, and picking a file preserves the editor for continued typing.
- [#141](https://github.com/TekesApps/TekesAgentKit/issues/141) — Pin the native workspace to [TekesUI 0.5.3](https://github.com/TekesApps/TekesUI/releases/tag/v0.5.3) at `baed63659e7ff18a7e96722461b89220614095e9` for native attachment input and styled Markdown. Use the same revision in host applications.
- Framework checks do not certify signed-app input, VoiceOver or live upload and preview behavior on every endpoint. Unsent attachments remain in memory. The DSH adapter lacks a generic historical file read.

## 0.7.1 — 2026-12-13

- Pin the native workspace to [TekesUI 0.5.2](https://github.com/TekesApps/TekesUI/releases/tag/v0.5.2) at `eb96da1c93d84f12385f69dbb7b7508b1f516ce2`. Hosts should use this same revision so independent windows and AgentKit panels share AppHost types and Markdown reading preferences. Hosts own window activation, navigation history and keyboard focus. The existing Threads grouping and headless contracts stay unchanged ([#139](https://github.com/TekesApps/TekesAgentKit/issues/139), [integration guide](docs/tekesui-apphost-architecture.md)).

## 0.7.0 — 2026-12-13

- **Native API migration** — Adopt [TekesUI 0.5.1](https://github.com/TekesApps/TekesUI/releases/tag/v0.5.1) by exact commit `c061474f9cd96cf5a08df234a5ab137bc287f448` and scoped navigation in both example hosts. Replace flat sidebar row/filter models with grouped, endpoint-aware Threads and v5 preferences. Workspace bindings now expose project-scoped file transfer and Git review. Hosts consuming 0.6.17 should review the [AppHost integration guide](docs/tekesui-apphost-architecture.md) and update their TekesUI pin together with AgentKit (#42, #46, #132).
- Support active conversation body search with snippets, pagination and retry, offline session mirrors, endpoint replacement, project-scoped new-thread drafts, structured presets, and provider-aware model selection.
- Preserve draft destinations during navigation recovery and file picking. Opening a different folder from the sidebar selects the new folder’s own draft. Use unique visit IDs across launches and share one host Settings hook. Route explicit New Thread actions with the optional `set_new_thread_hook`. The Composer emits `PickFileReference` in place of `AttachDemoFile`. Register a picker with `set_local_file_picker` to add the selected path as a prompt reference. Enable editable Markdown preview with `set_format_composer_text(true)` while sending the original Markdown. Return sends, Shift+Return inserts a newline, and marked text stays under IME control (#34, #46).
- Hide setup controls on an unconfigured endpoint, offer Open Settings inline, and expose the current thread title for the host toolbar. Call `set_locale(AgentLocale::ZhHans)` before mounting the workspace to localize primary navigation, setup, panel titles and composer actions (#21, #42).
- Suspend dynamic SideChat, child traces and artifact viewers during navigation recovery and outside their original project. Switching back restores the panel and its draft ([#136](https://github.com/TekesApps/TekesAgentKit/issues/136)).
- Preserve the explicitly attached file workspace when a standalone host discovers its first session project ([#137](https://github.com/TekesApps/TekesAgentKit/issues/137)).
- Show the user’s message, quoted sources, comments and file paths in live and restored native conversations. Use a readable local title when the Kernel generated one from the composer envelope (#135).
- Place Send or Stop and Add File together after the editor. Use `workbench.locale().composer_label()` for native accessibility probes. Models without reasoning levels omit the Effort menu (#133).
- Align transcript and Composer widths, honor Markdown reader preferences, allow hiding reasoning independently of tool expansion, and prevent stale approval or question controls from crossing sessions (#38, #133).
- Avoid copying whole histories during ordinary single-endpoint sidebar projection, deduplicate project directory lookups, and reuse owned transcript turn models for change detection (#38, #42).

## 0.6.17 — 2026-11-29

- Bump the `ui/` workspace (`Cargo.toml`, `Cargo.lock`, `tekesui-source.json`, and documentation) from `TekesUI v0.4.12` (`427c0e5d9e6fcdb0d71d203c402decdc05761df9`) to `TekesUI v0.4.13` (`effa355710424bd0211ea91c7433418cdaeb9b24`) so downstream consumers directly depending on official `TekesAgentKit` and `TekesUI v0.4.13` resolve a single unified set of `tekes-ui-*` crates (`TekesUI#44` / PR `#440` cross-container local overlay Escape routing fix) without duplicate crate-graph resolution or `[patch]` overrides (#59, #52, #56).

## 0.6.16 — 2026-11-28

- Preserve `SessionRuntime::suspended_journals` tracking for in-flight `session.archive` / `session.discard` calls even when the observer closes and re-selects the session (or archives an unopened session) before the first disconnect—recording `had_journal` and `reopened_while_suspended` so live journal reopening/closing works normally while an online completion immediately retires the reopened journal and a disconnect transfers the guard into `unconfirmed_archives`, preventing premature conn 2 `session-journal` opens (`stream-open-failed`) and stale `journal_error` (#56).

## 0.6.15 — 2026-11-28

- Preserve `SessionRuntime`'s `unconfirmed_archives` baseline-check guard across idle `Command::Close`, `close_while_disconnected`, `deferred_closes` completion, `Command::Open`, and intermediate active baselines while still releasing unsubscribed idle journals immediately and opening/closing explicitly selected journals normally—terminating tracking only once authoritative archival/absence is confirmed, a subsequent archive/discard RPC for the session succeeds, or the runtime stops (#56).

## 0.6.14 — 2026-11-28

- Keep unconfirmed archive/discard sessions in `SessionRuntime::unconfirmed_archives` (removing the duplicate `watch_archived_retirement` tracking) across reconnections even after an intermediate connection's baseline still shows the session active and reopens its journal, while refreshing active-run state, cleaning up finished detached closes, and keeping `Command::Close` pre-open semantics bounded to pre-open connections—so if a second disconnect happens before the delayed archive commits offline, the next connection defers `session-journal` open until its authoritative baseline confirms archival and retires the session with zero `stream-open-failed` or post-archive `sessions.recover` (#56).

## 0.6.13 — 2026-11-28

- Preserve the captured target session and archive state on `SidebarSurface`'s open list-level context menu (`OpenListMenu`) across the same opening even when accessibility focus moves to another row without dismissing/reopening or calling `sync`, defer list-menu observation to the end of `handle_actions` so close-on-activation doesn't wipe the opening before processing `MenuSelection`, deduplicate consumed `ContextMenuRequest` anchors, and continue retiring open menus on `sync` when target/state becomes stale (#52).
- Keep `watch_archived_retirement` in `SessionRuntime` and keep `UncertainArchive` active in `RunWorkbenchBinding` across reconnections when a disconnect-aborted `session.archive` is still uncommitted on initial `Ready`, so active journals/recovery survive until the delayed HTTP archive commits against Kernel—then live inventory/workspace archival confirmation immediately retires the journal, clears the transient `Archive failed` error, and releases `history_lease` without reopening or replaying `session.archive` (#56).

## 0.6.12 — 2026-11-27

- Key `SidebarSurface`'s open list-level context menu tracking by the menu component's open identity (`ContentRole::Menu` semantic part identity), reconcile/clear cached menu state whenever the menu closes or opens anew, validate context-request owner mounts, and resolve list-menu submissions strictly from the live list focus/selection so dismissing and refocusing a different row never reuses a prior menu open's target (#52).
- Track disconnect-aborted `session.archive` / `session.discard` calls in `SessionRuntime` (`unconfirmed_archives`) until the next complete authoritative baseline confirms whether the session was archived/removed (retiring `wanted`, journal state, and recovery without reopening or misclassifying ordinary read errors) or remains active (restoring journal + recovery on reject), and add `UncertainArchive` reconciliation in `RunWorkbenchBinding` to retire `history_lease` / `desired_history_session` and clear transient `Archive failed` errors once the authoritative baseline confirms archival (#56).

## 0.6.11 — 2026-11-27

- Pin the list-level sidebar context menu (`SIDEBAR_CONTEXT_MENU_ID`) target when the menu opens (`open_list_menu_target`) and retire/close stale list menus during `SidebarSurface::sync` whenever the resolved target session changes, disappears, or flips archived state, while preserving keyboard `Shift+F10` focused-row targeting and per-row pointer menus (#52).
- Hoist `suspended_journals` into `SessionRuntime::run` and reconcile in-flight archive/discard journal state across explicit `reconnect()` and WebSocket/transport drops (`reconcile_suspended_on_disconnect`, `close_while_disconnected`, and transient `add_journal` failure handling) so active observers retain their `session-journal` subscription and `sessions.recover` recovery without replaying `session.archive`, detached running sessions wait for `turn/end` then retire cleanly, and detached idle sessions never reopen (#56).

## 0.6.10 — 2026-11-27

- Bind per-row context menus directly to `KeyedSelectableListContent` row mounts (`SIDEBAR_ROW_BASE + key`) inside `SidebarSurface`, capturing each clicked row's target session without changing the active selection, keeping keyboard/accessibility fallback on the focused/selected row, cancelling pending actions/renames when a clicked row disappears, and ignoring background empty-area secondary clicks (#52).
- Gate `RunWorkbenchBinding::rename_session` and `submit_archive_transition` completion/rejection error reporting and error clearing by per-session latest `op_id` (`SessionSidebarOpTracking`), so delayed earlier `Rename failed` or earlier `Ok` receipts neither clobber newer successes nor mask latest rejections (#42).
- Suspend `SessionRuntime` active-run journals across in-flight `session.archive`/`session.discard` calls (`SuspendedJournal`) and inspect the latest close intent (`closed_while_suspended`) plus active-run state when an archive RPC rejects, keeping detached running sessions deferred-close-only until terminal `turn/end` and preventing released idle sessions from re-entering `wanted` or `sessions.recover` (#56, #42).
- Skip full `MemoryProjectionStore` snapshots in `reconcile_sidebar_overrides` when both pending sidebar maps are empty, inspect only required session fields/epochs across `sidebar_rows` and sidebar mutations, and remove the write-only `PendingArchiveOp.in_flight` field (#42).

## 0.6.9 — 2026-11-27

- Resolve sidebar display and search titles via `tekes_agent_presentation::canonical_session_title` (reading `session.projections["title"]` and `summary.projections.values.title` while preserving projected nulls/clears, legacy `title`/`name` fallbacks, and `"New conversation"` defaults), replace permanent `local_titles` with authority/epoch-bounded `PendingRename` state so newer confirmed projections and reconnects supersede local edits, and surface rejected renames in `session_error` / `error_for_session` (#42).
- Replace `archive_session`'s local toggle and `local_archived` set with explicit `archive_session` (`session.archive`) and `unarchive_session` (`session.unarchive`) bindings backed by authority/epoch-bounded `PendingArchiveOp` state, update `SidebarSurface` context menu entries dynamically between `"Archive"` (`["archive"]`) and `"Unarchive"` (`["unarchive"]`), wire AppHost/demo `SidebarIntent::UnarchiveSession`, and surface rejected archive/unarchive errors per session (#42).

## 0.6.8 — 2026-11-27

- Record the originating `cancel_op_id` on `SessionErrorEntry` and unify `clear_superseded_cancel_error` and `record_cancel_error_if_not_newer` under `is_older_same_turn_cancel` so same-turn Stop outcomes are ordered by initiating operation ID across all arrival orders—including when two overlapping Stops are dispatched, the earlier rejection arrives first, and the newer Stop confirms `Ok(())` or `ConfirmedAborted` afterward (#34).
- Replace `Abortable` + `SelectAll` for session journal streams in `SessionRuntime` with `JournalStreams` so `Command::Close` (including cancelled `open_initial_session` rollback) synchronously drops the underlying `FrameStream` before replying `Ok(())`, closing idle/stale peer streams deterministically alongside lease and reconnect-intent revocation (#40).
- Harden `ui/bindings` and `ui/apphost` `native_blockers` Stop tests with observable wake synchronization and full `between` / `overlap` / `ordered` coverage.

## 0.6.7 — 2026-11-26

- Track per-session in-flight cancel operations (`SessionCancelTracking` / `CancelOpGuard`) in `RunUiState` so a newer confirmed same-turn Stop (`Ok(())`, `TurnTerminal::ConfirmedAborted`, or deferred `reconcile_uncertain_cancels`) supersedes any still-in-flight earlier failure for the same `(session, turn)`, even when the error slot was empty when the newer confirmation landed (#34).

## 0.6.6 — 2026-11-26

- Attribute every `cancel_scope_at_epoch` attempt to the active open turn (`active_turn_target`) independent of whether `connection_epoch` matches `expected_epoch`, so retrying Stop at the current epoch on the same active turn clears a prior stale-epoch failure while preserving the failure if the turn ends without retry (#34).
- Clear superseded same-turn `SessionErrorKind::Cancel` errors via `clear_superseded_cancel_error` when an in-epoch Stop retry encounters an unconfirmed HTTP/transport loss and `inspect_turn_terminal` confirms `TurnTerminal::ConfirmedAborted`, while keeping newer errors, explicit single rejections without retry, other turns, and other sessions isolated (#34).

## 0.6.5 — 2026-11-26

- Gate background `try_spawn_history_acquire` on `published_lease_generation == history_lease_generation` and synchronously await `lease.release()` on stale/rolled-back `open_initial_session` cancellation so overlapping `select_session(C)` never acquires `C` before `RunController` publishes `C`, and stale `B` journals close on the wire before `open_initial_session(B)` returns `Err(Error::Disconnected)` (#40).

## 0.6.4 — 2026-11-26

- Decouple `RunWorkbenchBinding` selection publication (`select_session`, `open_initial_session`, `create_session_async`) from `RunUiState` mutex locking via a dedicated `selection_publish` mutex so `RunController::subscribe().borrow()` read guards never stall UI-only getters (`session_error`, `error_for_session`, `last_error`, `sidebar_rows`), while keeping final selection, transcript history, and `SessionHistoryLease` consistent (#40).
- Scope Stop error clearing and aborted-turn reconciliation strictly to the originating `cancel_scope_at_epoch` operation (`op_id`, `CancelTurnTarget`, and `start_error_seq`), move reconciliation to state-update paths so `session_error` and `error_for_session` are strictly read-only, and preserve next-turn cancel rejections, queue-edit errors, and other sessions' errors (#34).

## 0.6.3 — 2026-11-26

- Preserve deferred active session subscriptions across transient handshake reconnect failures (`Error::Disconnected` / `Error::Transport(_)`) so the next healthy connection continues receiving durable `turn/end` before closing, while still retiring explicit permanent `Error::Remote(_)` server rejections (#56).
- Serialize `RunWorkbenchBinding::select_session` and `create_session_async` with `open_initial_session` under `RunUiState` so overlapping `open_initial_session(B)` and `select_session(C)` always agree on final selection, transcript, and lease ownership across reconnect (#40).
- Reconcile unconfirmed interrupted `cancel_scope_at_epoch` errors against authoritative same-session, same-turn `turn/end (reason: "aborted")` replay on reconnect without resending `session.cancel` or clearing explicit rejections, other turns, or other sessions (#34).

## 0.6.2 — 2026-11-26

- Defer closing a running session's journal when its last observer detaches across a disconnect or during the reconnect `inventory`/`follow` handshake (`has_unsettled_run`), so `SessionRuntime` keeps the stream open until durable `turn/end` arrives on the reconnected journal while releasing idle sessions promptly.
- Make `RunWorkbenchBinding::open_initial_session` atomic on error (`Error::Disconnected`), preserving prior selection, history lease, and subscription intent for both fresh bindings and previously selected sessions without scheduling an orphaned background acquire.
- Add controllable-transport reconnect handshake and initial-open regression tests in `crates/session/tests/recovery_interest.rs` and `ui/bindings/tests/native_blockers.rs`, verified with `TekesUI v0.4.12` (`427c0e5d9e6fcdb0d71d203c402decdc05761df9`) and `TekesKernel v0.9.23` (`17662494`).

## 0.6.1 — 2026-11-26

- Keep session operation errors (`cancel_scope_at_epoch`, `submit_destination` with run scope, and queue mutations) scoped per session in `RunUiState::session_errors`, add `RunWorkbenchBinding::error_for_session`, and route `TasksQueueAdapter`, `AgentRunAdapter`, and showcase `build_tasks_queue_model` through session-scoped lookup before falling back to endpoint-level `last_error`.
- Track `desired_history_session`, `history_acquire_attempted`, and `dropped` on `RunWorkbenchBinding` so switching sessions while disconnected automatically acquires the final selected session's `SessionHistoryLease` once `SessionRuntime` transitions back to `ConnectionState::Ready`, without polling or dropping views holding detached observers.
- Upgrade pinned `TekesUI` dependencies across `ui/Cargo.toml`, `ui/tekesui-source.json`, and delivery docs from `v0.4.11` (`31114fea1074d16750c7437b140d2d147cbe8eda`) to `v0.4.12` (`427c0e5d9e6fcdb0d71d203c402decdc05761df9`) for native primary/auxiliary window teardown.

## 0.6.0 — 2026-11-25

- Defer `TranscriptSurface` `RichContent::drain_link_actions` to pre-render (`AgentContainerAdapter::drain_deferred_intents`) so pointer actions on `AgentRunContainer` never invalidate `ContentHost` curve geometry before `PointerUp`, preserving native `Stop` and second `Send` clicks; add epoch-fenced `cancel_at_epoch` / `cancel_child_at_epoch` / `cancel_scope_at_epoch` and session-scoped `session_error` surfacing.
- Add per-destination draft context mutations (`append_artifact`, `append_annotation`, `remove_artifact`, `remove_annotation`) so background attach/quote never overwrites draft text/settings, and isolate `RunWorkbenchBinding` model/effort/approval controls per session with `connection_epoch` and generation fencing.
- Handle `Command::Close` for disconnected idle sessions, clean up failed `acquire_history` owners, capture runtime `Handle` in `SessionHistoryLease::drop`, and migrate `RunController::dispatch_with`, `RunWorkbenchBinding`, and `ChildRunBinding` from legacy `open_session` to scoped `SessionHistoryLease`.
- Deliver unified public workspace + five-crate `ui/` workspace pinned to TekesUI `31114fea1074d16750c7437b140d2d147cbe8eda` without local `ui/.deps` overrides.

## 0.3.9 — 2026-10-29

- Retain active Native journals when their last observer detaches, then retire them after terminal state; reopening keeps the original response.
- Retire rejected Native mux streams without duplicate close, and enable TCP_NODELAY for small mux commands.
- Preserve structured Native HTTP carrier errors and keep Native HTTP requests off system proxies, consistent with the direct WebSocket transport.
- Includes previously merged Pi message-window/recovery and read-only query fixes, plus the standalone DSH runtime probe; this maintenance release adds no new Pi or DSH scope.
- Validation: merged-main workspace tests, strict Clippy, formatting and ownership checks; Native public-consumer and permission regressions retain their exact recorded source/runtime identities.
- Scope: existing headless packages only. The AgentKit/WebUI stage candidate, Family integration, original performance failures and daily-entry upgrade remain outside this maintenance release.

## 0.3.7 — 2026-10-19

- Expose completed-turn footnote actions through the shared session view and existing thread action contract.
- Resolve turn forks to durable journal/native settlement boundaries, revalidate capabilities at execution, and preserve navigation on follow-up warnings.
- Add selected-boundary, restored-history and capability-change regression coverage plus a second public-API consumer.
- Validation: 103 workspace tests, strict workspace Clippy, format and dependency-boundary checks; real public-API history reads across Kernel/Pi/DSH. Browser acceptance remains with the consumer.

## 0.3.0 — 2026-10-18

- Pi independent child creation, parent-owned list/prompt/read/cancel, durable request-key replay,
  official extension model tool, child history/reconnect and Summary creation semantics.
- Native bounded child history through an additive Kernel read-only API, frozen paging/revision,
  effective task-source projection and explicit unsupported behavior on older Kernel hosts.
- No UI, Swift, durable transcript Mirror or Kernel mutation API changes.

## 0.2.0 — 2026-10-18

- Headless task pointer state, parent-owned subagent catalog/control, consumer-owned child history leases.
- Ephemeral SideChat lifecycle with uncertain-mutation reconciliation and confirmed-discard draft cleanup.
- Scoped Summary facts/providers, authoritative todo/usage recovery and typed host navigation actions.
- DSH catalog projection routing and child delivery/admission normalization for the released protocol.
- No UI/TekesUI or Kernel implementation changes.
- Validation: 72 Rust tests, strict Clippy, format/dependency boundaries and Linux CI; real isolated Kernel 0.9.0 / Pi 1.3.0 / DSH 0.2.1-rc.2 and 0.2.0-rc.2 integration with synthetic providers.
- Scope: a headless milestone, not full harness feature parity. Pi native subagents require explicit host services; Native bounded child history requires a public child-line projection source; DSH has no ephemeral SideChat. UI, durable client cache and large-history performance acceptance remain future work.

## 0.1.1 — 2026-10-18

- Public repository with MIT License and inherited license metadata for every workspace package.
- Expanded README, Rust onboarding, headless JSON command guide and contributor instructions.
- Read-only GitHub Actions token permissions and a bounded CI timeout.
- No changes to Run/Transcript/Composer or SessionEndpoint behavior from the 0.1.0 milestone.

## 0.1.0 — 2026-10-18

Annotated headless milestone including merged PRs #1 and #2:

- Independent Native (Kernel 0.9.0/v4), Pi 1.3.0 and DSH 0.2.1-rc.2 adapters; DSH 0.2.0-rc.2 compatibility.
- Session pointers, native ancestry / frozen-cut history, reconnect, actionables, attachments and version-checked files.
- Memory projection and explicit optional/host capability boundaries, without a disk transcript Mirror.
- Renderer-free Run, Transcript, Composer and connection state, destination-owned drafts and receipt-based optimistic input reconciliation.
- 59 local tests and synthetic-provider integration evidence, including the three presentation paths.

No UI/TekesUI integration, durable client cache, production launcher or large-history performance acceptance is included. Earlier CI attempts could not start because of account billing/spending limits; see individual workflow results for subsequent Linux validation.
