import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { mkdtemp, mkdir, rm, symlink, writeFile } from 'node:fs/promises';
import { homedir, tmpdir } from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath, pathToFileURL } from 'node:url';

import {
  BINDING_FILE_ENV,
  MAX_BINDING_FILE_BYTES,
  MAX_PROMPT_BYTES,
  NOTICE_PREFIX,
  PROTOCOL_VERSION,
  SECTION_NAME,
  TOKEN_ENV,
  createPiA2uiExtension,
  readValidatedBinding,
  sha256Hex,
  validatePrompt,
} from '../index.mjs';

const TEST_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(TEST_DIR, '../../..');
const A2UI_EXT_PATH = path.resolve(TEST_DIR, '../index.mjs');
const CONTROL_EXT_PATH = path.join(REPO_ROOT, 'crates/endpoint-pi/resources/agentkit-control.mjs');
const EXPLICIT_PI_HARNESS_DIR = process.env.TEKES_PI_HARNESS_DIR;
const PI_INSTALL_ROOT = EXPLICIT_PI_HARNESS_DIR
  ? path.resolve(EXPLICIT_PI_HARNESS_DIR)
  : path.join(
      homedir(),
      'Library/Application Support/TekesWebUI/current/Harnesses/Pi',
    );
const PI_CODING_AGENT_PKG = path.join(
  PI_INSTALL_ROOT,
  'node_modules/@earendil-works/pi-coding-agent/package.json',
);
const PI_CODING_AGENT_ENTRY = path.join(
  PI_INSTALL_ROOT,
  'node_modules/@earendil-works/pi-coding-agent/dist/index.js',
);
const PI_AI_ENTRY = path.join(
  PI_INSTALL_ROOT,
  'node_modules/@earendil-works/pi-ai/dist/index.js',
);
const PI_CLI_ENTRY = path.join(
  PI_INSTALL_ROOT,
  'node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js',
);
const PI_NODE_BIN = path.join(PI_INSTALL_ROOT, 'node/bin/node');

function readInstalledPiVersion() {
  if (!existsSync(PI_CODING_AGENT_PKG)) {
    return null;
  }
  const parsed = JSON.parse(readFileSync(PI_CODING_AGENT_PKG, 'utf8'));
  return typeof parsed.version === 'string' && parsed.version.length > 0 ? parsed.version : null;
}

function compareSemver(left, right) {
  const parse = value => {
    const match = /^(\d+)\.(\d+)\.(\d+)$/.exec(value ?? '');
    return match ? match.slice(1).map(Number) : null;
  };
  const a = parse(left);
  const b = parse(right);
  if (!a || !b) return NaN;
  for (let i = 0; i < 3; i += 1) {
    if (a[i] !== b[i]) return a[i] - b[i];
  }
  return 0;
}

async function makeTempDir(t, prefix = 'agentkit-pi-a2ui-') {
  const dir = await mkdtemp(path.join(tmpdir(), prefix));
  t.after(() => rm(dir, { recursive: true, force: true }));
  return dir;
}

async function writeBindingFile(filePath, overrides = {}) {
  const prompt = overrides.prompt ?? 'Use <a2ui-json> only for structured forms.';
  const revoked = overrides.revoked === true;
  const payload = revoked
    ? {
        version: overrides.version ?? PROTOCOL_VERSION,
        section: overrides.section ?? SECTION_NAME,
        enabled: false,
        revoked: true,
        generation: overrides.generation ?? 'gen-1',
        sessionId: overrides.sessionId ?? 'session-1',
        sessionFile: overrides.sessionFile ?? '/tmp/session.jsonl',
        nativeSessionId:
          overrides.nativeSessionId === undefined ? 'native-1' : overrides.nativeSessionId,
      }
    : {
        version: overrides.version ?? PROTOCOL_VERSION,
        section: overrides.section ?? SECTION_NAME,
        enabled: overrides.enabled ?? true,
        revoked: false,
        generation: overrides.generation ?? 'gen-1',
        sessionId: overrides.sessionId ?? 'session-1',
        sessionFile: overrides.sessionFile ?? '/tmp/session.jsonl',
        nativeSessionId:
          overrides.nativeSessionId === undefined ? 'native-1' : overrides.nativeSessionId,
        prompt,
        promptSha256: overrides.promptSha256 ?? sha256Hex(prompt),
      };
  await mkdir(path.dirname(filePath), { recursive: true });
  await writeFile(filePath, JSON.stringify(payload), 'utf8');
  return payload;
}

function createMockPiHarness() {
  const handlers = new Map();
  const forbidden = [];
  const pi = {
    on(name, fn) {
      if (!handlers.has(name)) handlers.set(name, []);
      handlers.get(name).push(fn);
      return () => {};
    },
    registerTool: () => forbidden.push('registerTool'),
    registerCommand: () => forbidden.push('registerCommand'),
    registerMcpServer: () => forbidden.push('registerMcpServer'),
    appendEntry: () => forbidden.push('appendEntry'),
    sendMessage: () => forbidden.push('sendMessage'),
    sendUserMessage: () => forbidden.push('sendUserMessage'),
  };
  return {
    pi,
    forbidden,
    async emit(name, event, ctx) {
      for (const fn of handlers.get(name) ?? []) {
        await fn(event, ctx);
      }
    },
  };
}

