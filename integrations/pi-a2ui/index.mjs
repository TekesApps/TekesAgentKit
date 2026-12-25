import { createHash } from 'node:crypto';
import { lstat, readFile, realpath } from 'node:fs/promises';
import path from 'node:path';

export const SECTION_NAME = 'tekes_a2ui';
export const PROTOCOL_VERSION = 1;
export const MAX_PROMPT_BYTES = 65536;
export const MAX_BINDING_FILE_BYTES = 131072;
export const NOTICE_PREFIX = 'agentkit-a2ui/v1:';
export const BINDING_FILE_ENV = 'AGENTKIT_A2UI_BINDING_FILE';
export const TOKEN_ENV = 'AGENTKIT_A2UI_TOKEN';

const SHA256_HEX = /^[0-9a-f]{64}$/;
const SECTION_CLOSE_TAG = '</tekes_a2ui>';

export function sha256Hex(text) {
  return createHash('sha256').update(text, 'utf8').digest('hex');
}

export function validatePrompt(prompt) {
  if (typeof prompt !== 'string') {
    return { ok: false, reason: 'invalid_prompt_type' };
  }
  if (prompt.trim().length === 0) {
    return { ok: false, reason: 'empty_prompt' };
  }
  if (Buffer.byteLength(prompt, 'utf8') > MAX_PROMPT_BYTES) {
    return { ok: false, reason: 'prompt_too_large' };
  }
  if (prompt.includes('\0')) {
    return { ok: false, reason: 'prompt_contains_nul' };
  }
  if (prompt.toLowerCase().includes(SECTION_CLOSE_TAG)) {
    return { ok: false, reason: 'prompt_contains_closing_section_tag' };
  }
  return { ok: true };
}

export async function canonicalPath(filePath) {
  if (typeof filePath !== 'string' || filePath.length === 0) {
    return '';
  }
  try {
    return await realpath(filePath);
  } catch (error) {
    if (error?.code === 'ENOENT') {
      const parent = path.dirname(filePath);
      const base = path.basename(filePath);
      try {
        return path.join(await realpath(parent), base);
      } catch {
        return path.resolve(filePath);
      }
    }
    return path.resolve(filePath);
  }
}

