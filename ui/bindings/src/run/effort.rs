//! Reasoning-effort presentation presets grounded in live endpoint catalogs and dialect contracts.
//!
//! Presentation presets classify and label effort levels without fabricating unsupported tiers
//! or rewriting raw endpoint wire values. Authoritative choices always come from the endpoint's
//! live `reasoning.efforts` catalog.

use tekes_agent_components_ui::AgentLocale;

/// Canonical reasoning-effort level classification for display labels and compact icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EffortLevelPreset {
    Off,
    None,
    Minimal,
    Low,
    Medium,
    High,
    ExtraHigh,
    Max,
    Default,
    Custom,
}

impl EffortLevelPreset {
    /// Classify a raw endpoint wire value (or legacy canonical English label).
    #[must_use]
    pub fn from_wire(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" => Self::Off,
            "none" => Self::None,
            "minimal" => Self::Minimal,
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "xhigh" | "extra high" | "extra_high" | "extra-high" => Self::ExtraHigh,
            "max" => Self::Max,
            "" | "default" => Self::Default,
            _ => Self::Custom,
        }
    }

    /// Canonical English display name for known preset levels, or `None` for custom wire IDs.
    #[must_use]
    pub const fn english_label(self) -> Option<&'static str> {
        match self {
            Self::Off => Some("Off"),
            Self::None => Some("None"),
            Self::Minimal => Some("Minimal"),
            Self::Low => Some("Low"),
            Self::Medium => Some("Medium"),
            Self::High => Some("High"),
            Self::ExtraHigh => Some("Extra High"),
            Self::Max => Some("Max"),
            Self::Default => Some("Default"),
            Self::Custom => None,
        }
    }

    /// Canonical English label for known levels; unknown custom wire IDs stay verbatim.
    #[must_use]
    pub fn display_label(raw: &str) -> String {
        match Self::from_wire(raw).english_label() {
            Some(label) => label.to_owned(),
            None => raw.trim().to_owned(),
        }
    }

    /// Localized display label for known levels; unknown custom wire IDs stay verbatim.
    #[must_use]
    pub fn localized_label(raw: &str, locale: AgentLocale) -> String {
        match Self::from_wire(raw) {
            Self::Off => locale.text("Off", "关闭").to_owned(),
            Self::None => locale.text("None", "无").to_owned(),
            Self::Minimal => locale.text("Minimal", "极低").to_owned(),
            Self::Low => locale.text("Low", "低").to_owned(),
            Self::Medium => locale.text("Medium", "中").to_owned(),
            Self::High => locale.text("High", "高").to_owned(),
            Self::ExtraHigh => locale.text("Extra High", "超高").to_owned(),
            Self::Max => locale.text("Max", "最高").to_owned(),
            Self::Default => locale.text("Default", "默认").to_owned(),
            Self::Custom => raw.trim().to_owned(),
        }
    }
}

/// Recognized reasoning-effort scale families across supported model dialects.
///
/// Used purely for presentation metadata; never injects levels absent from the live catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EffortScalePreset {
    /// Empty catalog or sole `"Default"` sentinel (no selectable reasoning levels).
    Unsupported,
    /// Single explicit level declared by the endpoint (for example Gemini 2.5 Flash Lite Interactions `["high"]`).
    SingleLevel,
    /// `["high", "max"]` (for example GLM-5.2).
    HighMax,
    /// `["low", "high"]` (for example compact two-step reasoning models).
    LowHigh,
    /// `["low", "high", "max"]` (for example DeepSeek V4/Flash, Kimi K3/3.1, GLM-5/5.1/5.3).
    LowHighMax,
    /// `["low", "medium", "high"]` (for example GPT-5, Gemini 2.5/3.1/3.8/4-argon/carbon).
    LowMediumHigh,
    /// `["minimal", "low", "medium", "high"]` (for example Gemini 3.5/3.6 Flash).
    MinimalLowMediumHigh,
    /// `["low", "medium", "high", "xhigh"]` (for example Gemini 4 Hydrogen/Neon).
    LowMediumHighXHigh,
    /// `["minimal", "low", "medium", "high", "xhigh"]` (Google Gemini Helium).
    MinimalLowMediumHighXHigh,
    /// `["low", "medium", "high", "xhigh", "max"]` (for example Claude 5 adaptive, GPT-5.6).
    LowMediumHighXHighMax,
    /// Provider-specific or custom level sequence (including Pi scales with `off`).
    Custom,
}

