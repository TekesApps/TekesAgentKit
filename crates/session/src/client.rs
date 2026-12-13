use crate::SessionRuntime;
use serde_json::{Value, json};
use tekes_agent_contract::*;
impl SessionRuntime {
    pub async fn capabilities(&self) -> Result<EndpointCapabilities> {
        Ok(serde_json::from_value(
            self.call("endpoint.capabilities", json!({}), "capabilities")
                .await?,
        )?)
    }
    /// Checks the concrete endpoint/host method authority before invoking an optional extension.
    pub async fn call_optional(&self, method: &str, payload: Value, rpc_id: &str) -> Result<Value> {
        self.call_optional_with_validation(method, payload, rpc_id, || Ok(()))
            .await
    }
    /// Validate the captured host owner after capability lookup and channel
    /// backpressure, immediately before local RPC admission. Never retries.
    pub async fn call_optional_with_validation(
        &self,
        method: &str,
        payload: Value,
        rpc_id: &str,
        validate: impl FnOnce() -> Result<()> + Send,
    ) -> Result<Value> {
        if !self.capabilities().await?.supports(method) {
            return Err(unsupported(method));
        }
        self.call_with_validation(method, payload, rpc_id, validate)
            .await
    }
    /// Optional calls whose admission and actor dispatch must stay on the
    /// caller's observed connection. Capability authority comes from that same
    /// connection snapshot, rather than a separate un-fenced capabilities RPC.
    pub async fn call_optional_at_epoch_with_validation(
        &self,
        expected_epoch: u64,
        method: &str,
        payload: Value,
        rpc_id: &str,
        validate: impl FnOnce() -> Result<()> + Send,
    ) -> Result<Value> {
        self.call_at_epoch_with_validation(expected_epoch, method, payload, rpc_id, move || {
            self.inspect(|state| {
                require(
                    state.connection_epoch == expected_epoch
                        && state.connection == crate::ConnectionState::Ready,
                    "optional call connection changed before admission",
                )?;
                if !state.endpoint_capabilities.supports(method) {
                    return Err(unsupported(method));
                }
                Ok(())
            })?;
            validate()
        })
        .await
    }
    pub async fn fork_at_epoch_with_validation(
        &self,
        expected_epoch: u64,
        request: ForkRequest,
        rpc_id: &str,
        validate: impl FnOnce() -> Result<()> + Send,
    ) -> Result<SessionCreated> {
        request.validate()?;
        Ok(serde_json::from_value(
            self.call_optional_at_epoch_with_validation(
                expected_epoch,
                "session.fork",
                serde_json::to_value(request)?,
                rpc_id,
                validate,
            )
            .await?,
        )?)
    }
    pub async fn cancel_at_epoch(&self, expected_epoch: u64, id: &str, rpc_id: &str) -> Result<()> {
        self.call_optional_at_epoch_with_validation(
            expected_epoch,
            "session.cancel",
            json!({"sessionId":id}),
            rpc_id,
            || Ok(()),
        )
        .await?;
        Ok(())
    }
    pub async fn discard_at_epoch(
        &self,
        expected_epoch: u64,
        id: &str,
        rpc_id: &str,
    ) -> Result<()> {
        self.call_optional_at_epoch_with_validation(
            expected_epoch,
            "session.discard",
            json!({"sessionId":id}),
            rpc_id,
            || Ok(()),
        )
        .await?;
        Ok(())
    }
    pub async fn rename_at_epoch(
        &self,
        expected_epoch: u64,
        id: &str,
        title: &str,
        rpc_id: &str,
    ) -> Result<Value> {
        self.call_optional_at_epoch_with_validation(
            expected_epoch,
            "session.rename",
            json!({"sessionId":id,"title":title}),
            rpc_id,
            || Ok(()),
        )
        .await
    }
    pub async fn create(
        &self,
        request: CreateSessionRequest,
        rpc_id: &str,
    ) -> Result<SessionCreated> {
        Ok(serde_json::from_value(
            self.call_optional("session.create", serde_json::to_value(request)?, rpc_id)
                .await?,
        )?)
    }
    pub async fn submit(&self, request: PromptRequest, rpc_id: &str) -> Result<Value> {
        self.submit_with_validation(request, rpc_id, || Ok(()))
            .await
    }
    pub async fn submit_with_validation(
        &self,
        request: PromptRequest,
        rpc_id: &str,
        validate: impl FnOnce() -> Result<()> + Send,
    ) -> Result<Value> {
        self.call_optional_with_validation(
            "session.prompt",
            serde_json::to_value(request)?,
            rpc_id,
            validate,
        )
        .await
    }
    pub async fn fork(&self, request: ForkRequest, rpc_id: &str) -> Result<SessionCreated> {
        request.validate()?;
        Ok(serde_json::from_value(
            self.call_optional("session.fork", serde_json::to_value(request)?, rpc_id)
                .await?,
        )?)
    }
    pub async fn discard(&self, id: &str, rpc_id: &str) -> Result<()> {
        self.call_optional("session.discard", json!({"sessionId":id}), rpc_id)
            .await?;
        Ok(())
    }
    pub async fn rename(&self, id: &str, title: &str, rpc_id: &str) -> Result<Value> {
        self.call_optional(
            "session.rename",
            json!({"sessionId":id,"title":title}),
            rpc_id,
        )
        .await
    }
    pub async fn archive(&self, id: &str, rpc_id: &str) -> Result<Value> {
        self.call_optional("session.archive", json!({"sessionId":id}), rpc_id)
            .await
    }
    pub async fn unarchive(&self, id: &str, rpc_id: &str) -> Result<Value> {
        self.call_optional("session.unarchive", json!({"sessionId":id}), rpc_id)
            .await
    }
    pub async fn update_queue(
        &self,
        id: &str,
        item: &str,
        action: QueueAction,
        rpc_id: &str,
    ) -> Result<Value> {
        self.call_optional(
            "session.updateQueue",
            json!({"sessionId":id,"itemId":item,"action":action}),
            rpc_id,
        )
        .await
    }
    pub async fn upload_bytes(
        &self,
        id: &str,
        name: &str,
        media_type: &str,
        data: &[u8],
        rpc_id: &str,
    ) -> Result<UploadReceipt> {
        let epoch = self.inspect(|s| s.connection_epoch);
        self.upload_bytes_at_epoch(epoch, id, name, media_type, data, rpc_id)
            .await
    }

