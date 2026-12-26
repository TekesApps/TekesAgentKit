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
    panel: crate::container::ProjectPanel,
}

impl SideChatAdapter {
    fn new(
        instance_id: impl Into<String>,
        locale: crate::AgentLocale,
        skip_first_sync: bool,
    ) -> Self {
        Self {
            instance_id: instance_id.into(),
            bound_key: None,
            skip_first_sync,
            surface: SideChatSurface::with_locale(locale),
            panel: Default::default(),
        }
    }

    fn binding_key(&self) -> &str {
        self.bound_key.as_deref().unwrap_or(&self.instance_id)
    }

    fn current_binding(workbench: &SharedAgentWorkbench, binding: &SideChatBinding) -> bool {
        if !workbench.navigation_confirmed() {
            return false;
        }
        let Some(project) = workbench.active_project() else {
            return true;
        };
        workbench
            .run_binding_for(&project.endpoint_id)
            .is_some_and(|run| {
                Arc::ptr_eq(binding.runtime(), run.runtime())
                    && binding
                        .parent_scope()
                        .or_else(|| run.current_scope())
                        .is_some_and(|parent| workbench.panel_parent_is_current(&parent))
            })
    }

    fn ensure_binding(&mut self, workbench: &SharedAgentWorkbench) -> Option<Arc<SideChatBinding>> {
        if !workbench.navigation_confirmed() {
            return None;
        }
        let key = self.binding_key().to_owned();
        if let Some(existing) = workbench.sidechat_binding(&key) {
            return Self::current_binding(workbench, &existing).then_some(existing);
        }

        let wake: Arc<dyn tekes_agent_ui_bindings::UiWakeNotifier> = workbench.wake_hub();
        if let Some(bound_key) = &self.bound_key {
            let req = workbench.sidechat_request_for_key(bound_key)?;
            if !workbench.panel_parent_is_current(&req.parent_scope) {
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
        if let Some(req) = workbench
            .pop_pending_sidechat()
            .filter(|req| workbench.panel_parent_is_current(&req.parent_scope))
        {
            binding.create_for_parent(req.parent_scope, Some(&req.title));
        }
        workbench.attach_sidechat_binding(key, Arc::clone(&binding));
        Self::current_binding(workbench, &binding).then_some(binding)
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
        self.surface.set_locale(workbench.locale());
        let binding = self.ensure_binding(workbench);
        self.panel.sync(
            host,
            tekes_agent_components_ui::SIDECHAT_ROOT_ID,
            workbench,
            binding.is_some(),
        );
        let Some(binding) = binding else {
            self.surface.reset_transient_state();
            return;
        };
        let view = binding.view_snapshot();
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
        self.surface.set_locale(workbench.locale());
        let Some(binding) = workbench.sidechat_binding(self.binding_key()) else {
            self.surface.reset_transient_state();
            return;
        };
        if !Self::current_binding(workbench, &binding) {
            self.surface.reset_transient_state();
            return;
        }
        for intent in self.surface.handle_actions(host, &records) {
            match intent {
                SideChatIntent::CreateBranch => {
                    if let Some(run) = workbench.run_binding()
                        && let Some(parent) = run.current_scope().or_else(|| {
                            workbench
                                .active_project()
                                .is_none()
                                .then(|| RunScope::main(run.endpoint_id(), "session-alpha"))
                        })
                        && workbench.panel_parent_is_current(&parent)
                    {
                        let default_title = workbench.locale().text("Side branch", "临时分支");
                        binding.create_for_parent(parent, Some(default_title));
                    }
                }
                SideChatIntent::CloseDiscard => {
                    binding.close_owned();
                }
                SideChatIntent::EditDraft(text) => {
                    binding.set_draft_text(text);
                }
                SideChatIntent::SendPrompt => {
                    if let Err(err) = binding.send_prompt() {
                        binding.set_last_error(Some(err.user_facing_message()));
                    }
                }
            }
        }
        // Immediately re-sync local collapse/confirm/send-error updates into ContentHost.
        let view = binding.view_snapshot();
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
            ResponsiveWidthMode::Expanded,
        );
    }

    fn handle_container_key(&mut self, dedup_key: &str, _workbench: &SharedAgentWorkbench) {
        self.bound_key = Some(dedup_key.to_owned());
        self.skip_first_sync = false;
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
        let locale = workbench.locale();
        let title = locale.text("SideChat", "侧边对话");
        let container = ManagedAgentContainer::build_local(
            id.clone(),
            SIDECHAT_SHELL_ID,
            SideChatSurface::build_content_with_locale(locale),
            workbench,
            SideChatAdapter::new(id, locale, skip_first_sync),
            false,
        )?;
        Ok(container.title(title).switcher_icon("tekes-side-chat"))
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
        let factory_title = workbench.locale().text("SideChat", "侧边对话");
        ContainerFactory::local(
            factory_id,
            factory_title,
            ContainerMultiplicity::Multiple,
            move |instance_id| Self::build_inner(instance_id, workbench.clone(), true),
        )
        .switcher_icon("tekes-side-chat")
    }
}
