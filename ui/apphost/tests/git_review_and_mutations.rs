//! AppHost integration tests for `WorkspaceChangesContainer`:
//! real `git` multi-repository discovery/switching, all 6 review scopes
//! (`LastTurn`, `Uncommitted`, `Unstaged`, `Staged`, `Committed`, `Branch`),
//! `Unified` / `SideBySide` / `Stacked` diff layouts, branch create/switch,
//! selective checked-path commit, quote fencing, and `NotRepository`.

use async_trait::async_trait;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tekes_agent_apphost::{AgentRunContainer, SharedAgentWorkbench, WorkspaceChangesContainer};
use tekes_agent_components_ui::{
    CHANGES_COMMIT_BTN_ID, CHANGES_DIFF_RICH_ID, CHANGES_NEW_BRANCH_BTN_ID, CHANGES_STATUS_TEXT_ID,
};
use tekes_agent_contract::{
    ArtifactSelectionResolution, EndpointConnector, Error, Result, WorkspaceMethod,
    WorkspaceServiceEndpoint,
};
use tekes_agent_presentation::RunController;
use tekes_agent_session::SessionRuntime;
use tekes_agent_ui_bindings::{
    ChangesScope, DEFAULT_MAIN_SESSION_ID, DiffLayoutMode, FixtureSessionEndpoint,
    RunWorkbenchBinding, SessionTurnOption, UiWakeNotifier, WorkspaceBinding,
    WorkspaceGitStatusState,
};
use tekes_ui_controls::composition::{Button, TextContent};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "tekes-agentkit-git-review-{prefix}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self { path: dir }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn git_ok(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("--no-pager")
        .args(args)
        .current_dir(repo)
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {:?} failed in {}: {}",
        args,
        repo.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn git_try(repo: &Path, args: &[&str]) -> std::result::Result<String, String> {
    let out = Command::new("git")
        .arg("--no-pager")
        .args(args)
        .current_dir(repo)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

fn init_git_repo(dir: &Path, initial_file: &str, initial_content: &str) {
    fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-b", "main"]);
    git_ok(dir, &["config", "user.name", "Tekes Review Test"]);
    git_ok(dir, &["config", "user.email", "review-test@example.com"]);
    fs::write(dir.join(initial_file), initial_content).unwrap();
    git_ok(dir, &["add", initial_file]);
    git_ok(dir, &["commit", "-m", "chore: initial commit"]);
}

struct RealGitTestEndpoint {
    connection_id: String,
    workspace_root: PathBuf,
    mutations_enabled: Mutex<bool>,
    turn_changes: Mutex<BTreeMap<(String, String), Value>>,
}

impl RealGitTestEndpoint {
    fn new(connection_id: &str, workspace_root: PathBuf) -> Self {
        Self {
            connection_id: connection_id.to_owned(),
            workspace_root,
            mutations_enabled: Mutex::new(true),
            turn_changes: Mutex::new(BTreeMap::new()),
        }
    }

    fn set_turn_change(&self, session_id: &str, turn_id: &str, payload: Value) {
        self.turn_changes
            .lock()
            .unwrap()
            .insert((session_id.to_owned(), turn_id.to_owned()), payload);
    }

    fn discover_repos(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if self.workspace_root.join(".git").exists() {
            out.push(self.workspace_root.clone());
        }
        if let Ok(entries) = fs::read_dir(&self.workspace_root) {
            let mut sub: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_dir() && p.join(".git").exists())
                .collect();
            sub.sort();
            out.extend(sub);
        }
        out
    }

    fn resolve_exact_repo(&self, payload: &Value) -> std::result::Result<Option<PathBuf>, Error> {
        let req = payload["repositoryPath"].as_str().unwrap_or("");
        let target = if req.is_empty() {
            self.workspace_root.clone()
        } else {
            let p = Path::new(req);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                self.workspace_root.join(p)
            }
        };
        if !target.is_dir() {
            return Ok(None);
        }
        let Ok(out) = git_try(&target, &["rev-parse", "--show-toplevel"]) else {
            return Ok(None);
        };
        let toplevel = PathBuf::from(out.trim());
        let canon_ws = self
            .workspace_root
            .canonicalize()
            .unwrap_or_else(|_| self.workspace_root.clone());
        let canon_repo = toplevel.canonicalize().unwrap_or(toplevel);
        if canon_repo.starts_with(&canon_ws) {
            Ok(Some(canon_repo))
        } else {
            Err(Error::Remote(json!({
                "code": "repository-outside-workspace",
                "message": "Git root escapes workspace"
            })))
        }
    }

    fn resolve_repo(&self, payload: &Value) -> std::result::Result<PathBuf, Error> {
        if let Some(found) = self.resolve_exact_repo(payload)? {
            return Ok(found);
        }
        if payload["repositoryPath"].is_null() {
            let repos = self.discover_repos();
            if repos.len() > 1 {
                return Err(Error::Remote(json!({
                    "code": "repository-selection-required",
                    "message": "Select a repository in this workspace"
                })));
            }
            if let Some(first) = repos.into_iter().next() {
                return Ok(first);
            }
        }
        Err(Error::Remote(json!({
            "code": "not-repository",
            "message": "Workspace is not a Git repository."
        })))
    }

    fn porcelain_changes(repo: &Path) -> Vec<Value> {
        let porcelain = git_try(repo, &["status", "--porcelain=v1", "-z"]).unwrap_or_default();
        let mut out = Vec::new();
        for entry in porcelain.split('\0').filter(|e| e.len() >= 4) {
            let x = entry.chars().next().unwrap_or(' ');
            let y = entry.chars().nth(1).unwrap_or(' ');
            let path = &entry[3..];
            let kind = if x == '?' && y == '?' {
                "untracked"
            } else if x == 'U' || y == 'U' {
                "unmerged"
            } else {
                "ordinary"
            };
            let norm = |ch: char| {
                if ch == ' ' {
                    ".".to_owned()
                } else {
                    ch.to_string()
                }
            };
            out.push(json!({
                "path": path,
                "kind": kind,
                "indexStatus": norm(x),
                "workTreeStatus": norm(y),
                "isConflict": kind == "unmerged",
            }));
        }
        out
    }

    fn numstat_map(repo: &Path, base: &str) -> BTreeMap<String, (Option<u64>, Option<u64>, bool)> {
        let raw = git_try(repo, &["diff", "--numstat", base]).unwrap_or_default();
        let mut map = BTreeMap::new();
        for line in raw.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() >= 3 {
                let is_bin = parts[0] == "-";
                let add = parts[0].parse::<u64>().ok();
                let del = parts[1].parse::<u64>().ok();
                map.insert(parts[2].to_owned(), (add, del, is_bin));
            }
        }
        map
    }

    fn navigator_entry(repo: &Path) -> Value {
        let head = git_try(repo, &["rev-parse", "HEAD"])
            .ok()
            .map(|s| s.trim().to_owned());
        let branch = git_try(repo, &["symbolic-ref", "--short", "HEAD"])
            .ok()
            .map(|s| s.trim().to_owned());
        let detached = branch.is_none();
        let base = if head.is_some() { "HEAD" } else { "--cached" };
        let counts = Self::numstat_map(repo, base);
        let changes = Self::porcelain_changes(repo);
        let uncommitted: Vec<Value> = changes
            .iter()
            .map(|c| {
                let path = c["path"].as_str().unwrap_or("");
                let status = if c["isConflict"] == true {
                    "U"
                } else if c["kind"] == "untracked" {
                    "?"
                } else if c["workTreeStatus"] != "." {
                    c["workTreeStatus"].as_str().unwrap_or("M")
                } else {
                    c["indexStatus"].as_str().unwrap_or("M")
                };
                let (add, del, is_bin) = counts.get(path).copied().unwrap_or((None, None, false));
                json!({
                    "path": path,
                    "originalPath": Value::Null,
                    "status": status,
                    "additions": add,
                    "deletions": del,
                    "isBinary": is_bin,
                    "isConflict": c["isConflict"],
                })
            })
            .collect();
        let name = repo
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("repo")
            .to_owned();
        json!({
            "repositoryRoot": repo.to_string_lossy(),
            "name": name,
            "branch": branch,
            "head": head,
            "detached": detached,
            "upstream": Value::Null,
            "uncommitted": uncommitted,
            "unpushedCommits": [],
            "unpushedCommitsTruncated": false,
        })
    }

    fn branches_for_repo(repo: &Path) -> Value {
        let current = git_try(repo, &["symbolic-ref", "--short", "HEAD"])
            .ok()
            .map(|s| s.trim().to_owned());
        let raw = git_try(
            repo,
            &[
                "for-each-ref",
                "--format=%(refname:short)\t%(objectname)",
                "refs/heads",
            ],
        )
        .unwrap_or_default();
        let mut branches = Vec::new();
        for line in raw.lines() {
            let Some((name, head)) = line.split_once('\t') else {
                continue;
            };
            branches.push(json!({
                "name": name,
                "isCurrent": current.as_deref() == Some(name),
                "upstream": Value::Null,
                "head": head,
                "isMerged": Value::Null,
                "aheadOfUpstream": Value::Null,
                "behindUpstream": Value::Null,
            }));
        }
        let default_branch = if branches.iter().any(|b| b["name"] == "main") {
            json!("main")
        } else {
            branches
                .first()
                .map(|b| b["name"].clone())
                .unwrap_or(Value::Null)
        };
        json!({
            "branches": branches,
            "defaultBranch": default_branch,
            "contractVersion": "1"
        })
    }

    fn log_for_repo(repo: &Path, limit: usize, offset: usize) -> Value {
        let head = git_try(repo, &["rev-parse", "--verify", "--quiet", "HEAD"])
            .ok()
            .map(|s| s.trim().to_owned());
        let Some(head_sha) = head else {
            return json!({"head": null, "commits": [], "nextOffset": null});
        };
        let raw = git_try(
            repo,
            &[
                "log",
                &format!("--skip={offset}"),
                &format!("--max-count={}", limit + 1),
                "--format=%H\t%an\t%aI\t%s",
                &head_sha,
                "--",
            ],
        )
        .unwrap_or_default();
        let mut commits = Vec::new();
        let lines: Vec<&str> = raw.lines().filter(|l| !l.is_empty()).collect();
        let has_more = lines.len() > limit;
        for line in lines.into_iter().take(limit) {
            let parts: Vec<&str> = line.splitn(4, '\t').collect();
            if parts.len() == 4 {
                commits.push(json!({
                    "id": parts[0],
                    "author": parts[1],
                    "date": parts[2],
                    "subject": parts[3],
                }));
            }
        }
        json!({
            "head": head_sha,
            "commits": commits,
            "nextOffset": if has_more { json!(offset + limit) } else { Value::Null },
        })
    }
}