export async function readValidatedBinding(bindingFilePath) {
  if (
    typeof bindingFilePath !== 'string' ||
    bindingFilePath.length === 0 ||
    !path.isAbsolute(bindingFilePath)
  ) {
    return { ok: false, status: 'inactive', reason: 'missing_binding_file' };
  }

  let stat;
  try {
    stat = await lstat(bindingFilePath);
  } catch (error) {
    if (error?.code === 'ENOENT') {
      return { ok: false, status: 'revoked', reason: 'binding_missing' };
    }
    return { ok: false, status: 'invalid', reason: 'binding_stat_failed' };
  }

  if (stat.isSymbolicLink() || !stat.isFile() || stat.size > MAX_BINDING_FILE_BYTES) {
    return { ok: false, status: 'invalid', reason: 'binding_file_unsafe' };
  }

  let parsed;
  try {
    const raw = await readFile(bindingFilePath, 'utf8');
    if (Buffer.byteLength(raw, 'utf8') > MAX_BINDING_FILE_BYTES) {
      return { ok: false, status: 'invalid', reason: 'binding_file_unsafe' };
    }
    parsed = JSON.parse(raw);
  } catch {
    return { ok: false, status: 'invalid', reason: 'binding_parse_failed' };
  }

  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    return { ok: false, status: 'invalid', reason: 'binding_not_object' };
  }
  if (parsed.version !== PROTOCOL_VERSION || parsed.section !== SECTION_NAME) {
    return { ok: false, status: 'invalid', reason: 'binding_version_mismatch' };
  }

  const generation = typeof parsed.generation === 'string' ? parsed.generation : null;
  const sessionId = typeof parsed.sessionId === 'string' ? parsed.sessionId : null;

  if (parsed.revoked === true || parsed.enabled !== true) {
    return {
      ok: false,
      status: 'revoked',
      reason: 'binding_revoked',
      generation,
      sessionId,
    };
  }

  if (!generation || generation.length === 0) {
    return { ok: false, status: 'invalid', reason: 'missing_generation' };
  }
  if (!sessionId || sessionId.length === 0) {
    return { ok: false, status: 'invalid', reason: 'missing_session_id', generation };
  }
  if (typeof parsed.sessionFile !== 'string' || !path.isAbsolute(parsed.sessionFile)) {
    return { ok: false, status: 'invalid', reason: 'invalid_session_file', generation, sessionId };
  }
  if (
    parsed.nativeSessionId === null ||
    parsed.nativeSessionId === undefined ||
    (typeof parsed.nativeSessionId === 'string' && parsed.nativeSessionId.length === 0)
  ) {
    return {
      ok: false,
      status: 'inactive',
      reason: 'native_session_unbound',
      generation,
      sessionId,
    };
  }
  if (typeof parsed.nativeSessionId !== 'string') {
    return {
      ok: false,
      status: 'invalid',
      reason: 'invalid_native_session_id',
      generation,
      sessionId,
    };
  }

  const promptCheck = validatePrompt(parsed.prompt);
  if (!promptCheck.ok) {
    return {
      ok: false,
      status: 'invalid',
      reason: promptCheck.reason,
      generation,
      sessionId,
    };
  }

  if (typeof parsed.promptSha256 !== 'string' || !SHA256_HEX.test(parsed.promptSha256)) {
    return { ok: false, status: 'invalid', reason: 'invalid_prompt_digest', generation, sessionId };
  }
  if (parsed.promptSha256 !== sha256Hex(parsed.prompt)) {
    return { ok: false, status: 'invalid', reason: 'prompt_digest_mismatch', generation, sessionId };
  }

  return {
    ok: true,
    binding: {
      version: parsed.version,
      section: parsed.section,
      enabled: true,
      revoked: false,
      generation,
      sessionId,
      sessionFile: parsed.sessionFile,
      nativeSessionId: parsed.nativeSessionId,
      prompt: parsed.prompt,
      promptSha256: parsed.promptSha256,
    },
  };
}

function isPlainObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function isSessionMatching(actualSessionId, actualSessionFile, binding, actualCanonical, expectedCanonical) {
  return (
    actualSessionId === binding.nativeSessionId &&
    actualCanonical.length > 0 &&
    actualCanonical === expectedCanonical &&
    typeof actualSessionFile === 'string'
  );
}

