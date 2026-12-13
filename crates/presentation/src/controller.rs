use crate::*;
use async_trait::async_trait;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tekes_agent_contract::*;
use tekes_agent_session::SessionRuntime;
use tokio::sync::watch;

/// Product authentication/model/preset preparation is explicit and receives captured ownership.
#[async_trait]
pub trait SubmissionPreparation: Send + Sync {
    async fn prepare(
        &self,
        runtime: &SessionRuntime,
        ticket: &PreparedSubmission,
        scope: &RunScope,
    ) -> Result<()>;

    /// Synchronous, side-effect-free authority check immediately before dispatch.
    /// Implementations may fence a captured owner that was retired while the
    /// controller awaited session setup or a child catalog. This hook must not
    /// perform another preparation step or remote request.
    fn validate_dispatch(
        &self,
        _runtime: &SessionRuntime,
        _ticket: &PreparedSubmission,
        _scope: &RunScope,
    ) -> Result<()> {
        Ok(())
    }
}
/// Resolves the ordered staged artifact IDs after the actual session is known.
/// The controller retains ownership of the prompt, command and destination.
#[async_trait]
pub trait StagedAttachmentResolver: Send + Sync {
    fn materialized(&self, scope: &RunScope);

    async fn resolve(
        &self,
        runtime: &SessionRuntime,
        scope: &RunScope,
        ids: &[&str],
    ) -> Result<Vec<Value>>;

    fn validate_dispatch(&self, runtime: &SessionRuntime) -> Result<()>;
}

struct NoPreparation;
#[async_trait]
impl SubmissionPreparation for NoPreparation {
    async fn prepare(
        &self,
        _: &SessionRuntime,
        ticket: &PreparedSubmission,
        _: &RunScope,
    ) -> Result<()> {
        require(
            ticket.settings().is_empty(),
            "draft settings require an explicit host preparation callback",
        )
    }
}
// One projection read pairs the degraded frame with the same authority epoch.
fn refreshed_snapshot(
    core: &mut PresentationStore,
    authority: &tekes_agent_session::MemoryProjectionStore,
    previous: &RunSnapshot,
) -> RunSnapshot {
    refreshed_snapshot_outcome(core, authority, previous).0
}

fn refreshed_snapshot_outcome(
    core: &mut PresentationStore,
    authority: &tekes_agent_session::MemoryProjectionStore,
    previous: &RunSnapshot,
) -> (RunSnapshot, bool) {
    match core.refresh(authority) {
        Ok(snapshot) => (snapshot, true),
        Err(error) => {
            let mut old = previous.clone();
            // A failed refresh cannot publish retained goal facts as current.
            old.goal = None;
            let selection = core.selection();
            let endpoint_matches = selection
                .as_ref()
                .is_none_or(|token| token.destination.endpoint_id() == authority.endpoint_id);
            let same_target = old.selection == selection && endpoint_matches;
            if !same_target {
                old.transcript = TranscriptSnapshot::default();
                old.summary = None;
                old.submissions.clear();
                old.events.clear();
            }
            if !same_target || old.connection_epoch != authority.connection_epoch {
                old.child_availability = None;
            }
            let scope = selection
                .as_ref()
                .and_then(|token| match &token.destination {
                    ComposerDestination::Run { scope } if endpoint_matches => Some(scope),
                    _ => None,
                });
            // Archive is an independent public lifecycle fact, not the result of
            // parsing history. Read it under this same authority lock/epoch even
            // when archive and malformed history arrived in one publication.
            old.run = scope.map(|scope| RunPresentation::read(authority, scope, false));
            old.connection = ConnectionPresentation::read(
                authority,
                scope.map(|scope| scope.session_id.as_str()),
                false,
            );
            old.revision = core.next_snapshot_revision();
            old.connection_epoch = authority.connection_epoch;
            old.selection = selection;
            old.draft = core
                .selected
                .as_ref()
                .map(|d| core.draft(d))
                .unwrap_or_default();
            old.draft_context_revision = core
                .selected
                .as_ref()
                .map(|d| core.context_revision(d))
                .unwrap_or_default();
            old.can_submit = false;
            old.connection.phase = ConnectionPhase::Degraded;
            old.connection.can_submit = false;
            old.connection.history_is_stale = true;
            old.connection.message = Some(error.to_string());
            old.transcript.is_stale = true;
            if let Some(run) = &mut old.run {
                run.connection = old.connection.clone();
                run.can_submit = false;
                run.can_cancel = false;
                if run.phase != RunPhase::Archived {
                    run.phase = RunPhase::Unavailable;
                }
                run.actionables.clear();
            }
            (old, false)
        }
    }
}

