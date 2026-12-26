import { resolveDSHRuntimeVersion } from './runtime-version.mjs';
export const name = 'tekes-agentkit-dsh-runtime-probe';
export function registerRuntimeVersionHTTP(ctx, { runtimeEntry = process.argv[1] } = {}) {
  return ctx.webServer.register({ kind: 'exact', path: '/api/agentkit/harness-version', handler(req, res) {
    const admission = ctx.connection.admit(req);
    if ('rejection' in admission) { res.writeHead(admission.rejection); res.end(); return; }
    if (req.method !== 'GET') { res.writeHead(405); res.end(); return; }
    try {
      const evidence = resolveDSHRuntimeVersion(runtimeEntry);
      res.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store' });
      res.end(JSON.stringify(evidence));
    } catch {
      res.writeHead(503, { 'content-type': 'application/json', 'cache-control': 'no-store' });
      res.end(JSON.stringify({ error: 'DSH official runtime version unavailable' }));
    }
  } });
}
export default function apply(ctx) {
  ctx.inject(['connection', 'webServer'], host => {
    // DSH 0.3 moved admission into a separate Cordis service. Inject it
    // before calling admit(); 0.2 hosts only provide connection itself.
    const mount = owner => { owner.effect(() => registerRuntimeVersionHTTP(owner)); };
    if ('authentication' in host.connection) host.inject(['connection.authentication'], mount);
    else mount(host);
  });
}