impl EffortScalePreset {
    /// Classify a model's live catalog `efforts` sequence without altering its order or values.
    #[must_use]
    pub fn classify(efforts: &[String]) -> Self {
        let presets: Vec<EffortLevelPreset> = efforts
            .iter()
            .filter(|raw| !raw.trim().is_empty())
            .map(|raw| EffortLevelPreset::from_wire(raw))
            .collect();
        if presets.is_empty() || matches!(presets.as_slice(), [EffortLevelPreset::Default]) {
            return Self::Unsupported;
        }
        match presets.as_slice() {
            [_] => Self::SingleLevel,
            [EffortLevelPreset::High, EffortLevelPreset::Max] => Self::HighMax,
            [EffortLevelPreset::Low, EffortLevelPreset::High] => Self::LowHigh,
            [
                EffortLevelPreset::Low,
                EffortLevelPreset::High,
                EffortLevelPreset::Max,
            ] => Self::LowHighMax,
            [
                EffortLevelPreset::Low,
                EffortLevelPreset::Medium,
                EffortLevelPreset::High,
            ] => Self::LowMediumHigh,
            [
                EffortLevelPreset::Minimal,
                EffortLevelPreset::Low,
                EffortLevelPreset::Medium,
                EffortLevelPreset::High,
            ] => Self::MinimalLowMediumHigh,
            [
                EffortLevelPreset::Low,
                EffortLevelPreset::Medium,
                EffortLevelPreset::High,
                EffortLevelPreset::ExtraHigh,
            ] => Self::LowMediumHighXHigh,
            [
                EffortLevelPreset::Minimal,
                EffortLevelPreset::Low,
                EffortLevelPreset::Medium,
                EffortLevelPreset::High,
                EffortLevelPreset::ExtraHigh,
            ] => Self::MinimalLowMediumHighXHigh,
            [
                EffortLevelPreset::Low,
                EffortLevelPreset::Medium,
                EffortLevelPreset::High,
                EffortLevelPreset::ExtraHigh,
                EffortLevelPreset::Max,
            ] => Self::LowMediumHighXHighMax,
            _ => Self::Custom,
        }
    }
}

/// One selectable reasoning-effort entry carrying the exact endpoint wire value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffortToolbarOption {
    pub value: String,
    pub label: String,
    pub preset: EffortLevelPreset,
    pub selected: bool,
}

/// Presentation snapshot for the active model's reasoning-effort toolbar menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffortToolbarState {
    pub scale: EffortScalePreset,
    pub options: Vec<EffortToolbarOption>,
    pub active_value: String,
    pub active_label: String,
    pub active_preset: EffortLevelPreset,
    pub active_in_catalog: bool,
}

pub(crate) fn has_selectable_efforts(efforts: &[String]) -> bool {
    EffortScalePreset::classify(efforts) != EffortScalePreset::Unsupported
}

pub(crate) fn effort_matches_raw(raw: &str, candidate: &str) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return false;
    }
    raw == candidate
        || raw.eq_ignore_ascii_case(trimmed)
        || EffortLevelPreset::display_label(raw).eq_ignore_ascii_case(trimmed)
}

