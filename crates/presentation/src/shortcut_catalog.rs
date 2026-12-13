//! Common public endpoint decoding for Web and native composers.
use serde_json::{Value, json};
use std::collections::BTreeSet;
use tekes_agent_contract::{Error, Result, require, string};
pub fn normalize_command_receipt(raw: Value) -> Result<Value> {
    if raw["result"]["kind"] == "error" || raw["accepted"] == false {
        return Err(Error::Protocol(
            raw["result"]["text"]
                .as_str()
                .unwrap_or("command was not accepted")
                .into(),
        ));
    }
    let command_id = string(&raw, "commandId")?;
    let text = optional_text(&raw["result"], "text")?;
    Ok(json!({"commandId":command_id,"accepted":true,"text":text}))
}
fn catalog_rows<'a>(raw: &'a Value, key: &str) -> Result<&'a Vec<Value>> {
    raw.as_array()
        .or_else(|| raw.get(key).and_then(Value::as_array))
        .ok_or_else(|| Error::Protocol(format!("{key} catalog must be an array")))
}
pub fn optional_text<'a>(row: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match row.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(v)) => Ok(Some(v)),
        Some(_) => Err(Error::Protocol(format!("catalog {key} must be text"))),
    }
}
fn optional_bool(row: &Value, key: &str) -> Result<Option<bool>> {
    match row.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(Error::Protocol(format!("catalog {key} must be boolean"))),
    }
}
pub fn resource_name(row: &Value) -> Result<&str> {
    let name = string(row, "name")?;
    require(
        !name.is_empty() && !name.starts_with('/') && !name.contains(char::is_whitespace),
        "invalid catalog resource name",
    )?;
    Ok(name)
}
pub fn normalize_commands(raw: &Value) -> Result<Vec<Value>> {
    let mut names = BTreeSet::new();
    catalog_rows(raw,"commands")?.iter().map(|r| {
        let name = resource_name(r)?;
        require(names.insert(name), "duplicate command catalog name")?;
        let title = optional_text(r,"title")?.unwrap_or(name);
        let description = optional_text(r,"description")?.unwrap_or("");
        let hint = optional_text(r,"argumentHint")?.or(optional_text(&r["input"],"hint")?);
        let attachments = optional_bool(r, "supportsAttachments")?.or(optional_bool(&r["input"], "attachments")?).unwrap_or(false);
        Ok(json!({"name":name,"title":title,"description":description,"argumentHint":hint,"supportsAttachments":attachments}))
    }).collect()
}
pub fn normalize_skills(raw: &Value) -> Result<Vec<Value>> {
    let mut names = BTreeSet::new();
    catalog_rows(raw,"skills")?.iter().map(|r| {
        let name = resource_name(r)?;
        require(names.insert(name), "duplicate skill catalog name")?;
        let user = optional_bool(&r["invocation"], "userInvocable")?.unwrap_or(true);
        let model = optional_bool(&r["invocation"], "modelInvocable")?.or(optional_bool(r, "modelInvocable")?).unwrap_or(true);
        Ok(json!({"id":name,"name":name,"title":optional_text(r,"title")?.unwrap_or(name),"description":optional_text(r,"description")?.unwrap_or(""),
            "selectable":user && model,"unavailableReason":if user && model {None} else {Some("This skill requires a Harness-specific invocation path")}}))
    }).collect()
}

pub(crate) fn check_native_receipt(raw: &Value) -> Result<()> {
    require(
        !string(raw, "commandId")?.trim().is_empty(),
        "missing command receipt",
    )?;
    require(
        raw.get("accepted").is_none_or(Value::is_boolean),
        "invalid command acceptance",
    )?;
    normalize_command_receipt(raw.clone()).map(|_| ())
}

impl crate::PreparedSubmission {
    pub(crate) async fn recheck_catalog(
        &self,
        runtime: &tekes_agent_session::SessionRuntime,
        scope: &crate::RunScope,
    ) -> Result<()> {
        if self.skill_ids.is_empty() && !matches!(self.plan, crate::SubmissionPlan::Command { .. })
        {
            return Ok(());
        }
        let commands = matches!(self.plan, crate::SubmissionPlan::Command { .. });
        let method = if commands {
            "commands/list"
        } else {
            "skills/list"
        };
        let raw = runtime
            .call_optional_at_epoch_with_validation(
                self.catalog_epoch,
                method,
                json!({"sessionId":scope.session_id}),
                &format!("catalog:{}", self.id),
                || Ok(()),
            )
            .await?;
        if let crate::SubmissionPlan::Command {
            name, attachments, ..
        } = &self.plan
        {
            require(
                normalize_commands(&raw)?.iter().any(|row| {
                    row["name"] == name.as_str()
                        && (attachments.is_empty() || row["supportsAttachments"] == true)
                }),
                "command or its attachment support changed",
            )
        } else {
            let rows = normalize_skills(&raw)?;
            require(
                self.skill_ids.iter().all(|id| {
                    rows.iter()
                        .any(|row| row["id"] == id.as_str() && row["selectable"] == true)
                }),
                "selected skill is unavailable",
            )
        }
    }
}