test('validatePrompt accepts valid UTF-8 and rejects invalid or breakout payloads', () => {
  assert.deepEqual(validatePrompt('请按需输出 <a2ui-json> 块。'), { ok: true });
  assert.equal(validatePrompt('').ok, false);
  assert.equal(validatePrompt('   \n\t ').ok, false);
  assert.equal(validatePrompt(123).ok, false);
  assert.equal(validatePrompt('a'.repeat(MAX_PROMPT_BYTES + 1)).ok, false);
  assert.equal(validatePrompt('ok\0bad').ok, false);
  assert.equal(validatePrompt('try </TEKES_A2UI> escape').ok, false);
});

test('readValidatedBinding enforces file safety, schema, digest, revocation, and native binding', async t => {
  const dir = await makeTempDir(t);
  const bindingFile = path.join(dir, 'binding.json');
  const sessionFile = path.join(dir, 'session.jsonl');

  assert.equal((await readValidatedBinding(undefined)).reason, 'missing_binding_file');
  assert.equal((await readValidatedBinding('relative.json')).reason, 'missing_binding_file');
  assert.equal((await readValidatedBinding(bindingFile)).status, 'revoked');

  const symlinkFile = path.join(dir, 'symlink.json');
  await writeBindingFile(bindingFile, { sessionFile });
  await symlink(bindingFile, symlinkFile);
  assert.equal((await readValidatedBinding(symlinkFile)).reason, 'binding_file_unsafe');
  assert.equal((await readValidatedBinding(dir)).reason, 'binding_file_unsafe');

  const oversized = path.join(dir, 'oversized.json');
  await writeFile(oversized, ' '.repeat(MAX_BINDING_FILE_BYTES + 1), 'utf8');
  assert.equal((await readValidatedBinding(oversized)).reason, 'binding_file_unsafe');

  const corrupt = path.join(dir, 'corrupt.json');
  await writeFile(corrupt, '{bad json', 'utf8');
  assert.equal((await readValidatedBinding(corrupt)).reason, 'binding_parse_failed');

  await writeBindingFile(bindingFile, { sessionFile, version: 2 });
  assert.equal((await readValidatedBinding(bindingFile)).reason, 'binding_version_mismatch');

  await writeBindingFile(bindingFile, { sessionFile, section: 'other' });
  assert.equal((await readValidatedBinding(bindingFile)).reason, 'binding_version_mismatch');

  await writeBindingFile(bindingFile, { sessionFile, promptSha256: '0'.repeat(64) });
  assert.equal((await readValidatedBinding(bindingFile)).reason, 'prompt_digest_mismatch');

  await writeBindingFile(bindingFile, {
    sessionFile,
    promptSha256: sha256Hex('Use <a2ui-json> only for structured forms.').toUpperCase(),
  });
  assert.equal((await readValidatedBinding(bindingFile)).reason, 'invalid_prompt_digest');

  await writeBindingFile(bindingFile, { sessionFile, nativeSessionId: null });
  assert.equal((await readValidatedBinding(bindingFile)).reason, 'native_session_unbound');

  await writeBindingFile(bindingFile, { sessionFile, revoked: true });
  assert.equal((await readValidatedBinding(bindingFile)).status, 'revoked');

  await writeBindingFile(bindingFile, { sessionFile, enabled: false });
  assert.equal((await readValidatedBinding(bindingFile)).status, 'revoked');

  const valid = await writeBindingFile(bindingFile, { sessionFile });
  const loaded = await readValidatedBinding(bindingFile);
  assert.equal(loaded.ok, true);
  assert.equal(loaded.binding.prompt, valid.prompt);
  assert.equal(loaded.binding.nativeSessionId, 'native-1');
});

