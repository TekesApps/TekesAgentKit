# Batch 8 Design: Real Git Review, Scopes, Branch Operations & Selective Commit

- **Upstream / Downstream Issues**: `TekesAgentKit#62`, `TekesApps/Tekes#13`, `TekesApps/Tekes#8`
- **Frozen Swift Baseline**: `TekesClientKit@c289bc9d33edcd83a782ac17927a8c65a027eccd`
  - `Sources/ToolPanels/GitReviewModel.swift`
  - `Sources/ToolPanels/GitWorkflowModel.swift`
  - `Sources/ToolPanels/SidePanelReviewPanelView.swift`
  - `Sources/ToolPanels/RepositorySummaryItemNativeView.swift`
  - `Sources/ToolPanels/RepositoryCommitFormView.swift`
- **Pinned Kernel / WSE Baseline**: `TekesKernel v0.9.24@3fc08fba4592702c2120fa5b43fd0e58a57942b3` (`tekes-workspace-service`)

## Architecture & Invariants

1. **Read-Only Default (`SubprocessAuthorityPolicy` Opt-In)**
   - `SubprocessWorkspaceServiceEndpoint::new(...)` remains read-only by default (`mutations: false`, `allowed_git_operations: Some([])`, `turn_changes: false`).
   - Host products opt into local Git mutations and durable turn-edit queries via `.with_authority_policy(SubprocessAuthorityPolicy { state_root, allow_file_writes, allowed_operations })`.
   - When invoking a mutating or `turnChanges` method under `SubprocessAuthorityPolicy`, the endpoint discovers confined Git roots (`.` and direct non-hidden subdirectories whose `.git` resolves inside canonical `registered_root`), writes an ephemeral `0o600` `--authority-file`, and deletes it immediately via RAII drop guard after the child exits.
   - `tekes-worker` records `turnChanges` keyed by `(workspaceId = session_id, sessionId = session_id)` under `<kernel_data_root>/workspace-service`. When `TurnChanges` returns `state == "unobserved"` for a distinct UI `workspaceId`, `SubprocessWorkspaceServiceEndpoint` retries once with `workspaceId = payload["sessionId"]` while preserving exact `sessionId` and `turnId` validation.

2. **Fencing & Non-Stale Citations**
   - Every repository switch, scope reload, commit history selection, branch comparison, and `Last Turn` query increments `git_load_gen` and checks `(connection_id, workspace_id, repository_path, scope, diff_revision, git_load_gen)` before mutating state.
   - Quoting diff excerpts records `(workspace_id, path, diff_revision, sha256-digest)` on the `ArtifactSelectionReference`; stale quotes remain fenced rather than falling back to loose text matching.

3. **Comparison Scopes, Diff Modes & Mutations**
   - Scopes aligned with Swift `GitReviewModel`: `Uncommitted` (`all`), `Staged` (`staged`), `Unstaged` (`unstaged`), `Committed` (`committed` with paginated `gitLog`), `Branch` (`branch` against selected branch/default/upstream merge-base), and `Last Turn` (`turnChanges`).
   - `Uncommitted` and `Unstaged` additionally pass untracked file paths to `gitDiff` so newly added untracked files render real unified patches and remain selectively committable.
   - Diff layout modes: `Unified`, `Split` (`SplitViewContent` horizontal original/modified), and `Stacked` (`SplitViewContent` vertical original/modified), reusing parsed line alignment with configurable context lines.
   - Non-Git workspaces transition cleanly to `NotRepository`; Git mutation errors (empty message, invalid branch name, conflicts, unauthorized operations) surface explicitly without faking success.