    pub async fn upload_bytes_at_epoch(
        &self,
        epoch: u64,
        id: &str,
        name: &str,
        media_type: &str,
        data: &[u8],
        rpc_id: &str,
    ) -> Result<UploadReceipt> {
        use base64::Engine;
        require(
            !data.is_empty() && data.len() <= MAX_UPLOAD_BYTES,
            "upload limit",
        )?;
        let value=self.call_optional_at_epoch_with_validation(epoch,"session.uploadFile",json!({"sessionId":id,"name":name,"mediaType":media_type,"data":base64::engine::general_purpose::STANDARD.encode(data)}),rpc_id,|| Ok(())).await?;
        let receipt: UploadReceipt = serde_json::from_value(value)?;
        require(
            receipt.file.bytes == data.len() as u64 && !receipt.receipt_id.is_empty(),
            "upload receipt mismatch",
        )?;
        Ok(receipt)
    }
    pub async fn attachment_policy(&self, id: Option<&str>) -> Result<AttachmentPolicy> {
        Ok(serde_json::from_value(
            self.call_optional(
                "attachments.policy",
                json!({"sessionId":id}),
                "attachment-policy",
            )
            .await?,
        )?)
    }
    pub async fn goal(&self, id: &str) -> Result<Option<GoalView>> {
        let value = self
            .call_optional("goals.get", json!({"sessionId":id}), "goal-read")
            .await?;
        Ok(serde_json::from_value(
            value.get("goal").cloned().unwrap_or(value),
        )?)
    }
}

