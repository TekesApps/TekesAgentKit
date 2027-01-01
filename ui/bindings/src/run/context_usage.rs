//! Authoritative per-session context occupancy extraction.
//!
//! Matches `crates/web/src/context_details.rs` and Kernel `context_usage.rs`:
//! reads only real `contextUsage`, `contextDetails` (embedded `usage`), DSH
//! `contextPressure`, and Pi `pi.getSessionStats.contextUsage`. Never substitutes
//! cumulative billing totals (`tokenUsage`, `usage.summary`, or Pi `tokens`).

use serde_json::Value;
use std::collections::BTreeMap;
use tekes_agent_session::VersionedValue;

const MAX_SAFE_TOKENS: u64 = 9_007_199_254_740_991;

/// Accounting basis reported for the active session's context occupancy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextUsageBasis {
    Reported,
    Estimated,
    UpperBound,
}

/// Validated current context-window occupancy for one session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionContextUsage {
    pub used_tokens: u64,
    pub context_window: u64,
    pub basis: ContextUsageBasis,
    pub provider: Option<String>,
    pub model: Option<String>,
}

impl SessionContextUsage {
    /// Occupancy fraction clamped to `[0.0, 1.0]` for progress ring rendering.
    #[must_use]
    pub fn fraction(&self) -> f32 {
        if self.context_window == 0 {
            return 0.0;
        }
        ((self.used_tokens as f64) / (self.context_window as f64)).clamp(0.0, 1.0) as f32
    }

    /// Rounded occupancy percentage (for example `64_000 / 256_000` -> `25`).
    #[must_use]
    pub fn percent(&self) -> u64 {
        if self.context_window == 0 {
            return 0;
        }
        (((self.used_tokens as f64) / (self.context_window as f64)) * 100.0).round() as u64
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedUsage {
    used: Option<u64>,
    window: Option<u64>,
    basis: &'static str,
    provider: Option<String>,
    model: Option<String>,
}

fn parse_count(value: Option<&Value>, positive: bool) -> Result<Option<u64>, ()> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .filter(|&n| n <= MAX_SAFE_TOKENS && (!positive || n > 0))
            .map(Some)
            .ok_or(()),
    }
}

fn parse_optional_string(raw: &Value, key: &str) -> Result<Option<String>, ()> {
    match raw.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(()),
    }
}

fn parse_canonical_usage(raw: &Value) -> Result<ParsedUsage, ()> {
    if !raw.is_object() {
        return Err(());
    }
    let basis = match raw.get("basis").and_then(Value::as_str) {
        Some("reported") => "reported",
        Some("estimated") => "estimated",
        Some("upperBound") => "upperBound",
        Some("unknown") => "unknown",
        _ => return Err(()),
    };
    let used = parse_count(raw.get("usedTokens"), false)?;
    let window = parse_count(raw.get("contextWindow"), true)?;
    if (basis == "unknown") != used.is_none() {
        return Err(());
    }
    let provider = parse_optional_string(raw, "provider")?;
    let model = parse_optional_string(raw, "model")?;
    Ok(ParsedUsage {
        used,
        window,
        basis,
        provider,
        model,
    })
}

fn parse_dsh_pressure(raw: &Value) -> Result<ParsedUsage, ()> {
    if !raw.is_object() {
        return Err(());
    }
    let projected = parse_count(raw.get("projectedTokens"), false)?;
    let reported = parse_count(raw.get("pressureTokens"), false)?;
    let used = projected.or(reported);
    let window = parse_count(raw.get("contextWindow"), true)?;
    let basis = if projected.is_some() {
        "estimated"
    } else if reported.is_some() {
        "reported"
    } else {
        "unknown"
    };
    Ok(ParsedUsage {
        used,
        window,
        basis,
        provider: None,
        model: None,
    })
}

fn route_matches(usage: &ParsedUsage, evidence: &Value) -> bool {
    let provider_ok = match (
        usage.provider.as_deref(),
        evidence.get("provider").and_then(Value::as_str),
    ) {
        (Some(u), Some(e)) => u == e,
        _ => true,
    };
    let model_ok = match (
        usage.model.as_deref(),
        evidence.get("model").and_then(Value::as_str),
    ) {
        (Some(u), Some(e)) => u == e,
        _ => true,
    };
    provider_ok && model_ok
}

fn non_empty_str(raw: &Value, key: &str) -> bool {
    raw.get(key)
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
}

