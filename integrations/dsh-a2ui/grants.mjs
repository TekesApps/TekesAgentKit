import { createHash } from 'node:crypto';
import { lstatSync, readFileSync, realpathSync } from 'node:fs';
import { isAbsolute, join, parse, relative, resolve } from 'node:path';

export const PLUGIN_NAME = 'tekes-agentkit-dsh-a2ui';
export const SECTION_NAME = 'tekes-agentkit:a2ui';
export const DEFAULT_SECTION_ORDER = 9950;
export const GRANT_SCHEMA_VERSION = 1;
export const DEFAULT_MAX_INSTRUCTION_BYTES = 32 * 1024;
export const MAX_INSTRUCTION_BYTES_CEILING = 64 * 1024;
export const MAX_GRANT_FILE_BYTES = 96 * 1024;
export const MINIMAL_PRESET_ID = 'minimal';

const MAX_ID_BYTES = 256;
const MAX_METADATA_ID_CHARS = 128;
const RESERVED_SECTION_NAMES = new Set([
  'deployment:persona-prefix',
  'deployment:persona-suffix',
  'harness:identity',
]);
const DEPLOYMENT_ID_RE = /^[A-Za-z0-9._-]+$/;

/**
 * Compute lowercase hexadecimal SHA-256 of UTF-8 text.
 * @param {string} value
 * @returns {string}
 */
export function sha256Hex(value) {
  return createHash('sha256').update(value, 'utf8').digest('hex');
}

/**
 * Derive the grant filename for a DSH session/agent ID without embedding raw IDs in paths.
 * @param {string} agentId
 * @returns {string}
 */
export function grantFilenameForAgent(agentId) {
  if (typeof agentId !== 'string' || agentId.length === 0 || Buffer.byteLength(agentId, 'utf8') > MAX_ID_BYTES) {
    throw new TypeError('agentId must be a non-empty string within 256 UTF-8 bytes');
  }
  return `grant-${sha256Hex(agentId)}.json`;
}

/**
 * Validate and normalize plugin configuration. Omitting `grantsDir` disables injection cleanly.
 * Misconfigured values throw loudly so boot-time `--patch` errors are never silently ignored.
 * @param {object | null | undefined} config
 */
export function normalizePluginConfig(config) {
  if (config == null || typeof config !== 'object' && config !== undefined) {
    if (config == null) {
      return {
        enabled: false,
        sectionName: SECTION_NAME,
        sectionOrder: DEFAULT_SECTION_ORDER,
        maxInstructionBytes: DEFAULT_MAX_INSTRUCTION_BYTES,
        requirePrivatePermissions: true,
      };
    }
    throw new TypeError('plugin config must be an object');
  }
  if (Array.isArray(config)) {
    throw new TypeError('plugin config must be an object');
  }

  const sectionName = config.sectionName === undefined ? SECTION_NAME : config.sectionName;
  if (typeof sectionName !== 'string' || sectionName.length === 0 || sectionName.length > MAX_METADATA_ID_CHARS) {
    throw new TypeError('sectionName must be a non-empty string within 128 characters');
  }
  if (RESERVED_SECTION_NAMES.has(sectionName)) {
    throw new TypeError(`sectionName "${sectionName}" is reserved by DSH`);
  }

  const sectionOrder = config.sectionOrder === undefined ? DEFAULT_SECTION_ORDER : config.sectionOrder;
  if (typeof sectionOrder !== 'number' || !Number.isFinite(sectionOrder)) {
    throw new TypeError('sectionOrder must be a finite number');
  }

  const maxInstructionBytes =
    config.maxInstructionBytes === undefined ? DEFAULT_MAX_INSTRUCTION_BYTES : config.maxInstructionBytes;
  if (
    typeof maxInstructionBytes !== 'number' ||
    !Number.isSafeInteger(maxInstructionBytes) ||
    maxInstructionBytes <= 0 ||
    maxInstructionBytes > MAX_INSTRUCTION_BYTES_CEILING
  ) {
    throw new TypeError(`maxInstructionBytes must be a safe integer in 1..=${MAX_INSTRUCTION_BYTES_CEILING}`);
  }

  const requirePrivatePermissions =
    config.requirePrivatePermissions === undefined ? true : config.requirePrivatePermissions;
  if (typeof requirePrivatePermissions !== 'boolean') {
    throw new TypeError('requirePrivatePermissions must be a boolean');
  }

  if (config.grantsDir === undefined) {
    return {
      enabled: false,
      sectionName,
      sectionOrder,
      maxInstructionBytes,
      requirePrivatePermissions,
    };
  }

  if (typeof config.grantsDir !== 'string' || config.grantsDir.length === 0 || !isAbsolute(config.grantsDir)) {
    throw new TypeError('grantsDir must be a non-empty absolute path');
  }
  const resolvedGrantsDir = resolve(config.grantsDir);
  if (resolvedGrantsDir === parse(resolvedGrantsDir).root) {
    throw new TypeError('grantsDir must not be the filesystem root');
  }

  const deploymentId = config.deploymentId;
  if (
    typeof deploymentId !== 'string' ||
    deploymentId.length === 0 ||
    deploymentId.length > MAX_METADATA_ID_CHARS ||
    !DEPLOYMENT_ID_RE.test(deploymentId)
  ) {
    throw new TypeError('deploymentId must be 1..=128 characters matching [A-Za-z0-9._-]');
  }

  return {
    enabled: true,
    grantsDir: resolvedGrantsDir,
    deploymentId,
    sectionName,
    sectionOrder,
    maxInstructionBytes,
    requirePrivatePermissions,
  };
}

