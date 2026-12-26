//! Multi-instance read-only `ChildRunContainer` (`ContainerMultiplicity::Multiple`)
//! projecting bounded/independent subagent traces without mounting a writable `Composer`.

use crate::{AgentContainerAdapter, ManagedAgentContainer, SharedAgentWorkbench};
use anyhow::Result;
use std::sync::Arc;
use tekes_agent_components_ui::{
    CHILD_RUN_SHELL_ID, ChildRunIntent, ChildRunSurface, ChildRunSurfaceStatus, ResponsiveWidthMode,
};
use tekes_agent_presentation::RunScope;
use tekes_agent_ui_bindings::{CHILD_SUBAGENT_SESSION_ID, ChildRunBinding, ChildRunStatus};
use tekes_ui_app_host::{ContainerFactory, ContainerMultiplicity, LocalContainer};
use tekes_ui_controls::composition::{ContentActionRecord, ContentHost};

struct ChildRunAdapter {
    instance_id: String,
    bound_key: Option<String>,
    skip_first_sync: bool,
    surface: ChildRunSurface,
    panel: crate::container::ProjectPanel,
    initialized: bool,
}

impl ChildRunAdapter {
    fn new(instance_id: impl Into<String>, skip_first_sync: bool) -> Self {
        Self {
            instance_id: instance_id.into(),
            bound_key: None,
            skip_first_sync,
            surface: ChildRunSurface::new(),
            panel: Default::default(),
            initialized: false,
        }
    }

    fn binding_key(&self) -> &str {
        self.bound_key.as_deref().unwrap_or(&self.instance_id)
    }

    fn ensure_binding(&mut self, workbench: &SharedAgentWorkbench) -> Option<Arc<ChildRunBinding>> {
        if !workbench.navigation_confirmed() {
            return None;
        }
        let key = self.binding_key().to_owned();
        if let Some(existing) = workbench.child_run_binding(&key) {
            return workbench
                .panel_parent_is_current(existing.parent_scope())
                .then_some(existing);
        }

        if self.initialized {
            return None;
        }
        let wake: Arc<dyn tekes_agent_ui_bindings::UiWakeNotifier> = workbench.wake_hub();

        let (run, parent_scope, child_session_id) = if let Some(bound_key) = &self.bound_key {
            let req = workbench.child_run_request_for_key(bound_key)?;
            let run = workbench
                .run_binding_for(&req.scope.endpoint_id)
                .or_else(|| workbench.run_binding())?;
            (run, req.scope, req.child_session_id)
        } else {
            let run = workbench.run_binding()?;
            if let Some(req) = workbench.pop_pending_child_run() {
                (run, req.scope, req.child_session_id)
            } else {
                let snap = run.run_snapshot();
                let parent = run.current_scope().or_else(|| {
                    workbench
                        .active_project()
                        .is_none()
                        .then(|| RunScope::main(run.endpoint_id(), "session-alpha"))
                })?;
                let child_id = run
                    .summary_facts_for(&snap)
                    .and_then(|facts| facts.subagents.into_iter().find_map(|s| s.session_id))
                    .unwrap_or_else(|| CHILD_SUBAGENT_SESSION_ID.to_owned());
                (run, parent, child_id)
            }
        };

        if !workbench.panel_parent_is_current(&parent_scope) {
            return None;
        }
        self.initialized = true;
        if let Ok(binding) = ChildRunBinding::open_for_child(
            Arc::clone(run.runtime()),
            parent_scope,
            child_session_id,
            run.handle().clone(),
            wake,
        ) {
            binding.refresh();
            workbench.attach_child_run_binding(key, Arc::clone(&binding));
            return Some(binding);
        }
        None
    }
}

impl AgentContainerAdapter for ChildRunAdapter {
    fn sync_from_workbench(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        width_mode: ResponsiveWidthMode,
    ) {
        if self.skip_first_sync {
            self.skip_first_sync = false;
            return;
        }
        self.surface.set_locale(workbench.locale());
        let binding = self.ensure_binding(workbench);
        self.panel.sync(
            host,
            tekes_agent_components_ui::CHILD_RUN_ROOT_ID,
            workbench,
            binding.is_some(),
        );
        let Some(binding) = binding else {
            return;
        };
        let view = binding.view_snapshot();
        let status = match view.status {
            ChildRunStatus::Loading => ChildRunSurfaceStatus::Loading,
            ChildRunStatus::Ready => ChildRunSurfaceStatus::Ready,
            ChildRunStatus::Missing(reason) => ChildRunSurfaceStatus::Missing(reason),
        };
        self.surface.sync(
            host,
            &view.child_scope,
            &status,
            &view.snapshot,
            view.can_load_earlier,
            width_mode,
        );
    }

    fn handle_actions(
        &mut self,
        _host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        records: Vec<ContentActionRecord>,
    ) {
        let Some(binding) = workbench.child_run_binding(self.binding_key()) else {
            return;
        };
        if !workbench.panel_parent_is_current(binding.parent_scope()) {
            return;
        }
        for intent in self.surface.handle_actions(&records) {
            match intent {
                ChildRunIntent::LoadEarlier => binding.load_earlier(),
                ChildRunIntent::Refresh => binding.refresh(),
            }
        }
    }

    fn handle_container_key(&mut self, dedup_key: &str, _workbench: &SharedAgentWorkbench) {
        self.bound_key = Some(dedup_key.to_owned());
        self.initialized = false;
        self.skip_first_sync = false;
    }
}

pub struct ChildRunContainer;

impl ChildRunContainer {
    fn build_inner(
        instance_id: impl Into<String>,
        workbench: SharedAgentWorkbench,
        skip_first_sync: bool,
    ) -> Result<LocalContainer> {
        let id = instance_id.into();
        let locale = workbench.locale();
        let title = locale.text("Subagent", "子智能体");
        let container = ManagedAgentContainer::build_local(
            id.clone(),
            CHILD_RUN_SHELL_ID,
            ChildRunSurface::build_content_with_locale(locale),
            workbench,
            ChildRunAdapter::new(id, skip_first_sync),
            false,
        )?;
        Ok(container.title(title).switcher_icon("tekes-job"))
    }

    pub fn build(
        instance_id: impl Into<String>,
        workbench: SharedAgentWorkbench,
    ) -> Result<LocalContainer> {
        Self::build_inner(instance_id, workbench, false)
    }

    /// Registers a `ContainerMultiplicity::Multiple` factory for dynamic read-only subagent trace tabs.
    /// Callers MUST NOT pre-declare `id` inside `OthersOptions.groups`.
    pub fn factory(id: impl Into<String>, workbench: SharedAgentWorkbench) -> ContainerFactory {
        let factory_id = id.into();
        let factory_title = workbench.locale().text("Subagent", "子智能体");
        ContainerFactory::local(
            factory_id,
            factory_title,
            ContainerMultiplicity::Multiple,
            move |instance_id| Self::build_inner(instance_id, workbench.clone(), true),
        )
        .switcher_icon("tekes-job")
    }
}