fn parse_details_embedded_usage(raw: &Value) -> Option<(ParsedUsage, bool)> {
    if !raw.is_object() || raw["schemaVersion"] != 1 || !non_empty_str(raw, "revision") {
        return None;
    }
    let evidence = raw.get("evidence")?;
    if !evidence.is_object() || !non_empty_str(evidence, "sourceKey") {
        return None;
    }
    if !matches!(
        evidence.get("scope").and_then(Value::as_str),
        Some("preparedRequest" | "nextRequest" | "retainedSurface" | "loadedHistory" | "catalog")
    ) {
        return None;
    }
    if !matches!(
        evidence.get("origin").and_then(Value::as_str),
        Some("harness" | "mirror" | "derived")
    ) {
        return None;
    }
    if !matches!(
        raw.get("coverage").and_then(Value::as_str),
        Some("complete" | "partial" | "unknown")
    ) {
        return None;
    }
    if !matches!(
        raw.get("relation").and_then(Value::as_str),
        Some("reconciled" | "independentEstimate" | "unknown")
    ) {
        return None;
    }
    if !raw.get("rows").is_some_and(Value::is_array) {
        return None;
    }
    let embedded_raw = raw.get("usage").filter(|v| !v.is_null())?;
    let embedded = parse_canonical_usage(embedded_raw).ok()?;
    if !route_matches(&embedded, evidence) {
        return None;
    }
    // Embedded `usage` always binds the sample to a concrete request clock.
    Some((embedded, true))
}

pub(crate) fn parse_pi_session_stats_usage(stats: &Value) -> Option<SessionContextUsage> {
    if !stats.is_object() {
        return None;
    }
    let raw = stats.get("contextUsage")?.as_object()?;
    let used_tokens = parse_count(raw.get("tokens"), false).ok()??;
    let context_window = parse_count(raw.get("contextWindow"), true).ok()??;
    Some(SessionContextUsage {
        used_tokens,
        context_window,
        basis: ContextUsageBasis::Estimated,
        provider: None,
        model: None,
    })
}

