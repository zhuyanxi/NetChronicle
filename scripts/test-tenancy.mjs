import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { generateKeyPairSync, sign } from 'node:crypto';
import { once } from 'node:events';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';

const { publicKey, privateKey } = generateKeyPairSync('rsa', { modulusLength: 2048 });
const issuer = 'https://issuer.example';
const audience = 'netchronicle-api';
const encode = value => Buffer.from(JSON.stringify(value)).toString('base64url');
function token(sub, overrides = {}) {
  const header = encode({ alg: 'RS256', kid: 'current' });
  const claims = encode({ sub, iss: issuer, aud: audience, exp: Math.floor(Date.now() / 1000) + 60, ...overrides });
  const content = `${header}.${claims}`;
  return `${content}.${sign('sha256', Buffer.from(content), privateKey).toString('base64url')}`;
}

const dir = await mkdtemp(join(tmpdir(), 'nc-tenants-'));
const settings = join(dir, 'policy.json');
await writeFile(settings, JSON.stringify({ issuer, audience,
  jwks: { keys: [{ ...publicKey.export({ format: 'jwk' }), kid: 'current' }] },
  tenants: { alpha: { alice: 'reader', bob: 'writer' }, beta: { carol: 'admin' } },
}));
const server = spawn(process.argv[2] ?? 'target/debug/netchronicle',
  ['serve', '--no-workers', '--bind', '127.0.0.1:0', '--data-dir', dir],
  { env: { PATH: process.env.PATH, NC_TENANTS_FILE: settings }, stdio: ['ignore', 'pipe', 'inherit'] });
const exited = once(server, 'exit');
const timeout = setTimeout(() => server.kill('SIGKILL'), 30000);
try {
  let origin;
  const lines = createInterface({ input: server.stdout });
  for await (const line of lines) {
    origin = line.match(/listening on (http:\/\/127\.0\.0\.1:\d+)/)?.[1];
    if (origin) break;
  }
  assert.ok(origin);
  const request = async (tenant, jwt, expected, data) => {
    const path = data ? 'entities' : 'stats';
    const response = await fetch(`${origin}/tenants/${tenant}/v1/${path}`, {
      headers: { authorization: `Bearer ${jwt}`, 'content-type': 'application/json' },
      method: data ? 'POST' : 'GET', body: JSON.stringify(data),
    });
    assert.equal(response.status, expected, `${tenant}/${path}`);
    return response.json();
  };
  for (const invalid of [{ exp: 1 }, { iss: 'https://other.example' }, { aud: 'other' }]) {
    await request('alpha', token('alice', invalid), 401);
  }
  await request('beta', token('alice'), 403);
  const data = { entities: [{ kind: 'container', key: 'one', valid_from: 1000, props: {} }] };
  await request('alpha', token('alice'), 403, data);
  await request('alpha', token('bob'), 200, data);
  assert.equal((await request('alpha', token('alice'), 200)).graph.commit_seq, 1);
  assert.equal((await request('beta', token('carol'), 200)).graph.commit_seq, 0);

  const analysis = async (tenant, jwt, expected, path, data) => {
    const response = await fetch(`${origin}/tenants/${tenant}/v1/analysis/${path}`, {
      headers: { authorization: `Bearer ${jwt}`, 'content-type': 'application/json' },
      method: data ? 'POST' : 'GET', body: JSON.stringify(data),
    });
    assert.equal(response.status, expected, `${tenant}/analysis/${path}`);
    return response.json();
  };
  const run = {
    schema: 'netchronicle.run-input/v1',
    header: {
      workspace: 'demo', app: 'shop', run_id: 'load-1', version: '1.0.0', scenario: { id: 'peak' },
      load: {}, window: { from_us: 0, to_us: 600_000_000 },
      sources: [{ id: 'graph', kind: 'manual', reference: 'tenancy test' }],
    },
    services: [{ workload: { namespace: 'shop', service: 'api' }, kind: 'service' }],
    edges: [], metrics: [],
  };
  const pair = { workspace: 'demo', app: 'shop', baseline: { run_id: 'load-1' }, candidate: { run_id: 'load-1' } };
  await analysis('alpha', token('alice', { exp: 1 }), 401, 'apps');
  await analysis('alpha', token('alice'), 403, 'runs', run);
  await analysis('alpha', token('bob'), 200, 'runs', run);
  await analysis('alpha', token('alice'), 403, 'reports', pair);
  const { report } = await analysis('alpha', token('bob'), 200, 'reports', pair);
  const document = `reports/demo/shop/${report.report_id}`;
  assert.equal((await analysis('alpha', token('alice'), 200, document)).report_id, report.report_id);
  await analysis('beta', token('alice'), 403, document);
  await analysis('beta', token('carol'), 404, document);
  await analysis('beta', token('carol'), 404, 'reports', pair);
  assert.deepEqual((await analysis('beta', token('carol'), 200, 'apps')).apps, []);
} finally {
  server.kill('SIGTERM');
  await exited;
  clearTimeout(timeout);
  await rm(dir, { recursive: true, force: true });
}