/// Explicit acceptance-only input witness for one original publication.
/// It does not confer navigation authority or service-side transactional freshness.
#[cfg(feature = "acceptance-source-witness")]
#[derive(Clone, Debug)]
pub struct RunSourceWitness {
    snapshot: Arc<RunSnapshot>,
    authority: tekes_agent_session::MemoryProjectionStore,
    projection_succeeded: bool,
}
#[cfg(feature = "acceptance-source-witness")]
impl RunSourceWitness {
    pub fn snapshot(&self) -> &Arc<RunSnapshot> {
        &self.snapshot
    }
    pub fn authority(&self) -> &tekes_agent_session::MemoryProjectionStore {
        &self.authority
    }
    /// False when the existing degraded path published retained content.
    pub fn projection_succeeded(&self) -> bool {
        self.projection_succeeded
    }
}

// Every mutable access conservatively invalidates the local input key, including
// mutators that fail after changing state. Refresh records its key only afterward.
struct ControllerCore {
    store: PresentationStore,
    generation: u64,
    projected: Option<(u64, u64)>,
}
impl std::ops::Deref for ControllerCore {
    type Target = PresentationStore;
    fn deref(&self) -> &Self::Target {
        &self.store
    }
}
impl std::ops::DerefMut for ControllerCore {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.generation = self
            .generation
            .checked_add(1)
            .expect("local presentation generation exhausted");
        &mut self.store
    }
}
struct Shared {
    runtime: Arc<SessionRuntime>,
    core: Mutex<ControllerCore>,
    snapshots: watch::Sender<Arc<RunSnapshot>>,
    child_owner: Option<(RunScope, String)>,
}
impl Shared {
    fn validate_destination(&self, destination: &ComposerDestination) -> Result<()> {
        if let Some((scope, _)) = &self.child_owner {
            require(
                destination == &ComposerDestination::run(scope.clone()),
                "child controller target mismatch",
            )?;
        }
        Ok(())
    }
    fn child_parent<'a>(&'a self, scope: &'a RunScope) -> Result<Option<&'a str>> {
        if let Some((target, parent)) = &self.child_owner {
            require(target == scope, "child controller target mismatch")?;
            Ok(Some(parent))
        } else {
            Ok((scope.thread_id != scope.session_id).then_some(scope.thread_id.as_str()))
        }
    }
    fn refresh(&self) {
        let mut core = self.core.lock().expect("presentation lock poisoned");
        let snapshot = self
            .runtime
            .inspect_with_revision(|authority_revision, authority| {
                if core.projected == Some((authority_revision, core.generation)) {
                    return None;
                }
                let snapshot = refreshed_snapshot(&mut core, authority, &self.snapshots.borrow());
                core.projected = Some((authority_revision, core.generation));
                Some(snapshot)
            });
        if let Some(snapshot) = snapshot {
            self.snapshots.send_replace(Arc::new(snapshot));
        }
    }
    fn finish(&self, id: &str, outcome: std::result::Result<(), String>) {
        let _ = self
            .core
            .lock()
            .expect("presentation lock poisoned")
            .finish(id, outcome);
        self.refresh();
    }
}
/// Owns observation, not the SessionRuntime. Stopping a presentation leaves the harness connected.
pub struct RunController {
    shared: Arc<Shared>,
    observer: tokio::task::JoinHandle<()>,
}
impl Drop for RunController {
    fn drop(&mut self) {
        self.observer.abort();
    }
}
impl RunController {
    pub fn new(runtime: Arc<SessionRuntime>) -> Result<Self> {
        Self::new_with_child_owner(runtime, None)
    }
    /// An independent child may be owned by a nested parent, not the navigation thread root.
    /// History observation is separately owned by ChildRun/SessionHistoryLease.
    pub fn for_child(
        runtime: Arc<SessionRuntime>,
        parent: &RunScope,
        child: impl Into<String>,
    ) -> Result<Self> {
        parent.validate()?;
        let scope = RunScope {
            endpoint_id: parent.endpoint_id.clone(),
            thread_id: parent.thread_id.clone(),
            session_id: child.into(),
        };
        scope.validate()?;
        require(
            scope.endpoint_id == runtime.inspect(|store| store.endpoint_id.clone())
                && scope.session_id != parent.session_id
                && scope.session_id != scope.thread_id,
            "invalid child controller identity",
        )?;
        let controller =
            Self::new_with_child_owner(runtime, Some((scope.clone(), parent.session_id.clone())))?;
        controller.select(ComposerDestination::run(scope))?;
        Ok(controller)
    }
    fn new_with_child_owner(
        runtime: Arc<SessionRuntime>,
        child_owner: Option<(RunScope, String)>,
    ) -> Result<Self> {
        let mut core = PresentationStore::default();
        let initial = runtime.inspect(|authority| core.refresh(authority))?;
        let (snapshots, _) = watch::channel(Arc::new(initial));
        let shared = Arc::new(Shared {
            runtime: runtime.clone(),
            core: Mutex::new(ControllerCore {
                store: core,
                generation: 0,
                projected: None,
            }),
            snapshots,
            child_owner,
        });
        let weak = Arc::downgrade(&shared);
        let mut changes = runtime.subscribe();
        let observer = tokio::spawn(async move {
            while changes.changed().await.is_ok() {
                let Some(shared) = weak.upgrade() else {
                    break;
                };
                shared.refresh();
            }
        });
        Ok(Self { shared, observer })
    }
    pub fn subscribe(&self) -> watch::Receiver<Arc<RunSnapshot>> {
        self.shared.snapshots.subscribe()
    }
    pub fn snapshot(&self) -> Arc<RunSnapshot> {
        self.shared.snapshots.borrow().clone()
    }
    /// Refresh and publish through the original projection, capturing its exact
    /// immutable input inside the same runtime read. No later watch revision or
    /// runtime snapshot is joined to this publication. Normal refreshes do not
    /// clone the authority. Use only in explicit acceptance tooling.
    #[cfg(feature = "acceptance-source-witness")]
    pub fn refresh_with_source_witness(&self) -> RunSourceWitness {
        let mut core = self.shared.core.lock().expect("presentation lock poisoned");
        let (snapshot, projection_succeeded, authority) =
            self.shared.runtime.inspect(|authority| {
                let (snapshot, succeeded) = refreshed_snapshot_outcome(
                    &mut core,
                    authority,
                    &self.shared.snapshots.borrow(),
                );
                (snapshot, succeeded, authority.clone())
            });
        let snapshot = Arc::new(snapshot);
        self.shared.snapshots.send_replace(snapshot.clone());
        RunSourceWitness {
            snapshot,
            authority,
            projection_succeeded,
        }
    }