pub(crate) fn build_effort_toolbar_state(
    efforts: &[String],
    selected: &str,
) -> Option<EffortToolbarState> {
    let scale = EffortScalePreset::classify(efforts);
    if scale == EffortScalePreset::Unsupported {
        return None;
    }
    let mut unique_raws: Vec<String> = Vec::with_capacity(efforts.len());
    for raw in efforts {
        if raw.trim().is_empty() || unique_raws.iter().any(|existing| existing == raw) {
            continue;
        }
        unique_raws.push(raw.clone());
    }
    if unique_raws.is_empty() {
        return None;
    }
    let selected_trimmed = selected.trim();
    let matched_idx = (!selected_trimmed.is_empty())
        .then(|| {
            unique_raws
                .iter()
                .position(|raw| raw == selected)
                .or_else(|| {
                    unique_raws
                        .iter()
                        .position(|raw| effort_matches_raw(raw, selected_trimmed))
                })
        })
        .flatten();
    let options: Vec<EffortToolbarOption> = unique_raws
        .iter()
        .enumerate()
        .map(|(idx, raw)| EffortToolbarOption {
            value: raw.clone(),
            label: EffortLevelPreset::display_label(raw),
            preset: EffortLevelPreset::from_wire(raw),
            selected: matched_idx == Some(idx),
        })
        .collect();
    let (active_value, active_label, active_preset, active_in_catalog) =
        if let Some(idx) = matched_idx {
            let opt = &options[idx];
            (opt.value.clone(), opt.label.clone(), opt.preset, true)
        } else if !selected_trimmed.is_empty() {
            (
                selected_trimmed.to_owned(),
                EffortLevelPreset::display_label(selected_trimmed),
                EffortLevelPreset::from_wire(selected_trimmed),
                false,
            )
        } else {
            (
                "Default".to_owned(),
                "Default".to_owned(),
                EffortLevelPreset::Default,
                false,
            )
        };
    Some(EffortToolbarState {
        scale,
        options,
        active_value,
        active_label,
        active_preset,
        active_in_catalog,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn classifies_canonical_provider_scales_and_unsupported_models() {
        assert_eq!(
            EffortScalePreset::classify(&[]),
            EffortScalePreset::Unsupported
        );
        assert_eq!(
            EffortScalePreset::classify(&vec_s(&["Default"])),
            EffortScalePreset::Unsupported
        );
        assert_eq!(
            EffortScalePreset::classify(&vec_s(&["high"])),
            EffortScalePreset::SingleLevel
        );
        assert_eq!(
            EffortScalePreset::classify(&vec_s(&["high", "max"])),
            EffortScalePreset::HighMax
        );
        assert_eq!(
            EffortScalePreset::classify(&vec_s(&["low", "high"])),
            EffortScalePreset::LowHigh
        );
        assert_eq!(
            EffortScalePreset::classify(&vec_s(&["low", "high", "max"])),
            EffortScalePreset::LowHighMax
        );
        assert_eq!(
            EffortScalePreset::classify(&vec_s(&["low", "medium", "high"])),
            EffortScalePreset::LowMediumHigh
        );
        assert_eq!(
            EffortScalePreset::classify(&vec_s(&["minimal", "low", "medium", "high"])),
            EffortScalePreset::MinimalLowMediumHigh
        );
        assert_eq!(
            EffortScalePreset::classify(&vec_s(&["low", "medium", "high", "xhigh"])),
            EffortScalePreset::LowMediumHighXHigh
        );
        assert_eq!(
            EffortScalePreset::classify(&vec_s(&["minimal", "low", "medium", "high", "xhigh"])),
            EffortScalePreset::MinimalLowMediumHighXHigh
        );
        assert_eq!(
            EffortScalePreset::classify(&vec_s(&["low", "medium", "high", "xhigh", "max"])),
            EffortScalePreset::LowMediumHighXHighMax
        );
        assert_eq!(
            EffortScalePreset::classify(&vec_s(&["off", "low", "medium", "high"])),
            EffortScalePreset::Custom
        );
    }

    #[test]
    fn preserves_custom_wire_values_and_does_not_mischeck_out_of_catalog_selection() {
        let state = build_effort_toolbar_state(&vec_s(&["low", "turbo_v2"]), "turbo_v2").unwrap();
        assert_eq!(state.scale, EffortScalePreset::Custom);
        assert!(state.active_in_catalog);
        assert_eq!(state.active_value, "turbo_v2");
        assert_eq!(state.active_label, "turbo_v2");
        assert_eq!(state.active_preset, EffortLevelPreset::Custom);
        assert!(!state.options[0].selected);
        assert!(state.options[1].selected);

        let unknown =
            build_effort_toolbar_state(&vec_s(&["low", "high", "max"]), "mystery-tier").unwrap();
        assert_eq!(unknown.scale, EffortScalePreset::LowHighMax);
        assert!(!unknown.active_in_catalog);
        assert_eq!(unknown.active_value, "mystery-tier");
        assert_eq!(unknown.active_label, "mystery-tier");
        assert_eq!(unknown.active_preset, EffortLevelPreset::Custom);
        assert!(unknown.options.iter().all(|opt| !opt.selected));
        let empty_sel = build_effort_toolbar_state(&vec_s(&["low", "high"]), "").unwrap();
        assert!(!empty_sel.active_in_catalog);
        assert_eq!(empty_sel.active_preset, EffortLevelPreset::Default);
        assert_eq!(empty_sel.active_label, "Default");
        assert!(empty_sel.options.iter().all(|opt| !opt.selected));
        assert!(build_effort_toolbar_state(&vec_s(&["Default"]), "Default").is_none());
    }

    #[test]
    fn localizes_all_known_levels_and_keeps_custom_verbatim() {
        for (wire, en, zh) in [
            ("off", "Off", "关闭"),
            ("none", "None", "无"),
            ("minimal", "Minimal", "极低"),
            ("low", "Low", "低"),
            ("medium", "Medium", "中"),
            ("high", "High", "高"),
            ("xhigh", "Extra High", "超高"),
            ("extra-high", "Extra High", "超高"),
            ("max", "Max", "最高"),
            ("default", "Default", "默认"),
            ("TurboX", "TurboX", "TurboX"),
        ] {
            assert_eq!(
                EffortLevelPreset::localized_label(wire, AgentLocale::En),
                en
            );
            assert_eq!(
                EffortLevelPreset::localized_label(wire, AgentLocale::ZhHans),
                zh
            );
        }
    }
}
