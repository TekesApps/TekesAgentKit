//! Read-only actionable facts and exact shared response shapes. No transport or UI state.
use crate::RunScope;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tekes_agent_contract::{Result, integer, require, string};

/// Language-neutral classification of an actionable choice.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum ActionableChoiceKind {
    ApprovalDeny,
    ApprovalAllowOnce,
    QuestionOption,
}

impl ActionableChoiceKind {
    pub const fn code(self) -> &'static str {
        match self {
            Self::ApprovalDeny => "approval.deny",
            Self::ApprovalAllowOnce => "approval.allowOnce",
            Self::QuestionOption => "question.option",
        }
    }

    pub const fn default_label(self) -> Option<&'static str> {
        match self {
            Self::ApprovalDeny => Some("Deny"),
            Self::ApprovalAllowOnce => Some("Allow once"),
            Self::QuestionOption => None,
        }
    }
}

/// Language-neutral reason why an actionable cannot offer interactive choices.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum ActionableDisabledReason {
    EndpointNotReady,
    Archived,
    UnsupportedKind,
    MalformedPayload,
    UnsupportedQuestionShape,
}

impl ActionableDisabledReason {
    pub const fn code(self) -> &'static str {
        match self {
            Self::EndpointNotReady => "endpoint-not-ready",
            Self::Archived => "archived",
            Self::UnsupportedKind => "unsupported-kind",
            Self::MalformedPayload => "malformed-payload",
            Self::UnsupportedQuestionShape => "unsupported-question-shape",
        }
    }

    pub const fn default_message(self) -> &'static str {
        match self {
            Self::EndpointNotReady => "Agent is not connected",
            Self::Archived => "Session is archived",
            Self::UnsupportedKind => "Unsupported actionable kind",
            Self::MalformedPayload => "Invalid actionable payload",
            Self::UnsupportedQuestionShape => "Unsupported question shape",
        }
    }
}

/// Localized labels supplied by a consumer for static approval choices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionableApprovalLabels {
    pub deny: String,
    pub allow_once: String,
}

