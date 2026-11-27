// @vitest-environment happy-dom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { flushPromises, mount } from '@vue/test-utils';
import { nextTick } from 'vue';
import Hub from './components/AndroidMeshHub.vue';
import Inspector from './components/DeviceInspector.vue';
import Workspace from './components/DesktopMeshWorkspace.vue';
import Surface from './components/TouchpadSurface.vue';
import GamepadSurface from './components/GamepadSurface.vue';
import App from './App.vue';
import { BrowserMockCapyIOApi } from './lib/mock';
import { createCapyIOApi } from './lib/api';

vi.mock('./lib/api', () => ({createCapyIOApi:vi.fn()}));
vi.mock('@tauri-apps/api/event',()=>({listen:async()=>()=>{}}));
const wrappers=[];
const render=(component,options)=>{const w=mount(component,options);wrappers.push(w);return w;};
const button=(w,text)=>w.findAll('button').find(b=>b.text()===text);
const platform=(id,platform,online=true)=>({id,name:id,platform,online,trusted:true,active:[],capabilities:[]});
const pc=platform('office','Windows'), tablet=platform('tablet','Android');
const kinds=['keyboard','pointer','display','speaker','microphone','camera','gamepad','touchpad'];
const caps=kinds.map(kind=>({id:kind,nodeId:'tablet',displayName:kind,capabilityClass:kind,local:false,simulated:false,ports:[],availability:'available'}));
const device={...tablet,capabilities:caps};
const route=(kind)=>({id:kind+'-route',source:{nodeId:'tablet',capabilityClass:kind},sink:{nodeId:'pc',capabilityClass:kind},
  sourceCapabilityId:kind,sinkCapabilityId:'sink',active:true,authorization:'authorized',state:'active'});
const mix={defaultInput:false,codingMode:'auto',gain:1,muted:false,rms:0.25,peak:0.75,listen:false,defaultOutput:false,quality:'无损 PCM 48kHz'};
function apis(){
  const api={getDisplayPeers:vi.fn(async()=>[{nodeId:'tablet',modes:[{width:3040,height:1904,refreshMillihertz:120000}]}]),
    getDisplayUse:vi.fn(async()=>({routes:[]})),startDisplayUse:vi.fn(),stopDisplayUse:vi.fn(),
    virtualAudioStatus:vi.fn(async()=>mix), changeVirtualAudio:vi.fn(),startAudioUse:vi.fn(),startHubAudio:vi.fn(),stopHubAudio:vi.fn(),
    setRemoteCapabilityUse:vi.fn(),getCameraPreview:vi.fn(async()=>({active:true,sequence:5,width:2,height:2,dataUrl:'data:image/bmp;base64,Qk0='})),
    getControllerUse:vi.fn(async()=>null),startControllerUse:vi.fn(),stopControllerUse:vi.fn(),getAudioUses:vi.fn(async()=>[]),
    startTouchpadUse:vi.fn(),stopTouchpadUse:vi.fn()};
  const desk={getEdgePreferences:vi.fn(async()=>({clipboard_sync_enabled:false,corner_px:24,dwell_ms:0,lock_with_l:false})),setEdgeFlow:vi.fn()};
  return {api,desk};
}
async function inspect(routes=[]){
  const {api,desk}=apis();
  const w=render(Inspector,{props:{device,local:false,options:[],api:desk,displayApi:api,meshBusy:false,routes}});
  await flushPromises();
  return {api,desk,w,card:k=>w.get('[data-capability="'+k+'"]')};
}
beforeEach(()=>{vi.useFakeTimers();localStorage.clear();});
afterEach(()=>{for(const w of wrappers.splice(0))w.unmount();vi.useRealTimers();vi.clearAllMocks();});

