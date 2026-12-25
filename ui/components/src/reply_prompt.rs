//! Native renderer contribution. Headless endpoint crates never link TekesUI.
use tekes_ui_a2ui::{
    A2uiConfig, BasicCatalogHostPorts, basic_core_v3_catalog_definition,
    build_basic_core_v3_catalog, build_renderer_capabilities,
};

/// Generate only for the local, URL-denying form catalog used by the Transcript.
/// The caller still owns the decision to enable a specific destination.
pub fn native_reply_prompt(max_bytes: usize) -> Result<String, String> {
    let catalog = build_basic_core_v3_catalog(&BasicCatalogHostPorts::default())
        .map_err(|e| e.to_string())?;
    let caps = build_renderer_capabilities(
        &A2uiConfig::default(),
        std::slice::from_ref(&catalog.id().0),
        &[],
        None,
    )
    .map_err(|e| e.to_string())?;
    let definition = basic_core_v3_catalog_definition();
    if !caps
        .v1_0
        .supported_catalog_ids
        .iter()
        .any(|id| definition["catalogId"] == *id)
    {
        return Err("No compatible A2UI catalog registered".into());
    }
    tekes_agent_contract::a2ui::build_prompt(&definition, max_bytes, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tekes_ui_a2ui::{BASIC_CORE_V3_CATALOG_ID, assemble_basic_core_v3};
    use tekes_ui_dynamic::{ResourceQuota, SessionId};

    #[test]
    fn native_prompt_fits_kernel_and_offers_real_catalog() {
        let prompt = native_reply_prompt(16 * 1024).unwrap();
        assert!(prompt.len() <= 16 * 1024 && prompt.contains(BASIC_CORE_V3_CATALOG_ID));
        assert!(prompt.contains("<a2ui-json>"));
        assert!(native_reply_prompt(12).is_err());
    }

    #[test]
    fn every_a2ui_prompt_example_passes_the_real_adapter() {
        let prompt = native_reply_prompt(16 * 1024).unwrap();
        let mut ui = assemble_basic_core_v3(
            A2uiConfig::default(),
            ResourceQuota::default(),
            BasicCatalogHostPorts::default(),
        )
        .unwrap();
        let mut count = 0;
        for block in prompt.split("\n<a2ui-json>\n").skip(1) {
            let example = block.split_once("\n</a2ui-json>").unwrap().0;
            let replies =
                ui.adapter
                    .process_json(&mut ui.runtime, &SessionId::from("examples"), example);
            assert!(replies.is_empty(), "{example} {replies:?}");
            count += 1;
        }
        assert!(count > 0, "Prompt has no actionable examples");
    }

    #[test]
    fn documented_reply_is_a_real_surface() {
        let example = include_str!("../../../docs/a2ui-transcript.md")
            .split_once("\n<a2ui-json>\n")
            .unwrap()
            .1
            .split_once("\n</a2ui-json>")
            .unwrap()
            .0;
        let mut ui = assemble_basic_core_v3(
            A2uiConfig::default(),
            ResourceQuota::default(),
            BasicCatalogHostPorts::default(),
        )
        .unwrap();
        let replies = ui
            .adapter
            .process_json(&mut ui.runtime, &SessionId::from("doc"), example);
        assert!(replies.is_empty(), "{replies:?}");
    }
}
