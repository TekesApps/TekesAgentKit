import test from 'node:test';
import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { chmod, mkdir, mkdtemp, readFile, realpath, rm, symlink, unlink, writeFile } from 'node:fs/promises';
import { homedir, tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import {
  DEFAULT_SECTION_ORDER,
  GRANT_SCHEMA_VERSION,
  SECTION_NAME,
  apply,
  grantFilenameForAgent,
  inject,
  name,
  normalizePluginConfig,
  resolveAuthorizedInstruction,
  sha256Hex,
} from '../index.mjs';

const TEST_DIR = dirname(fileURLToPath(import.meta.url));
const PLUGIN_DIR = resolve(TEST_DIR, '..');
const PLUGIN_ENTRY = join(PLUGIN_DIR, 'index.mjs');
const HARNESS_DSH_DIR =
  process.env.TEKES_DSH_HARNESS_DIR ??
  join(homedir(), 'Library', 'Application Support', 'TekesWebUI', 'current', 'Harnesses', 'DSH');
const DSH_PACKAGES_DIR = join(HARNESS_DSH_DIR, 'node_modules', '@deepseek-ai');
const HAS_LOCAL_DSH = existsSync(join(DSH_PACKAGES_DIR, 'dsh-system-prompt', 'lib', 'index.js'));

async function importDshPackage(pkgName) {
  return import(pathToFileURL(join(DSH_PACKAGES_DIR, pkgName, 'lib', 'index.js')).href);
}

if (process.env.TEKES_DSH_HARNESS_DIR !== undefined && !HAS_LOCAL_DSH) {
  throw new Error('TEKES_DSH_HARNESS_DIR does not contain the requested DSH installation');
}
const appBoot = HAS_LOCAL_DSH ? await importDshPackage('dsh-app-boot') : undefined;
const runtimeVersion = appBoot?.getDshRuntimeVersion() ?? '(unavailable)';

async function createGrantFixture(t, { deploymentId = 'dep-test-1' } = {}) {
  const root = await realpath(await mkdtemp(join(tmpdir(), 'tekes-dsh-a2ui-node-')));
  t.after(() => rm(root, { recursive: true, force: true }));
  const grantsDir = join(root, 'grants');
  await mkdir(grantsDir, { mode: 0o700 });
  await chmod(grantsDir, 0o700);
  const config = normalizePluginConfig({
    grantsDir,
    deploymentId,
  });
  return { root, grantsDir, config };
}

async function writeGrant(grantsDir, agentId, overrides = {}) {
  const instruction =
    overrides.instruction ??
    'Use <a2ui-json> with literal {{model}} and {{unknown_var}} tokens.';
  const record = {
    schemaVersion: GRANT_SCHEMA_VERSION,
    deploymentId: 'dep-test-1',
    agentId,
    grantId: 'grant-1',
    capabilityGeneration: 'cap-1',
    expectedPreset: 'standard',
    instruction,
    instructionSha256: sha256Hex(instruction),
    issuedAtMs: 1_700_000_000_000,
    expiresAtMs: 1_700_000_060_000,
    ...overrides,
  };
  const filePath = join(grantsDir, grantFilenameForAgent(agentId));
  await writeFile(filePath, JSON.stringify(record), { mode: 0o600 });
  await chmod(filePath, 0o600);
  return { filePath, record };
}

function makeAgentContext(agentId, { scopeOverride, sessionOverrides = {}, headerOverrides = {} } = {}) {
  const agent = {
    id: agentId,
    session: {
      id: agentId,
      header: {
        agentPreset: 'standard',
        ...headerOverrides,
      },
      ...sessionOverrides,
    },
  };
  return {
    agent,
    scope: scopeOverride === undefined ? agent : scopeOverride,
  };
}

test('plugin exports match Cordis contract without default shadowing', () => {
  assert.equal(name, 'tekes-agentkit-dsh-a2ui');
  assert.deepEqual(inject, ['systemPrompt']);
  assert.equal(SECTION_NAME, 'tekes-agentkit:a2ui');
  assert.equal(DEFAULT_SECTION_ORDER, 9950);
  assert.equal(typeof apply, 'function');
});

test('config validation fails closed when grantsDir omitted and throws loudly on invalid config', () => {
  const disabled = normalizePluginConfig(undefined);
  assert.equal(disabled.enabled, false);
  assert.equal(resolveAuthorizedInstruction(makeAgentContext('s1'), { config: disabled }), '');

  assert.throws(() => normalizePluginConfig({ grantsDir: 'relative/path', deploymentId: 'd1' }), TypeError);
  assert.throws(() => normalizePluginConfig({ grantsDir: '/tmp/grants-only' }), TypeError);
  assert.throws(
    () => normalizePluginConfig({ grantsDir: '/tmp/g', deploymentId: 'd1', sectionName: 'deployment:persona-prefix' }),
    TypeError,
  );
  assert.throws(
    () => normalizePluginConfig({ grantsDir: '/tmp/g', deploymentId: 'd1', sectionName: 'deployment:persona-suffix' }),
    TypeError,
  );
  assert.throws(
    () => normalizePluginConfig({ grantsDir: '/tmp/g', deploymentId: 'd1', maxInstructionBytes: 0 }),
    TypeError,
  );
  assert.throws(
    () => normalizePluginConfig({ grantsDir: '/tmp/g', deploymentId: 'd1', sectionOrder: Number.NaN }),
    TypeError,
  );
});

test('grant resolution enforces agent.id, scope, subagent exclusion, expiration, and revocation', async (t) => {
  const { grantsDir, config } = await createGrantFixture(t);
  const { filePath, record } = await writeGrant(grantsDir, 'session-auth');

  // Authorized before expiry.
  assert.equal(
    resolveAuthorizedInstruction(makeAgentContext('session-auth'), {
      config,
      now: () => 1_700_000_010_000,
    }),
    record.instruction,
  );

  // Unknown agent fails closed.
  assert.equal(
    resolveAuthorizedInstruction(makeAgentContext('session-other'), {
      config,
      now: () => 1_700_000_010_000,
    }),
    '',
  );

  // Diagnostic / agentless / mismatched scope fail closed.
  assert.equal(resolveAuthorizedInstruction({}, { config, now: () => 1_700_000_010_000 }), '');
  assert.equal(
    resolveAuthorizedInstruction(makeAgentContext('session-auth', { scopeOverride: {} }), {
      config,
      now: () => 1_700_000_010_000,
    }),
    '',
  );

  // Subagents fail closed even when a matching grant file exists.
  assert.equal(
    resolveAuthorizedInstruction(
      makeAgentContext('session-auth', { headerOverrides: { origin: 'subagent' } }),
      { config, now: () => 1_700_000_010_000 },
    ),
    '',
  );
  assert.equal(
    resolveAuthorizedInstruction(
      makeAgentContext('session-auth', { headerOverrides: { delegationDepth: 1 } }),
      { config, now: () => 1_700_000_010_000 },
    ),
    '',
  );

  // Expired grant fails closed.
  assert.equal(
    resolveAuthorizedInstruction(makeAgentContext('session-auth'), {
      config,
      now: () => 1_700_000_060_000,
    }),
    '',
  );

  // Explicit revoked: true fails closed.
  await writeGrant(grantsDir, 'session-auth', { revoked: true });
  assert.equal(
    resolveAuthorizedInstruction(makeAgentContext('session-auth'), {
      config,
      now: () => 1_700_000_010_000,
    }),
    '',
  );

  // Deleted grant fails closed immediately.
  await unlink(filePath);
  assert.equal(
    resolveAuthorizedInstruction(makeAgentContext('session-auth'), {
      config,
      now: () => 1_700_000_010_000,
    }),
    '',
  );
});

test('grant resolution rejects tampered, mismatched, malformed, oversized, and NUL payloads', async (t) => {
  const { grantsDir, config } = await createGrantFixture(t);
  const cases = [
    ['wrong-dep', { deploymentId: 'other-dep' }],
    ['wrong-agent', { agentId: 'different-agent' }],
    ['wrong-schema', { schemaVersion: 2 }],
    ['bad-sha', { instructionSha256: '0'.repeat(64) }],
    ['nul-byte', { instruction: 'ok\0bad' }],
    ['oversized', { instruction: 'x'.repeat(32 * 1024 + 1) }],
    ['minimal-expected', { expectedPreset: 'minimal' }],
  ];
  for (const [id, overrides] of cases) {
    await writeGrant(grantsDir, id, overrides);
    assert.equal(
      resolveAuthorizedInstruction(makeAgentContext(id), {
        config,
        now: () => 1_700_000_010_000,
      }),
      '',
      `expected failure for ${id}`,
    );
  }

  // Malformed JSON fails closed without throwing.
  const badPath = join(grantsDir, grantFilenameForAgent('bad-json'));
  await writeFile(badPath, '{not json', { mode: 0o600 });
  await chmod(badPath, 0o600);
  assert.equal(
    resolveAuthorizedInstruction(makeAgentContext('bad-json'), {
      config,
      now: () => 1_700_000_010_000,
    }),
    '',
  );
});

test('grant resolution enforces private permissions, symlink rejection, and workspace isolation', async (t) => {
  const { root, grantsDir, config } = await createGrantFixture(t);
  const { filePath, record } = await writeGrant(grantsDir, 'session-fs');

  // Workspace boundary: grantsDir inside session workspace cwd must fail closed.
  assert.equal(
    resolveAuthorizedInstruction(
      makeAgentContext('session-fs', { headerOverrides: { cwd: root } }),
      { config, now: () => 1_700_000_010_000 },
    ),
    '',
  );

  // Unrelated workspace cwd succeeds.
  assert.equal(
    resolveAuthorizedInstruction(
      makeAgentContext('session-fs', { headerOverrides: { cwd: join(root, 'separate-ws') } }),
      { config, now: () => 1_700_000_010_000 },
    ),
    record.instruction,
  );

  if (process.platform !== 'win32') {
    // Non-private file mode rejected.
    await chmod(filePath, 0o644);
    assert.equal(
      resolveAuthorizedInstruction(makeAgentContext('session-fs'), {
        config,
        now: () => 1_700_000_010_000,
      }),
      '',
    );
    await chmod(filePath, 0o600);

    // Non-private directory mode rejected.
    await chmod(grantsDir, 0o755);
    assert.equal(
      resolveAuthorizedInstruction(makeAgentContext('session-fs'), {
        config,
        now: () => 1_700_000_010_000,
      }),
      '',
    );
    await chmod(grantsDir, 0o700);

    // Symlink grant file rejected.
    const realCopy = join(root, 'real-grant.json');
    await writeFile(realCopy, await readFile(filePath, 'utf8'), { mode: 0o600 });
    await unlink(filePath);
    await symlink(realCopy, filePath);
    assert.equal(
      resolveAuthorizedInstruction(makeAgentContext('session-fs'), {
        config,
        now: () => 1_700_000_010_000,
      }),
      '',
    );

    // Symlink grantsDir rejected.
    const symlinkDir = join(root, 'grants-link');
    await symlink(grantsDir, symlinkDir);
    const symlinkConfig = normalizePluginConfig({
      grantsDir: symlinkDir,
      deploymentId: 'dep-test-1',
    });
    assert.equal(
      resolveAuthorizedInstruction(makeAgentContext('session-fs'), {
        config: symlinkConfig,
        now: () => 1_700_000_010_000,
      }),
      '',
    );
  }
});

test('preset guard rejects minimal and mismatched expectedPreset, and fails closed when agentPresets cannot resolve', async (t) => {
  const { grantsDir, config } = await createGrantFixture(t);
  await writeGrant(grantsDir, 'session-preset', { expectedPreset: 'standard' });

  // Header says minimal -> rejected even when expectedPreset wasn't minimal.
  assert.equal(
    resolveAuthorizedInstruction(
      makeAgentContext('session-preset', { headerOverrides: { agentPreset: 'minimal' } }),
      { config, now: () => 1_700_000_010_000 },
    ),
    '',
  );

  // Header says cordis while expectedPreset is standard -> rejected.
  assert.equal(
    resolveAuthorizedInstruction(
      makeAgentContext('session-preset', { headerOverrides: { agentPreset: 'cordis' } }),
      { config, now: () => 1_700_000_010_000 },
    ),
    '',
  );

  // agentPresets service mounted, but returns undefined and header omits agentPreset -> fail closed.
  const ctxWithPresets = {
    get(serviceName) {
      return serviceName === 'agentPresets' ? { composedPreset: () => undefined } : undefined;
    },
  };
  assert.equal(
    resolveAuthorizedInstruction(
      makeAgentContext('session-preset', { headerOverrides: { agentPreset: undefined } }),
      { config, ctx: ctxWithPresets, now: () => 1_700_000_010_000 },
    ),
    '',
  );
});

test(
  `real DSH ${runtimeVersion} assembly keeps standard persona, interpolate:false, session isolation, and respects minimal/complete:true`,
  { skip: !HAS_LOCAL_DSH ? 'local DSH runtime not installed' : false },
  async (t) => {
    const { Context } = await importDshPackage('cordis');
    const { SystemPrompt, renderPrompt } = await importDshPackage('dsh-system-prompt');
    const persona = await importDshPackage('dsh-persona');
    const { createScope } = await importDshPackage('dsh-scope');
    const { assembleContextFor } = await importDshPackage('dsh-agent');

    const { grantsDir, config } = await createGrantFixture(t);
    const literalInstruction =
      'A2UI literal check: {{model}} {{unknown_var}} {{unclosed <a2ui-json>{"version":"1.0"}</a2ui-json>';
    await writeGrant(grantsDir, 'agent-standard', {
      instruction: literalInstruction,
      expectedPreset: 'standard',
      expiresAtMs: Date.now() + 60_000,
    });
    await writeGrant(grantsDir, 'agent-minimal', {
      instruction: 'SHOULD_NOT_APPEAR_MINIMAL',
      expectedPreset: 'standard',
      expiresAtMs: Date.now() + 60_000,
    });
    await writeGrant(grantsDir, 'agent-custom-complete', {
      instruction: 'SHOULD_NOT_APPEAR_COMPLETE',
      expectedPreset: 'custom-complete',
      expiresAtMs: Date.now() + 60_000,
    });

    const ctx = new Context();
    // DSH 0.3 assembles the prompt against a projected session. Supply the
    // upstream services and real session data, keeping the 0.2 fixture intact.
    let sessionFor = (id, agentPreset) => ({ id, header: { agentPreset } });
    if (runtimeVersion !== '0.2.2-rc.1') {
      const { SessionDataService, ArraySessionData } = await importDshPackage('dsh-session-data');
      const { SessionProjectionRegistry } = await importDshPackage('dsh-session-projection');
      await ctx.plugin(SessionDataService).await();
      await ctx.plugin(SessionProjectionRegistry).await();
      sessionFor = (id, agentPreset) => Object.assign(
        new ArraySessionData({ header: { agentPreset }, events: [], inheritedEventCount: 0 }, ctx.sessionData),
        { id },
      );
    }
    await ctx.plugin(SystemPrompt, {
      personaPrefix: 'Global prefix',
      personaSuffix: 'GLOBAL_SUFFIX_SHOULD_BE_SHADOWED',
    });
    await ctx.fiber.await();
    t.after(() => ctx.fiber.dispose());

    const activePresets = new Map();
    ctx.provide('agentPresets', {
      composedPreset(agentCtx) {
        return activePresets.get(agentCtx);
      },
    });
    // Mirror dsh-agent-loop's built-in `model` variable so standard persona interpolates it.
    ctx.systemPrompt.variable('model', (context) => context.modelSelection?.model);

    // Mount our real plugin through Cordis with its declared `inject: ['systemPrompt']`.
    const pluginFiber = ctx.plugin({ name, inject, apply }, config);
    await pluginFiber.await();
    t.after(() => pluginFiber.dispose());

    // 1. Standard preset agent (authorized).
    const standardKey = { id: 'agent-standard' };
    const standardScope = createScope(ctx, standardKey);
    t.after(() => standardScope.dispose());
    activePresets.set(standardScope.ctx, 'standard');
    const standardAgent = Object.assign(standardKey, {
      ctx: standardScope.ctx,
      session: sessionFor('agent-standard', 'standard'),
    });
    await standardScope.ctx.plugin(persona, {
      prefix: 'You are a coding agent powered by the {{model}} model.',
    }).await();

    const standardAssembly = await ctx.systemPrompt.assemble({
      ...assembleContextFor(standardAgent),
      modelSelection: { provider: 'deepseek', model: 'deepseek-chat' },
    });
    const standardRendered = renderPrompt(standardAssembly);
    assert.ok(standardRendered.includes('You are a coding agent powered by the deepseek-chat model.'));
    assert.ok(!standardRendered.includes('GLOBAL_SUFFIX_SHOULD_BE_SHADOWED'));
    assert.ok(standardRendered.includes(literalInstruction));

    // 2. Ungranted agent in same runtime receives no A2UI section.
    const otherKey = { id: 'agent-ungranted' };
    const otherScope = createScope(ctx, otherKey);
    t.after(() => otherScope.dispose());
    activePresets.set(otherScope.ctx, 'standard');
    const otherAgent = Object.assign(otherKey, {
      ctx: otherScope.ctx,
      session: sessionFor('agent-ungranted', 'standard'),
    });
    await otherScope.ctx.plugin(persona, {
      prefix: 'You are a coding agent powered by the {{model}} model.',
    }).await();
    const otherRendered = renderPrompt(
      await ctx.systemPrompt.assemble({
        ...assembleContextFor(otherAgent),
        modelSelection: { provider: 'deepseek', model: 'deepseek-chat' },
      }),
    );
    assert.ok(otherRendered.includes('You are a coding agent powered by the deepseek-chat model.'));
    assert.ok(!otherRendered.includes('A2UI literal check'));

    // 3. Diagnostic assembly (no agent) receives no A2UI section.
    const diagRendered = renderPrompt(await ctx.systemPrompt.assemble({}));
    assert.ok(!diagRendered.includes('A2UI literal check'));
    assert.ok(diagRendered.includes('GLOBAL_SUFFIX_SHOULD_BE_SHADOWED'));

    // 4. Minimal preset (complete: true) suppresses external section completely.
    const minimalKey = { id: 'agent-minimal' };
    const minimalScope = createScope(ctx, minimalKey);
    t.after(() => minimalScope.dispose());
    activePresets.set(minimalScope.ctx, 'minimal');
    const minimalAgent = Object.assign(minimalKey, {
      ctx: minimalScope.ctx,
      session: sessionFor('agent-minimal', 'minimal'),
    });
    await minimalScope.ctx.plugin(persona, {
      prefix: 'You are a helpful software engineer assistant.',
      complete: true,
      includeRuntimeContext: false,
    }).await();
    const minimalRendered = renderPrompt(
      await ctx.systemPrompt.assemble({
        ...assembleContextFor(minimalAgent),
        modelSelection: { provider: 'deepseek', model: 'deepseek-chat' },
      }),
    );
    assert.equal(minimalRendered, 'You are a helpful software engineer assistant.');

    // 5. Custom non-minimal preset with complete: true is never bypassed either.
    const customKey = { id: 'agent-custom-complete' };
    const customScope = createScope(ctx, customKey);
    t.after(() => customScope.dispose());
    activePresets.set(customScope.ctx, 'custom-complete');
    const customAgent = Object.assign(customKey, {
      ctx: customScope.ctx,
      session: sessionFor('agent-custom-complete', 'custom-complete'),
    });
    await customScope.ctx.plugin(persona, {
      prefix: 'Custom complete prompt.',
      complete: true,
    }).await();
    const customRendered = renderPrompt(
      await ctx.systemPrompt.assemble({
        ...assembleContextFor(customAgent),
        modelSelection: { provider: 'deepseek', model: 'deepseek-chat' },
      }),
    );
    assert.equal(customRendered, 'Custom complete prompt.');

    // 6. Immediate revocation takes effect on the next assemble().
    await unlink(join(grantsDir, grantFilenameForAgent('agent-standard')));
    const revokedRendered = renderPrompt(
      await ctx.systemPrompt.assemble({
        ...assembleContextFor(standardAgent),
        modelSelection: { provider: 'deepseek', model: 'deepseek-chat' },
      }),
    );
    assert.ok(!revokedRendered.includes('A2UI literal check'));

    // Reopening the same session uses only the current grant, never a cached section.
    await writeGrant(grantsDir, 'agent-standard', {
      grantId: 'grant-2',
      capabilityGeneration: 'cap-2',
      instruction: 'Reopened session instruction',
      expiresAtMs: Date.now() + 60_000,
    });
    standardAgent.session = sessionFor('agent-standard', 'standard');
    const reopened = renderPrompt(await ctx.systemPrompt.assemble({
      ...assembleContextFor(standardAgent),
      modelSelection: { provider: 'deepseek', model: 'deepseek-chat' },
    }));
    assert.ok(reopened.includes('Reopened session instruction'));
    assert.ok(!reopened.includes('A2UI literal check'));
  },
);

test(
  `real DSH ${runtimeVersion} loadOverlayPatches parses the ManagedLocal patch YAML and validates manifest compatibility`,
  { skip: !HAS_LOCAL_DSH ? 'local DSH runtime not installed' : false },
  async (t) => {
    const { root, grantsDir } = await createGrantFixture(t);
    const patchPath = join(root, 'a2ui.patch.yml');
    const patchYaml =
      `- insert:\n` +
      `    - id: "tekes-agentkit-dsh-a2ui"\n` +
      `      name: ${JSON.stringify(PLUGIN_ENTRY)}\n` +
      `      config:\n` +
      `        grantsDir: ${JSON.stringify(grantsDir)}\n` +
      `        deploymentId: "dep-test-1"\n` +
      `        sectionName: "tekes-agentkit:a2ui"\n` +
      `        sectionOrder: 9950\n` +
      `        maxInstructionBytes: 32768\n`;
    await writeFile(patchPath, patchYaml, { mode: 0o600 });

    const patches = appBoot.loadOverlayPatches('dsh', patchPath);
    assert.equal(patches.length, 1);
    const inserted = patches[0].insert;
    assert.equal(inserted.length, 1);
    assert.equal(inserted[0].id, 'tekes-agentkit-dsh-a2ui');
    assert.equal(inserted[0].name, pathToFileURL(PLUGIN_ENTRY).href);
    assert.deepEqual(inserted[0].config, {
      grantsDir,
      deploymentId: 'dep-test-1',
      sectionName: 'tekes-agentkit:a2ui',
      sectionOrder: 9950,
      maxInstructionBytes: 32768,
    });

    const manifest = JSON.parse(await readFile(join(PLUGIN_DIR, 'package.json'), 'utf8'));
    assert.equal(manifest.peerDependencies['@deepseek-ai/dsh-system-prompt'], '0.2.2-rc.1 || 0.3.0-rc.4 || 0.3.0-rc.5 || 0.4.0-alpha.1');
    assert.equal(appBoot.evaluatePluginCompatibility(manifest), undefined);
  },
);