describe('Android Hub accessibility readiness', () => {
  it('updates from enabled but unbound to ready when the endpoint starts', async () => {
    const api = {
      accessibilityKvmState: vi.fn(async () => 'unbound'),
      accessibilityKvmEnabled: vi.fn(async () => true),
      openAccessibilitySettings: vi.fn(),
    };
    const hub = render(Hub, {props:{api, peers:[], busy:false, error:''}});
    await flushPromises();
    const warning = hub.get('.hub-kvm-warning');
    expect(warning.text()).toContain('系统尚未挂载');
    expect(hub.text()).not.toContain('已就绪');
    await warning.trigger('click');
    expect(api.openAccessibilitySettings).toHaveBeenCalledOnce();

    api.accessibilityKvmState.mockResolvedValue('ready');
    window.dispatchEvent(new Event('capyio-kvm-state'));
    await flushPromises();
    expect(hub.get('.hub-path[data-online="true"]').text()).toBe('无障碍穿屏键鼠 · 已就绪');
    expect(api.accessibilityKvmEnabled).not.toHaveBeenCalled();
  });

  it.each([true, false])('offers settings in the disabled state (legacy bridge: %s)', async legacy => {
    const api = {
      ...(legacy ? {accessibilityKvmEnabled: async () => false} : {accessibilityKvmState: async () => 'disabled'}),
      openAccessibilitySettings: vi.fn(),
    };
    const hub = render(Hub, {props:{api, peers:[], busy:false, error:''}});
    await flushPromises();
    await button(hub, '无障碍穿屏键鼠：未启用 · 打开设置').trigger('click');
    expect(api.openAccessibilitySettings).toHaveBeenCalledOnce();
  });
});