impl SessionRuntime {
    pub async fn subagent_catalog(&self, parent: &str) -> Result<SubagentCatalog> {
        require(!parent.is_empty(), "empty parent session")?;
        Ok(serde_json::from_value(
            self.call_optional(
                "subagents.list",
                json!({"parentSessionId":parent}),
                "subagent-catalog",
            )
            .await?,
        )?)
    }
    /// Re-read ownership immediately before control. Never infer permission from a cached panel.
    pub async fn prompt_child(
        &self,
        parent: &str,
        child: &str,
        mode: PromptMode,
        content: Vec<Value>,
        rpc_id: &str,
    ) -> Result<Value> {
        self.prompt_child_with_validation(parent, child, mode, content, rpc_id, || Ok(()))
            .await
    }
    pub async fn prompt_child_with_validation(
        &self,
        parent: &str,
        child: &str,
        mode: PromptMode,
        content: Vec<Value>,
        rpc_id: &str,
        validate: impl FnOnce() -> Result<()> + Send,
    ) -> Result<Value> {
        let expected_epoch = self.inspect(|state| state.connection_epoch);
        require(
            parent != child && !child.is_empty(),
            "invalid child identity",
        )?;
        require(
            !content.iter().any(|v| v["type"] == "file"),
            "SUBAGENT_FILE_UNSUPPORTED",
        )?;
        self.subagent_catalog(parent)
            .await?
            .require_continuable(child)?;
        if !self.capabilities().await?.supports("subagents.prompt") {
            return Err(unsupported("subagents.prompt"));
        }
        self.call_at_epoch_with_validation(
            expected_epoch,
            "subagents.prompt",
            json!({"parentSessionId":parent,"childSessionId":child,"mode":mode,"content":content}),
            rpc_id,
            validate,
        )
        .await
    }
    pub async fn cancel_child(&self, parent: &str, child: &str, rpc_id: &str) -> Result<()> {
        let expected_epoch = self.inspect(|state| state.connection_epoch);
        self.cancel_child_at_epoch(expected_epoch, parent, child, rpc_id)
            .await
    }
    pub async fn cancel_child_at_epoch(
        &self,
        expected_epoch: u64,
        parent: &str,
        child: &str,
        rpc_id: &str,
    ) -> Result<()> {
        require(
            parent != child && !child.is_empty(),
            "invalid child identity",
        )?;
        self.subagent_catalog(parent)
            .await?
            .require_continuable(child)?;
        self.call_optional_at_epoch_with_validation(
            expected_epoch,
            "subagents.cancel",
            json!({"parentSessionId":parent,"childSessionId":child}),
            rpc_id,
            || Ok(()),
        )
        .await?;
        Ok(())
    }
}

impl SessionRuntime {
    pub async fn create_child(
        &self,
        parent: &str,
        label: Option<&str>,
        request_key: &str,
    ) -> Result<SessionCreated> {
        let value = self
            .call_optional(
                "subagents.create",
                json!({"parentSessionId":parent,"label":label,"requestKey":request_key}),
                request_key,
            )
            .await?;
        let id = string(&value, "childSessionId")?;
        require(
            !id.is_empty() && id != parent,
            "invalid child creation receipt",
        )?;
        Ok(SessionCreated {
            session_id: id.into(),
        })
    }
    pub async fn read_child(&self, parent: &str, child: &str) -> Result<Value> {
        self.subagent_catalog(parent)
            .await?
            .require_continuable(child)?;
        self.call_optional(
            "subagents.read",
            json!({"parentSessionId":parent,"childSessionId":child}),
            "child-read",
        )
        .await
    }
    pub async fn bounded_child_history(
        &self,
        request: BoundedChildHistoryRequest,
    ) -> Result<BoundedChildHistoryPage> {
        request.validate()?;
        let epoch = self.inspect(|s| s.connection_epoch);
        let value = self
            .call_optional(
                "subagents.history",
                serde_json::to_value(&request)?,
                "bounded-child-history",
            )
            .await?;
        let page: BoundedChildHistoryPage = serde_json::from_value(value)?;
        page.validate(&request)?;
        require(
            self.inspect(|s| s.connection_epoch == epoch),
            "bounded history connection changed during read",
        )?;
        Ok(page)
    }
}