    pub fn select(&self, destination: ComposerDestination) -> Result<SelectionToken> {
        self.shared.validate_destination(&destination)?;
        require(
            destination.endpoint_id() == self.shared.runtime.inspect(|s| s.endpoint_id.clone()),
            "controller endpoint mismatch",
        )?;
        let token = self
            .shared
            .core
            .lock()
            .expect("presentation lock poisoned")
            .select(destination)?;
        self.shared.refresh();
        Ok(token)
    }
    pub async fn open(&self, scope: RunScope) -> Result<()> {
        self.select(ComposerDestination::run(scope.clone()))?;
        self.shared.runtime.open_session(&scope.session_id).await?;
        if scope.thread_id != scope.session_id {
            self.refresh_child_catalog(&scope).await?;
        }
        Ok(())
    }
    pub async fn refresh_child_catalog(&self, scope: &RunScope) -> Result<()> {
        let token = self
            .snapshot()
            .selection
            .clone()
            .ok_or_else(|| unsupported("no selected child"))?;
        require(
            token.destination == ComposerDestination::run(scope.clone())
                && scope.thread_id != scope.session_id,
            "child catalog scope mismatch",
        )?;
        let epoch = self.shared.runtime.inspect(|s| s.connection_epoch);
        let parent = self
            .shared
            .child_parent(scope)?
            .ok_or_else(|| unsupported("no child owner"))?;
        let result = self.shared.runtime.subagent_catalog(parent).await;
        if epoch != self.shared.runtime.inspect(|s| s.connection_epoch) {
            return Err(Error::Disconnected);
        }
        self.shared.refresh();
        self.shared
            .core
            .lock()
            .expect("presentation lock poisoned")
            .commit_child_catalog(
                &token,
                epoch,
                result
                    .as_ref()
                    .map(Clone::clone)
                    .map_err(ToString::to_string),
            );
        self.shared.refresh();
        result.map(|_| ())
    }
    /// Inspect the next draft without selecting it or following a materialized thread alias.
    pub fn available_new_thread_draft(
        &self,
        destination: &ComposerDestination,
    ) -> Result<ComposerDraft> {
        self.shared.validate_destination(destination)?;
        self.shared
            .core
            .lock()
            .expect("presentation lock")
            .available_new_thread_draft(destination)
    }