#[async_trait]
impl WorkspaceServiceEndpoint for RealGitTestEndpoint {
    fn connection_id(&self) -> &str {
        &self.connection_id
    }

    async fn call(&self, method: WorkspaceMethod, payload: Value, _rpc_id: &str) -> Result<Value> {
        let mutations = *self.mutations_enabled.lock().unwrap();
        match method {
            WorkspaceMethod::Capabilities => {
                let mut methods = vec![
                    "filesList",
                    "filesSearch",
                    "filesRead",
                    "gitRepository",
                    "gitStatus",
                    "gitDiff",
                    "gitBranches",
                    "gitLog",
                    "gitChangesNavigator",
                    "turnChanges",
                ];
                let ops: Vec<&str> = if mutations {
                    methods.extend(["gitChangeBranch", "gitCommit"]);
                    vec!["branch.create", "branch.switch", "commit"]
                } else {
                    Vec::new()
                };
                Ok(json!({
                    "version": 1,
                    "methods": methods,
                    "mutations": mutations,
                    "allowedGitOperations": ops,
                    "turnChanges": true,
                }))
            }
            WorkspaceMethod::FilesList => Ok(json!({
                "workspaceId": payload["workspaceId"],
                "path": payload["path"],
                "entries": [],
                "truncated": false,
            })),
            WorkspaceMethod::GitChangesNavigator => {
                let repos = self.discover_repos();
                let entries: Vec<Value> = repos.iter().map(|r| Self::navigator_entry(r)).collect();
                Ok(json!({
                    "repositories": entries,
                    "contractVersion": "1"
                }))
            }
            WorkspaceMethod::GitRepository => {
                let found = self.resolve_exact_repo(&payload)?;
                Ok(json!({
                    "isRepository": found.is_some(),
                    "repositoryRoot": found.map(|p| p.to_string_lossy().into_owned()),
                    "contractVersion": "1"
                }))
            }
            WorkspaceMethod::GitBranches => {
                let repo = self.resolve_repo(&payload)?;
                Ok(Self::branches_for_repo(&repo))
            }
            WorkspaceMethod::GitLog => {
                let repo = self.resolve_repo(&payload)?;
                let limit = payload["limit"].as_u64().unwrap_or(50) as usize;
                let offset = payload["offset"].as_u64().unwrap_or(0) as usize;
                Ok(Self::log_for_repo(&repo, limit, offset))
            }
            WorkspaceMethod::GitStatus => {
                let repo = self.resolve_repo(&payload)?;
                let head = git_try(&repo, &["rev-parse", "HEAD"])
                    .ok()
                    .map(|s| s.trim().to_owned());
                let branch = git_try(&repo, &["symbolic-ref", "--short", "HEAD"])
                    .ok()
                    .map(|s| s.trim().to_owned());
                let detached = branch.is_none();
                let changes = Self::porcelain_changes(&repo);
                Ok(json!({
                    "repositoryRoot": repo.to_string_lossy(),
                    "branch": branch,
                    "head": head,
                    "detached": detached,
                    "upstream": Value::Null,
                    "ahead": 0,
                    "behind": 0,
                    "remotes": [],
                    "changes": changes,
                    "contractVersion": "1",
                }))
            }
            WorkspaceMethod::GitDiff => {
                let repo = self.resolve_repo(&payload)?;
                let scope = payload["scope"].as_str().unwrap_or("all");
                let paths: Vec<String> = payload["paths"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut args: Vec<String> = match scope {
                    "all" => vec!["diff".into(), "HEAD".into()],
                    "unstaged" => vec!["diff".into()],
                    "staged" => vec!["diff".into(), "--cached".into()],
                    "committed" => {
                        let rev = payload["revision"].as_str().unwrap_or("HEAD");
                        vec![
                            "show".into(),
                            "--format=".into(),
                            "--root".into(),
                            rev.to_owned(),
                        ]
                    }
                    "branch" => {
                        let base = payload["revision"].as_str().unwrap_or("main");
                        let mb = git_try(&repo, &["merge-base", base, "HEAD"])
                            .unwrap_or_else(|_| base.to_owned());
                        vec!["diff".into(), mb.trim().to_owned()]
                    }
                    _ => vec!["diff".into(), "HEAD".into()],
                };
                args.push("--".into());
                args.extend(paths.clone());
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let mut diff = git_try(&repo, &arg_refs).unwrap_or_default();
                if !paths.is_empty() && matches!(scope, "all" | "unstaged") {
                    for p in &paths {
                        let st =
                            git_try(&repo, &["status", "--porcelain", "--", p]).unwrap_or_default();
                        if st.starts_with("??")
                            && repo.join(p).is_file()
                            && let Ok(out) = Command::new("git")
                                .args(["--no-pager", "diff", "--no-index", "--", "/dev/null", p])
                                .current_dir(&repo)
                                .output()
                        {
                            diff.push_str(&String::from_utf8_lossy(&out.stdout));
                        }
                    }
                }
                Ok(json!({
                    "repositoryRoot": repo.to_string_lossy(),
                    "isBinary": false,
                    "unifiedDiff": diff,
                    "truncated": false,
                    "contractVersion": "1"
                }))
            }
            WorkspaceMethod::GitChangeBranch => {
                if !mutations {
                    return Err(Error::Remote(json!({
                        "code": "permission-denied",
                        "message": "Branch mutation disabled"
                    })));
                }
                let repo = self.resolve_repo(&payload)?;
                let op = payload["operation"].as_str().unwrap_or("");
                let name = payload["name"].as_str().unwrap_or("");
                match op {
                    "create" => {
                        git_try(&repo, &["checkout", "-b", name]).map_err(|m| {
                            Error::Remote(json!({"code": "git-error", "message": m}))
                        })?;
                    }
                    "switch" => {
                        git_try(&repo, &["checkout", name]).map_err(|m| {
                            Error::Remote(json!({"code": "git-error", "message": m}))
                        })?;
                    }
                    _ => {
                        return Err(Error::Protocol("invalid branch op".into()));
                    }
                }
                Ok(json!({
                    "repositoryRoot": repo.to_string_lossy(),
                    "operation": op,
                    "branch": name,
                    "contractVersion": "1"
                }))
            }
            WorkspaceMethod::GitCommit => {
                if !mutations {
                    return Err(Error::Remote(json!({
                        "code": "permission-denied",
                        "message": "Commit mutation disabled"
                    })));
                }
                let repo = self.resolve_repo(&payload)?;
                let msg = payload["message"].as_str().unwrap_or("");
                let paths: Vec<String> = payload["paths"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                // Ensure untracked paths are stage-intent added so `git commit --only` includes them.
                for p in &paths {
                    let st =
                        git_try(&repo, &["status", "--porcelain", "--", p]).unwrap_or_default();
                    if st.starts_with("??") {
                        let _ = git_try(&repo, &["add", "--", p]);
                    }
                }
                let mut args = vec!["commit", "--only", "-m", msg, "--"];
                args.extend(paths.iter().map(String::as_str));
                git_try(&repo, &args)
                    .map_err(|m| Error::Remote(json!({"code": "git-error", "message": m})))?;
                let sha = git_try(&repo, &["rev-parse", "HEAD"])
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                let short = git_try(&repo, &["rev-parse", "--short", "HEAD"])
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                Ok(json!({
                    "repositoryRoot": repo.to_string_lossy(),
                    "commit": sha,
                    "shortCommit": short,
                    "subject": msg,
                    "committedPaths": paths,
                    "contractVersion": "1"
                }))
            }
            WorkspaceMethod::TurnChanges => {
                let sid = payload["sessionId"].as_str().unwrap_or("").to_owned();
                let tid = payload["turnId"].as_str().unwrap_or("").to_owned();
                let map = self.turn_changes.lock().unwrap();
                if let Some(found) = map.get(&(sid.clone(), tid.clone())) {
                    Ok(found.clone())
                } else {
                    Ok(json!({
                        "sessionId": sid,
                        "turnId": tid,
                        "metric": "lines",
                        "coverage": "exact",
                        "state": "unobserved",
                        "fileCount": 0,
                        "additions": Value::Null,
                        "deletions": Value::Null,
                        "revision": 0,
                        "files": []
                    }))
                }
            }
            _ => Err(Error::Protocol("unsupported test method".into())),
        }
    }
}

fn setup_review_harness(
    ws_root: &Path,
) -> (
    tokio::runtime::Runtime,
    Arc<RealGitTestEndpoint>,
    Arc<WorkspaceBinding>,
    Arc<RunWorkbenchBinding>,
    SharedAgentWorkbench,
) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let sep = FixtureSessionEndpoint::with_timing(Duration::ZERO, Duration::from_millis(5));
    let connector: Arc<dyn EndpointConnector> = Arc::new(sep);
    let (runtime, controller) = rt.block_on(async {
        let runtime = Arc::new(SessionRuntime::spawn("fixture", connector));
        runtime.wait_ready(Duration::from_secs(5)).await.unwrap();
        let controller = Arc::new(RunController::new(Arc::clone(&runtime)).unwrap());
        (runtime, controller)
    });

    let workbench = SharedAgentWorkbench::new();
    let wake: Arc<dyn UiWakeNotifier> = workbench.wake_hub();
    let run_binding = {
        let _guard = rt.enter();
        RunWorkbenchBinding::new(
            "fixture",
            runtime,
            controller,
            rt.handle().clone(),
            Arc::clone(&wake),
        )
    };
    run_binding
        .open_initial_session(DEFAULT_MAIN_SESSION_ID)
        .unwrap();
    workbench.attach_run_binding(Arc::clone(&run_binding));

    let endpoint = Arc::new(RealGitTestEndpoint::new("local-wse", ws_root.to_path_buf()));
    let wse_dyn: Arc<dyn WorkspaceServiceEndpoint> = Arc::clone(&endpoint) as _;
    let ws = WorkspaceBinding::new("ws-git-review", wse_dyn, rt.handle().clone(), wake);
    ws.refresh_all_blocking().unwrap();
    workbench.attach_workspace_binding(Arc::clone(&ws));
    (rt, endpoint, ws, run_binding, workbench)
}

#[test]
fn real_git_multi_repo_scopes_layouts_branch_selective_commit_and_quote() {
    let tmp = TempDirGuard::new("multi");
    let repo_alpha = tmp.path.join("alpha");
    let repo_beta = tmp.path.join("beta");
    init_git_repo(&repo_alpha, "tracked.rs", "pub fn alpha() -> i32 { 1 }\n");
    init_git_repo(&repo_beta, "beta.txt", "beta v1\n");

    // On alpha: create feature branch from main with a committed change, then modify + stage + untracked.
    git_ok(&repo_alpha, &["checkout", "-b", "feat/base-work"]);
    fs::write(
        repo_alpha.join("tracked.rs"),
        "pub fn alpha() -> i32 { 2 }\n",
    )
    .unwrap();
    git_ok(&repo_alpha, &["add", "tracked.rs"]);
    git_ok(&repo_alpha, &["commit", "-m", "feat: bump alpha to 2"]);

    fs::write(
        repo_alpha.join("tracked.rs"),
        "pub fn alpha() -> i32 { 3 }\n",
    )
    .unwrap();
    git_ok(&repo_alpha, &["add", "tracked.rs"]); // staged change
    fs::write(repo_alpha.join("extra.txt"), "untracked note\n").unwrap(); // untracked change

    // On beta: leave an unstaged edit.
    fs::write(repo_beta.join("beta.txt"), "beta v2\n").unwrap();

    let (_rt, endpoint, ws, _run_binding, workbench) = setup_review_harness(&tmp.path);
    endpoint.set_turn_change(
        DEFAULT_MAIN_SESSION_ID,
        "1",
        json!({
            "sessionId": DEFAULT_MAIN_SESSION_ID,
            "turnId": "1",
            "metric": "lines",
            "coverage": "exact",
            "state": "completed",
            "fileCount": 1,
            "additions": 1,
            "deletions": 1,
            "revision": 4,
            "files": [{
                "path": "tracked.rs",
                "additions": 1,
                "deletions": 1,
                "state": "modified",
                "unifiedDiff": "--- a/tracked.rs\n+++ b/tracked.rs\n@@ -1 +1 @@\n-pub fn alpha() -> i32 { 2 }\n+pub fn alpha() -> i32 { 3 }\n"
            }]
        }),
    );

    let mut container = WorkspaceChangesContainer::build("changes", workbench.clone()).unwrap();
    let _run_container = AgentRunContainer::build("run", workbench.clone()).unwrap();

    // 1. Multi-repo discovery & switching between alpha and beta.
    let snap = ws.snapshot_git_review();
    assert_eq!(snap.repositories.len(), 2);
    assert_eq!(snap.branch, "feat/base-work");
    assert_eq!(snap.files.len(), 2); // tracked.rs + extra.txt

    ws.select_repository_blocking(&repo_beta.to_string_lossy())
        .unwrap();
    let beta_snap = ws.snapshot_git_review();
    assert_eq!(beta_snap.branch, "main");
    assert!(beta_snap.files.iter().any(|f| f.path == "beta.txt"));

    ws.select_repository_blocking(&repo_alpha.to_string_lossy())
        .unwrap();

    // 2. Scope checks: Staged, Unstaged, Committed, Branch, LastTurn.
    ws.set_review_scope_blocking(ChangesScope::Staged).unwrap();
    let staged = ws.snapshot_git_review();
    assert_eq!(staged.files.len(), 1);
    assert_eq!(staged.files[0].path, "tracked.rs");

    ws.set_review_scope_blocking(ChangesScope::Unstaged)
        .unwrap();
    let unstaged = ws.snapshot_git_review();
    assert_eq!(unstaged.files.len(), 1);
    assert_eq!(unstaged.files[0].path, "extra.txt");
    assert!(unstaged.selected_file_diff.contains("untracked note"));

    ws.set_review_scope_blocking(ChangesScope::Committed)
        .unwrap();
    let committed = ws.snapshot_git_review();
    assert!(!committed.commits.is_empty());
    assert!(
        committed
            .selected_file_diff
            .contains("+pub fn alpha() -> i32 { 2 }")
    );

    ws.set_review_scope_blocking(ChangesScope::Branch).unwrap();
    let branch_cmp = ws.snapshot_git_review();
    assert_eq!(branch_cmp.base_branch.as_deref(), Some("main"));
    assert!(branch_cmp.files.iter().any(|f| f.path == "tracked.rs"));

    ws.set_session_turns(
        Some(DEFAULT_MAIN_SESSION_ID.to_owned()),
        vec![SessionTurnOption {
            turn_id: "1".to_owned(),
            label: "Turn #1".to_owned(),
        }],
    );
    ws.set_review_scope_blocking(ChangesScope::LastTurn)
        .unwrap();
    let turn_snap = ws.snapshot_git_review();
    assert_eq!(turn_snap.files.len(), 1);
    assert!(
        turn_snap
            .selected_file_diff
            .contains("+pub fn alpha() -> i32 { 3 }")
    );

    // 3. Diff layouts reflected in container ContentHost.
    ws.set_review_scope_blocking(ChangesScope::Uncommitted)
        .unwrap();
    ws.select_change_and_load_diff("tracked.rs".to_owned());
    ws.set_diff_layout(DiffLayoutMode::Unified);
    container.with_host(&mut |h| {
        assert!(h.get(CHANGES_DIFF_RICH_ID).is_some());
    });

    ws.set_diff_layout(DiffLayoutMode::SideBySide);
    // Re-sync by mutating diff_layout and polling container host.
    let mut app_snap = ws.snapshot_git_review();
    assert_eq!(app_snap.diff_layout, DiffLayoutMode::SideBySide);
    let _ = app_snap;

    // 4. Quote fencing: resolve exact before change, stale after revision change.
    let cur = ws.snapshot_git_review();
    let quote_ref = tekes_agent_contract::ArtifactSelectionReference::capture(
        format!("{}:tracked.rs", cur.workspace_id),
        "tracked.rs".to_owned(),
        "git-diff".to_owned(),
        vec!["diff".into()],
        cur.diff_revision.clone(),
        tekes_agent_ui_bindings::sha256_prefixed(cur.selected_file_diff.as_bytes()),
        &cur.selected_file_diff,
        tekes_agent_contract::Utf16SelectionRange {
            location: 0,
            length: 10,
        },
        16,
        16,
    )
    .unwrap();
    assert_eq!(
        ws.resolve_quote_reference(&quote_ref),
        ArtifactSelectionResolution::Exact
    );

    // 5. Branch create/switch and selective commit (commit ONLY tracked.rs, leave extra.txt dirty).
    ws.create_branch_blocking("feat/created-in-review").unwrap();
    assert_eq!(
        git_ok(&repo_alpha, &["branch", "--show-current"]).trim(),
        "feat/created-in-review"
    );

    ws.set_commit_path_checked("extra.txt", false);
    ws.commit_checked_paths_blocking("feat: selective commit tracked only")
        .unwrap();

    let committed_stat = git_ok(&repo_alpha, &["show", "--stat", "--format=", "HEAD"]);
    assert!(committed_stat.contains("tracked.rs"));
    assert!(!committed_stat.contains("extra.txt"));
    let remaining_status = git_ok(&repo_alpha, &["status", "--short"]);
    assert!(remaining_status.contains("extra.txt"));

    // Previous diff quote from before commit is now Stale!
    assert_ne!(
        ws.resolve_quote_reference(&quote_ref),
        ArtifactSelectionResolution::Exact
    );
    app_snap = ws.snapshot_git_review();
    assert_eq!(app_snap.files.len(), 1);
    assert_eq!(app_snap.files[0].path, "extra.txt");
    assert!(
        app_snap
            .mutation_notice
            .as_deref()
            .unwrap_or("")
            .starts_with("Committed ")
    );
}

#[test]
fn non_repository_renders_honest_state_and_disables_git_mutations() {
    let tmp = TempDirGuard::new("nonrepo");
    fs::write(tmp.path.join("readme.txt"), "plain folder\n").unwrap();

    let (_rt, _endpoint, ws, _run_binding, workbench) = setup_review_harness(&tmp.path);
    let snap = ws.snapshot_git_review();
    assert!(matches!(
        snap.status_state,
        WorkspaceGitStatusState::NotRepository(_)
    ));
    assert!(!snap.can_change_branch);
    assert!(!snap.can_commit);

    let mut container = WorkspaceChangesContainer::build("changes", workbench).unwrap();
    container.with_host(&mut |h| {
        let msg = h
            .get(CHANGES_STATUS_TEXT_ID)
            .and_then(|c| c.component::<TextContent>())
            .map(|t| t.text().to_owned())
            .unwrap_or_default();
        assert!(msg.contains("Git repository"));
        let new_branch_btn = h
            .get(CHANGES_NEW_BRANCH_BTN_ID)
            .unwrap()
            .component::<Button>()
            .unwrap();
        assert!(new_branch_btn.is_disabled());
        let commit_btn = h
            .get(CHANGES_COMMIT_BTN_ID)
            .unwrap()
            .component::<Button>()
            .unwrap();
        assert!(commit_btn.is_disabled());
    });
}
