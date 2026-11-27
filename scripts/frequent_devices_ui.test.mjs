import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { fileURLToPath, pathToFileURL } from 'node:url';

const require = createRequire(new URL('../apps/desktop/package.json', import.meta.url));
const { createServer } = await import(pathToFileURL(require.resolve('vite')).href);
const { createSSRApp } = require('vue');
const { renderToString } = require('vue/server-renderer');

test('frequent devices present progress, offline causes and a device-specific retry', async () => {
  const server = await createServer({
    root: fileURLToPath(new URL('../apps/desktop', import.meta.url)),
    server: { middlewareMode: true, hmr: false },
    appType: 'custom',
  });
  try {
    const { createCapyIOApi } = await server.ssrLoadModule('/src/lib/api.ts');
    const commands = [];
    let status = {revision: 3, autoConnect: true, peers: [
      {nodeId: 'online', state:'Ready', trustedPersonal:false}, {nodeId: 'failed', state:'Backoff', trustedPersonal:true},
    ]};
    globalThis.window = {CapyIOAndroid: {meshStatus: () => JSON.stringify(status),
      meshCommand: input => {commands.push(JSON.parse(input)); return '{}';}}};
    const api = createCapyIOApi();
    assert.deepEqual(await api.getMeshStatus(), status);
    await api.connectPairedPeerAt('failed','192.0.2.12',43193);
    await api.setPeerTrustedPersonal('online',3,true);
    await api.disconnectPeer('failed');
    assert.deepEqual(commands, [
      {action:'connect',nodeId:'failed',host:'192.0.2.12',port:43193},
      {action:'trust',nodeId:'online',expectedRevision:3,trustedPersonal:true}, {action:'disconnect',nodeId:'failed'},
    ]);
    status = {storeState:'RePairRequired'};
    await assert.rejects(api.getMeshStatus(),/RePairRequired/);
    await api.resetV2Pairing();
    assert.deepEqual(commands.at(-1),{action:'reset'});
    const { default: Panel } = await server.ssrLoadModule('/src/components/FrequentDevices.vue');
    const peers = [
      { nodeId: 'online', displayName: 'Connected', revoked: false },
      { nodeId: 'failed', displayName: 'Unreachable', revoked: false },
      { nodeId: 'unknown', displayName: 'Missing address', revoked: false },
    ];
    const props = {
      peers, connected: new Set(['online']), endpoints: new Set(['online', 'failed']),
      disconnected: new Set(), previouslyConnected: new Set(),
      failures: new Map([['failed', '目标端口拒绝连接']]), attention: new Map(),
      busyPeer: null, busy: false, waitingPeer: '', error: '',
    };
    const render = overrides => renderToString(createSSRApp(Panel, { ...props, ...overrides }));
    const html = await render({});
    assert.match(html, /已连接 · 资源目录已同步/);
    assert.match(html, /上次连接失败/);
    assert.match(html, /目标端口拒绝连接/);
    assert.match(html, /暂无可用连接地址/);
    assert.equal(html.match(/重试此设备/g)?.length, 1);
    assert.doesNotMatch(html, /开始使用|启动音频/);
    const mesh = await render({ meshPeers: [
      {nodeId: 'online', state: 'Ready'}, {nodeId: 'failed', state: 'Backoff'}, {nodeId: 'unknown', state: 'Dialing'},
    ] });
    assert.match(mesh, /已连接 · 资源目录已同步/);
    assert.match(mesh, /连接中断 · 等待重试/);
    assert.match(mesh, /正在连接/);
    assert.equal(mesh.match(/重试此设备/g)?.length, 2);
    const connecting = await render({ busyPeer: 'failed', busy: true });
    assert.match(connecting, /正在验证身份并同步资源目录/);
    assert.match(connecting, /disabled[^>]*>重试此设备/);
    assert.match(await render({ error: '存储不可用' }), /重新读取/);
  } finally { delete globalThis.window; await server.close(); }
});
