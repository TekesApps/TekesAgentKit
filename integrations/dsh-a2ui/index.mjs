import {
  DEFAULT_MAX_INSTRUCTION_BYTES,
  DEFAULT_SECTION_ORDER,
  GRANT_SCHEMA_VERSION,
  PLUGIN_NAME,
  SECTION_NAME,
  grantFilenameForAgent,
  normalizePluginConfig,
  resolveAuthorizedInstruction,
  sha256Hex,
} from './grants.mjs';

export const name = PLUGIN_NAME;
export const inject = ['systemPrompt'];

export {
  DEFAULT_MAX_INSTRUCTION_BYTES,
  DEFAULT_SECTION_ORDER,
  GRANT_SCHEMA_VERSION,
  SECTION_NAME,
  grantFilenameForAgent,
  normalizePluginConfig,
  resolveAuthorizedInstruction,
  sha256Hex,
};

/**
 * Register the literal (`interpolate: false`), non-complete A2UI prompt section.
 * Never modifies presets, tools, or `complete` sections.
 * @param {object} ctx
 * @param {object} [rawConfig]
 * @param {{ now?: () => number }} [runtime]
 * @returns {() => void}
 */
export function registerA2uiSection(ctx, rawConfig = {}, runtime = {}) {
  const config = normalizePluginConfig(rawConfig);
  return ctx.systemPrompt.section({
    name: config.sectionName,
    order: config.sectionOrder,
    interpolate: false,
    text(context) {
      return resolveAuthorizedInstruction(context, {
        config,
        ctx,
        now: runtime.now,
      });
    },
  });
}

/**
 * Cordis plugin entrypoint loaded via `--patch` in a ManagedLocal DSH profile.
 * @param {object} ctx
 * @param {object} [config]
 */
export function apply(ctx, config = {}) {
  ctx.effect(() => registerA2uiSection(ctx, config), `${PLUGIN_NAME}.section()`);
}
