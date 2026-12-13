//! Each generation owns a fresh mailbox. Closing the palette drops the receiver,
//! so even a blocking workspace lookup finishing late cannot enter another draft.
use super::RunWorkbenchBinding;
use crate::WorkspaceBinding;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use tekes_agent_presentation::{
    ShortcutDescriptor as Row, ShortcutRequest, ShortcutResolution as Action, ShortcutTrigger,
    load_shortcuts,
};
use tokio::task::JoinHandle;

pub struct Discovery {
    pub request: ShortcutRequest,
    pub rows: Vec<Row>,
    pub failures: Vec<String>,
    pub pending: usize,
    inbox: Receiver<Result<Vec<Row>, String>>,
    tasks: Vec<JoinHandle<()>>,
}
impl Drop for Discovery {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort()
        }
    }
}
impl Discovery {
    pub fn poll(&mut self) -> bool {
        let before = self.pending;
        while self.pending > 0 {
            match self.inbox.try_recv() {
                Ok(result) => {
                    self.pending -= 1;
                    match result {
                        Ok(rows) => self.rows.extend(rows),
                        Err(e) => self.failures.push(e),
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.failures.push("Shortcut lookup stopped".into());
                    self.pending = 0;
                }
            }
        }
        before != self.pending
    }
}
impl RunWorkbenchBinding {
    pub fn discover_shortcuts(
        &self,
        request: ShortcutRequest,
        files: Option<Arc<WorkspaceBinding>>,
    ) -> Discovery {
        let (tx, inbox) = mpsc::channel();
        let mut tasks = vec![];
        let mut rows = vec![];
        if request.query.trigger != ShortcutTrigger::At {
            for commands in [true, false] {
                let runtime = self.runtime.clone();
                let wake = self.wake.clone();
                let request = request.clone();
                let tx = tx.clone();
                tasks.push(self.handle.spawn(async move {
                    let result = load_shortcuts(&runtime, &request, commands)
                        .await
                        .map_err(|e| e.to_string());
                    if tx.send(result).is_ok() {
                        wake.wake()
                    }
                }));
            }
        }
        if !request.query.actions_only() {
            let query = request.query.text.trim_start_matches('"').to_owned();
            if let Some(files) = files {
                let wake = self.wake.clone();
                let input = query.clone();
                tasks.push(self.handle.spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(90)).await;
                    let result = files
                        .shortcut_files(&input)
                        .await
                        .map_err(|e| e.to_string())
                        .map(|items| {
                            items
                                .into_iter()
                                .map(|entry| {
                                    let path = entry.path;
                                    let directory = entry.kind == "directory";
                                    Row {
                                        title: if directory {
                                            format!("{}/", path.trim_end_matches('/'))
                                        } else {
                                            path.clone()
                                        },
                                        detail: String::new(),
                                        resolution: Action::File { path, directory },
                                        unavailable: None,
                                    }
                                })
                                .collect()
                        });
                    if tx.send(result).is_ok() {
                        wake.wake()
                    }
                }));
            }
            let snapshot = self.run_snapshot();
            if request.current(&snapshot) && !snapshot.transcript.is_stale {
                let needle = query.to_lowercase();
                for turn in snapshot
                    .transcript
                    .turns
                    .iter()
                    .rev()
                    .filter(|t| {
                        !t.input.trim().is_empty() && t.input.to_lowercase().contains(&needle)
                    })
                    .take(8)
                {
                    let excerpt: String = turn.input.chars().take(240).collect();
                    rows.push(Row {
                        title: format!(
                            "↩ {}",
                            excerpt.split_whitespace().collect::<Vec<_>>().join(" ")
                        ),
                        detail: String::new(),
                        resolution: Action::Turn {
                            id: turn.id.clone(),
                            excerpt,
                        },
                        unavailable: None,
                    })
                }
            }
        }
        Discovery {
            request,
            rows,
            failures: vec![],
            pending: tasks.len(),
            inbox,
            tasks,
        }
    }
}