pub(crate) fn extract_session_context_usage(
    values: &BTreeMap<String, VersionedValue>,
    harness_kind: &str,
) -> Option<SessionContextUsage> {
    let canonical = values.get("contextUsage");
    let pressure = values
        .get("contextPressure")
        .filter(|_| harness_kind == "dsh");
    let (total_vv, is_canonical) = match (canonical, pressure) {
        (Some(a), Some(b)) if b.sequence > a.sequence => (Some(b), false),
        (Some(a), _) => (Some(a), true),
        (None, b) => (b, false),
    };
    let total_parsed = match total_vv {
        Some(vv) if vv.value.is_null() => None,
        Some(vv) if is_canonical => parse_canonical_usage(&vv.value).ok(),
        Some(vv) => parse_dsh_pressure(&vv.value).ok(),
        None => None,
    };
    let total_invalidated = total_vv.is_some_and(|vv| {
        vv.value.is_null() || total_parsed.as_ref().is_none_or(|u| u.basis == "unknown")
    });
    let mut resolved = total_parsed.clone();
    if let Some(raw) = values.get("contextDetails").filter(|v| !v.value.is_null())
        && let Some((embedded, request_bound)) = parse_details_embedded_usage(&raw.value)
    {
        if request_bound && total_vv.is_some_and(|u| u.sequence > raw.sequence) {
            // A newer `contextUsage` / `contextPressure` (including null/unknown) invalidates stale details.
        } else if total_vv.is_some_and(|u| u.sequence == raw.sequence) {
            // Same-sequence conflict or explicit clear cannot revive embedded usage.
            if total_parsed.as_ref() == Some(&embedded) {
                resolved = Some(embedded);
            }
        } else if !total_invalidated || raw.sequence > total_vv.map_or(i64::MIN, |u| u.sequence) {
            resolved = Some(embedded);
        }
    }
    let final_usage = resolved?;
    let used_tokens = final_usage.used?;
    let context_window = final_usage.window?;
    let basis = match final_usage.basis {
        "reported" => ContextUsageBasis::Reported,
        "estimated" => ContextUsageBasis::Estimated,
        "upperBound" => ContextUsageBasis::UpperBound,
        _ => return None,
    };
    Some(SessionContextUsage {
        used_tokens,
        context_window,
        basis,
        provider: final_usage.provider,
        model: final_usage.model,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn vv(sequence: i64, value: Value) -> VersionedValue {
        VersionedValue { sequence, value }
    }

    fn details_sample(used: u64, window: u64, basis: &str) -> Value {
        json!({
            "schemaVersion": 1,
            "revision": "rev-1",
            "evidence": {
                "origin": "harness",
                "scope": "preparedRequest",
                "sourceKey": "native-prepared-request",
                "requestID": "req-1"
            },
            "usage": {
                "usedTokens": used,
                "contextWindow": window,
                "basis": basis
            },
            "coverage": "partial",
            "relation": "independentEstimate",
            "rows": []
        })
    }

    #[test]
    fn computes_exact_fraction_and_rejects_unknown_zero_or_billing_totals() {
        let map = BTreeMap::from([(
            "contextUsage".to_owned(),
            vv(
                10,
                json!({
                    "usedTokens": 64_000,
                    "contextWindow": 256_000,
                    "basis": "reported",
                    "provider": "p1",
                    "model": "gpt-5"
                }),
            ),
        )]);
        let usage = extract_session_context_usage(&map, "native").unwrap();
        assert_eq!(usage.used_tokens, 64_000);
        assert_eq!(usage.context_window, 256_000);
        assert_eq!(usage.basis, ContextUsageBasis::Reported);
        assert_eq!(usage.fraction(), 0.25);
        assert_eq!(usage.percent(), 25);

        // Cumulative billing (`tokenUsage`) alone must never produce context occupancy.
        let billing_only = BTreeMap::from([(
            "tokenUsage".to_owned(),
            vv(
                99,
                json!({
                    "uncachedInputTokens": 120_000,
                    "cacheReadTokens": 0,
                    "cacheWriteTokens": 0,
                    "outputTokens": 10_000
                }),
            ),
        )]);
        assert!(extract_session_context_usage(&billing_only, "native").is_none());

        for bad in [
            json!({"usedTokens": null, "contextWindow": 256_000, "basis": "unknown"}),
            json!({"usedTokens": 64_000, "contextWindow": 0, "basis": "reported"}),
            json!({"usedTokens": 64_000, "contextWindow": null, "basis": "reported"}),
            json!({"usedTokens": -1, "contextWindow": 256_000, "basis": "reported"}),
            json!({"usedTokens": 9_007_199_254_740_992u64, "contextWindow": 256_000, "basis": "reported"}),
            json!({"usedTokens": 64_000, "contextWindow": 256_000, "basis": "unknown"}),
        ] {
            let m = BTreeMap::from([("contextUsage".to_owned(), vv(1, bad))]);
            assert!(extract_session_context_usage(&m, "native").is_none());
        }
    }

    #[test]
    fn enforces_details_sequence_fencing_and_same_sequence_conflict() {
        let mut p = BTreeMap::from([(
            "contextDetails".to_owned(),
            vv(4, details_sample(64_000, 256_000, "upperBound")),
        )]);
        let first = extract_session_context_usage(&p, "native").unwrap();
        assert_eq!(first.basis, ContextUsageBasis::UpperBound);
        assert_eq!(first.percent(), 25);

        // Same-sequence conflict keeps authoritative `contextUsage`.
        p.insert(
            "contextUsage".to_owned(),
            vv(
                4,
                json!({"usedTokens": 128_000, "contextWindow": 256_000, "basis": "reported"}),
            ),
        );
        assert_eq!(
            extract_session_context_usage(&p, "native")
                .unwrap()
                .percent(),
            50
        );

        // Explicit newer clear cannot revive older embedded details.
        p.insert("contextUsage".to_owned(), vv(5, Value::Null));
        assert!(extract_session_context_usage(&p, "native").is_none());

        // Same-sequence explicit clear cannot revive embedded details either.
        p.insert("contextUsage".to_owned(), vv(4, Value::Null));
        assert!(extract_session_context_usage(&p, "native").is_none());
    }

    #[test]
    fn supports_dsh_pressure_and_pi_session_stats_without_billing_fallback() {
        let dsh = BTreeMap::from([(
            "contextPressure".to_owned(),
            vv(
                8,
                json!({"projectedTokens": 70, "pressureTokens": 60, "contextWindow": 1000}),
            ),
        )]);
        assert!(extract_session_context_usage(&dsh, "native").is_none());
        let parsed = extract_session_context_usage(&dsh, "dsh").unwrap();
        assert_eq!(parsed.used_tokens, 70);
        assert_eq!(parsed.basis, ContextUsageBasis::Estimated);

        let pi = json!({
            "tokens": {"input": 999_999, "output": 888_888},
            "contextUsage": {"tokens": 64_000, "contextWindow": 256_000}
        });
        let pi_parsed = parse_pi_session_stats_usage(&pi).unwrap();
        assert_eq!(pi_parsed.used_tokens, 64_000);
        assert_eq!(pi_parsed.percent(), 25);
        assert!(parse_pi_session_stats_usage(&json!({"tokens": {"input": 999_999}})).is_none());
    }
}