describe('空间桌面',()=>{
  it('selects the trusted online tablet and recovers after it disappears',async()=>{
    const offline=platform('old','Windows',false), local={id:'pc',displayName:'PC',platform:'windows',online:true};
    const w=render(Workspace,{props:{local,peers:[],snapshot:{capabilities:[],routes:[]},api:{getDeskState:async()=>({presets:[],selected:null,layout:null})}},
      global:{stubs:{SpatialDeskCanvas:true,WorkstationPresetsBar:true}}});
    await w.setProps({peers:[offline,tablet]});
    expect(w.get('.inspector h2').text()).toBe('tablet');
    await w.setProps({peers:[offline]});
    expect(w.get('.inspector h2').text()).toBe('old');
  });
  it('shows the seven capability cards and starts peer-specific Windows routes',async()=>{
    const {w,card,api,desk}=await inspect();
    expect(w.findAll('[data-capability]').map(c=>c.attributes('data-capability'))).toEqual([
      'edge','display','speaker','microphone','camera','touchpad','gamepad',
    ]);
    expect(card('touchpad').text()).toContain('触控板手势设置');
    expect(card('touchpad').text()).not.toContain('投影模式');
    expect(card('gamepad').text()).not.toContain('触控板');
    await button(card('edge'),'开启穿屏键鼠').trigger('click');
    expect(desk.setEdgeFlow).toHaveBeenCalledWith('tablet',true);
    await button(card('display'),'开启扩展屏幕').trigger('click');
    expect(api.startDisplayUse).toHaveBeenCalledWith('tablet',expect.objectContaining({automatic:true,mirror:false}));
    expect(card('display').text()).toContain('120Hz');
    await card('speaker').get('input[type=checkbox]').setValue(true);
    await button(card('speaker'),'使用平板扬声器').trigger('click');
    expect(api.startHubAudio).toHaveBeenCalledWith('tablet','speaker',{mode:'virtual',default_output:true});
    await button(card('microphone'),'使用平板麦克风').trigger('click');
    expect(api.startAudioUse).toHaveBeenCalledWith('tablet','microphone');
    await button(card('camera'),'使用平板摄像头').trigger('click');
    expect(api.setRemoteCapabilityUse).toHaveBeenCalledWith('tablet','camera',true);
    await button(card('touchpad'),'开启触控板').trigger('click');
    expect(api.setRemoteCapabilityUse).toHaveBeenCalledWith('tablet','touchpad',true);
  });
  it.each([
    ['edge','开启穿屏键鼠','setEdgeFlow'],['display','开启扩展屏幕','startDisplayUse'],
    ['speaker','使用平板扬声器','startHubAudio'],['microphone','使用平板麦克风','startAudioUse'],
    ['camera','使用平板摄像头','setRemoteCapabilityUse'],['touchpad','开启触控板','setRemoteCapabilityUse'],
    ['gamepad','开启手柄','startControllerUse'],
  ])('displays the %s adapter failure in its own card',async(kind,title,method)=>{
    const {api,desk,card,w}=await inspect();
    (api[method]??desk[method]).mockRejectedValueOnce(Error('adapter test detail'));
    await button(card(kind),title).trigger('click');await flushPromises();
    expect(card(kind).get('[role=alert]').text()).toContain('adapter test detail');
    expect(w.findAll('[role=alert]')).toHaveLength(1);
  });
  it('changes live default output and mic listen, shows levels, and stops the exact route',async()=>{
    const {api,card}=await inspect([route('speaker'),route('microphone')]);
    await card('speaker').get('input[type=checkbox]').setValue(true);
    expect(api.changeVirtualAudio).toHaveBeenCalledWith('speaker-route',{defaultOutput:true});
    const [useDefault,listen]=card('microphone').findAll('input[type=checkbox]');
    await useDefault.setValue(true);await flushPromises();
    expect(api.changeVirtualAudio).toHaveBeenCalledWith('microphone-route',{defaultInput:true});
    await listen.setValue(true);await flushPromises();
    expect(api.changeVirtualAudio).toHaveBeenCalledWith('microphone-route',{listen:true});
    expect(card('microphone').findAll('meter').map(m=>m.element.value)).toEqual([0.25,0.75]);
    await button(card('microphone'),'断开麦克风').trigger('click');
    expect(api.stopHubAudio).toHaveBeenCalledWith('microphone-route');
  });
  it('applies the microphone default intent to its own start and clears it after stop',async()=>{
    const {api,w,card}=await inspect();
    const mic=card('microphone'), pref=mic.get('input');
    await pref.setValue(true);
    expect(pref.element.checked).toBe(true);
    expect(api.changeVirtualAudio).not.toHaveBeenCalled();
    await button(mic,'使用平板麦克风').trigger('click');
    expect(api.startHubAudio).toHaveBeenCalledWith('tablet','microphone',{mode:'virtual_input',default_input:true});
    api.virtualAudioStatus.mockResolvedValue({...mix,defaultInput:true});
    await w.setProps({routes:[route('microphone')]});await flushPromises();
    expect(pref.element.checked).toBe(true);
    await button(mic,'断开麦克风').trigger('click');
    expect(api.stopHubAudio).toHaveBeenCalledWith('microphone-route');
    await w.setProps({routes:[]});await flushPromises();
    expect(pref.element.checked).toBe(false);
    expect(mic.findAll('meter').every(m=>m.element.value===0)).toBe(true);
  });
  it('changes each coding mode on the speaker route only',async()=>{
    const {api,card}=await inspect([route('speaker'),route('microphone')]);
    const select=card('speaker').get('select');
    expect(select.findAll('option').map(o=>o.text())).toEqual([
      '自动稳流 (Tailscale 用 Opus · 局域网 PCM)','Hi-Fi Opus 256k + FEC (抗卡顿)','强制无损 PCM (1,536 kbps)',
    ]);
    for(const codingMode of ['opus','pcm','auto']){
      api.virtualAudioStatus.mockResolvedValue({...mix,codingMode});
      await select.setValue(codingMode);await flushPromises();
      expect(api.changeVirtualAudio).toHaveBeenLastCalledWith('speaker-route',{codingMode});
    }
    expect(card('microphone').find('select').exists()).toBe(false);
  });
  it('defaults to DS4 and follows live projection mode, samples and scoped failures',async()=>{
    const {api,w,card}=await inspect();
    const pad=card('gamepad');
    expect(pad.get('select').element.value).toBe('ds4');
    await button(pad,'开启手柄').trigger('click');await flushPromises();
    expect(api.startControllerUse).toHaveBeenCalledWith('tablet','ds4');
    api.getControllerUse.mockResolvedValue({peerNodeId:'tablet',mode:'xbox360',status:'active',telemetry:{
      sequence:65,ageMs:3,buttons:1,left:[1,2],right:[3,4],triggers:[0,4],gyro:[1,2,3],accel:[4,5,6],motors:[32,96],
    }});
    await vi.advanceTimersByTimeAsync(250);
    expect(pad.get('select').element.value).toBe('xbox360');
    expect(pad.get('select').element.disabled).toBe(true);
    for(const value of ['1.00, 2.00, 3.00','4.00, 5.00, 6.00','32, 96']) expect(pad.text()).toContain(value);
    await w.setProps({routes:[{...route('touchpad'),state:'failed',error:'触控板已断开'}]});
    expect(card('touchpad').get('[role=alert]').text()).toContain('触控板已断开');
    expect(pad.find('[role=alert]').exists()).toBe(false);
  });
  it('shows a rejected default-device change and keeps the observed setting',async()=>{
    const {api,card}=await inspect([route('speaker')]);
    api.changeVirtualAudio.mockRejectedValueOnce(Error('Windows endpoint access denied'));
    const toggle=card('speaker').get('input[type=checkbox]');
    await toggle.setValue(true);await flushPromises();
    expect(toggle.element.checked).toBe(false);
    expect(card('speaker').get('[role=alert]').text()).toContain('Windows endpoint access denied');
  });
  it('polls only an active camera and discards a late preview after disconnect',async()=>{
    const {api,w,card}=await inspect();
    expect(api.getCameraPreview).not.toHaveBeenCalled();
    await w.setProps({routes:[route('camera')]});await flushPromises();
    expect(card('camera').get('img').attributes('src')).toContain('data:image/bmp');
    let finish;api.getCameraPreview.mockImplementationOnce(()=>new Promise(resolve=>{finish=resolve;}));
    await vi.advanceTimersByTimeAsync(201);
    await w.setProps({device:{...device,online:false}});
    finish({active:true,dataUrl:'stale'});await flushPromises();await vi.advanceTimersByTimeAsync(601);
    expect(card('camera').find('img').exists()).toBe(false);
    expect(api.getCameraPreview).toHaveBeenCalledTimes(2);
  });
  it('opens the Windows remote view without the legacy promo or audio panel',async()=>{
    localStorage.setItem('capyio.home-view','remote');
    const api=new BrowserMockCapyIOApi(), snap=await api.getSnapshot();
    api.getSnapshot=async()=>({...snap,backendMode:'node_runtime',nodes:[{id:'pc',displayName:'PC',platform:'Windows',online:true,local:true}]});
    api.workstation={getDeskState:async()=>({presets:[],layout:null})};
    createCapyIOApi.mockReturnValue(api);
    const w=render(App,{shallow:true});await flushPromises();
    expect(w.findComponent(Workspace).exists()).toBe(true);
    expect(w.find('audio-use-panel-stub').exists()).toBe(false);
    expect(w.text()).not.toContain('探索更多可能');
    expect(w.text()).not.toContain('capyio-ptp-adb-lab');
  });
});