export function createPiA2uiExtension(options = {}) {
  const env = options.env ?? process.env;
  const onStatus = typeof options.onStatus === 'function' ? options.onStatus : undefined;
  const readBinding =
    typeof options.readBinding === 'function' ? options.readBinding : readValidatedBinding;

  return function piA2uiExtension(pi) {
    const ownedSections = new WeakMap();
    let hookRanForRun = false;
    let hasInitialAgentStarted = false;
    let pendingRun = null;
    let activeRun = null;

    const emitStatus = (ctx, detail) => {
      const payload = {
        status: detail.status,
        reason: detail.reason ?? null,
        phase: detail.phase,
        nativeSessionId: detail.nativeSessionId ?? null,
        generation: detail.generation ?? null,
        promptSha256: detail.promptSha256 ?? null,
      };
      if (onStatus) {
        onStatus(payload);
      }
      const token = env[TOKEN_ENV];
      if (
        typeof token === 'string' &&
        token.length > 0 &&
        typeof ctx?.ui?.notify === 'function'
      ) {
        ctx.ui.notify(NOTICE_PREFIX + JSON.stringify({ token, ...payload }), 'info');
      }
    };

    const clearOwnSection = sections => {
      if (
        isPlainObject(sections) &&
        ownedSections.has(sections) &&
        sections[SECTION_NAME] === ownedSections.get(sections)
      ) {
        delete sections[SECTION_NAME];
        ownedSections.delete(sections);
      }
    };

    const resetRunState = () => {
      hookRanForRun = false;
      hasInitialAgentStarted = false;
      pendingRun = null;
      activeRun = null;
    };

    const reportContinuationIfChanged = async (phase, ctx) => {
      const loaded = await readBinding(env[BINDING_FILE_ENV]);
      if (activeRun) {
        const changed =
          !loaded.ok ||
          loaded.binding.nativeSessionId !== activeRun.sessionId ||
          loaded.binding.generation !== activeRun.generation ||
          loaded.binding.promptSha256 !== activeRun.promptSha256;
        if (changed) {
          emitStatus(ctx, {
            status: 'stale_in_run',
            reason: 'no_hook_refresh_during_continuation',
            phase,
            nativeSessionId: activeRun.sessionId,
            generation: activeRun.generation,
            promptSha256: activeRun.promptSha256,
          });
        }
        return;
      }

      if (loaded.ok) {
        const actualSessionId = ctx?.sessionManager?.getSessionId?.();
        const actualSessionFile = ctx?.sessionManager?.getSessionFile?.();
        const [actualCanonical, expectedCanonical] = await Promise.all([
          canonicalPath(actualSessionFile),
          canonicalPath(loaded.binding.sessionFile),
        ]);
        if (
          isSessionMatching(
            actualSessionId,
            actualSessionFile,
            loaded.binding,
            actualCanonical,
            expectedCanonical,
          )
        ) {
          emitStatus(ctx, {
            status: 'unverified',
            reason: 'no_hook_refresh_during_continuation',
            phase,
            nativeSessionId: actualSessionId,
            generation: loaded.binding.generation,
            promptSha256: loaded.binding.promptSha256,
          });
        }
      }
    };

    pi.on('before_agent_start', async (event, ctx) => {
      hookRanForRun = true;
      hasInitialAgentStarted = false;
      pendingRun = null;

      if (
        !isPlainObject(event) ||
        !isPlainObject(event.systemPromptOptions) ||
        !isPlainObject(event.systemPromptOptions.sections)
      ) {
        emitStatus(ctx, {
          status: 'incompatible',
          reason: 'version_incompatible',
          phase: 'before_agent_start',
        });
        return undefined;
      }

      const optionsObj = event.systemPromptOptions;
      const sections = optionsObj.sections;
      const actualSessionFile = ctx?.sessionManager?.getSessionFile?.();
      const actualSessionId = ctx?.sessionManager?.getSessionId?.();
      const persisted =
        typeof ctx?.sessionManager?.isPersisted === 'function'
          ? ctx.sessionManager.isPersisted()
          : true;

      if (
        !persisted ||
        typeof actualSessionFile !== 'string' ||
        actualSessionFile.length === 0 ||
        typeof actualSessionId !== 'string' ||
        actualSessionId.length === 0
      ) {
        clearOwnSection(sections);
        emitStatus(ctx, {
          status: 'inactive',
          reason: 'no_session',
          phase: 'before_agent_start',
          nativeSessionId:
            typeof actualSessionId === 'string' && actualSessionId.length > 0
              ? actualSessionId
              : null,
        });
        return undefined;
      }

      const loaded = await readBinding(env[BINDING_FILE_ENV]);
      if (!loaded.ok) {
        clearOwnSection(sections);
        emitStatus(ctx, {
          status: loaded.status,
          reason: loaded.reason,
          phase: 'before_agent_start',
          nativeSessionId: actualSessionId,
          generation: loaded.generation ?? null,
        });
        return undefined;
      }

      const { binding } = loaded;
      const [actualCanonical, expectedCanonical] = await Promise.all([
        canonicalPath(actualSessionFile),
        canonicalPath(binding.sessionFile),
      ]);

      if (
        !isSessionMatching(
          actualSessionId,
          actualSessionFile,
          binding,
          actualCanonical,
          expectedCanonical,
        )
      ) {
        clearOwnSection(sections);
        emitStatus(ctx, {
          status: 'inactive',
          reason: 'session_mismatch',
          phase: 'before_agent_start',
          nativeSessionId: actualSessionId,
          generation: binding.generation,
        });
        return undefined;
      }

      if (optionsObj.forceSystemPrompt !== undefined) {
        clearOwnSection(sections);
        emitStatus(ctx, {
          status: 'conflict',
          reason: 'forced_system_prompt',
          phase: 'before_agent_start',
          nativeSessionId: actualSessionId,
          generation: binding.generation,
          promptSha256: binding.promptSha256,
        });
        return undefined;
      }

      if (
        Object.prototype.hasOwnProperty.call(sections, SECTION_NAME) &&
        sections[SECTION_NAME] !== undefined &&
        ownedSections.get(sections) !== sections[SECTION_NAME]
      ) {
        emitStatus(ctx, {
          status: 'conflict',
          reason: 'section_conflict',
          phase: 'before_agent_start',
          nativeSessionId: actualSessionId,
          generation: binding.generation,
          promptSha256: binding.promptSha256,
        });
        return undefined;
      }

      sections[SECTION_NAME] = binding.prompt;
      ownedSections.set(sections, binding.prompt);
      pendingRun = {
        options: optionsObj,
        expectedPrompt: binding.prompt,
        sessionId: actualSessionId,
        sessionFile: actualSessionFile,
        generation: binding.generation,
        promptSha256: binding.promptSha256,
      };
      emitStatus(ctx, {
        status: 'applied',
        reason: null,
        phase: 'before_agent_start',
        nativeSessionId: actualSessionId,
        generation: binding.generation,
        promptSha256: binding.promptSha256,
      });
      return undefined;
    });

    pi.on('agent_start', async (_event, ctx) => {
      if (!hookRanForRun) {
        if (hasInitialAgentStarted) {
          await reportContinuationIfChanged('agent_start', ctx);
          return;
        }
        activeRun = null;
        emitStatus(ctx, {
          status: 'unverified',
          reason: 'hook_not_run',
          phase: 'agent_start',
          nativeSessionId: ctx?.sessionManager?.getSessionId?.() ?? null,
        });
        return;
      }

      hookRanForRun = false;
      hasInitialAgentStarted = true;
      const check = pendingRun;
      pendingRun = null;
      if (!check) {
        activeRun = null;
        return;
      }

      if (check.options.forceSystemPrompt !== undefined) {
        activeRun = null;
        emitStatus(ctx, {
          status: 'conflict',
          reason: 'forced_system_prompt_after_inject',
          phase: 'agent_start',
          nativeSessionId: check.sessionId,
          generation: check.generation,
          promptSha256: check.promptSha256,
        });
        return;
      }

      if (check.options.sections?.[SECTION_NAME] !== check.expectedPrompt) {
        activeRun = null;
        emitStatus(ctx, {
          status: 'conflict',
          reason: 'section_overwritten_after_inject',
          phase: 'agent_start',
          nativeSessionId: check.sessionId,
          generation: check.generation,
          promptSha256: check.promptSha256,
        });
        return;
      }

      const expectedFramed = `<${SECTION_NAME}>\n${check.expectedPrompt}\n</${SECTION_NAME}>`;
      const effectivePrompt =
        typeof ctx?.getSystemPrompt === 'function' ? ctx.getSystemPrompt() : '';
      if (typeof effectivePrompt !== 'string' || !effectivePrompt.includes(expectedFramed)) {
        activeRun = null;
        emitStatus(ctx, {
          status: 'conflict',
          reason: 'section_missing_from_effective_prompt',
          phase: 'agent_start',
          nativeSessionId: check.sessionId,
          generation: check.generation,
          promptSha256: check.promptSha256,
        });
        return;
      }

      activeRun = {
        sessionId: check.sessionId,
        sessionFile: check.sessionFile,
        generation: check.generation,
        promptSha256: check.promptSha256,
      };
      emitStatus(ctx, {
        status: 'verified',
        reason: null,
        phase: 'agent_start',
        nativeSessionId: check.sessionId,
        generation: check.generation,
        promptSha256: check.promptSha256,
      });
    });

    pi.on('turn_start', async (event, ctx) => {
      if (!event || typeof event.turnIndex !== 'number' || event.turnIndex <= 0) {
        return;
      }
      await reportContinuationIfChanged('turn_start', ctx);
    });

    pi.on('agent_settled', resetRunState);
    pi.on('session_start', resetRunState);
    pi.on('session_shutdown', resetRunState);
  };
}

export default createPiA2uiExtension();
