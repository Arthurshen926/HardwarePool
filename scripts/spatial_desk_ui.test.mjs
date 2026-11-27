import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, readFile, realpath, rm } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath, pathToFileURL } from 'node:url';
import {
  changePlacement, fitDesk, keyboardPlacement, layoutGeometry, meshDevices, place, seedDesk, snapPlacement,
  surfaceKey, transportLabel, workspaceMode,
} from '../apps/desktop/src/lib/spatial-desk.ts';

const a = {node: 'pc', surface: 'main'};
const b = {node: 'phone', surface: 'panel'};
const c = {node: 'laptop', surface: 'screen'};
const surface = (ref, w, h, dpi = 96) => ({surface: ref, width_px: w, height_px: h, dpi});
const base = {id: 'desk', revision: 1, anchor: a, modes: [surface(a, 1600, 900)], placements: []};
const aRect = {x: 0, y: 0, width: 1600, height: 900};
const bRect = {x: 0, y: 0, width: 420, height: 820};
const put = (layout, mode, side, offset = 0, anchor = a) =>
  changePlacement(layout, mode, {anchor, target: mode.surface, side, offset_dip: offset});

test('drag snaps to the closest normalized edge and aligns the target along that edge', () => {
  assert.deepEqual(snapPlacement(aRect, bRect, -200, 430), {side: 'left', offset_dip: 20});
  assert.deepEqual(snapPlacement(aRect, bRect, 1700, -800), {side: 'top', offset_dip: 1490});
  assert.deepEqual(snapPlacement(aRect, bRect, 900, 1210), {side: 'bottom', offset_dip: 690});
  assert.deepEqual(snapPlacement(aRect, bRect, 4000, 1000), {side: 'right', offset_dip: 590});
  assert.deepEqual(place(aRect, 420, 820, 'left', -13), {x: -420, y: -13, width: 420, height: 820});
  assert.deepEqual(place(aRect, 420, 820, 'top', 113), {x: 113, y: -820, width: 420, height: 820});
});

test('keyboard selects a side and Shift+arrows nudge only along the existing edge', () => {
  const p = {side: 'left', offset_dip: 32};
  assert.deepEqual(keyboardPlacement(p, 'ArrowRight', false), {side: 'right', offset_dip: 0});
  assert.deepEqual(keyboardPlacement(p, 'ArrowLeft', false), p);
  assert.deepEqual(keyboardPlacement(p, 'ArrowUp', true), {side: 'left', offset_dip: 8});
  assert.deepEqual(keyboardPlacement(p, 'ArrowDown', true), {side: 'left', offset_dip: 56});
  assert.equal(keyboardPlacement(p, 'ArrowRight', true), undefined);
  assert.equal(keyboardPlacement(p, 'Tab', false), undefined);
});

test('layout permits disjoint edge segments and rejects overlap, no crossing, cycles and physical-only overlap', () => {
  const one = put(base, surface(b, 420, 300), 'left');
  const both = put(one, surface(c, 420, 300), 'left', 300);
  assert.equal(layoutGeometry(both).get(surfaceKey(c)).y, 300);
  assert.throws(() => put(one, surface(c, 420, 300), 'left', 299), /重叠/);
  assert.throws(() => put(one, surface(c, 420, 300), 'right', 900), /共用/);
  assert.throws(() => put(one, surface(c, 420, 300), 'right', Infinity), /无效/);
  assert.throws(() => put(both, surface(b, 420, 300), 'left', 0, b), /分支或环/);
  const dip = put(base, surface(b, 720, 600, 192), 'left');
  assert.equal(layoutGeometry(dip).get(surfaceKey(b)).height, 300);
  assert.throws(() => put(dip, surface(c, 500, 180), 'left', 300), /重叠/);
  assert.deepEqual(one.placements[0].target, b);
});

test('offline placements are kept and the anchor stays centered at desktop and 390px widths', () => {
  const stored = put(base, surface(b, 420, 300), 'left', 164);
  const preview = seedDesk(stored, [surface(c, 860, 480)]);
  assert.equal(preview.placements.find(p => p.target.node === b.node).offset_dip, 164);
  for (const width of [390, 1060]) {
    const height = width === 390 ? 270 : 405;
    const rects = layoutGeometry(preview);
    const {scale, x, y} = fitDesk(rects, aRect, width, height);
    assert.equal(x + aRect.width * scale / 2, width / 2);
    for (const rect of rects.values()) {
      assert.ok(x + rect.x * scale >= 0 && x + (rect.x + rect.width) * scale <= width);
      assert.ok(y + rect.y * scale >= 0 && y + (rect.y + rect.height) * scale <= height);
    }
  }
});