    pub fn has_draft_attachments(&self, destination: &ComposerDestination) -> bool {
        self.shared
            .core
            .lock()
            .expect("presentation lock")
            .has_draft_attachments(destination)
    }
    pub fn edit(&self, destination: &ComposerDestination, draft: ComposerDraft) -> Result<()> {
        self.shared.validate_destination(destination)?;
        self.shared
            .core
            .lock()
            .expect("presentation lock poisoned")
            .edit(destination, draft)?;
        self.shared.refresh();
        Ok(())
    }
    /// Commit text and context together against the original selection, even after A → B → A.
    pub fn apply_shortcut(
        &self,
        expected: &ShortcutRequest,
        action: &ShortcutResolution,
        drill: bool,
    ) -> Result<usize> {
        let dest = &expected.selection.destination;
        self.shared.validate_destination(dest)?;
        let caret = {
            let mut core = self.shared.core.lock().expect("presentation lock poisoned");
            self.shared.runtime.inspect(|state| {
                let mut draft = core.draft(dest);
                require(
                    core.selection().as_ref() == Some(&expected.selection)
                        && state.connection_epoch == expected.epoch
                        && core.context_revision(dest) == expected.revision
                        && draft.text == expected.source,
                    "shortcut destination or draft changed",
                )?;
                let caret = action.apply(&mut draft, &expected.query, drill)?;
                core.edit(dest, draft)?;
                Ok::<_, Error>(caret)
            })?
        };
        self.shared.refresh();
        Ok(caret)
    }
    pub fn edit_text(&self, destination: &ComposerDestination, text: String) -> Result<()> {
        self.shared.validate_destination(destination)?;
        self.shared
            .core
            .lock()
            .expect("presentation lock poisoned")
            .edit_text(destination, text)?;
        self.shared.refresh();
        Ok(())
    }
    pub fn append_artifact(
        &self,
        destination: &ComposerDestination,
        artifact: ComposerArtifact,
    ) -> Result<()> {
        self.shared.validate_destination(destination)?;
        self.shared
            .core
            .lock()
            .expect("presentation lock poisoned")
            .append_artifact(destination, artifact)?;
        self.shared.refresh();
        Ok(())
    }
    pub fn append_annotation(
        &self,
        destination: &ComposerDestination,
        annotation: ComposerAnnotation,
    ) -> Result<()> {
        self.shared.validate_destination(destination)?;
        self.shared
            .core
            .lock()
            .expect("presentation lock poisoned")
            .append_annotation(destination, annotation)?;
        self.shared.refresh();
        Ok(())
    }
    pub fn remove_artifact(
        &self,
        destination: &ComposerDestination,
        artifact_id: &str,
    ) -> Result<bool> {
        self.shared.validate_destination(destination)?;
        let removed = self
            .shared
            .core
            .lock()
            .expect("presentation lock poisoned")
            .remove_artifact(destination, artifact_id)?;
        self.shared.refresh();
        Ok(removed)
    }
    pub fn remove_annotation(
        &self,
        destination: &ComposerDestination,
        annotation_id: &str,
    ) -> Result<bool> {
        self.shared.validate_destination(destination)?;
        let removed = self
            .shared
            .core
            .lock()
            .expect("presentation lock poisoned")
            .remove_annotation(destination, annotation_id)?;
        self.shared.refresh();
        Ok(removed)
    }
    pub fn patch_context(
        &self,
        expected: &ComposerContextBaseline,
        artifacts: Vec<ComposerArtifact>,
        annotations: Vec<ComposerAnnotation>,
    ) -> Result<bool> {
        self.shared
            .validate_destination(&expected.selection.destination)?;
        let result = self
            .shared
            .core
            .lock()
            .expect("presentation lock poisoned")
            .patch_context(expected, artifacts, annotations)?;
        self.shared.refresh();
        Ok(result)
    }
    /// Commit an asynchronous upload's context only within its original
    /// connection epoch. Lock order matches refresh: core, then authority.
    /// The epoch check and context CAS share the same authority read guard.
    pub fn patch_context_at_epoch(
        &self,
        expected: &ComposerContextBaseline,
        artifacts: Vec<ComposerArtifact>,
        annotations: Vec<ComposerAnnotation>,
        connection_epoch: u64,
    ) -> Result<bool> {
        self.shared
            .validate_destination(&expected.selection.destination)?;
        let result = {
            let mut core = self.shared.core.lock().expect("presentation lock poisoned");
            self.shared.runtime.inspect(|authority| {
                if authority.connection_epoch != connection_epoch
                    || authority.connection != tekes_agent_session::ConnectionState::Ready
                {
                    return Ok(false);
                }
                core.patch_context(expected, artifacts, annotations)
            })?
        };
        self.shared.refresh();
        Ok(result)
    }
    pub fn commit_settings(
        &self,
        token: &SelectionToken,
        settings: std::collections::BTreeMap<String, Value>,
        cancelled: bool,
    ) -> bool {
        let result = self
            .shared
            .core
            .lock()
            .expect("presentation lock poisoned")
            .commit_settings(token, settings, cancelled);
        self.shared.refresh();
        result
    }
    pub fn prepare(
        &self,
        destination: &ComposerDestination,
        mode: PromptMode,
    ) -> Result<PreparedSubmission> {
        self.prepare_inputs(destination, mode, false)
    }

