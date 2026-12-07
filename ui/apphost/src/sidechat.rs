//! Multi-instance `SideChatContainer` (`ContainerMultiplicity::Multiple`) providing ephemeral
//! fork conversations with isolated draft / CJK `Preedit` state and `PaneAccess` gating.

use crate::{AgentContainerAdapter, ManagedAgentContainer, SharedAgentWorkbench};
use anyhow::Result;
use std::sync::Arc;
use tekes_agent_components_ui::{
    ResponsiveWidthMode, SIDECHAT_SHELL_ID, SideChatIntent, SideChatSurface, SideChatSurfaceAccess,
};
use tekes_agent_presentation::RunScope;
use tekes_agent_ui_bindings::{SideChatAccess, SideChatBinding};
use tekes_ui_app_host::{ContainerFactory, ContainerMultiplicity, LocalContainer};
use tekes_ui_controls::composition::{ContentActionRecord, ContentHost};

struct SideChatAdapter {
    instance_id: String,
    bound_key: Option<String>,
    skip_first_sync: bool,
    surface: SideChatSurface,
    initialized: bool,
}

impl SideChatAdapter {
    fn new(instance_id: impl Into<String>, skip_first_sync: bool) -> Self {
        Self {
            instance_id: instance_id.into(),
            bound_key: None,
            skip_first_sync,
            surface: SideChatSurface::new(),
            initialized: false,
        }
    }

    fn binding_key(&self) -> &str {
        self.bound_key.as_deref().unwrap_or(&self.instance_id)
    }

    fn ensure_binding(&mut self, workbench: &SharedAgentWorkbench) -> Option<Arc<SideChatBinding>> {
        let key = self.binding_key().to_owned();
        if let Some(existing) = workbench.sidechat_binding(&key) {
            return Some(existing);
        }
        if self.initialized {
            return None;
        }
        self.initialized = true;
        let wake: Arc<dyn tekes_agent_ui_bindings::UiWakeNotifier> = workbench.wake_hub();
        if let Some(bound_key) = &self.bound_key {
            let req = workbench.sidechat_request_for_key(bound_key)?;
            if workbench.uses_scoped_navigation()
                && !workbench.session_in_active_project(&req.parent_scope.address())
            {
                self.initialized = false;
                return None;
            }
            let run = workbench
                .run_binding_for(&req.parent_scope.endpoint_id)
                .or_else(|| workbench.run_binding())?;
            let binding =
                SideChatBinding::new(Arc::clone(run.runtime()), run.handle().clone(), wake);
            binding.create_for_parent(req.parent_scope, Some(&req.title));
            workbench.attach_sidechat_binding(key, Arc::clone(&binding));
            return Some(binding);
        }
        let run = workbench.run_binding()?;
        let binding = SideChatBinding::new(Arc::clone(run.runtime()), run.handle().clone(), wake);
        if let Some(req) = workbench.pop_pending_sidechat()
            && (!workbench.uses_scoped_navigation()
                || workbench.session_in_active_project(&req.parent_scope.address()))
        {
            binding.create_for_parent(req.parent_scope, Some(&req.title));
        }
        workbench.attach_sidechat_binding(key, Arc::clone(&binding));
        Some(binding)
    }
}