function canonicalOrResolved(targetPath) {
  try {
    return realpathSync(targetPath);
  } catch {
    return resolve(targetPath);
  }
}

/**
 * Return true if `candidatePath` equals or resides inside `basePath`.
 * @param {string} candidatePath
 * @param {string} basePath
 * @returns {boolean}
 */
export function isPathEqualOrInside(candidatePath, basePath) {
  const candidateReal = canonicalOrResolved(candidatePath);
  const baseReal = canonicalOrResolved(basePath);
  const rel = relative(baseReal, candidateReal);
  return rel === '' || (!rel.startsWith('..') && !isAbsolute(rel));
}

/**
 * Read the active preset ID for an agent, preferring the live registry binding over its header.
 * @param {object | undefined} ctx
 * @param {object} agent
 * @returns {string | undefined}
 */
export function resolveActivePreset(ctx, agent) {
  try {
    const presetService = ctx?.get?.('agentPresets');
    if (presetService && typeof presetService.composedPreset === 'function' && agent?.ctx !== undefined) {
      const composed = presetService.composedPreset(agent.ctx);
      if (typeof composed === 'string' && composed.length > 0) {
        return composed;
      }
    }
  } catch {
    // Fall through to durable header inspection; callers still fail closed on unverified expectedPreset.
  }
  const headerPreset = agent?.session?.header?.agentPreset;
  return typeof headerPreset === 'string' && headerPreset.length > 0 ? headerPreset : undefined;
}

function isPlainObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function hasPrivatePermissions(stat) {
  if (process.platform === 'win32') return true;
  return (stat.mode & 0o077) === 0;
}

/**
 * Synchronously resolve the authorized A2UI instruction text for a single DSH prompt assembly.
 * Always fails closed (returns `''`) on missing, diagnostic, subagent, expired, revoked,
 * tampered, workspace-collocated, minimal-preset, or unreadable grant state.
 * @param {object | undefined} context
 * @param {{ config: ReturnType<typeof normalizePluginConfig>, ctx?: object, now?: () => number }} options
 * @returns {string}
 */