describe('Android 设备中枢',()=>{
  it('opens the Hub and starts touchpad use when Android WebView storage is disabled',async()=>{
    vi.stubGlobal('localStorage',null);
    try {
      const {api}=apis();
      const w=render(Hub,{props:{api,peers:[pc],busy:false,error:''}});
      expect(w.text()).toContain('用作电脑摄像头');
      await button(w,'触控板').trigger('click');
      await flushPromises();
      expect(api.startTouchpadUse).toHaveBeenCalledWith(pc.id);
      expect(w.emitted('launch')[0]).toEqual(['touchpad',pc]);
    } finally {
      vi.unstubAllGlobals();
    }
  });
  it.each([['触控板','startTouchpadUse','touchpad'],['手柄与体感','startControllerUse','gamepad'],['扩展副屏','startDisplayUse','display']])
    ('%s connects to the selected personal PC in one tap',async(label,method,mode)=>{
      const {api}=apis();const w=render(Hub,{props:{api,peers:[pc,{...pc,id:'pc2'}],busy:false,error:''}});
      await w.get('select').setValue('pc2');
      await button(w,label).trigger('click');await flushPromises();
      expect(api[method].mock.calls[0][0]).toBe('pc2');
      if(mode==='gamepad')expect(api.startControllerUse).toHaveBeenCalledWith('pc2','ds4');
      expect(w.emitted('launch')[0]).toEqual([mode,expect.objectContaining({id:'pc2'})]);
      expect(w.text()).toContain('用作电脑摄像头');
      expect(w.text()).not.toContain('省电相机');
    });
  it('rejects offline and untrusted targets without opening capture',async()=>{
    const {api}=apis();const w=render(Hub,{props:{api,peers:[{...pc,trusted:false}],busy:false,error:''}});
    await button(w,'触控板').trigger('click');expect(api.startTouchpadUse).not.toHaveBeenCalled();
    expect(w.get('[role=alert]').text()).toContain('个人设备');
  });
  it('stops the Android bridge and returns to the hub when the surface exits',async()=>{
    localStorage.setItem('capyio.home-view','remote');
    const api=new BrowserMockCapyIOApi(), snap=await api.getSnapshot();
    api.getSnapshot=async()=>({...snap,backendMode:'android_node',nodes:[{id:'tablet',displayName:'Tablet',platform:'Android',online:true,local:true}]});
    api.stopTouchpadUse=vi.fn(async()=>{});
    api.getTouchpadState=vi.fn(async()=>({status:'idle',sequence:0,contacts:[]}));
    createCapyIOApi.mockReturnValue(api);
    const w=render(App,{shallow:true, global:{stubs:{TouchpadSurface:false}}});await flushPromises();
    api.getTouchpadState.mockResolvedValue({status:'active',sequence:1,contacts:[]});
    w.getComponent(Hub).vm.$emit('launch','touchpad',pc);
    await vi.advanceTimersByTimeAsync(501);await flushPromises();
    await button(w,'退出触控板').trigger('click');await flushPromises();
    expect(api.stopTouchpadUse).toHaveBeenCalledOnce();
    expect(w.findComponent(Hub).exists()).toBe(true);
  });
  it('switches projection after stopping the old route, toggles live motion and exits to the hub',async()=>{
    localStorage.setItem('capyio.home-view','remote');
    const api=new BrowserMockCapyIOApi(), snap=await api.getSnapshot();
    const state=await api.getGamepadState();
    state.androidInput.status='connected';
    let controller={peerNodeId:pc.id,mode:'ds4',status:'active'};
    let motion=true;
    api.getSnapshot=async()=>({...snap,backendMode:'android_node',nodes:[{id:'tablet',platform:'Android',local:true,online:true}]});
    api.getGamepadState=async()=>state;
    api.updateGamepadState=vi.fn(async()=>state);
    api.getControllerUse=async()=>controller;
    api.getGamepadMotionSettings=async()=>({enabled:motion,available:motion,independentActive:false,deadzone:0,gyroPercent:100});
    api.setGamepadMotionEnabled=vi.fn(async value=>{motion=value;});
    api.getHapticsSettings=async()=>({strength:70,available:true,networkActive:true,rumbleCount:0});
    api.stopControllerUse=vi.fn(async()=>{controller=null;});
    api.startControllerUse=vi.fn(async(peer,mode)=>{
      expect(controller).toBeNull();
      controller={peerNodeId:peer,mode,status:'active'};
    });
    createCapyIOApi.mockReturnValue(api);
    const w=render(App,{shallow:true,global:{stubs:{GamepadSurface:false}}});await flushPromises();
    w.getComponent(Hub).vm.$emit('launch','gamepad',pc);await flushPromises();
    const pad=w.getComponent(GamepadSurface);
    expect(pad.findAll('[data-mode]').map(b=>b.attributes('data-mode'))).toEqual(['ds4','xbox360','dsu']);
    expect(pad.get('[data-mode=ds4]').attributes('aria-pressed')).toBe('true');
    await pad.get('[data-mode=ds4]').trigger('click');await flushPromises();
    expect(api.stopControllerUse).not.toHaveBeenCalled();
    api.stopControllerUse.mockRejectedValueOnce(Error('停止失败'));
    await pad.get('[data-mode=dsu]').trigger('click');await flushPromises();
    expect(api.startControllerUse).not.toHaveBeenCalled();
    expect(pad.get('[role=alert]').text()).toContain('停止失败');
    for(const mode of ['xbox360','dsu','ds4']){
      await pad.get('[data-mode='+mode+']').trigger('click');await flushPromises();
      expect(api.startControllerUse).toHaveBeenLastCalledWith(pc.id,mode);
      expect(pad.get('[data-mode='+mode+']').attributes('aria-pressed')).toBe('true');
    }
    await pad.get('.motion-toggle input').setValue(false);await flushPromises();
    expect(api.setGamepadMotionEnabled).toHaveBeenCalledWith(false);
    expect(pad.get('.connection-status').text()).toContain('体感已暂停');
    api.startControllerUse.mockRejectedValueOnce(Error('对端离线'));
    await pad.get('[data-mode=dsu]').trigger('click');await flushPromises();
    expect(controller).toBeNull();
    expect(pad.get('[role=alert]').text()).toContain('对端离线');
    await pad.get('[data-mode=ds4]').trigger('click');await flushPromises();
    api.updateGamepadState.mockClear();
    let finishStop;
    api.stopControllerUse.mockImplementationOnce(()=>new Promise(resolve=>{
      expect(api.updateGamepadState).toHaveBeenLastCalledWith({kind:'reset'});
      finishStop=()=>{controller=null;resolve();};
    }));
    await pad.get('[data-mode=xbox360]').trigger('click');await flushPromises();
    expect(pad.get('[data-mode=dsu]').element.disabled).toBe(true);
    expect(button(pad,'退出手柄').element.disabled).toBe(true);
    const starts=api.startControllerUse.mock.calls.length;
    await pad.get('[data-mode=dsu]').trigger('click');
    expect(api.startControllerUse).toHaveBeenCalledTimes(starts);
    finishStop();await flushPromises();
    expect(controller.mode).toBe('xbox360');
    await button(pad,'退出手柄').trigger('click');await flushPromises();
    expect(controller).toBeNull();
    expect(w.findComponent(Hub).exists()).toBe(true);
  });
  it('captures simultaneous presses, slides diagonally and releases canceled controls without extra taps',async()=>{
    const api=new BrowserMockCapyIOApi(), state=await api.getGamepadState();
    createCapyIOApi.mockReturnValue(api);
    const tap=vi.fn();
    vi.stubGlobal('CapyIOAndroid',{performTouchpadHaptic:tap});
    try {
      const pad=render(GamepadSurface,{props:{state,fullscreen:true,haptics:{available:true,strength:70,rumbleCount:0,networkActive:true},
        controller:{peerNodeId:pc.id,mode:'ds4',status:'active'}}});
      for(const key of ['shoulders','l1','l2','r1','r2','left','dpad','ls','l3','right','north','west','east','south','rs','r3','center','select','guide','start']){
        expect(pad.get('[data-layout='+key+']').exists()).toBe(true);
      }
      const face=pad.get('[data-layout=north]'), dpad=pad.get('.dpad');
      face.element.setPointerCapture=vi.fn();dpad.element.setPointerCapture=vi.fn();
      dpad.element.getBoundingClientRect=()=>({left:0,top:0,width:200,height:200});
      const last=()=>pad.emitted('update').at(-1)[0];
      await face.trigger('pointerdown',{pointerId:1});
      expect(last()).toEqual({kind:'button',button:'north',pressed:true});
      await dpad.trigger('pointerdown',{pointerId:2,clientX:195,clientY:100});
      expect(last()).toEqual({kind:'dpad',x:1,y:0});
      await dpad.trigger('pointermove',{pointerId:2,clientX:180,clientY:20});
      expect(last()).toEqual({kind:'dpad',x:1,y:1});
      await face.trigger('lostpointercapture',{pointerId:1});
      expect(last()).toEqual({kind:'button',button:'north',pressed:false});
      await dpad.trigger('pointercancel',{pointerId:2});
      expect(last()).toEqual({kind:'dpad',x:0,y:0});
      expect(tap.mock.calls).toEqual([['tap'],['tap']]);
      await pad.setProps({haptics:{...pad.props('haptics'),rumbleCount:1}});
      expect(pad.get('.connection-status').classes()).toContain('pulsing');
      await vi.advanceTimersByTimeAsync(651);
      expect(pad.get('.connection-status').classes()).not.toContain('pulsing');
      await button(pad,'调整布局').trigger('click');
      expect(pad.find('.layout-options').exists()).toBe(true);
    } finally { vi.unstubAllGlobals(); }
  });
  it('supports one-tap gyro calibration and manual screen orientation lock on Android toolbar',async()=>{
    const api=new BrowserMockCapyIOApi(), state=await api.getGamepadState();
    api.calibrateGamepadGyro=vi.fn(async()=>{});
    api.getScreenOrientationLock=vi.fn(async()=>'auto');
    api.setScreenOrientationLock=vi.fn(async()=>{});
    createCapyIOApi.mockReturnValue(api);
    const pad=render(GamepadSurface,{props:{state,fullscreen:true,motion:{enabled:true,available:true,calibrated:true},
      controller:{peerNodeId:pc.id,mode:'ds4',status:'active'}}});
    await flushPromises();
    expect(pad.get('.connection-status').text()).toContain('六轴已校准');
    await pad.get('[data-action=calibrate-gyro]').trigger('click');
    await flushPromises();
    expect(api.calibrateGamepadGyro).toHaveBeenCalledOnce();
    expect(pad.get('[data-action=calibrate-gyro]').text()).toBe('零偏已重置');
    await pad.get('[aria-label=屏幕方向]').setValue('reverse_landscape');
    await flushPromises();
    expect(api.setScreenOrientationLock).toHaveBeenCalledWith('reverse_landscape');
  });
  it('restores an edited analog trigger and saves stick settings without generating gameplay presses',async()=>{
    const api=new BrowserMockCapyIOApi(), state=await api.getGamepadState();
    api.getGamepadLayout=async()=>JSON.stringify({triggerMode:'analog',stickMode:'follow',stickVisibility:'touch',l2:{x:1,y:2,scale:.9}});
    api.saveGamepadLayout=vi.fn();
    createCapyIOApi.mockReturnValue(api);
    const pad=render(GamepadSurface,{props:{state,fullscreen:true}});await flushPromises();
    const trigger=pad.get('[data-layout=l2]');
    trigger.element.setPointerCapture=vi.fn();
    trigger.element.getBoundingClientRect=()=>({top:10,height:100});
    await trigger.trigger('pointerdown',{pointerId:8,clientY:35});
    expect(pad.emitted('update').at(-1)[0]).toEqual({kind:'trigger',trigger:'left',value:49151});
    await pad.setProps({state:{...state,leftTrigger:49151}});
    expect(parseFloat(trigger.get('i').element.style.height)).toBeCloseTo(75);
    await trigger.trigger('lostpointercapture',{pointerId:8});
    expect(pad.emitted('update').at(-1)[0]).toEqual({kind:'trigger',trigger:'left',value:0});
    await button(pad,'调整布局').trigger('click');
    await pad.get('[aria-label=调整控件]').setValue('l2');
    await pad.get('[aria-label=控件横向位置]').setValue(5);
    const options=pad.get('.layout-options');
    expect(options.findAll('select').map(s=>s.element.value)).toEqual(['l2','follow','touch','analog']);
    await button(pad,'保存布局，开始操作').trigger('click');await flushPromises();
    const layout=JSON.parse(api.saveGamepadLayout.mock.calls[0][0]);
    expect(layout).toMatchObject({l2:{x:5,y:2,scale:.9},triggerMode:'analog',stickMode:'follow',stickVisibility:'touch'});
    expect(pad.emitted('update').slice(-2).map(e=>e[0].kind)).toEqual(['reset','reset']);
  });
  it('always offers a touchpad exit button independent of gestures',async()=>{
    const stop=vi.fn();const w=render(Surface,{props:{immersive:true,disabled:false,state:{sequence:1},onExit:stop}});
    await button(w,'退出触控板').trigger('click');await nextTick();
    expect(w.emitted('exit')).toHaveLength(1);expect(stop).toHaveBeenCalledOnce();
  });
  it('avoids catalog poll contention while active immersive touchpad is running',async()=>{
    localStorage.setItem('capyio.home-view','remote');
    const api=new BrowserMockCapyIOApi(), snap=await api.getSnapshot();
    api.getSnapshot=vi.fn(async()=>({...snap,backendMode:'android_node',nodes:[{id:'tablet',displayName:'Tablet',platform:'Android',online:true,local:true}]}));
    api.getPairedPeers=vi.fn(async()=>[]);
    api.getDiscoveryCandidates=vi.fn(async()=>[]);
    api.getResourceRequests=vi.fn(async()=>[]);
    api.getTouchpadState=vi.fn(async()=>({status:'idle',sequence:0,contacts:[]}));
    api.touchpadUseStatus=vi.fn(async()=>'');
    createCapyIOApi.mockReturnValue(api);
    const w=render(App,{shallow:true,global:{stubs:{TouchpadSurface:false}}});await flushPromises();
    api.getTouchpadState.mockResolvedValue({status:'active',sequence:1,contacts:[]});
    w.getComponent(Hub).vm.$emit('launch','touchpad',pc);await flushPromises();
    await vi.advanceTimersByTimeAsync(501);await flushPromises();
    api.getSnapshot.mockClear();
    api.getPairedPeers.mockClear();
    api.getResourceRequests.mockClear();
    api.getTouchpadState.mockClear();
    await vi.advanceTimersByTimeAsync(2100);await flushPromises();
    expect(api.getSnapshot).not.toHaveBeenCalled();
    expect(api.getPairedPeers).not.toHaveBeenCalled();
    expect(api.getResourceRequests).not.toHaveBeenCalled();
    expect(api.getTouchpadState.mock.calls.length).toBeLessThanOrEqual(1);
  });
  it('switches Edge Flow screen side inline from Inspector Card and saves layout',async()=>{
    const local={id:'pc',displayName:'PC',platform:'windows',online:true};
    const layout={id:'pc',revision:1,anchor:{node:'pc',surface:'pc'},
      modes:[{surface:{node:'pc',surface:'pc'},width_px:5120,height_px:2160,dpi:240,refresh_millihz:120000},
             {surface:{node:'tablet',surface:'tablet'},width_px:3040,height_px:1904,dpi:320,refresh_millihz:120000}],
      placements:[{anchor:{node:'pc',surface:'pc'},target:{node:'tablet',surface:'tablet'},side:'bottom',offset_dip:0}]};
    const saveLayout=vi.fn(async(next)=>({...next,revision:2}));
    const w=render(Workspace,{
      props:{local,peers:[device],snapshot:{capabilities:[],routes:[]},
        api:{getDeskState:async()=>({presets:[],selected:null,layout}),saveLayout,getEdgePreferences:async()=>({clipboard_sync_enabled:true,corner_px:24,dwell_ms:0,lock_with_l:false})}},
      global:{stubs:{SpatialDeskCanvas:true,WorkstationPresetsBar:true}},
    });
    await flushPromises();
    const edge=w.get('[data-capability=edge]');
    expect(edge.get('[aria-label=穿屏边缘] button[aria-pressed=true]').text()).toBe('下方');
    await button(edge,'右侧').trigger('click');
    await flushPromises();
    expect(saveLayout).toHaveBeenCalledWith(expect.objectContaining({
      placements:[expect.objectContaining({side:'right',offset_dip:147})],
    }),1);
  });
  it('supports independent Edge Flow pointer/keyboard controls and manual switch preferences',async()=>{
    const {desk,card}=await inspect();
    desk.setEdgePreferences=vi.fn(async()=>{});
    desk.toggleEdgeTarget=vi.fn(async()=>({pointerReady:true,keyboardReady:true,pointerRemote:true,keyboardRemote:false}));
    const edge=card('edge');
    await edge.get('[data-lane=pointer]').trigger('click');
    expect(desk.setEdgeFlow).toHaveBeenLastCalledWith('tablet',true,false,{pointer:true});
    await edge.get('[data-lane=keyboard]').trigger('click');
    expect(desk.setEdgeFlow).toHaveBeenLastCalledWith('tablet',true,false,{keyboard:true});

    const alphaToggle=edge.findAll('input[type=checkbox]').find(i=>i.element.parentElement.textContent.includes('A–Z'));
    await alphaToggle.setValue(true);await flushPromises();
    expect(desk.setEdgePreferences).toHaveBeenLastCalledWith('tablet',expect.objectContaining({
      keyboard_follows_pointer:true,
      mouse_lr_chord_switch:true,
      touchpad_five_finger_tap_switch:true,
      keyboard_switch_hotkey:'ctrl_alt_k',
      alpha_hold_switch_ms:900,
    }));
  });
  it('computes independent Edge Flow pointer/keyboard route status',async()=>{
    const { edgeRouteState } = await import('./lib/edge-kvm');
    const ptrPrefix = '84f4d85e-0c83-44b9-aba2-e5fe84f1001';
    const kbdPrefix = '84f4d85e-0c83-44b9-aba2-e5fe84f1002';
    const ptrOnly = [{
      source: { nodeId: 'pc' },
      sink: { nodeId: 'tablet' },
      sourceCapabilityId: ptrPrefix + '5',
      sinkCapabilityId: ptrPrefix + '1',
      state: 'active',
    }];
    expect(edgeRouteState(ptrOnly, 'pc', 'tablet')).toEqual({
      started: true,
      active: true,
      pointerStarted: true,
      pointerActive: true,
      keyboardStarted: false,
      keyboardActive: false,
    });
    const kbdStarting = [...ptrOnly, {
      source: { nodeId: 'pc' },
      sink: { nodeId: 'tablet' },
      sourceCapabilityId: kbdPrefix + '5',
      sinkCapabilityId: kbdPrefix + '1',
      state: 'starting',
    }];
    expect(edgeRouteState(kbdStarting, 'pc', 'tablet')).toEqual({
      started: true,
      active: false,
      pointerStarted: true,
      pointerActive: true,
      keyboardStarted: true,
      keyboardActive: false,
    });
  });
  it('exposes persistent orientation lock and gyro calibrate in Android controller view',async()=>{
    window.history.replaceState({},'','?view=controller');
    try {
      const api=new BrowserMockCapyIOApi(), snap=await api.getSnapshot();
      api.getSnapshot=async()=>({...snap,backendMode:'android_node',nodes:[{id:'tablet',displayName:'Tablet',platform:'Android',online:true,local:true}]});
      api.getScreenOrientationLock=vi.fn(async()=>'landscape');
      api.setScreenOrientationLock=vi.fn(async()=>{});
      api.calibrateGamepadGyro=vi.fn(async()=>{});
      createCapyIOApi.mockReturnValue(api);
      const w=render(App,{shallow:true});await flushPromises();
      const select=w.get('[aria-label=控制器屏幕方向锁定]');
      expect(select.element.value).toBe('landscape');
      await select.setValue('reverse_landscape');await flushPromises();
      expect(api.setScreenOrientationLock).toHaveBeenCalledWith('reverse_landscape');
      await button(w,'校准陀螺仪零偏').trigger('click');await flushPromises();
      expect(api.calibrateGamepadGyro).toHaveBeenCalledOnce();
    } finally {
      window.history.replaceState({},'','/');
    }
  });
});
