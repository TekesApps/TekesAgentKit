//! Reusable `ContainerContent` adapter bridging AgentKit components with `tekes-ui-app-host`.

use crate::workbench::SharedAgentWorkbench;
use anyhow::Result;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use tekes_agent_components_ui::{AgentContainerShell, ResponsiveWidthMode};
use tekes_ui_app_host::{
    CommandStatus, ContainerContent, ContainerOpenRequest, ContainerRenderContext, LocalContainer,
    LocalToolbarAction, LocalToolbarItem, NavigationActivation, navigation,
};
use tekes_ui_controls::composition::{ComponentId, Content, ContentActionRecord, ContentHost};
use tekes_ui_platform_macos::WindowWake;
use tekes_ui_tokens::Spacing;

/// Keep a dynamic panel's controls and unsent edits together while another
/// project is active. Removing the children also drops their focus and AX nodes.
#[derive(Default)]
pub(crate) struct ProjectPanel {
    parked: Option<Vec<Content>>,
}

impl ProjectPanel {
    pub(crate) fn sync(
        &mut self,
        host: &mut ContentHost,
        root: ComponentId,
        wb: &SharedAgentWorkbench,
        available: bool,
    ) {
        use tekes_ui_controls::composition::{StackContent, TextContent};
        const NOTICE: ComponentId = ComponentId(1900);
        if available {
            if let Some(children) = self.parked.take() {
                host.remove(NOTICE).expect("parked panel notice");
                for child in children {
                    host.insert(root, child).expect("restore project panel");
                }
            }
        } else if self.parked.is_none() {
            let ids: Vec<_> = host
                .get(root)
                .and_then(|node| node.component::<StackContent>())
                .expect("project panel root")
                .children()
                .iter()
                .map(Content::id)
                .collect();
            self.parked = Some(
                ids.into_iter()
                    .map(|id| host.remove(id).expect("park project panel"))
                    .collect(),
            );
            let message = wb.locale().text(
                "This panel is available in its original workspace.",
                "此面板仅在原工作区可用。",
            );
            host.insert(root, Content::new(NOTICE, TextContent::new(message)))
                .expect("show project panel notice");
        }
    }
}

/// Optional GPU resource hook for containers owning decoded images (inline images, artifact previews).
pub trait ResourceContextOps {
    fn prepare_resources(
        &mut self,
        _host: &mut ContentHost,
        _context: &mut ContainerRenderContext<'_>,
    ) -> Result<()> {
        Ok(())
    }

    fn finish_resources(
        &mut self,
        _host: &mut ContentHost,
        _context: &mut ContainerRenderContext<'_>,
    ) -> Result<()> {
        Ok(())
    }

    fn handle_navigation_entry(
        &mut self,
        _host: &mut ContentHost,
        _workbench: &SharedAgentWorkbench,
        _activation: &NavigationActivation,
    ) -> Result<()> {
        Ok(())
    }

    fn handle_container_key(&mut self, _dedup_key: &str, _workbench: &SharedAgentWorkbench) {}
}

/// Default no-op GPU resource handler for pure vector/text containers.
#[derive(Debug, Default)]
pub struct NoopResources;

impl ResourceContextOps for NoopResources {}

/// Per-container projection adapter invoked ONLY inside that container's own `ContainerContent` hooks.
pub trait AgentContainerAdapter {
    /// Update `host` from `workbench` when `workbench.revision()` changed or width mode changed.
    fn sync_from_workbench(
        &mut self,
        host: &mut ContentHost,
        workbench: &SharedAgentWorkbench,
        width_mode: ResponsiveWidthMode,
    );

    /// Handle typed UI actions drained exclusively from this container's own `ContentHost`.
    fn handle_actions(
        &mut self,
        _host: &mut ContentHost,
        _workbench: &SharedAgentWorkbench,
        _records: Vec<ContentActionRecord>,
    ) {
    }

    /// Drain deferred widget-local actions right before render without mutating `ContentHost`
    /// during pointer/keyboard dispatch.
    fn drain_deferred_intents(
        &mut self,
        _host: &mut ContentHost,
        _workbench: &SharedAgentWorkbench,
    ) {
    }

    /// Called when a container transitions from hidden (`!active`) to visible (`active`).
    fn on_became_active(&mut self, _host: &mut ContentHost, _workbench: &SharedAgentWorkbench) {}

    /// Pure, repeatable three-state command query for AppHost responder routing.
    ///
    /// Returns [`CommandStatus::Unsupported`] by default so undeclared adapters do
    /// not masquerade as command owners or block unrelated enclosing scopes.
    fn query_command(
        &self,
        _host: &ContentHost,
        _workbench: &SharedAgentWorkbench,
        _command_id: u64,
    ) -> CommandStatus {
        CommandStatus::Unsupported
    }

    /// Execute an explicitly declared command after re-validation.
    ///
    /// Returns `Ok(true)` if executed, `Ok(false)` if not handled, or `Err` to
    /// propagate a real failure without falling back.
    fn execute_command(
        &mut self,
        _host: &mut ContentHost,
        _workbench: &SharedAgentWorkbench,
        _command_id: u64,
    ) -> Result<bool> {
        Ok(false)
    }