impl AgentContainerAdapter for SideChatAdapter {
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
        if !workbench.navigation_actions_allowed() {
            self.surface.sync(
                host,
                None,
                None,
                &SideChatSurfaceAccess::Unknown("Navigation target is not confirmed.".into()),
                None,
                None,
                width_mode,
            );
            return;
        }
        let Some(binding) = self.ensure_binding(workbench) else {
            return;
        };
        let view = binding.view_snapshot();
        if workbench.uses_scoped_navigation()
            && view
                .chat
                .as_ref()
                .is_some_and(|chat| !workbench.session_in_active_project(&chat.parent.address()))
        {
            self.surface.sync(
                host,
                None,
                None,
                &SideChatSurfaceAccess::Unknown("SideChat belongs to another project.".into()),
                None,
                None,
                width_mode,
            );
            return;
        }
        let access = match view.access {
            SideChatAccess::Available => SideChatSurfaceAccess::Available,
            SideChatAccess::Creating => SideChatSurfaceAccess::Creating,
            SideChatAccess::Closing => SideChatSurfaceAccess::Closing,
            SideChatAccess::Unsupported => SideChatSurfaceAccess::Unsupported,
            SideChatAccess::Disconnected => SideChatSurfaceAccess::Disconnected,
            SideChatAccess::Unknown(reason) => SideChatSurfaceAccess::Unknown(reason),
            SideChatAccess::Closed => SideChatSurfaceAccess::Closed,
        };
        let title = view.chat.as_ref().map(|c| c.title.as_str());
        let sid = view.chat.as_ref().map(|c| c.scope.session_id.as_str());
        self.surface.sync(
            host,
            title,
            sid,
            &access,
            view.run_snapshot.as_deref(),
            view.error.as_deref(),
            width_mode,
        );
    }

    fn handle_actions(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        records: Vec<ContentActionRecord>,
    ) {
        let Some(binding) = workbench.sidechat_binding(self.binding_key()) else {
            return;
        };
        let scoped = workbench.uses_scoped_navigation();
        if scoped
            && binding
                .view_snapshot()
                .chat
                .is_some_and(|chat| !workbench.session_in_active_project(&chat.parent.address()))
        {
            return;
        }
        for intent in self.surface.handle_actions(host, &records) {
            match intent {
                SideChatIntent::CreateBranch => {
                    if let Some(run) = workbench.run_binding() {
                        let parent = run.current_scope().or_else(|| {
                            (!scoped).then(|| RunScope::main(run.endpoint_id(), "session-alpha"))
                        });
                        if let Some(parent) = parent {
                            binding.create_for_parent(parent, Some("临时分支"));
                        }
                    }
                }
                SideChatIntent::CloseDiscard => {
                    binding.close_owned();
                }
                SideChatIntent::EditDraft(text) => {
                    binding.set_draft_text(text);
                }
                SideChatIntent::SendPrompt => {
                    let _ = binding.send_prompt();
                }
            }
        }
    }

    fn handle_container_key(&mut self, dedup_key: &str, _workbench: &SharedAgentWorkbench) {
        self.bound_key = Some(dedup_key.to_owned());
        self.skip_first_sync = false;
        self.initialized = false;
    }
}

pub struct SideChatContainer;

impl SideChatContainer {
    fn build_inner(
        instance_id: impl Into<String>,
        workbench: SharedAgentWorkbench,
        skip_first_sync: bool,
    ) -> Result<LocalContainer> {
        let id = instance_id.into();
        let container = ManagedAgentContainer::build_local(
            id.clone(),
            SIDECHAT_SHELL_ID,
            SideChatSurface::build_content(),
            workbench,
            SideChatAdapter::new(id, skip_first_sync),
            false,
        )?;
        Ok(container.title("SideChat").switcher_icon("tekes-side-chat"))
    }

    pub fn build(
        instance_id: impl Into<String>,
        workbench: SharedAgentWorkbench,
    ) -> Result<LocalContainer> {
        Self::build_inner(instance_id, workbench, false)
    }

    /// Registers a `ContainerMultiplicity::Multiple` factory for ephemeral side-chat panels.
    /// Callers MUST NOT pre-declare `id` inside `OthersOptions.groups`.
    pub fn factory(id: impl Into<String>, workbench: SharedAgentWorkbench) -> ContainerFactory {
        let factory_id = id.into();
        ContainerFactory::local(
            factory_id,
            "SideChat",
            ContainerMultiplicity::Multiple,
            move |instance_id| Self::build_inner(instance_id, workbench.clone(), true),
        )
        .switcher_icon("tekes-side-chat")
    }
}