export function resolveAuthorizedInstruction(context, options) {
  try {
    const { config, ctx, now = Date.now } = options ?? {};
    if (!config || !config.enabled) return '';
    if (!isPlainObject(context)) return '';

    const agent = context.agent;
    if (!isPlainObject(agent)) return '';
    if (
      typeof agent.id !== 'string' ||
      agent.id.length === 0 ||
      Buffer.byteLength(agent.id, 'utf8') > MAX_ID_BYTES ||
      agent.id.includes('\0')
    ) {
      return '';
    }
    if (context.scope !== agent) return '';

    if (agent.session !== undefined) {
      if (!isPlainObject(agent.session)) return '';
      if (typeof agent.session.id === 'string' && agent.session.id !== agent.id) return '';
      const header = agent.session.header;
      if (header !== undefined) {
        if (!isPlainObject(header)) return '';
        if (header.origin === 'subagent') return '';
        if (typeof header.delegationDepth === 'number' && header.delegationDepth > 0) return '';
      }
    }

    const activePreset = resolveActivePreset(ctx, agent);
    if (activePreset === MINIMAL_PRESET_ID) return '';

    const cwd = agent.session?.header?.cwd;
    if (typeof cwd === 'string' && cwd.length > 0 && isAbsolute(cwd)) {
      if (isPathEqualOrInside(config.grantsDir, cwd)) return '';
    }

    const dirStat = lstatSync(config.grantsDir);
    if (!dirStat.isDirectory() || dirStat.isSymbolicLink()) return '';
    if (config.requirePrivatePermissions && !hasPrivatePermissions(dirStat)) return '';

    const grantPath = join(config.grantsDir, grantFilenameForAgent(agent.id));
    const fileStat = lstatSync(grantPath);
    if (!fileStat.isFile() || fileStat.isSymbolicLink()) return '';
    if (config.requirePrivatePermissions && !hasPrivatePermissions(fileStat)) return '';
    if (fileStat.size <= 0 || fileStat.size > MAX_GRANT_FILE_BYTES) return '';

    const rawText = readFileSync(grantPath, 'utf8');
    if (Buffer.byteLength(rawText, 'utf8') > MAX_GRANT_FILE_BYTES) return '';
    const record = JSON.parse(rawText);
    if (!isPlainObject(record)) return '';

    if (record.schemaVersion !== GRANT_SCHEMA_VERSION) return '';
    if (record.revoked === true) return '';
    if (record.deploymentId !== config.deploymentId) return '';
    if (record.agentId !== agent.id) return '';
    if (
      typeof record.grantId !== 'string' ||
      record.grantId.length === 0 ||
      record.grantId.length > MAX_METADATA_ID_CHARS
    ) {
      return '';
    }
    if (
      typeof record.capabilityGeneration !== 'string' ||
      record.capabilityGeneration.length === 0 ||
      record.capabilityGeneration.length > MAX_METADATA_ID_CHARS
    ) {
      return '';
    }
    if (typeof record.issuedAtMs !== 'number' || !Number.isSafeInteger(record.issuedAtMs) || record.issuedAtMs < 0) {
      return '';
    }
    if (record.expiresAtMs !== undefined && record.expiresAtMs !== null) {
      if (
        typeof record.expiresAtMs !== 'number' ||
        !Number.isSafeInteger(record.expiresAtMs) ||
        record.expiresAtMs <= record.issuedAtMs
      ) {
        return '';
      }
      const currentMs = now();
      if (typeof currentMs !== 'number' || !Number.isFinite(currentMs) || currentMs >= record.expiresAtMs) {
        return '';
      }
    }

    if (record.expectedPreset !== undefined && record.expectedPreset !== null) {
      if (
        typeof record.expectedPreset !== 'string' ||
        record.expectedPreset.length === 0 ||
        record.expectedPreset === MINIMAL_PRESET_ID
      ) {
        return '';
      }
      if (activePreset !== undefined) {
        if (activePreset !== record.expectedPreset) return '';
      } else if (ctx?.get?.('agentPresets') !== undefined) {
        return '';
      }
    }

    if (typeof record.instruction !== 'string' || record.instruction.length === 0 || record.instruction.includes('\0')) {
      return '';
    }
    if (Buffer.byteLength(record.instruction, 'utf8') > config.maxInstructionBytes) return '';
    if (typeof record.instructionSha256 !== 'string' || record.instructionSha256 !== sha256Hex(record.instruction)) {
      return '';
    }

    return record.instruction;
  } catch {
    return '';
  }
}