    /// Legacy command hook kept for explicit opt-in callers. Unimplemented
    /// adapters fail explicitly rather than silently succeeding.
    fn handle_command(
        &mut self,
        _host: &mut ContentHost,
        _workbench: &SharedAgentWorkbench,
        command_id: u64,
    ) -> Result<()> {
        Err(anyhow::anyhow!(
            "container adapter does not handle command {command_id}"
        ))
    }

    /// Declare dynamic window/container toolbar items for this container.
    fn toolbar_items(
        &mut self,
        _workbench: &SharedAgentWorkbench,
    ) -> Option<Vec<LocalToolbarItem>> {
        None
    }

    /// Handle activated button or dropdown menu actions from this container's toolbar.
    fn handle_toolbar_action(
        &mut self,
        _host: &mut ContentHost,
        _workbench: &SharedAgentWorkbench,
        _action: &LocalToolbarAction,
    ) -> Result<bool> {
        Ok(false)
    }

    fn prepare_resources(
        &mut self,
        _host: &mut ContentHost,
        _context: &mut ContainerRenderContext<'_>,
    ) -> Result<()> {
        Ok(())
    }

    fn finish_resources(
        &mut self,
        _host: &mut ContentHost,
        _context: &mut ContainerRenderContext<'_>,
    ) -> Result<()> {
        Ok(())
    }

    fn post_render_sync(&mut self, _host: &mut ContentHost, _workbench: &SharedAgentWorkbench) {}

    fn handle_navigation_entry(
        &mut self,
        _host: &mut ContentHost,
        _workbench: &SharedAgentWorkbench,
        _activation: &NavigationActivation,
    ) -> Result<()> {
        Ok(())
    }

    fn handle_container_key(&mut self, _dedup_key: &str, _workbench: &SharedAgentWorkbench) {}
}

/// Manages one persistent `ContentHost` inside `AppHost` without rebuilding on `focus <-> others` swaps,
/// deferring background updates while hidden (`!active`) and keeping sibling containers unborrowed.
pub struct ManagedAgentContainer<A: AgentContainerAdapter + 'static> {
    host: ContentHost,
    workbench: SharedAgentWorkbench,
    adapter: Rc<RefCell<A>>,
    emits_navigation: bool,
    active_flag: Rc<Cell<bool>>,
    was_active: bool,
    arranged_width: Rc<Cell<f32>>,
    width_mode: Rc<Cell<ResponsiveWidthMode>>,
    last_applied_revision: u64,
    last_applied_width_mode: ResponsiveWidthMode,
    render_sync_count: u64,
}

impl<A: AgentContainerAdapter + 'static> ManagedAgentContainer<A> {
    pub fn build_local(
        id: impl Into<String>,
        shell_id: ComponentId,
        root_child: Content,
        workbench: SharedAgentWorkbench,
        adapter: A,
        emits_navigation: bool,
    ) -> Result<LocalContainer> {
        let source = Self::build_source(
            shell_id,
            root_child,
            workbench.clone(),
            adapter,
            emits_navigation,
        )?;
        let action_workbench = workbench.clone();
        let action_adapter = Rc::clone(&source.adapter);
        let cmd_workbench = workbench;
        let cmd_adapter = Rc::clone(&source.adapter);

        Ok(LocalContainer::from_source(id, source)
            .content_padding(Spacing::Loose.value())
            .on_action(move |host, records| {
                action_adapter
                    .borrow_mut()
                    .handle_actions(host, &action_workbench, records);
            })
            .on_command(move |host, command| {
                cmd_adapter
                    .borrow_mut()
                    .handle_command(host, &cmd_workbench, command)
            }))
    }

    pub fn build_source(
        shell_id: ComponentId,
        root_child: Content,
        workbench: SharedAgentWorkbench,
        adapter: A,
        emits_navigation: bool,
    ) -> Result<Self> {
        let active_flag = Rc::new(Cell::new(true));
        let arranged_width = Rc::new(Cell::new(0.0));
        let width_mode = Rc::new(Cell::new(ResponsiveWidthMode::Expanded));
        let shell = AgentContainerShell::new(
            root_child,
            Rc::clone(&active_flag),
            Rc::clone(&arranged_width),
            Rc::clone(&width_mode),
        );
        let mut host = ContentHost::new(Content::new(shell_id, shell))
            .map_err(|err| anyhow::anyhow!("Agent ContentHost init failed: {err:?}"))?;
        host.set_action_events(true);
        let adapter_rc = Rc::new(RefCell::new(adapter));
        adapter_rc
            .borrow_mut()
            .sync_from_workbench(&mut host, &workbench, width_mode.get());
        // Dynamic factories defer binding until AppHost has supplied an optional
        // dedup key. A menu-created instance has no key callback and must still
        // confirm its scope on the first render, even in an idle workbench.
        use tekes_agent_components_ui::{ARTIFACT_SHELL_ID, CHILD_RUN_SHELL_ID, SIDECHAT_SHELL_ID};
        let initial_rev = if matches!(
            shell_id,
            ARTIFACT_SHELL_ID | CHILD_RUN_SHELL_ID | SIDECHAT_SHELL_ID
        ) {
            0
        } else {
            workbench.revision()
        };
        Ok(Self {
            host,
            workbench,
            adapter: adapter_rc,
            emits_navigation,
            active_flag,
            was_active: true,
            arranged_width,
            width_mode,
            last_applied_revision: initial_rev,
            last_applied_width_mode: ResponsiveWidthMode::Expanded,
            render_sync_count: 0,
        })
    }

    pub fn render_sync_count(&self) -> u64 {
        self.render_sync_count
    }

    pub fn width_mode(&self) -> ResponsiveWidthMode {
        self.width_mode.get()
    }

    pub fn arranged_width(&self) -> f32 {
        self.arranged_width.get()
    }

    pub fn is_active(&self) -> bool {
        self.active_flag.get()
    }
}