test('platform mode selects distinct workspaces and uses only ready peers for live transport', () => {
  assert.equal(workspaceMode('android_node'), 'android');
  assert.equal(workspaceMode('node_runtime'), 'desktop');
  assert.equal(workspaceMode('browser_mock'), 'browser');
  const snapshot = {nodes: [{id: 'a', platform: 'Windows', online: true}], routes: [
    {state: 'active', source: {nodeId: 'a', capabilityClass: 'speaker'}, sink: {nodeId: 'local'}},
  ], capabilities: []};
  const usb = {bearer: 'USB', rttMicros: 350, plane: 'data'};
  const devices = meshDevices(snapshot, [{nodeId: 'del', displayName: 'revoked', revoked: false}], {peers: [
    {nodeId: 'a', displayName: 'Laptop', state: 'Ready', transport: usb, trustedPersonal: true},
    {nodeId: 'b', displayName: 'Offline', state: 'Idle', transport: usb, trustedPersonal: false},
    {nodeId: 'del', revoked: true},
  ]});
  assert.deepEqual(devices.map(d => [d.name, d.online, d.transport?.bearer]), [['Laptop', true, 'USB'], ['Offline', false, undefined]]);
  assert.deepEqual(devices[0].active, ['speaker']);
  assert.equal(transportLabel(usb), 'USB · 0.35 ms');
  assert.equal(transportLabel({bearer: 'Tailscale', rttMicros: 27_000, plane: 'control'}), 'Tailscale · 27.0 ms · 控制');
  assert.equal(transportLabel({bearer: 'LAN', rttMicros: null, plane: 'data'}), 'LAN');
});

const chrome = [
  process.env.CAPYIO_UI_TEST_BROWSER,
  process.env.ProgramFiles && join(process.env.ProgramFiles, 'Google/Chrome/Application/chrome.exe'),
  process.env['ProgramFiles(x86)'] && join(process.env['ProgramFiles(x86)'], 'Microsoft/Edge/Application/msedge.exe'),
  '/usr/bin/chromium', '/usr/bin/google-chrome', '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
].find(path => path && existsSync(path));

async function until(read) {
  for (let attempt = 0; attempt < 100; attempt++) {
    const result = await read();
    if (result) return result;
    await sleep(100);
  }
  throw Error('Timed out waiting for browser fixture');
}