test('extension enforces isolation, compatibility, ownership, no-hook detection, and secret-free notices', async t => {
  const dir = await makeTempDir(t);
  const bindingFile = path.join(dir, 'binding.json');
  const sessionFile = path.join(dir, 'session.jsonl');
  const otherFile = path.join(dir, 'other.jsonl');
  const token = 'test-token-123';
  const prompt = 'Secret A2UI instruction text without user data.';
  await writeBindingFile(bindingFile, { sessionFile, nativeSessionId: 'native-a', prompt });

  const notices = [];
  const statuses = [];
  const harness = createMockPiHarness();
  const ext = createPiA2uiExtension({
    env: { [BINDING_FILE_ENV]: bindingFile, [TOKEN_ENV]: token },
    onStatus: status => statuses.push(status),
  });
  ext(harness.pi);
  assert.deepEqual(harness.forbidden, []);

  const makeCtx = ({ sessionId = 'native-a', file = sessionFile, persisted = true, rendered = '' } = {}) => ({
    sessionManager: {
      getSessionId: () => sessionId,
      getSessionFile: () => file,
      isPersisted: () => persisted,
    },
    getSystemPrompt: () => rendered,
    ui: {
      notify(message) {
        notices.push(message);
      },
    },
  });

  // Pi < 1.5.0 missing systemPromptOptions.sections.
  await harness.emit('before_agent_start', { messageType: 'user', prompt: 'hi' }, makeCtx());
  assert.equal(statuses.at(-1).reason, 'version_incompatible');

  // --no-session / in-memory session.
  const noSessionOpts = { sections: { existing: 'keep' } };
  await harness.emit(
    'before_agent_start',
    { messageType: 'user', systemPromptOptions: noSessionOpts },
    makeCtx({ file: undefined, persisted: false }),
  );
  assert.equal(statuses.at(-1).reason, 'no_session');
  assert.equal(noSessionOpts.sections[SECTION_NAME], undefined);

  // Session ID mismatch and file mismatch.
  const sharedOpts = { sections: { existing: 'keep' } };
  await harness.emit(
    'before_agent_start',
    { messageType: 'user', systemPromptOptions: sharedOpts },
    makeCtx({ sessionId: 'native-b' }),
  );
  assert.equal(statuses.at(-1).reason, 'session_mismatch');
  await harness.emit(
    'before_agent_start',
    { messageType: 'user', systemPromptOptions: sharedOpts },
    makeCtx({ file: otherFile }),
  );
  assert.equal(statuses.at(-1).reason, 'session_mismatch');

  // Do not overwrite another extension's tekes_a2ui section.
  const foreignOpts = { sections: { [SECTION_NAME]: 'foreign-owner' } };
  await harness.emit(
    'before_agent_start',
    { messageType: 'user', systemPromptOptions: foreignOpts },
    makeCtx(),
  );
  assert.equal(statuses.at(-1).reason, 'section_conflict');
  assert.equal(foreignOpts.sections[SECTION_NAME], 'foreign-owner');

  // Apply own section, then clear only own section upon revocation.
  const ownOpts = { sections: { existing: 'keep' } };
  await harness.emit(
    'before_agent_start',
    { messageType: 'user', systemPromptOptions: ownOpts },
    makeCtx(),
  );
  assert.equal(ownOpts.sections[SECTION_NAME], prompt);
  assert.equal(ownOpts.sections.existing, 'keep');
  await harness.emit(
    'agent_start',
    { type: 'agent_start' },
    makeCtx({ rendered: `base\n<${SECTION_NAME}>\n${prompt}\n</${SECTION_NAME}>` }),
  );
  assert.equal(statuses.at(-1).status, 'verified');

  await writeBindingFile(bindingFile, { sessionFile, nativeSessionId: 'native-a', revoked: true });
  await harness.emit(
    'before_agent_start',
    { messageType: 'user', systemPromptOptions: ownOpts },
    makeCtx(),
  );
  assert.equal(statuses.at(-1).status, 'revoked');
  assert.equal(ownOpts.sections[SECTION_NAME], undefined);
  assert.equal(ownOpts.sections.existing, 'keep');

  // Hook not run detection after settle reset.
  await harness.emit('agent_settled', { type: 'agent_settled', aborted: false }, makeCtx());
  await harness.emit('agent_start', { type: 'agent_start' }, makeCtx());
  assert.equal(statuses.at(-1).reason, 'hook_not_run');

  // Notices never expose prompt text or binding file path.
  assert.ok(notices.length > 0);
  for (const note of notices) {
    assert.ok(note.startsWith(NOTICE_PREFIX));
    assert.ok(!note.includes(prompt));
    assert.ok(!note.includes(bindingFile));
    const parsed = JSON.parse(note.slice(NOTICE_PREFIX.length));
    assert.equal(parsed.token, token);
  }
});

const PI_VERSION = readInstalledPiVersion();
const HAS_REAL_PI =
  PI_VERSION !== null &&
  existsSync(PI_CODING_AGENT_ENTRY) &&
  existsSync(PI_AI_ENTRY) &&
  existsSync(PI_CLI_ENTRY);
if (EXPLICIT_PI_HARNESS_DIR && !HAS_REAL_PI) {
  throw new Error(`TEKES_PI_HARNESS_DIR does not contain a valid Pi install: ${PI_INSTALL_ROOT}`);
}
const PI_VERSION_LABEL = PI_VERSION ?? 'unavailable';

async function loadPiModules() {
  const [piCoding, piAi] = await Promise.all([
    import(pathToFileURL(PI_CODING_AGENT_ENTRY).href),
    import(pathToFileURL(PI_AI_ENTRY).href),
  ]);
  assert.equal(piCoding.VERSION, PI_VERSION);
  return { piCoding, piAi };
}

async function openOfflinePiSession({
  t,
  cwd,
  agentDir,
  sessionManager,
  additionalExtensionPaths,
  responses,
  capturedContexts,
  extensionErrors,
  notices,
  envRestore,
}) {
  const { piCoding, piAi } = await loadPiModules();
  const faux = piAi.fauxProvider({
    provider: 'offline-a2ui',
    api: 'offline-a2ui-api',
    models: [
      { id: 'mock-1', name: 'Mock 1', contextWindow: 128000, maxTokens: 4096 },
      { id: 'mock-2', name: 'Mock 2', contextWindow: 128000, maxTokens: 4096 },
    ],
  });
  faux.setResponses(
    responses.map(step => (context, options, state, model) => {
      capturedContexts.push({
        systemPrompt: piAi.getCurrentSystemPrompt(context.messages),
        systemMessage: piAi.getCurrentSystemMessage(context.messages),
        messages: context.messages,
      });
      return typeof step === 'function' ? step(context, options, state, model) : step;
    }),
  );

  const modelRuntime = await piCoding.ModelRuntime.create({
    authPath: path.join(agentDir, 'auth.json'),
    modelsPath: path.join(agentDir, 'models.json'),
  });
  modelRuntime.registerNativeProvider(faux.provider);
  const settingsManager = piCoding.SettingsManager.inMemory({
    compaction: { enabled: false, keepRecentTokens: 0 },
    retry: { enabled: false },
  });
  const resourceLoader = new piCoding.DefaultResourceLoader({
    cwd,
    agentDir,
    settingsManager,
    noExtensions: true,
    noSkills: true,
    noPromptTemplates: true,
    noThemes: true,
    noContextFiles: true,
    additionalExtensionPaths,
  });
  await resourceLoader.reload();
  const extLoadErrors = resourceLoader.getExtensions().errors;
  assert.deepEqual(extLoadErrors, []);

  const { session } = await piCoding.createAgentSession({
    cwd,
    agentDir,
    model: faux.getModel(),
    modelRuntime,
    settingsManager,
    resourceLoader,
    sessionManager,
    noTools: true,
  });
  await session.bindExtensions({
    mode: 'rpc',
    uiContext: {
      select: async () => undefined,
      confirm: async () => false,
      input: async () => undefined,
      notify(message) {
        if (notices) notices.push(message);
      },
      onTerminalInput: () => () => {},
      setStatus() {},
      setWorkingMessage() {},
      setWorkingVisible() {},
      setWorkingIndicator() {},
      setHiddenThinkingLabel() {},
      setWidget() {},
      setFooter() {},
      setHeader() {},
      setTitle() {},
      custom: async () => undefined,
      pasteToEditor() {},
      setEditorText() {},
      getEditorText: () => '',
      editor: async () => undefined,
      addAutocompleteProvider() {},
      setEditorComponent() {},
      getEditorComponent: () => undefined,
      getAllThemes: () => [],
      getTheme: () => undefined,
      setTheme: () => ({ success: false, error: 'none' }),
      getToolsExpanded: () => false,
      setToolsExpanded() {},
    },
    onError(error) {
      extensionErrors.push(error);
    },
  });
  t.after(() => {
    session.dispose();
    if (envRestore) envRestore();
  });
  return { session, piCoding, piAi, faux };
}

