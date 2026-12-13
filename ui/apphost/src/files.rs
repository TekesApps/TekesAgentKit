//! `WorkspaceFilesContainer` using `WorkspaceFilesSurface` and `WorkspaceBinding`.

use crate::{AgentContainerAdapter, ManagedAgentContainer, SharedAgentWorkbench};
use anyhow::Result;
use std::sync::{Arc, Weak};
use tekes_agent_components_ui::{
    FILES_SHELL_ID, FileTreeRowModel, FilesIntent, FilesStatusKind, FilesViewModel,
    ResponsiveWidthMode, WorkspaceFilesSurface,
};
use tekes_agent_ui_bindings::{
    ArtifactOpenRequest, WorkbenchCommand, WorkspaceBinding, WorkspaceFilesStatus,
};
use tekes_ui_app_host::LocalContainer;
use tekes_ui_controls::composition::{ContentActionRecord, ContentHost};

const DEFAULT_MAX_FILE_TRANSFER_BYTES: u64 = 256 * 1024 * 1024;

struct WorkspaceFilesAdapter {
    surface: WorkspaceFilesSurface,
    displayed: Weak<WorkspaceBinding>,
}

// A failed project resolution can leave the previous binding installed. Use
// the active binding ID, which can differ from a project's synthesized ID.
fn current_workspace(workbench: &SharedAgentWorkbench) -> Option<Arc<WorkspaceBinding>> {
    let active_id = workbench.active_workspace_id()?;
    workbench
        .workspace_binding()
        .filter(|ws| ws.workspace_id() == active_id)
}

fn to_surface_status(status: &WorkspaceFilesStatus) -> FilesStatusKind {
    match status {
        WorkspaceFilesStatus::Loading => FilesStatusKind::Loading,
        WorkspaceFilesStatus::Ready {
            truncated,
            is_search,
            total_entries,
        } => FilesStatusKind::Ready {
            truncated: *truncated,
            is_search: *is_search,
            total_entries: *total_entries,
        },
        WorkspaceFilesStatus::Empty { is_search } => FilesStatusKind::Empty {
            is_search: *is_search,
        },
        WorkspaceFilesStatus::PermissionDenied(m) => FilesStatusKind::PermissionDenied(m.clone()),
        WorkspaceFilesStatus::Disconnected(m) => FilesStatusKind::Disconnected(m.clone()),
        WorkspaceFilesStatus::Error(m) => FilesStatusKind::Error(m.clone()),
    }
}

impl AgentContainerAdapter for WorkspaceFilesAdapter {
    fn sync_from_workbench(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        width_mode: ResponsiveWidthMode,
    ) {
        let Some(ws) = current_workspace(workbench) else {
            self.displayed = Weak::new();
            self.surface.sync_project(host, None, None, width_mode);
            return;
        };
        self.displayed = Arc::downgrade(&ws);
        let items: Vec<FileTreeRowModel> = ws
            .visible_tree_items()
            .into_iter()
            .map(|i| FileTreeRowModel {
                path: i.path,
                parent_path: i.parent_path,
                name: i.name,
                is_dir: i.is_dir,
            })
            .collect();
        let selected = ws.selected_file();
        let cur_dir = ws.current_dir();
        let search_q = ws.file_search_query();
        let status = to_surface_status(&ws.files_status());
        let conn_id = ws.connection_id();
        let ws_id = ws.workspace_id();
        let vm = FilesViewModel {
            connection_id: &conn_id,
            workspace_id: &ws_id,
            current_dir: &cur_dir,
            show_hidden: ws.show_hidden(),
            is_searching: !search_q.trim().is_empty(),
            status: &status,
            items: &items,
            selected_path: selected.as_deref(),
        };
        let project = workbench.active_project();
        self.surface.sync_project(
            host,
            project.as_ref().map(|p| p.label.as_str()),
            Some((&vm, &search_q)),
            width_mode,
        );
    }

    fn handle_actions(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        records: Vec<ContentActionRecord>,
    ) {
        let Some(ws) =
            current_workspace(workbench).filter(|ws| self.displayed.ptr_eq(&Arc::downgrade(ws)))
        else {
            return;
        };
        let selected = ws.selected_file();
        for intent in self
            .surface
            .handle_actions(host, selected.as_deref(), &records)
        {
            match intent {
                FilesIntent::SelectFile(path) => {
                    ws.select_file(Some(path));
                }
                FilesIntent::OpenFile(path) => {
                    ws.select_file(Some(path.clone()));
                    workbench.open_artifact(ArtifactOpenRequest {
                        workspace_id: ws.workspace_id(),
                        path,
                        revision: None,
                        line_hint: None,
                        source_scope: workbench.run_binding().and_then(|r| r.current_scope()),
                    });
                }
                FilesIntent::NavigateDir(path) => {
                    let _ = ws.navigate_to_dir(&path);
                }
                FilesIntent::GoToParentDir => {
                    let _ = ws.go_to_parent_dir();
                }
                FilesIntent::ToggleHidden => {
                    ws.toggle_show_hidden();
                }
                FilesIntent::AttachFile(path) => {
                    if let Some(run) = workbench.run_binding() {
                        run.attach_file_path(None, path);
                    } else {
                        workbench.enqueue_command(WorkbenchCommand::AttachFileToComposer {
                            destination: None,
                            path,
                        });
                    }
                }
                FilesIntent::DownloadFile(path) => {
                    ws.select_file(Some(path.clone()));
                    let _ = ws.start_file_transfer(&path, DEFAULT_MAX_FILE_TRANSFER_BYTES);
                    workbench.open_artifact(ArtifactOpenRequest {
                        workspace_id: ws.workspace_id(),
                        path,
                        revision: None,
                        line_hint: None,
                        source_scope: workbench.run_binding().and_then(|r| r.current_scope()),
                    });
                }
                FilesIntent::SearchChanged(q) => {
                    ws.set_file_search_query(q);
                }
                FilesIntent::Refresh => {
                    let _ = ws.refresh_all_blocking();
                }
            }
        }
    }
}

pub struct WorkspaceFilesContainer;

impl WorkspaceFilesContainer {
    pub fn build(id: impl Into<String>, workbench: SharedAgentWorkbench) -> Result<LocalContainer> {
        let locale = workbench.locale();
        let title = locale.text("Files", "文件");
        let surface = WorkspaceFilesSurface::localized(locale);
        let mut container = ManagedAgentContainer::build_local(
            id,
            FILES_SHELL_ID,
            surface.content(),
            workbench,
            WorkspaceFilesAdapter {
                surface,
                displayed: Weak::new(),
            },
            false,
        )?;
        container.with_host(&mut WorkspaceFilesSurface::bind_context_menu);
        Ok(container.title(title).switcher_icon("tekes-files"))
    }
}