impl<A: AgentContainerAdapter + 'static> ContainerContent for ManagedAgentContainer<A> {
    fn with_host(&mut self, visit: &mut dyn FnMut(&mut ContentHost)) {
        visit(&mut self.host);
    }

    fn with_host_ref(&self, visit: &mut dyn FnMut(&ContentHost)) {
        visit(&self.host);
    }

    fn query_command(&self, command_id: u64) -> CommandStatus {
        let Ok(adapter) = self.adapter.try_borrow() else {
            return CommandStatus::disabled_with_reason("Container busy");
        };
        adapter.query_command(&self.host, &self.workbench, command_id)
    }

    fn execute_command(&mut self, command_id: u64) -> Result<bool> {
        let status = self.query_command(command_id);
        if !status.is_enabled() {
            return Ok(false);
        }
        self.adapter
            .borrow_mut()
            .execute_command(&mut self.host, &self.workbench, command_id)
    }

    fn prepare_for_render(&mut self) {
        self.workbench.poll_host_updates();
        if self.active_flag.get() {
            self.adapter
                .borrow_mut()
                .drain_deferred_intents(&mut self.host, &self.workbench);
        }
        let current_rev = self.workbench.sync_background_revision();
        let current_width_mode = self.width_mode.get();
        let active = self.active_flag.get();
        let became_active = active && !self.was_active;
        self.was_active = active;
        if !active {
            return;
        }
        if became_active {
            self.adapter
                .borrow_mut()
                .on_became_active(&mut self.host, &self.workbench);
        }
        if became_active
            || current_rev != self.last_applied_revision
            || current_width_mode != self.last_applied_width_mode
        {
            self.adapter.borrow_mut().sync_from_workbench(
                &mut self.host,
                &self.workbench,
                current_width_mode,
            );
            self.last_applied_revision = current_rev;
            self.last_applied_width_mode = current_width_mode;
            self.render_sync_count = self.render_sync_count.saturating_add(1);
        }
    }

    fn prepare_resources(&mut self, context: &mut ContainerRenderContext<'_>) -> Result<()> {
        self.adapter
            .borrow_mut()
            .prepare_resources(&mut self.host, context)
    }

    fn finish_resources(&mut self, context: &mut ContainerRenderContext<'_>) -> Result<()> {
        self.adapter
            .borrow_mut()
            .post_render_sync(&mut self.host, &self.workbench);
        self.adapter
            .borrow_mut()
            .finish_resources(&mut self.host, context)
    }

    fn take_navigation_request(&mut self) -> Option<navigation::Entry> {
        if self.emits_navigation {
            self.workbench.pop_navigation()
        } else {
            None
        }
    }

    fn start_process(&mut self, wake: WindowWake) -> Result<()> {
        self.workbench.register_wake(wake);
        Ok(())
    }

    fn toolbar_items(&mut self) -> Option<Vec<LocalToolbarItem>> {
        self.adapter.borrow_mut().toolbar_items(&self.workbench)
    }

    fn on_toolbar_action(&mut self, action: &LocalToolbarAction) -> Result<bool> {
        self.adapter
            .borrow_mut()
            .handle_toolbar_action(&mut self.host, &self.workbench, action)
    }

    fn on_navigation_status(&mut self, status: &navigation::NavigationStatus) {
        self.workbench
            .set_navigation_confirmed(matches!(status, navigation::NavigationStatus::Ready { .. }));
    }

    fn on_navigation_entry(&mut self, activation: &NavigationActivation) -> Result<()> {
        self.adapter.borrow_mut().handle_navigation_entry(
            &mut self.host,
            &self.workbench,
            activation,
        )
    }

    fn take_container_open_request(&mut self) -> Option<ContainerOpenRequest> {
        self.workbench.pop_container_open_request()
    }

    fn on_container_key(&mut self, dedup_key: &str) {
        self.adapter
            .borrow_mut()
            .handle_container_key(dedup_key, &self.workbench);
        self.last_applied_revision = 0;
    }
}