impl Default for ActionableApprovalLabels {
    fn default() -> Self {
        Self {
            deny: ActionableChoiceKind::ApprovalDeny
                .default_label()
                .expect("static approval label")
                .to_owned(),
            allow_once: ActionableChoiceKind::ApprovalAllowOnce
                .default_label()
                .expect("static approval label")
                .to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActionableChoice {
    pub id: String,
    pub kind: ActionableChoiceKind,
    pub label: String,
    outcome: Value,
}
impl ActionableChoice {
    pub fn outcome(&self) -> &Value {
        &self.outcome
    }

    pub const fn code(&self) -> &'static str {
        self.kind.code()
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct ActionablePrompt {
    scope: RunScope,
    source: Value,
    id: String,
    revision: i64,
    pub title: String,
    pub detail: String,
    pub choices: Vec<ActionableChoice>,
    pub disabled_reason: Option<ActionableDisabledReason>,
}
impl ActionablePrompt {
    pub fn read(scope: RunScope, source: Value) -> Result<Self> {
        Self::read_with_labels(scope, source, &ActionableApprovalLabels::default())
    }

    pub fn read_with_labels(
        scope: RunScope,
        source: Value,
        labels: &ActionableApprovalLabels,
    ) -> Result<Self> {
        scope.validate()?;
        let id = string(&source, "id")?.to_owned();
        let revision = integer(&source, "revision")?;
        require(
            !id.is_empty() && revision >= 0 && source["sessionId"] == scope.session_id,
            "invalid actionable scope or identity",
        )?;
        let kind = string(&source, "kind")?;
        let payload = &source["payload"];
        require(
            payload
                .get("sessionId")
                .is_none_or(|id| id == &scope.session_id),
            "actionable payload scope mismatch",
        )?;
        let mut title = kind.to_owned();
        let mut detail = String::new();
        let mut choices = vec![];
        let mut disabled_reason = None;
        match kind {
            "approval" => {
                if let (Some(approval), Some(tool)) = (
                    payload["approvalId"].as_str().filter(|s| !s.is_empty()),
                    payload["toolName"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty()),
                ) {
                    title = tool.into();
                    detail = payload["reason"].as_str().unwrap_or("").into();
                    for (id, choice_kind, label, outcome) in [
                        (
                            "deny",
                            ActionableChoiceKind::ApprovalDeny,
                            labels.deny.as_str(),
                            "rejected",
                        ),
                        (
                            "allow",
                            ActionableChoiceKind::ApprovalAllowOnce,
                            labels.allow_once.as_str(),
                            "allowed-once",
                        ),
                    ] {
                        choices.push(ActionableChoice {
                            id: id.into(),
                            kind: choice_kind,
                            label: label.into(),
                            outcome: json!({"sessionId":scope.session_id,"approvalId":approval,"outcome":outcome}),
                        });
                    }
                } else {
                    disabled_reason = Some(ActionableDisabledReason::MalformedPayload);
                }
            }
            "question" => {
                if let Some(rows) = payload["questions"]
                    .as_array()
                    .filter(|rows| rows.len() == 1)
                {
                    let question = &rows[0];
                    title = question["question"].as_str().unwrap_or(kind).into();
                    detail = question["detail"].as_str().unwrap_or("").into();
                    if ["multiSelect", "isSecret"].iter().all(|field| {
                        question
                            .get(*field)
                            .is_none_or(|flag| flag.is_null() || flag == false)
                    }) {
                        if question["question"]
                            .as_str()
                            .is_some_and(|text| !text.trim().is_empty())
                            && let (Some(qid), Some(options)) = (
                                question["id"].as_str().filter(|s| !s.is_empty()),
                                question["options"].as_array(),
                            )
                        {
                            let labels: Option<Vec<_>> = options
                                .iter()
                                .map(|option| {
                                    option["label"].as_str().filter(|s| !s.trim().is_empty())
                                })
                                .collect();
                            if let Some(labels) = labels
                                && labels
                                    .iter()
                                    .collect::<std::collections::BTreeSet<_>>()
                                    .len()
                                    == labels.len()
                            {
                                for (index, label) in labels.into_iter().enumerate() {
                                    choices.push(ActionableChoice {
                                        id: format!("option-{index}"),
                                        kind: ActionableChoiceKind::QuestionOption,
                                        label: label.into(),
                                        outcome: json!({"sessionId":scope.session_id,"answer":{"answers":[{"id":qid,"selected":[label]}]}}),
                                    });
                                }
                            } else {
                                disabled_reason = Some(ActionableDisabledReason::MalformedPayload);
                            }
                        } else {
                            disabled_reason = Some(ActionableDisabledReason::MalformedPayload);
                        }
                    } else {
                        disabled_reason = Some(ActionableDisabledReason::UnsupportedQuestionShape);
                    }
                } else {
                    disabled_reason = Some(ActionableDisabledReason::UnsupportedQuestionShape);
                }
            }
            _ => {
                disabled_reason = Some(ActionableDisabledReason::UnsupportedKind);
            }
        }
        Ok(Self {
            scope,
            source,
            id,
            revision,
            title,
            detail,
            choices,
            disabled_reason,
        })
    }
    pub fn scope(&self) -> &RunScope {
        &self.scope
    }
    pub fn source(&self) -> &Value {
        &self.source
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn revision(&self) -> i64 {
        self.revision
    }
    pub fn choice(&self, id: &str) -> Option<&ActionableChoice> {
        self.choices.iter().find(|choice| choice.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_prompt_exposes_language_neutral_choice_kinds_and_custom_labels() {
        let scope = RunScope::main("ep", "s1");
        let source = json!({
            "id": "a1",
            "sessionId": "s1",
            "revision": 3,
            "kind": "approval",
            "payload": {
                "approvalId": "ap-1",
                "toolName": "bash",
                "reason": "Run tests"
            }
        });

        let default_prompt = ActionablePrompt::read(scope.clone(), source.clone()).unwrap();
        assert_eq!(default_prompt.disabled_reason, None);
        assert_eq!(
            default_prompt.choices[0].kind,
            ActionableChoiceKind::ApprovalDeny
        );
        assert_eq!(default_prompt.choices[0].code(), "approval.deny");
        assert_eq!(default_prompt.choices[0].label, "Deny");
        assert_eq!(
            default_prompt.choices[1].kind,
            ActionableChoiceKind::ApprovalAllowOnce
        );
        assert_eq!(default_prompt.choices[1].code(), "approval.allowOnce");
        assert_eq!(default_prompt.choices[1].label, "Allow once");

        let custom = ActionablePrompt::read_with_labels(
            scope,
            source,
            &ActionableApprovalLabels {
                deny: "Decline".into(),
                allow_once: "Permit once".into(),
            },
        )
        .unwrap();
        assert_eq!(custom.choices[0].label, "Decline");
        assert_eq!(custom.choices[1].label, "Permit once");
    }

    #[test]
    fn malformed_or_unsupported_actionables_report_typed_disabled_reasons() {
        let scope = RunScope::main("ep", "s1");
        let bad_approval = ActionablePrompt::read(
            scope.clone(),
            json!({
                "id": "a1",
                "sessionId": "s1",
                "revision": 1,
                "kind": "approval",
                "payload": {}
            }),
        )
        .unwrap();
        assert!(bad_approval.choices.is_empty());
        assert_eq!(
            bad_approval.disabled_reason,
            Some(ActionableDisabledReason::MalformedPayload)
        );

        let multi_question = ActionablePrompt::read(
            scope.clone(),
            json!({
                "id": "q1",
                "sessionId": "s1",
                "revision": 1,
                "kind": "question",
                "payload": {"questions": []}
            }),
        )
        .unwrap();
        assert_eq!(
            multi_question.disabled_reason,
            Some(ActionableDisabledReason::UnsupportedQuestionShape)
        );

        let unknown = ActionablePrompt::read(
            scope,
            json!({
                "id": "u1",
                "sessionId": "s1",
                "revision": 1,
                "kind": "future",
                "payload": {}
            }),
        )
        .unwrap();
        assert_eq!(
            unknown.disabled_reason,
            Some(ActionableDisabledReason::UnsupportedKind)
        );
    }
}