function setScopedEnv(values) {
  const previous = new Map();
  for (const [key, value] of Object.entries(values)) {
    previous.set(key, process.env[key]);
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
  return () => {
    for (const [key, value] of previous.entries()) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  };
}

function parseA2uiNotices(notices, token) {
  return notices
    .filter(message => typeof message === 'string' && message.startsWith(NOTICE_PREFIX))
    .map(message => JSON.parse(message.slice(NOTICE_PREFIX.length)))
    .filter(entry => entry.token === token);
}

test(
  `real Pi ${PI_VERSION_LABEL} injects sections.tekes_a2ui, preserves other sections, revokes cleanly, handles model switch/continuation/compaction/resume`,
  { skip: !HAS_REAL_PI && 'Pi install not found' },
  async t => {
    const dir = await makeTempDir(t, 'agentkit-real-pi-a2ui-');
    const cwd = path.join(dir, 'cwd');
    const agentDir = path.join(dir, 'agent');
    const sessionsDir = path.join(dir, 'sessions');
    await Promise.all([
      mkdir(cwd, { recursive: true }),
      mkdir(agentDir, { recursive: true }),
      mkdir(sessionsDir, { recursive: true }),
    ]);

    const otherExtPath = path.join(dir, 'other-section.mjs');
    await writeFile(
      otherExtPath,
      `export default function (pi) {
        pi.on('before_agent_start', (event) => {
          event.systemPromptOptions.sections.other_section = 'KEEP_OTHER_SECTION';
        });
      }\n`,
      'utf8',
    );
    const compactExtPath = path.join(dir, 'offline-compact.mjs');
    await writeFile(
      compactExtPath,
      `export default function (pi) {
        pi.on('session_before_compact', (event) => ({
          compaction: {
            summary: 'Offline summary',
            firstKeptEntryId: event.preparation.firstKeptEntryId ?? null,
            tokensBefore: event.preparation.tokensBefore ?? 100,
          },
        }));
      }\n`,
      'utf8',
    );
    const continueExtPath = path.join(dir, 'continue-once.mjs');
    await writeFile(
      continueExtPath,
      `export default function (pi) {
        let triggered = false;
        pi.on('agent_before_settle', () => {
          if (triggered) return;
          triggered = true;
          return {
            continue: true,
            entries: [{
              type: 'custom_message',
              customType: 'test-continue',
              content: 'continue once',
              display: false,
            }],
          };
        });
      }\n`,
      'utf8',
    );

    const { piCoding, piAi } = await loadPiModules();
    const sessionManager = piCoding.SessionManager.create(cwd, sessionsDir);
    const sessionFile = sessionManager.getSessionFile();
    const nativeSessionId = sessionManager.getSessionId();
    const bindingFile = path.join(dir, 'binding.json');
    const token = 'real-pi-token';
    const promptV1 = 'A2UI_PROMPT_V1: Emit <a2ui-json> only for structured forms.';

    await writeBindingFile(bindingFile, {
      sessionFile,
      nativeSessionId,
      generation: 'gen-1',
      prompt: promptV1,
    });

    const restoreEnv = setScopedEnv({
      HOME: dir,
      PI_OFFLINE: '1',
      [BINDING_FILE_ENV]: bindingFile,
      [TOKEN_ENV]: token,
    });

    const captured = [];
    const extErrors = [];
    const notices = [];
    const { session, faux } = await openOfflinePiSession({
      t,
      cwd,
      agentDir,
      sessionManager,
      additionalExtensionPaths: [CONTROL_EXT_PATH, A2UI_EXT_PATH, otherExtPath, compactExtPath],
      responses: [
        piAi.fauxAssistantMessage('reply-1 ' + 'x'.repeat(256)),
        piAi.fauxAssistantMessage('reply-2 ' + 'y'.repeat(256)),
        piAi.fauxAssistantMessage('reply-3'),
        piAi.fauxAssistantMessage('reply-4'),
        piAi.fauxAssistantMessage('reply-5'),
      ],
      capturedContexts: captured,
      extensionErrors: extErrors,
      notices,
      envRestore: restoreEnv,
    });

    // Turn 1 & Turn 2: injected and verified, other sections preserved (enough tokens for compaction).
    await session.prompt('first user message ' + 'a'.repeat(256));
    assert.equal(extErrors.length, 0);
    assert.ok(captured[0].systemPrompt.includes(`<${SECTION_NAME}>\n${promptV1}\n</${SECTION_NAME}>`));
    assert.ok(captured[0].systemPrompt.includes('<other_section>\nKEEP_OTHER_SECTION\n</other_section>'));
    assert.ok(captured[0].systemPrompt.includes('<cwd>'));
    assert.ok(captured[0].systemPrompt.includes('You are a coding assistant running inside pi'));
    assert.ok(
      notices.some(message => typeof message === 'string' && message.startsWith('agentkit-reading/v1:')),
      'agentkit-control.mjs must still emit reading lifecycle notices',
    );
    const turn1Notices = parseA2uiNotices(notices, token);
    assert.equal(turn1Notices.at(-1).status, 'verified');

    await session.prompt('second user message ' + 'b'.repeat(256));
    assert.ok(captured[1].systemPrompt.includes(`<${SECTION_NAME}>\n${promptV1}\n</${SECTION_NAME}>`));

    // Compaction while bound keeps tekes_a2ui on next turn.
    await session.compact();
    await session.prompt('after compaction');
    assert.ok(captured[2].systemPrompt.includes(`<${SECTION_NAME}>\n${promptV1}\n</${SECTION_NAME}>`));
    assert.ok(captured[2].systemPrompt.includes('<other_section>\nKEEP_OTHER_SECTION\n</other_section>'));

    // Switching models preserves tekes_a2ui and updates <model> on Pi >= 1.9.1.
    const secondModel = faux.getModel('mock-2');
    assert.ok(secondModel);
    await session.setModel(secondModel);
    await session.prompt('after model switch');
    assert.ok(captured[3].systemPrompt.includes(`<${SECTION_NAME}>\n${promptV1}\n</${SECTION_NAME}>`));
    assert.ok(captured[3].systemPrompt.includes('<other_section>\nKEEP_OTHER_SECTION\n</other_section>'));
    if (compareSemver(PI_VERSION, '1.9.1') >= 0) {
      assert.ok(
        captured[3].systemPrompt.includes('<model>\nYou are powered by the model Mock 2'),
        `expected updated model section on Pi ${PI_VERSION}`,
      );
    }

    // Revoke before Turn 5: Pi diffs sections and emits tekes_a2ui: null patch.
    await writeBindingFile(bindingFile, {
      sessionFile,
      nativeSessionId,
      generation: 'gen-1',
      revoked: true,
    });
    await session.prompt('after revoke');
    assert.ok(!captured[4].systemPrompt.includes(promptV1));
    assert.ok(!captured[4].systemPrompt.includes(`<${SECTION_NAME}>`));
    assert.ok(captured[4].systemPrompt.includes('<other_section>\nKEEP_OTHER_SECTION\n</other_section>'));
    const patchMsg = captured[4].messages.findLast(
      msg => msg.role === 'system' && msg.sections && SECTION_NAME in msg.sections,
    );
    assert.equal(patchMsg?.sections?.[SECTION_NAME], null);
    assert.equal(parseA2uiNotices(notices, token).at(-1).status, 'revoked');

    // Continuation turn mid-run reports stale_in_run instead of claiming refreshed.
    const contDir = await makeTempDir(t, 'agentkit-real-pi-cont-');
    const contMgr = piCoding.SessionManager.create(cwd, contDir);
    const contBinding = path.join(contDir, 'binding.json');
    const contToken = 'cont-token';
    const contPrompt = 'A2UI_PROMPT_CONT';
    await writeBindingFile(contBinding, {
      sessionFile: contMgr.getSessionFile(),
      nativeSessionId: contMgr.getSessionId(),
      generation: 'gen-c',
      prompt: contPrompt,
    });
    const restoreCont = setScopedEnv({
      HOME: contDir,
      PI_OFFLINE: '1',
      [BINDING_FILE_ENV]: contBinding,
      [TOKEN_ENV]: contToken,
    });
    const contCaptured = [];
    const contNotices = [];
    const contErrors = [];
    const cont = await openOfflinePiSession({
      t,
      cwd,
      agentDir,
      sessionManager: contMgr,
      additionalExtensionPaths: [CONTROL_EXT_PATH, A2UI_EXT_PATH, continueExtPath],
      responses: [
        async () => {
          await writeBindingFile(contBinding, {
            sessionFile: contMgr.getSessionFile(),
            nativeSessionId: contMgr.getSessionId(),
            generation: 'gen-c',
            revoked: true,
          });
          return piAi.fauxAssistantMessage('cont-1');
        },
        piAi.fauxAssistantMessage('cont-2'),
        piAi.fauxAssistantMessage('cont-3'),
      ],
      capturedContexts: contCaptured,
      extensionErrors: contErrors,
      notices: contNotices,
      envRestore: restoreCont,
    });
    await cont.session.prompt('run with continuation');
    assert.equal(contErrors.length, 0);
    assert.equal(contCaptured.length, 2);
    assert.ok(contCaptured[0].systemPrompt.includes(contPrompt));
    assert.ok(
      contCaptured[1].systemPrompt.includes(contPrompt),
      'continuation turn does not re-run before_agent_start',
    );
    const contStatus = parseA2uiNotices(contNotices, contToken);
    assert.ok(
      contStatus.some(
        item =>
          item.status === 'stale_in_run' &&
          item.reason === 'no_hook_refresh_during_continuation',
      ),
    );
    await cont.session.prompt('next run clears section');
    assert.ok(!contCaptured[2].systemPrompt.includes(contPrompt));

    // New-process resume: reopen sessionManager file with A2UI disabled clears tekes_a2ui.
    const resumeDir = await makeTempDir(t, 'agentkit-real-pi-resume-');
    const resumeMgr = piCoding.SessionManager.create(cwd, resumeDir);
    const resumeFile = resumeMgr.getSessionFile();
    const resumeNativeId = resumeMgr.getSessionId();
    const resumeBinding = path.join(resumeDir, 'binding.json');
    const resumePrompt = 'A2UI_PROMPT_RESUME';
    await writeBindingFile(resumeBinding, {
      sessionFile: resumeFile,
      nativeSessionId: resumeNativeId,
      generation: 'gen-r',
      prompt: resumePrompt,
    });
    const restoreResume1 = setScopedEnv({
      HOME: resumeDir,
      PI_OFFLINE: '1',
      [BINDING_FILE_ENV]: resumeBinding,
      [TOKEN_ENV]: 'resume-1',
    });
    const resumeCap1 = [];
    const r1 = await openOfflinePiSession({
      t,
      cwd,
      agentDir,
      sessionManager: resumeMgr,
      additionalExtensionPaths: [CONTROL_EXT_PATH, A2UI_EXT_PATH],
      responses: [piAi.fauxAssistantMessage('saved-with-a2ui')],
      capturedContexts: resumeCap1,
      extensionErrors: [],
      notices: [],
      envRestore: restoreResume1,
    });
    await r1.session.prompt('persist turn');
    assert.ok(resumeCap1[0].systemPrompt.includes(resumePrompt));

    // Reopen with A2UI binding intact keeps section; reopen without A2UI removes section.
    const reopenedKeep = await openOfflinePiSession({
      t,
      cwd,
      agentDir,
      sessionManager: piCoding.SessionManager.open(resumeFile, resumeDir),
      additionalExtensionPaths: [CONTROL_EXT_PATH, A2UI_EXT_PATH],
      responses: [piAi.fauxAssistantMessage('reopened-bound')],
      capturedContexts: resumeCap1,
      extensionErrors: [],
      notices: [],
      envRestore: setScopedEnv({
        HOME: resumeDir,
        PI_OFFLINE: '1',
        [BINDING_FILE_ENV]: resumeBinding,
        [TOKEN_ENV]: 'resume-2',
      }),
    });
    await reopenedKeep.session.prompt('still bound');
    assert.ok(resumeCap1[1].systemPrompt.includes(resumePrompt));

    const restoreDisabled = setScopedEnv({
      HOME: resumeDir,
      PI_OFFLINE: '1',
      [BINDING_FILE_ENV]: undefined,
      [TOKEN_ENV]: undefined,
    });
    const reopenedDisabled = await openOfflinePiSession({
      t,
      cwd,
      agentDir,
      sessionManager: piCoding.SessionManager.open(resumeFile, resumeDir),
      additionalExtensionPaths: [CONTROL_EXT_PATH],
      responses: [piAi.fauxAssistantMessage('reopened-disabled')],
      capturedContexts: resumeCap1,
      extensionErrors: [],
      notices: [],
      envRestore: restoreDisabled,
    });
    await reopenedDisabled.session.prompt('disabled after reopen');
    assert.ok(!resumeCap1[2].systemPrompt.includes(resumePrompt));
    assert.ok(!resumeCap1[2].systemPrompt.includes(`<${SECTION_NAME}>`));
  },
);

test(
  `real Pi ${PI_VERSION_LABEL} isolates unbound/forked/in-memory sessions and reports forced/section conflicts`,
  { skip: !HAS_REAL_PI && 'Pi install not found' },
  async t => {
    const dir = await makeTempDir(t, 'agentkit-real-pi-iso-');
    const cwd = path.join(dir, 'cwd');
    const agentDir = path.join(dir, 'agent');
    await Promise.all([mkdir(cwd, { recursive: true }), mkdir(agentDir, { recursive: true })]);
    const { piCoding, piAi } = await loadPiModules();

    const boundMgr = piCoding.SessionManager.create(cwd, dir);
    const otherMgr = piCoding.SessionManager.create(cwd, dir);
    const memoryMgr = piCoding.SessionManager.inMemory(cwd);
    const bindingFile = path.join(dir, 'binding.json');
    const token = 'iso-token';
    const prompt = 'A2UI_BOUND_ONLY_PROMPT';
    await writeBindingFile(bindingFile, {
      sessionFile: boundMgr.getSessionFile(),
      nativeSessionId: boundMgr.getSessionId(),
      generation: 'gen-iso',
      prompt,
    });

    // Unbound existing session & in-memory (--no-session) never receive section.
    for (const [label, mgr] of [
      ['other', otherMgr],
      ['memory', memoryMgr],
    ]) {
      const cap = [];
      const notices = [];
      const s = await openOfflinePiSession({
        t,
        cwd,
        agentDir,
        sessionManager: mgr,
        additionalExtensionPaths: [CONTROL_EXT_PATH, A2UI_EXT_PATH],
        responses: [piAi.fauxAssistantMessage(`ok-${label}`)],
        capturedContexts: cap,
        extensionErrors: [],
        notices,
        envRestore: setScopedEnv({
          HOME: dir,
          PI_OFFLINE: '1',
          [BINDING_FILE_ENV]: bindingFile,
          [TOKEN_ENV]: token,
        }),
      });
      await s.session.prompt(`hello ${label}`);
      assert.ok(!cap[0].systemPrompt.includes(prompt));
      const obs = parseA2uiNotices(notices, token).at(-1);
      assert.equal(obs.reason, label === 'memory' ? 'no_session' : 'session_mismatch');
    }

    // Forked session (new file + new native ID) does not match parent binding.
    const parentCap = [];
    const parent = await openOfflinePiSession({
      t,
      cwd,
      agentDir,
      sessionManager: boundMgr,
      additionalExtensionPaths: [CONTROL_EXT_PATH, A2UI_EXT_PATH],
      responses: [piAi.fauxAssistantMessage('parent-reply')],
      capturedContexts: parentCap,
      extensionErrors: [],
      notices: [],
      envRestore: setScopedEnv({
        HOME: dir,
        PI_OFFLINE: '1',
        [BINDING_FILE_ENV]: bindingFile,
        [TOKEN_ENV]: token,
      }),
    });
    await parent.session.prompt('parent turn');
    assert.ok(parentCap[0].systemPrompt.includes(prompt));

    const leafId = boundMgr.getLeafId();
    assert.ok(leafId);
    const forkedPath = boundMgr.createBranchedSession(leafId);
    assert.ok(forkedPath);
    const forkCap = [];
    const forkNotices = [];
    const fork = await openOfflinePiSession({
      t,
      cwd,
      agentDir,
      sessionManager: piCoding.SessionManager.open(forkedPath, dir),
      additionalExtensionPaths: [CONTROL_EXT_PATH, A2UI_EXT_PATH],
      responses: [piAi.fauxAssistantMessage('fork-reply')],
      capturedContexts: forkCap,
      extensionErrors: [],
      notices: forkNotices,
      envRestore: setScopedEnv({
        HOME: dir,
        PI_OFFLINE: '1',
        [BINDING_FILE_ENV]: bindingFile,
        [TOKEN_ENV]: token,
      }),
    });
    await fork.session.prompt('fork turn');
    assert.ok(!forkCap[0].systemPrompt.includes(prompt));
    assert.equal(parseA2uiNotices(forkNotices, token).at(-1).reason, 'session_mismatch');

    // Conflict cases: forceSystemPrompt & tekes_a2ui before and after A2UI extension.
    const cases = [
      {
        name: 'forced-before',
        before: `export default function (pi) { pi.on('before_agent_start', () => ({ systemPrompt: 'FORCED_BEFORE' })); }\n`,
        expectedReason: 'forced_system_prompt',
      },
      {
        name: 'forced-after',
        after: `export default function (pi) { pi.on('before_agent_start', () => ({ systemPrompt: 'FORCED_AFTER' })); }\n`,
        expectedReason: 'forced_system_prompt_after_inject',
      },
      {
        name: 'section-before',
        before: `export default function (pi) { pi.on('before_agent_start', (e) => { e.systemPromptOptions.sections.tekes_a2ui = 'OTHER_BEFORE'; }); }\n`,
        expectedReason: 'section_conflict',
      },
      {
        name: 'section-after',
        after: `export default function (pi) { pi.on('before_agent_start', (e) => { e.systemPromptOptions.sections.tekes_a2ui = 'OTHER_AFTER'; }); }\n`,
        expectedReason: 'section_overwritten_after_inject',
      },
    ];
    for (const c of cases) {
      const cDir = await makeTempDir(t, `agentkit-pi-conflict-${c.name}-`);
      const cMgr = piCoding.SessionManager.create(cwd, cDir);
      const cBinding = path.join(cDir, 'binding.json');
      await writeBindingFile(cBinding, {
        sessionFile: cMgr.getSessionFile(),
        nativeSessionId: cMgr.getSessionId(),
        generation: `gen-${c.name}`,
        prompt,
      });
      const extPaths = [CONTROL_EXT_PATH];
      if (c.before) {
        const p = path.join(cDir, 'before.mjs');
        await writeFile(p, c.before, 'utf8');
        extPaths.push(p);
      }
      extPaths.push(A2UI_EXT_PATH);
      if (c.after) {
        const p = path.join(cDir, 'after.mjs');
        await writeFile(p, c.after, 'utf8');
        extPaths.push(p);
      }
      const cNotices = [];
      const cSession = await openOfflinePiSession({
        t,
        cwd,
        agentDir,
        sessionManager: cMgr,
        additionalExtensionPaths: extPaths,
        responses: [piAi.fauxAssistantMessage('conflict-reply')],
        capturedContexts: [],
        extensionErrors: [],
        notices: cNotices,
        envRestore: setScopedEnv({
          HOME: cDir,
          PI_OFFLINE: '1',
          [BINDING_FILE_ENV]: cBinding,
          [TOKEN_ENV]: `tok-${c.name}`,
        }),
      });
      await cSession.session.prompt('trigger conflict');
      const obs = parseA2uiNotices(cNotices, `tok-${c.name}`);
      assert.equal(obs.at(-1).status, 'conflict', c.name);
      assert.equal(obs.at(-1).reason, c.expectedReason, c.name);
    }
  },
);

test(
  `real Pi ${PI_VERSION_LABEL} CLI loads agentkit-control.mjs and pi-a2ui via explicit -e in RPC mode with no extra tools or commands`,
  { skip: !HAS_REAL_PI && 'Pi install not found' },
  async t => {
    const dir = await makeTempDir(t, 'agentkit-real-pi-rpc-');
    const cwd = path.join(dir, 'cwd');
    const agentDir = path.join(dir, 'agent');
    const sessionsDir = path.join(dir, 'sessions');
    const sessionFile = path.join(sessionsDir, 'rpc-session.jsonl');
    await Promise.all([
      mkdir(cwd, { recursive: true }),
      mkdir(agentDir, { recursive: true }),
      mkdir(sessionsDir, { recursive: true }),
    ]);

    const nodeBin = existsSync(PI_NODE_BIN) ? PI_NODE_BIN : process.execPath;
    const versionOut = execFileSync(nodeBin, [PI_CLI_ENTRY, '--version'], {
      cwd,
      env: {
        PATH: process.env.PATH ?? '/usr/bin:/bin',
        HOME: dir,
        PI_CODING_AGENT_DIR: agentDir,
        PI_OFFLINE: '1',
      },
      timeout: 15000,
      encoding: 'utf8',
    }).trim();
    assert.equal(versionOut, PI_VERSION);

    const controlToken = 'rpc-smoke-token';
    const child = spawn(
      nodeBin,
      [
        PI_CLI_ENTRY,
        '--mode',
        'rpc',
        '--no-extensions',
        '-e',
        CONTROL_EXT_PATH,
        '-e',
        A2UI_EXT_PATH,
        '--session-dir',
        sessionsDir,
        '--session',
        sessionFile,
      ],
      {
        cwd,
        env: {
          PATH: process.env.PATH ?? '/usr/bin:/bin',
          HOME: dir,
          PI_CODING_AGENT_DIR: agentDir,
          PI_OFFLINE: '1',
          AGENTKIT_CONTROL_TOKEN: controlToken,
          AGENTKIT_PERMISSION_FILE: path.join(dir, 'permission.json'),
          AGENTKIT_A2UI_TOKEN: controlToken,
        },
        stdio: ['pipe', 'pipe', 'pipe'],
      },
    );
    t.after(() => {
      if (!child.killed) child.kill('SIGTERM');
    });

    const stderr = [];
    child.stderr.setEncoding('utf8');
    child.stderr.on('data', chunk => stderr.push(chunk));

    const rl = readline.createInterface({ input: child.stdout });
    const responses = new Map();
    const controlReplies = new Map();
    const extErrors = [];
    rl.on('line', line => {
      const msg = JSON.parse(line);
      if (msg.type === 'extension_error') extErrors.push(msg);
      if (msg.type === 'response' && msg.id) responses.set(msg.id, msg);
      if (
        msg.type === 'extension_ui_request' &&
        msg.method === 'notify' &&
        typeof msg.message === 'string' &&
        msg.message.startsWith('agentkit-control/v1:')
      ) {
        const reply = JSON.parse(msg.message.slice('agentkit-control/v1:'.length));
        controlReplies.set(reply.id, reply);
      }
    });

    const request = async (id, command, extra = {}) => {
      child.stdin.write(JSON.stringify({ id, type: command, ...extra }) + '\n');
      const deadline = Date.now() + 10000;
      while (!responses.has(id)) {
        if (Date.now() > deadline) {
          throw new Error(`Timed out waiting for ${command}; stderr=${stderr.join('')}`);
        }
        await new Promise(resolve => setTimeout(resolve, 25));
      }
      return responses.get(id);
    };

    const control = async (id, method, params = {}) => {
      const encoded = Buffer.from(
        JSON.stringify({ id, token: controlToken, method, params }),
        'utf8',
      ).toString('base64url');
      const res = await request(`cmd-${id}`, 'prompt', {
        message: `/agentkit-control ${encoded}`,
      });
      assert.equal(res.success, true, method);
      assert.equal(res.data?.disposition, 'handled', method);
      const deadline = Date.now() + 10000;
      while (!controlReplies.has(id)) {
        if (Date.now() > deadline) {
          throw new Error(`Timed out waiting for control ${method}; stderr=${stderr.join('')}`);
        }
        await new Promise(resolve => setTimeout(resolve, 25));
      }
      const reply = controlReplies.get(id);
      assert.equal(reply.success, true, `${method}: ${reply.error}`);
      return reply.data;
    };

    const state = await request('r1', 'get_state');
    assert.equal(state.success, true);
    assert.equal(state.data.sessionFile, sessionFile);
    assert.ok(typeof state.data.sessionId === 'string' && state.data.sessionId.length > 0);

    const commands = await request('r2', 'get_commands');
    assert.equal(commands.success, true);
    assert.ok(
      !commands.data.commands.some(cmd => cmd.name.toLowerCase().includes('a2ui')),
      'pi-a2ui must not register commands',
    );
    assert.ok(
      commands.data.commands.some(cmd => cmd.name === 'agentkit-control'),
      'agentkit-control must register cleanly',
    );

    const identities = await control('ctrl-1', 'reading.identities');
    assert.deepEqual(identities, []);
    const settings = await control('ctrl-2', 'settings.get');
    assert.equal(typeof settings, 'object');
    const tools = await control('ctrl-3', 'tools.list');
    assert.ok(Array.isArray(tools));
    assert.ok(!tools.some(tool => String(tool.name).toLowerCase().includes('a2ui')));
    const skills = await control('ctrl-4', 'skills.list');
    assert.ok(Array.isArray(skills));

    const entries = await request('r3', 'get_entries');
    assert.equal(entries.success, true);
    assert.deepEqual(extErrors, []);

    child.stdin.end();
    const exitCode = await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('Pi RPC process did not exit')), 5000);
      child.once('exit', code => {
        clearTimeout(timer);
        resolve(code);
      });
    });
    assert.equal(exitCode, 0, `stderr=${stderr.join('')}`);
  },
);