test('Chromium verifies workspace placement and handheld targets across tablet and phone viewports', {
  skip: !chrome && 'Chromium is required for visual viewport assertions',
  timeout: 35_000,
}, async () => {
  const require = createRequire(new URL('../apps/desktop/package.json', import.meta.url));
  const {createServer} = await import(pathToFileURL(require.resolve('vite')).href);
  const profileRoot = await realpath(tmpdir());
  const profile = await mkdtemp(join(profileRoot, 'capyio-spatial-test-'));
  const bootstrap = `
    import {createApp} from 'vue';
    import Desk from '/src/components/DesktopMeshWorkspace.vue';
    import Hub from '/src/components/AndroidMeshHub.vue';
    import Pad from '/src/components/GamepadSurface.vue';
    import '/src/styles.css';
    const peers = [{id:'phone', name:'Paired Android', platform:'Android', online:true, trusted:true, active:[], capabilities:[]},
      {id:'laptop',name:'Office Windows',platform:'Windows',online:false,trusted:false,active:[],capabilities:[]}];
    const local = {id:'pc',displayName:'This Windows PC',platform:'Windows',online:true};
    const snapshot = {capabilities:[],routes:[]};
    let stored = ${JSON.stringify(base)};
    const api = {getDeskState: async () => ({presets:[],selected:null,layout:stored}),
      saveLayout: async (layout, revision) => {
        window.saved = {layout,revision};
        stored = {...layout,revision:revision+1};
        return stored;
      }};
    const android = location.search.includes('android');
    const onLaunch = (mode, peer) => { window.launch = {mode, peer:peer?.id}; };
    if (location.search.includes('gamepad')) {
      const shell=document.getElementById('fixture');
      shell.className='gamepad-fullscreen';
      const state={simulated:false,pressedButtons:[],dpad:{x:0,y:0},leftStick:{x:0,y:0},rightStick:{x:0,y:0},leftTrigger:0,rightTrigger:0};
      createApp(Pad,{fullscreen:true,state,controller:{peerNodeId:'pc',status:'active',mode:'ds4'},
        motion:{enabled:true,available:true},haptics:{strength:70,available:true,networkActive:true}}).mount(shell);
    } else createApp(android ? Hub : Desk, android ? {peers:[{...peers[1],online:true,trusted:true}],busy:false,error:'',api:{startTouchpadUse:async()=>{}},onLaunch} : {peers:[peers[0]],local,snapshot,api}).mount('#fixture');
  `;
  const fixtureId = 'virtual:capyio-spatial-fixture';
  const server = await createServer({
    root: fileURLToPath(new URL('../apps/desktop', import.meta.url)),
    cacheDir: join(profile, 'vite-cache'),
    server: {port: 0, host: '127.0.0.1', hmr: false},
    plugins: [{
      name: 'capyio-spatial-test',
      resolveId: id => id === fixtureId ? '\0' + fixtureId : undefined,
      load: id => id === '\0' + fixtureId ? bootstrap : undefined,
    }],
    appType: 'custom',
  });
  server.middlewares.use('/__capyio_spatial_fixture', async (req, res) => {
    const html = await server.transformIndexHtml(req.originalUrl, `<!doctype html><meta name="viewport" content="width=device-width, initial-scale=1"><main class="app-shell" id="fixture"></main><script type="module" src="/@id/${fixtureId}"></script>`);
    res.setHeader('Content-Type', 'text/html; charset=utf-8');
    res.end(html);
  });
  let child;
  let socket;
  try {
    await server.listen();
    const root = `http://127.0.0.1:${server.httpServer.address().port}/__capyio_spatial_fixture`;
    child = spawn(chrome, ['--headless=new', '--disable-background-networking', '--no-first-run',
      '--no-default-browser-check', '--disable-gpu', '--remote-debugging-port=0', `--user-data-dir=${profile}`, 'about:blank'],
    {windowsHide: true, stdio: 'ignore'});
    const port = await until(async () => (await readFile(join(profile, 'DevToolsActivePort'), 'utf8').catch(() => '')).split(/\r?\n/)[0]);
    const pages = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
    socket = new WebSocket(pages.find(page => page.type === 'page').webSocketDebuggerUrl);
    await new Promise((resolve, reject) => {
      socket.addEventListener('open', resolve, {once:true});
      socket.addEventListener('error', reject, {once:true});
    });
    let id = 0;
    const send = (method, params = {}) => new Promise((resolve, reject) => {
      const wanted = ++id;
      const receive = ({data}) => {
        const result = JSON.parse(data);
        if (result.id !== wanted) return;
        socket.removeEventListener('message', receive);
        if (result.error) reject(Error(result.error.message));
        else resolve(result.result);
      };
      socket.addEventListener('message', receive);
      socket.send(JSON.stringify({id: wanted, method, params}));
    });
    const evaluate = async expression => {
      const result = await send('Runtime.evaluate', {expression, returnByValue:true});
      if (result.exceptionDetails) throw Error(result.result.description);
      return result.result.value;
    };
    await send('Emulation.setDeviceMetricsOverride', {width:390,height:844,deviceScaleFactor:1,mobile:true});
    await send('Page.navigate', {url:root});
    await until(() => evaluate('!!document.querySelector(".presets")').catch(() => false));
    assert.deepEqual(await evaluate('[innerWidth, document.documentElement.scrollWidth]'), [390, 390]);
    assert.ok(await evaluate('document.querySelector(".desk-columns").getBoundingClientRect().width <= 390'));
    await evaluate('document.querySelector(".canvas-devices button").focus()');
    await send('Input.dispatchKeyEvent', {type:'keyDown',key:'ArrowUp',code:'ArrowUp',windowsVirtualKeyCode:38});
    await send('Input.dispatchKeyEvent', {type:'keyUp',key:'ArrowUp',code:'ArrowUp',windowsVirtualKeyCode:38});
    const saved = await until(() => evaluate('window.saved'));
    assert.equal(saved.revision, 1);
    assert.equal(saved.layout.placements.find(p => p.target.node === 'phone').side, 'top');
    const positions = await evaluate(`(() => {
      const phone = document.querySelector('.desk-screen[aria-label^="Paired Android"]').getBoundingClientRect();
      const host = document.querySelector('.desk-screen.anchor').getBoundingClientRect();
      return {from:{x: phone.x+phone.width/2,y: phone.y+phone.height/2},
        to:{x:host.x+host.width/2,y:host.bottom+phone.height/2+6}};
    })()`);
    await send('Emulation.setTouchEmulationEnabled', {enabled:true, maxTouchPoints:1});
    await send('Input.dispatchTouchEvent', {type:'touchStart', touchPoints:[positions.from]});
    await send('Input.dispatchTouchEvent', {type:'touchMove', touchPoints:[positions.to]});
    await send('Input.dispatchTouchEvent', {type:'touchEnd', touchPoints:[]});
    assert.equal(await evaluate('document.querySelector(".edges [aria-pressed=true]").textContent'), '下');
    const moved = await until(() => evaluate('window.saved?.revision === 2 ? window.saved : null'));
    assert.equal(moved.layout.placements.find(p => p.target.node === 'phone').side, 'bottom');
    await send('Emulation.setDeviceMetricsOverride', {width:1280,height:860,deviceScaleFactor:1,mobile:false});
    assert.ok(await evaluate("document.querySelector('.desk-main').getBoundingClientRect().width > 440 && document.querySelector('.inspector').getBoundingClientRect().width > 440"));
    assert.deepEqual(await evaluate("Array.from(document.querySelectorAll('.capability-card'), c => c.dataset.capability)"),
      ['edge','display','speaker','microphone','camera','touchpad','gamepad']);
    await send('Emulation.setDeviceMetricsOverride', {width:390,height:844,deviceScaleFactor:1,mobile:true});
    await send('Page.navigate', {url:root+'?android'});
    await until(() => evaluate('!!document.querySelector(".android-hub")').catch(() => false));
    assert.deepEqual(await evaluate('[innerWidth, document.documentElement.scrollWidth]'), [390, 390]);
    assert.equal(await evaluate('document.querySelectorAll(".desk-canvas").length'), 0);
    assert.ok(await evaluate('[...document.querySelectorAll(".hub-tools button,.hub-device button")].every(b => b.getBoundingClientRect().height >= 44)'));
    await evaluate('document.querySelector(".hub-tools button").click()');
    assert.deepEqual(await evaluate('window.launch'), {mode:'touchpad',peer:'laptop'});
    await evaluate('[...document.querySelectorAll(".hub-device-actions button")].find(b => b.textContent === "用作电脑摄像头").click()');
    assert.deepEqual(await evaluate('window.launch'), {mode:'camera', peer:'laptop'});
    await send('Page.navigate', {url:root+'?gamepad'});
    await until(() => evaluate('!!document.querySelector(".gamepad-surface--fullscreen")').catch(() => false));
    for (const [width,height,density] of [[3040,1904,1],[1520,952,2],[844,390,2],[740,360,2],[390,844,2]]) {
      await send('Emulation.setDeviceMetricsOverride', {width,height,deviceScaleFactor:density,mobile:true});
      const geometry = await evaluate(`(() => {
        const surface = document.querySelector('.gamepad-surface');
        const rect = el => el.getBoundingClientRect().toJSON();
        return {width:surface.clientWidth, scroll:surface.scrollWidth, height:surface.clientHeight, scrollHeight:surface.scrollHeight,
          bar:rect(surface.querySelector('.layout-toolbar')),
          keys:Object.fromEntries([...surface.querySelectorAll('[data-layout]')]
            .map(el=>[el.dataset.layout,rect(el)]))};
      })()`);
      const {bar,keys}=geometry;
      assert.equal(geometry.width,geometry.scroll, 'horizontal overflow at '+width);
      assert.ok(geometry.scrollHeight<=geometry.height+1, 'vertical overflow at '+width+': '+JSON.stringify([geometry.scrollHeight,bar,keys.shoulders,keys.right]));
      for (const id of ['l1','l2','r1','r2']) {
        assert.ok(keys[id].width>=110 && keys[id].height>=62, id+' shoulder target at '+width);
        assert.ok(keys[id].top>=bar.bottom, id+' under the toolbar at '+width+': '+JSON.stringify([keys[id], bar]));
      }
      assert.ok(keys.l2.bottom<=keys.l1.top && keys.r2.bottom<=keys.r1.top);
      assert.ok(keys.left.right<=keys.right.left);
      const targets=['l1','l2','r1','r2','ls','rs','l3','r3','dpad','north','west','east','south','select','guide','start'];
      for (const [index,id] of targets.entries()) {
        const r=keys[id];
        assert.ok(r.left>=0 && r.right<=width+1 && r.top>=0 && r.bottom<=height+1, id+' out of bounds at '+width);
        for (const other of targets.slice(index+1)) {
          const q=keys[other];
          assert.ok(r.right<=q.left || q.right<=r.left || r.bottom<=q.top || q.bottom<=r.top,
            id+' overlaps '+other+' at '+width);
        }
      }
      if(width>=1500){
        assert.ok(keys.dpad.width>=192 && keys.ls.width>=168 && keys.rs.width>=168);
        for(const id of ['north','west','east','south'])assert.ok(keys[id].width>=68 && keys[id].width<=92);
      }
    }
  } finally {
    socket?.close();
    if (child && child.exitCode === null && child.signalCode === null) {
      const done = new Promise(resolve => child.once('exit', resolve));
      child.kill();
      await done;
    }
    await server.close();
    const resolvedProfile = await realpath(profile);
    assert.equal(dirname(resolvedProfile), profileRoot);
    assert.match(basename(resolvedProfile), /^capyio-spatial-test-[a-z0-9]+$/i);
    await rm(resolvedProfile, {recursive:true, force:true, maxRetries:8, retryDelay:250});
  }
});