    /// Only for hosts providing a resolver at dispatch. Ordinary compile/prepare
    /// never accepts local staged inputs.
    pub fn prepare_inputs(
        &self,
        destination: &ComposerDestination,
        mode: PromptMode,
        allow_staged: bool,
    ) -> Result<PreparedSubmission> {
        self.shared.validate_destination(destination)?;
        let result = {
            let mut core = self.shared.core.lock().expect("presentation lock poisoned");
            self.shared.runtime.inspect(|authority| {
                core.prepare_inputs(destination, mode, authority, allow_staged)
            })
        };
        self.shared.refresh();
        result
    }
    pub fn cancel_prepared(&self, ticket: PreparedSubmission) -> Result<()> {
        self.shared
            .core
            .lock()
            .expect("presentation lock poisoned")
            .cancel_prepared(&ticket)?;
        self.shared.refresh();
        Ok(())
    }
    pub fn acknowledge_reconciliation(&self, id: &str) -> Result<()> {
        self.shared
            .core
            .lock()
            .expect("presentation lock poisoned")
            .acknowledge_reconciliation(id)?;
        self.shared.refresh();
        Ok(())
    }
    /// The caller has confirmed discard or pointer absence, including any uncertain mutation.
    pub fn forget_destination(&self, destination: &ComposerDestination) {
        self.shared
            .core
            .lock()
            .expect("presentation lock poisoned")
            .forget_destination(destination);
        self.shared.refresh();
    }
    pub async fn dispatch(
        &self,
        ticket: PreparedSubmission,
        create: Option<CreateSessionRequest>,
    ) -> Result<Value> {
        self.dispatch_with(ticket, create, &NoPreparation).await
    }
    pub async fn dispatch_with(
        &self,
        ticket: PreparedSubmission,
        create: Option<CreateSessionRequest>,
        host: &dyn SubmissionPreparation,
    ) -> Result<Value> {
        self.dispatch_with_attachments(ticket, create, host, None)
            .await
    }
    pub async fn dispatch_with_attachments(
        &self,
        mut ticket: PreparedSubmission,
        create: Option<CreateSessionRequest>,
        host: &dyn SubmissionPreparation,
        resolver: Option<&dyn StagedAttachmentResolver>,
    ) -> Result<Value> {
        self.shared
            .core
            .lock()
            .expect("presentation lock poisoned")
            .claim(&ticket)?;
        // A dropped/cancelled future also finishes on its captured owner. It never retries transport.
        let mut completion = Completion {
            shared: self.shared.clone(),
            id: ticket.id.clone(),
            finished: false,
        };
        let result=async {
            require(ticket.destination.endpoint_id()==self.shared.runtime.inspect(|s|s.endpoint_id.clone()),"dispatch endpoint mismatch")?;
            let scope=match &ticket.destination {
                ComposerDestination::Run{scope}=>{require(create.is_none(),"existing Run cannot create another session")?;scope.clone()},
                ComposerDestination::NewThread{workspace_id,endpoint_id}=>{
                    let mut request=create.ok_or_else(||unsupported("new thread requires explicit host create inputs"))?;
                    require(request.workspace_id.as_ref().is_none_or(|id|id==workspace_id),"create workspace mismatch")?;
                    if request.session_id.is_none(){request.session_id=Some(uuid::Uuid::new_v4().to_string());}
                    let created=self.shared.runtime.create(request,&format!("create:{}",ticket.id)).await?;
                    RunScope::main(endpoint_id.clone(),created.session_id)
                }
            };
            self.shared.core.lock().expect("presentation lock poisoned").materialize(&ticket,scope.clone())?;
            self.shared.refresh();
            if let Some(resolver) = resolver {
                resolver.materialized(&scope);
                resolver.validate_dispatch(&self.shared.runtime)?;
            }
            host.prepare(&self.shared.runtime,&ticket,&scope).await?;
            if let Some(resolver) = resolver {
                let ids: Vec<_> = ticket.attachment_facts().iter().map(|a| a.artifact_id()).collect();
                let resolved = resolver.resolve(&self.shared.runtime, &scope, &ids).await?;
                require(resolved.len() == ids.len(), "incomplete attachment batch")?;
                let parts = match &mut ticket.plan {
                    SubmissionPlan::Prompt { content, .. } => content,
                    SubmissionPlan::Command { attachments, .. } => attachments,
                };
                for (part, value) in parts.iter_mut().filter(|p| p["type"] != "text").zip(resolved) {
                    require(part["type"] == "staged" && matches!(value["type"].as_str(), Some("image" | "file")), "invalid staged attachment resolution")?;
                    *part = value;
                }
            } else {
                let parts = match &ticket.plan {
                    SubmissionPlan::Prompt { content, .. } => content,
                    SubmissionPlan::Command { attachments, .. } => attachments,
                };
                require(!parts.iter().any(|p| p["type"] == "staged"), "missing attachment resolver")?;
            }
            let _history_lease = self.shared.runtime.acquire_history(&scope.session_id).await?;
            let child_parent = self.shared.child_parent(&scope)?;
            if child_parent.is_some() {
                require(matches!(ticket.plan, SubmissionPlan::Prompt { .. }), "child commands unavailable")?;
            }
            ticket.recheck_catalog(&self.shared.runtime,&scope).await?;
            let admit = || {
                if let Some(resolver) = resolver {
                    resolver.validate_dispatch(&self.shared.runtime)?;
                }
                host.validate_dispatch(&self.shared.runtime, &ticket, &scope)?;
                self.shared.core.lock().expect("presentation lock poisoned").mark_dispatched(&ticket)
            };
            let value=match &ticket.plan {
                SubmissionPlan::Prompt{content,..} if child_parent.is_some() => self.shared.runtime.prompt_child_with_validation(child_parent.expect("child owner"), &scope.session_id, ticket.mode, content.clone(), &ticket.id, admit).await?,
                SubmissionPlan::Prompt{content,..}=>self.shared.runtime.submit_with_validation(PromptRequest{session_id:scope.session_id.clone(),mode:ticket.mode,content:content.clone(),client_time_zone:None},&ticket.id, admit).await?,
                SubmissionPlan::Command{name,arguments,attachments}=>self.shared.runtime.call_optional_at_epoch_with_validation(ticket.catalog_epoch,"commands/run",json!({"sessionId":scope.session_id,"name":name,"arguments":arguments,"attachments":attachments}),&ticket.id, admit).await?,
            };
            if matches!(ticket.plan,SubmissionPlan::Prompt{..}) {require(value["accepted"]==true,"prompt admission was not confirmed")?;}
            if matches!(ticket.plan,SubmissionPlan::Command{..}) {
                shortcut_catalog::check_native_receipt(&value)?;
            }
            Ok(value)
        }.await;
        completion.finished = true;
        self.shared.finish(
            &ticket.id,
            result.as_ref().map(|_| ()).map_err(ToString::to_string),
        );
        result
    }
    pub async fn load_earlier(&self, scope: &RunScope) -> Result<bool> {
        require(
            scope.endpoint_id == self.shared.runtime.inspect(|s| s.endpoint_id.clone()),
            "history endpoint mismatch",
        )?;
        self.shared.runtime.load_earlier(&scope.session_id).await
    }
    pub async fn cancel(&self, scope: &RunScope) -> Result<()> {
        let expected_epoch = self.shared.runtime.inspect(|s| s.connection_epoch);
        self.cancel_at_epoch(expected_epoch, scope).await
    }
    pub async fn cancel_at_epoch(&self, expected_epoch: u64, scope: &RunScope) -> Result<()> {
        let valid = self.shared.runtime.inspect(|s| {
            if s.connection != tekes_agent_session::ConnectionState::Ready
                || s.connection_epoch != expected_epoch
            {
                return Err(Error::Disconnected);
            }
            require(
                RunPresentation::read(s, scope, true).can_cancel,
                "Run is not cancellable",
            )
        });
        valid?;
        if let Some(parent) = self.shared.child_parent(scope)? {
            self.shared
                .runtime
                .cancel_child_at_epoch(
                    expected_epoch,
                    parent,
                    &scope.session_id,
                    &uuid::Uuid::new_v4().to_string(),
                )
                .await
        } else {
            self.shared
                .runtime
                .cancel_at_epoch(
                    expected_epoch,
                    &scope.session_id,
                    &uuid::Uuid::new_v4().to_string(),
                )
                .await
        }
    }
    pub async fn respond(
        &self,
        scope: &RunScope,
        id: &str,
        revision: i64,
        outcome: Value,
    ) -> Result<()> {
        self.shared.runtime.inspect(|state| {
            require(
                scope.endpoint_id == state.endpoint_id,
                "actionable endpoint mismatch",
            )?;
            require(
                state
                    .actionables
                    .get(id)
                    .is_some_and(|a| a["sessionId"] == scope.session_id),
                "actionable scope mismatch",
            )?;
            require(
                RunPresentation::read(state, scope, true).can_respond(id, revision),
                "actionable is unavailable or stale",
            )
        })?;
        self.shared.runtime.respond(id, revision, outcome).await
    }
}
struct Completion {
    shared: Arc<Shared>,
    id: String,
    finished: bool,
}
impl Drop for Completion {
    fn drop(&mut self) {
        if !self.finished {
            self.shared.finish(
                &self.id,
                Err("submission task cancelled; reconcile if dispatched".into()),
            );
        }
    }
}

#[cfg(test)]
#[path = "controller_fallback_tests.rs"]
mod fallback_tests;
