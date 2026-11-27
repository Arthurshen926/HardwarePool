import { routeHasCapability } from './route-capability';
import { AudioTargetPreferences } from './audio-experience';
import { windowsAudioPeers, windowsAudioUses } from './windows-audio-experience';
import { invoke } from "@tauri-apps/api/core";

import { BrowserMockCapyIOApi } from "./mock";
import { parseDisplaySenderState } from "./display-control";
import { parseAudioPeerSettings } from "./audio-peer-settings";
import { parseDiscoveryInterfaces } from "./discovery-interfaces";
import { parseDiscoveryCandidates } from "./discovery-candidates";
import { parsePairedPeers } from "./peer-connection";
import { parseResourceRequests } from "./resource-consent";
import { parseNativeReadiness } from './device-readiness';
import type { AccessibilityKvmState, CapyIOApi, GamepadControlUpdate, QuickActionOperation, ScreenOrientationLock, TouchpadControlUpdate, UiAndroidAudioState, UiAndroidCameraSettings, UiGamepadState, UiQuickAction, UiSnapshot, UiTouchpadState } from "./types";

declare global {
  interface Window {
    CapyIOAndroid?: {
      openNativeDiagnostics(): boolean;
      accessibilityKvmEnabled?(): boolean;
      accessibilityKvmState?(): AccessibilityKvmState;
      openAccessibilitySettings?(): boolean;
      openDeviceSettings?(): boolean;
      getDiagnosticsJson?(): string;
      getSnapshotJson(): string;
      getResourceRequestsJson?(): string;
      getPairedPeersJson?(): string;
      getRemoteCatalogJson?(): string;
      getEnrollmentStatusJson?(): string;
      getEnrollmentAddressesJson?(): string;
      enrollmentActionJson?(request: string): string;
      meshCommand?(request: string): string;
      meshStatus?(): string;
      setCameraPowerSaving?(enabled: boolean): boolean;
      getControlConnectionFailure?(): string;
      resolveResourceRequest?(routeId: string, allow: boolean): boolean;
      resolveResourceRequestRemembered?(routeId: string, allow: boolean, remember: boolean): boolean;
      clearRememberedResourcePermissions?(): boolean;
      getQuickActionsJson(): string;
      getGamepadStateJson(): string;
      getControllerUseJson?(): string;
      getControllerPeersJson?(): string;
      getAudioPeersJson?(): string;
      getAudioUsesJson?(): string;
      setMix?(route:string,gain:number,muted:boolean):boolean;
      audioSelfCheck?(routeId: string, requestId: string, cancel: boolean): boolean;
      getCameraPeersJson?(): string;
      getCameraUseJson?(): string;
      startCameraUse?(peerNodeId: string): boolean;
      stopCameraUse?(): boolean;
      startAudioUse?(peerNodeId: string, direction: string): boolean;
      stopAudioUse?(direction: string, routeId: string): boolean;
      startControllerUse?(peerNodeId: string, mode: string): boolean;
      stopControllerUse?(): boolean;
      setTouchpadSurfaceVisible?(visible: boolean): void;
      startTouchpadUse?(peerNodeId: string): string;
      stopTouchpadUse?(): string;
      touchpadUseStatus?(): string;
      getTouchpadStateJson(): string;
      syncClipboard?(peer:string):boolean;
      getClipboardEnabled?(peer:string):boolean;
      setClipboardEnabled?(peer:string,enabled:boolean):boolean;
      getTouchpadOptions?():number;
      setTouchpadOptions?(options:number):boolean;
      getAudioStateJson(): string;
      getAudioPeerSettingsJson?(direction: string): string;
      getDisplayPeersJson?(): string;
      getDisplayUseJson?(): string;
      startDisplayUse?(peerNodeId: string, width: number, height: number, refreshMillihertz: number, bitrateKbps: number, automatic: boolean): boolean;
      stopDisplayUse?(): boolean;
      configureAudioPeer?(direction: string, host: string, localPort: number, peerPort: number, trustedLabConfirmed: boolean): boolean;
      getCameraSettingsJson(): string;
      setLocalCapabilityShared(capabilityId: string, selected: boolean): boolean;
      getBackgroundWaitingEnabled?(): boolean;
      setBackgroundWaitingEnabled?(enabled: boolean): boolean;
      invokeQuickAction(actionId: string, operation: QuickActionOperation): boolean;
      updateGamepad(kind: string, target: string, x: number, y: number, pressed: boolean): boolean;
      configureControllerRoute(host: string, port: number, token: string): boolean;
      updateTouchpad(encodedContacts: string): boolean;
      setTouchpadImmersive?(active: boolean): boolean;
      openOfficeDisplay?(peer: string): boolean;
      getGamepadLayout?(): string;
      getGamepadMotionSettings?(): string;
      calibrateGamepadGyro?(): boolean;
      getScreenOrientationLock?(): string;
      setScreenOrientationLock?(mode: string): boolean;
      setGamepadTuning?(deadzone: number, gyro: number): boolean;
      setGamepadMotionEnabled?(enabled: boolean): boolean;
      setControllerMode?(mode: 'touch' | 'motion' | 'stopped'): boolean;
      getHapticsSettings?(): string;
      setHapticsStrength?(percent: number): boolean;
      saveGamepadLayout?(layout: string): boolean;
      performTouchpadHaptic?(effect: "tap" | "drag"): boolean;
      getTouchpadHapticStrength?(): number;
      setTouchpadHapticStrength?(strength: number): boolean;
      refreshCameraSources(): boolean;
      selectCameraSource(sourceKey: string): boolean;
      selectCameraQuality(quality: string): boolean;
    };
  }
}

class AndroidNodeCapyIOApi extends AudioTargetPreferences implements CapyIOApi {
  async audioSelfCheck(routeId: string, requestId: string, cancel: boolean): Promise<void> {
    if (window.CapyIOAndroid?.audioSelfCheck?.(routeId,requestId,cancel)!==true) throw Error('自检申请未被接受，请确认两端均为新版且此路音频已授权。');
  }
  async openDeviceSettings(): Promise<void> {
    if (window.CapyIOAndroid?.openDeviceSettings?.() !== true) throw new Error('无法打开本应用设置。请在系统设置中找到当前包名对应的 CapyIO，处理权限后返回重新检查。');
  }
  setTouchpadSurfaceVisible(visible: boolean) {
    window.CapyIOAndroid?.setTouchpadSurfaceVisible?.(visible);
  }
  async startTouchpadUse(peerNodeId: string) {
    const error = window.CapyIOAndroid?.startTouchpadUse?.(peerNodeId) ?? 'Android 触控板接口不可用';
    if (error) throw new Error(error);
  }
  async stopTouchpadUse() {
    const error = window.CapyIOAndroid?.stopTouchpadUse?.() ?? 'Android 触控板接口不可用';
    if (error) throw new Error(error);
  }
  async touchpadUseStatus() { return window.CapyIOAndroid?.touchpadUseStatus?.() ?? ''; }
  async getCameraPeers(): ReturnType<CapyIOApi['getCameraPeers']> { return JSON.parse(window.CapyIOAndroid?.getCameraPeersJson?.() ?? '[]'); }
  async getCameraUse(): ReturnType<CapyIOApi['getCameraUse']> { return JSON.parse(window.CapyIOAndroid?.getCameraUseJson?.() ?? 'null'); }
  async startCameraUse(peerNodeId: string): Promise<void> {
    if (window.CapyIOAndroid?.startCameraUse?.(peerNodeId) !== true) throw new Error('CAPY.CAMERA.ROUTE_START_FAILED');
  }
  async stopCameraUse(): Promise<void> {
    if (window.CapyIOAndroid?.stopCameraUse?.() !== true) throw new Error('未能提交相机停止请求。');
  }
  async getAudioPeers(): ReturnType<CapyIOApi['getAudioPeers']> { return JSON.parse(window.CapyIOAndroid?.getAudioPeersJson?.() ?? '[]'); }
  async getMixer() {
    const [uses,peers]=await Promise.all([this.getAudioUses(),this.getAudioPeers()]);
    return uses.flatMap(u=>u.mix && u.routeId ? [{...u.mix,routeId:u.routeId,peerNodeId:u.peerNodeId,name:[peers.find(p=>p.nodeId===u.peerNodeId)?.displayName??u.peerNodeId,u.sourceName].filter(Boolean).join(" · ")}] : []);
  }
  async setMix(route:string,gain:number,muted:boolean) {if(!window.CapyIOAndroid?.setMix?.(route,gain,muted))throw Error('混音通路已结束');}
  async getAudioUses(): ReturnType<CapyIOApi['getAudioUses']> { return JSON.parse(window.CapyIOAndroid?.getAudioUsesJson?.() ?? '[]'); }
  async startAudioUse(peerNodeId: string, direction: import('./types').AudioUseDirection): Promise<void> {
    if (window.CapyIOAndroid?.startAudioUse?.(peerNodeId, direction) !== true) throw new Error('音频申请未被接受，请检查节点连接、资源发布和应用版本。');
  }
  async stopAudioUse(direction: import('./types').AudioUseDirection, routeId?: string): Promise<void> {
    if (window.CapyIOAndroid?.stopAudioUse?.(direction, routeId ?? "") !== true) throw new Error('未能提交音频停止请求。');
  }
  async getControllerPeers(): ReturnType<CapyIOApi['getControllerPeers']> { return JSON.parse(window.CapyIOAndroid?.getControllerPeersJson?.() ?? '[]'); }
  async getControllerUse(): ReturnType<CapyIOApi['getControllerUse']> { return JSON.parse(window.CapyIOAndroid?.getControllerUseJson?.() ?? 'null'); }
  async startControllerUse(peerNodeId: string, mode: import('./types').ControllerUseMode): Promise<void> {
    if (window.CapyIOAndroid?.startControllerUse?.(peerNodeId, mode) !== true) throw new Error('手柄启动请求未被接受，请检查节点连接和应用版本。');
  }
  async stopControllerUse(): Promise<void> {
    if (window.CapyIOAndroid?.stopControllerUse?.() !== true) throw new Error('手柄停止请求未被接受。');
  }
  async sendPeerClipboard(peer:string){if(!window.CapyIOAndroid?.syncClipboard?.(peer))throw new Error('此设备没有可用的剪贴板发送连接');}
  async accessibilityKvmState(): Promise<AccessibilityKvmState> {
    return window.CapyIOAndroid?.accessibilityKvmState?.() ??
      (await this.accessibilityKvmEnabled() ? 'ready' : 'disabled');
  }
  async accessibilityKvmEnabled() { return window.CapyIOAndroid?.accessibilityKvmEnabled?.() ?? false; }
  async openAccessibilitySettings() {
    if (!window.CapyIOAndroid?.openAccessibilitySettings?.()) throw new Error('无法打开跨屏键鼠设置，需要 Android 13 或更高版本。');
  }
  async getPeerClipboardEnabled(peer:string){return window.CapyIOAndroid?.getClipboardEnabled?.(peer)??false;}
  async setPeerClipboardEnabled(peer:string,enabled:boolean){if(!window.CapyIOAndroid?.setClipboardEnabled?.(peer,enabled))throw new Error('剪贴板设置保存失败');}
  async getTouchpadPreferences(){const options=window.CapyIOAndroid?.getTouchpadOptions?.();return options!==undefined && options>=0?{options,revision:0}:null;}
  async setTouchpadPreferences(_peer:string|undefined,_revision:number,options:number){if(!window.CapyIOAndroid?.setTouchpadOptions?.(options))throw new Error('触控板设置保存失败');}
  async getRemoteControllerSettings(_nodeId: string) { return null; }
  async setRemoteControllerSettings(_nodeId: string, _expectedRevision: number, _motionEnabled: boolean, _hapticsStrength: number): Promise<void> { throw new Error('当前节点拥有本地手柄设置，请使用本地设置'); }
  async getHapticsSettings() {
    const value = JSON.parse(window.CapyIOAndroid?.getHapticsSettings?.() ?? 'null');
    if (value === null) return null;
    if (!Number.isInteger(value.strength) || value.strength < 0 || value.strength > 100 || typeof value.available !== 'boolean') throw new Error('振动设置无效');
    return { strength: value.strength as number, available: value.available as boolean,
      networkActive: value.networkActive === true,
      executedFrames: Number.isSafeInteger(value.executedFrames) ? value.executedFrames as number : undefined,
      rumbleCount: Number.isSafeInteger(value.rumbleCount) ? value.rumbleCount as number : undefined };
  }
  async setHapticsStrength(percent: number): Promise<void> {
    if (window.CapyIOAndroid?.setHapticsStrength?.(percent) !== true) throw new Error('无法保存振动强度');
  }
  async getGamepadMotionSettings() {
    const value = JSON.parse(window.CapyIOAndroid?.getGamepadMotionSettings?.() ?? 'null');
    if (value === null) return null;
    if (typeof value.enabled !== 'boolean' || typeof value.available !== 'boolean' || typeof value.independentActive !== 'boolean') throw new Error('手柄体感状态无效');
    return {
      enabled: value.enabled as boolean,
      available: value.available as boolean,
      calibrated: value.calibrated === true,
      independentActive: value.independentActive as boolean,
      deadzone: Number(value.deadzone ?? 0),
      gyroPercent: Number(value.gyroPercent ?? 100),
    };
  }
  async setGamepadTuning(deadzone: number, gyro: number) {
    if (!window.CapyIOAndroid?.setGamepadTuning?.(deadzone, gyro)) throw new Error('手柄参数未保存');
  }
  async setGamepadMotionEnabled(enabled: boolean): Promise<void> {
    if (window.CapyIOAndroid?.setGamepadMotionEnabled?.(enabled) !== true) throw new Error('无法启用体感，请检查加速度计和陀螺仪是否可用。');
  }
  async calibrateGamepadGyro(): Promise<void> {
    if (window.CapyIOAndroid?.calibrateGamepadGyro?.() !== true) throw new Error('无法发起陀螺仪零偏校准，请检查服务连接。');
  }
  async getScreenOrientationLock(): Promise<ScreenOrientationLock> {
    const value = window.CapyIOAndroid?.getScreenOrientationLock?.();
    if (value === 'locked' || value === 'landscape' || value === 'reverse_landscape' || value === 'sensor_landscape') return value;
    return 'auto';
  }
  async setScreenOrientationLock(mode: ScreenOrientationLock): Promise<void> {
    if (window.CapyIOAndroid?.setScreenOrientationLock?.(mode) !== true) throw new Error('无法更新屏幕方向锁定设置。');
  }
  async setAndroidControllerMode(mode: 'touch' | 'motion' | 'stopped'): Promise<void> {
    if (window.CapyIOAndroid?.setControllerMode?.(mode) !== true) throw new Error('手柄模式切换未被 Android 接受，请检查应用版本和运行状态。');
  }
  async getGamepadLayout(): Promise<string | null> { return window.CapyIOAndroid?.getGamepadLayout?.() ?? null; }
  async saveGamepadLayout(layout: string): Promise<void> {
    if (window.CapyIOAndroid?.saveGamepadLayout?.(layout) !== true) throw new Error('无法保存手柄布局');
  }
  async setGamepadImmersive(active: boolean): Promise<void> {
    // Reuse the host's input-surface system-bars/keep-awake presentation only.
    window.CapyIOAndroid?.setTouchpadImmersive?.(active);
  }
  async openOfficeDisplay(peer = ''): Promise<void> {
    if (!window.CapyIOAndroid?.openOfficeDisplay?.(peer)) throw new Error("显示接收窗口需要已启动的节点服务。");
  }
  async getBackgroundWaitingEnabled(): Promise<boolean> {
    return window.CapyIOAndroid?.getBackgroundWaitingEnabled?.() === true;
  }
  async setBackgroundWaitingEnabled(enabled: boolean): Promise<void> {
    if (window.CapyIOAndroid?.setBackgroundWaitingEnabled?.(enabled) !== true) {
      throw new Error("节点等待服务未就绪。请先完成配对并保持应用在前台，然后重试。");
    }
  }
  async getResourceRequests() {
    const encoded = window.CapyIOAndroid?.getResourceRequestsJson?.() ?? "[]";
    if (encoded.length > 32768) throw new Error("资源授权列表过大");
    return parseResourceRequests(JSON.parse(encoded));
  }
  async resolveResourceRequest(routeId: string, allow: boolean, remember = false) {
    const bridge = window.CapyIOAndroid;
    if (remember && !bridge?.resolveResourceRequestRemembered) throw new Error("请更新 Android App 后使用记住授权。");
    const accepted = bridge?.resolveResourceRequestRemembered
      ? bridge.resolveResourceRequestRemembered(routeId, allow, remember)
      : bridge?.resolveResourceRequest?.(routeId, allow);
    if (!accepted) throw new Error("请求已过期、已处理或连接已断开，请刷新。");
  }
  async clearRememberedResourcePermissions() {
    if (!window.CapyIOAndroid?.clearRememberedResourcePermissions?.()) throw new Error("节点服务未就绪或 App 需要更新。");
  }
  async getPairedPeers() {
    const encoded = window.CapyIOAndroid?.getPairedPeersJson?.() ?? "[]";
    if (encoded.length > 65536) throw new Error("已配对设备列表过大");
    return parsePairedPeers(JSON.parse(encoded));
  }
  checkPairedCredential(): Promise<void> { return this.readOnly(); }
  async getDiscoveryCandidates() { return []; }
  async getDiscoveryInterfaces() { return []; }
  connectDiscoveredPeer(): Promise<void> { return this.readOnly(); }
  async connectPairedPeerAt(nodeId: string, host: string, port: number): Promise<void> {
    this.meshCommand({ action: 'connect', nodeId, host, port });
  }
  private meshCommand(request: Record<string, unknown>) {
    const response = window.CapyIOAndroid?.meshCommand?.(JSON.stringify(request));
    if (!response) throw new Error("节点服务未就绪");
    const result = JSON.parse(response);
    if (result.error) throw new Error(result.error);
  }
  async getMeshStatus(): ReturnType<NonNullable<CapyIOApi['getMeshStatus']>> {
    const result = JSON.parse(window.CapyIOAndroid?.meshStatus?.() ?? '{}');
    if (result.storeState === 'RePairRequired') throw new Error('RePairRequired');
    if (result.storeState === 'IdentityUnavailable') throw new Error('Android 硬件密钥不可用');
    if (result.storeState === 'failed') throw new Error('节点身份或配对目录不可用');
    if (!Array.isArray(result.peers)) throw new Error("节点服务未就绪");
    return result;
  }
  async getAutoConnect() { return (await this.getMeshStatus()).autoConnect; }
  async setCameraPowerSaving(enabled: boolean) {
    if (!window.CapyIOAndroid?.setCameraPowerSaving?.(enabled)) throw new Error('Android 省电界面不可用');
  }
  async setAutoConnect(enabled: boolean) { this.meshCommand({action: 'auto', enabled}); }
  async resetV2Pairing() { this.meshCommand({action: 'reset'}); }
  async setPeerTrustedPersonal(nodeId: string, expectedRevision: number, trustedPersonal: boolean) {
    this.meshCommand({action: 'trust', nodeId, expectedRevision, trustedPersonal});
  }
  async connectPeerNow(nodeId: string) { this.meshCommand({action: 'connect', nodeId}); }
  async getControlConnectionFailure(): Promise<string | null> {
    return window.CapyIOAndroid?.getControlConnectionFailure?.() ?? null;
  }
  startPairedListener(): Promise<number> { return this.readOnly(); }
  stopPairedListener(): Promise<void> { return this.readOnly(); }
  async getPairedListenerStatus(): Promise<null> { return null; }
  async disconnectPeer(nodeId: string) { this.meshCommand({action: "disconnect", nodeId}); }
  createPairingInvitation(): Promise<string> { return Promise.reject(new Error("请在 Windows 端生成配对邀请。")); }
  async getEnrollmentStatus(): Promise<import('./types').UiEnrollmentStatus> {
    return JSON.parse(window.CapyIOAndroid?.getEnrollmentStatusJson?.() ?? '{"phase":"unavailable","message":"请更新配套 Android APK"}');
  }
  async getEnrollmentAddresses(): Promise<string[]> { return JSON.parse(window.CapyIOAndroid?.getEnrollmentAddressesJson?.() ?? '[]'); }
  async enrollmentAction(request: import('./types').UiEnrollmentRequest): Promise<import('./types').UiEnrollmentStatus> {
    const result = window.CapyIOAndroid?.enrollmentActionJson?.(JSON.stringify(request));
    if (!result) throw new Error('请更新配套 Android APK');
    return JSON.parse(result);
  }
  async importPairingInvitation(): Promise<void> { throw new Error("请使用 PIN 配对。"); }
  async getDisplayPeers(): Promise<import("./types").UiDisplayPeer[]> {
    return JSON.parse(window.CapyIOAndroid?.getDisplayPeersJson?.() ?? '[]');
  }
  async getDisplayUse(): Promise<import("./types").UiDisplayUse | null> {
    return JSON.parse(window.CapyIOAndroid?.getDisplayUseJson?.() ?? 'null');
  }
  async startDisplayUse(peerNodeId: string, selection: import("./types").UiDisplaySelection): Promise<void> {
    if (!window.CapyIOAndroid?.startDisplayUse?.(peerNodeId, selection.width, selection.height, selection.refreshMillihertz, selection.bitrateKbps, selection.automatic ?? false)) {
      throw new Error('Android 显示接收器未就绪，请检查节点和显示模式。');
    }
  }
  async stopDisplayUse(): Promise<void> {
    if (!window.CapyIOAndroid?.stopDisplayUse?.()) throw new Error('无法提交停止显示共享，请检查节点运行状态。');
  }
  async getDisplaySenderState(): Promise<import("./types").UiDisplaySenderState | null> { return null; }
  async startDisplaySender(): Promise<import("./types").UiDisplaySenderState | null> { throw new Error("本机不提供 Windows 显示发送控制。"); }
  async stopDisplaySender(): Promise<import("./types").UiDisplaySenderState | null> { throw new Error("本机不提供 Windows 显示发送控制。"); }
  async getDiagnostics() {
    const encoded = window.CapyIOAndroid?.getDiagnosticsJson?.();
    if (!encoded) return { backend: "Android Node", version: "旧版 APK", revision: "未提供", builtAt: "未提供", checks: [{ label: "版本检查", detail: "请更新 APK 以读取原生构建标识。" }] };
    if (encoded.length > 16384) throw new Error("Android diagnostics response exceeds the size limit");
    const value = JSON.parse(encoded) as import("./types").UiDiagnostics;
    if (value.backend !== "Android Node" || typeof value.version !== "string"
      || typeof value.revision !== "string" || typeof value.builtAt !== "string"
      || !Array.isArray(value.checks) || value.checks.length > 16
      || !value.checks.every(check => check && typeof check.label === "string" && typeof check.detail === "string")) {
      throw new Error("Android diagnostics returned an incompatible response");
    }
    parseNativeReadiness(value.readiness);
    return value;
  }
  async getSnapshot(): Promise<UiSnapshot> {
    const encoded = window.CapyIOAndroid?.getSnapshotJson();
    if (!encoded) throw new Error("Android observer bridge is unavailable");
    const snapshot = JSON.parse(encoded) as UiSnapshot;
    if (snapshot.schemaVersion !== 6
      || snapshot.backendMode !== "android_node"
      || snapshot.controlPlane?.schemaVersion !== 1
      || typeof snapshot.controlPlane.simulated !== "boolean"
      || !["not_started", "listening", "simulated"].includes(snapshot.controlPlane.discoveryState)
      || !["not_configured", "ready", "IdentityUnavailable", "RePairRequired", "failed", "simulated"].includes(snapshot.controlPlane.pairingState)
      || !["not_connected", "connected", "simulated"].includes(snapshot.controlPlane.transportState)
      || !["not_connected", "active", "simulated"].includes(snapshot.controlPlane.catalogExchangeState)
      || typeof snapshot.controlPlane.discoveredCandidateCount !== "number"
      || typeof snapshot.controlPlane.pairedPeerCount !== "number"
      || typeof snapshot.controlPlane.authenticatedConnectionCount !== "number"
      || (snapshot.controlPlane.listenPort !== null && (!Number.isInteger(snapshot.controlPlane.listenPort) || snapshot.controlPlane.listenPort < 1 || snapshot.controlPlane.listenPort > 65535))
      || !Array.isArray(snapshot.nodes)
      || !Array.isArray(snapshot.capabilities)
      || !Array.isArray(snapshot.routes)
      || !Array.isArray(snapshot.adapters)
      || !Array.isArray(snapshot.events)
      || !Array.isArray(snapshot.warnings)) {
      throw new Error("Android observer returned an incompatible snapshot");
    }
    const remoteJson = window.CapyIOAndroid?.getRemoteCatalogJson?.();
    if (remoteJson) {
      const remote = JSON.parse(remoteJson) as Pick<UiSnapshot, 'nodes' | 'capabilities'>;
      snapshot.nodes.push(...remote.nodes);
      snapshot.capabilities.push(...remote.capabilities);
    }
    return snapshot;
  }

  startDiscovery(): Promise<UiSnapshot> { return this.readOnly(); }
  stopDiscovery(): Promise<UiSnapshot> { return this.readOnly(); }

  async setLocalCapabilityShared(capabilityId: string, selected: boolean): Promise<UiSnapshot> {
    if (!window.CapyIOAndroid?.setLocalCapabilityShared(capabilityId, selected)) {
      throw new Error("Android rejected the sharing selection");
    }
    return this.getSnapshot();
  }
  setRemoteCapabilityUse(): Promise<UiSnapshot> { return this.readOnly(); }

  async getGamepadState(): Promise<UiGamepadState | null> {
    const encoded = window.CapyIOAndroid?.getGamepadStateJson();
    if (!encoded) return null;
    const state = JSON.parse(encoded) as UiGamepadState;
    if (state.schemaVersion !== 1
      || state.source !== "android_touch"
      || state.profile !== "capyio.input.gamepad-state/1"
      || !Array.isArray(state.pressedButtons)) {
      throw new Error("Android gamepad bridge returned incompatible data");
    }
    return state;
  }

  async updateGamepadState(update: GamepadControlUpdate): Promise<UiGamepadState> {
    const bridge = window.CapyIOAndroid;
    if (!bridge) throw new Error("Android gamepad bridge is unavailable");
    let accepted = false;
    switch (update.kind) {
      case "button":
        accepted = bridge.updateGamepad("button", update.button, 0, 0, update.pressed);
        break;
      case "dpad":
        accepted = bridge.updateGamepad("dpad", "", update.x, update.y, false);
        break;
      case "stick":
        accepted = bridge.updateGamepad("stick", update.stick, update.x, update.y, false);
        break;
      case "trigger":
        accepted = bridge.updateGamepad("trigger", update.trigger, update.value, 0, false);
        break;
      case "reset":
        accepted = bridge.updateGamepad("reset", "", 0, 0, false);
        break;
    }
    if (!accepted) throw new Error("Android rejected the gamepad update");
    const state = await this.getGamepadState();
    if (!state) throw new Error("Android gamepad state became unavailable");
    return state;
  }

  async configureAndroidController(
    host: string, port: number, token: string,
  ): Promise<UiGamepadState> {
    if (!window.CapyIOAndroid?.configureControllerRoute(host, port, token)) {
      throw new Error("Android rejected the controller endpoint or token");
    }
    const state = await this.getGamepadState();
    if (!state) throw new Error("Android gamepad state became unavailable");
    return state;
  }
  async getTouchpadState(): Promise<UiTouchpadState | null> {
    const encoded = window.CapyIOAndroid?.getTouchpadStateJson();
    if (!encoded) return null;
    const state = JSON.parse(encoded) as UiTouchpadState;
    if (state.schemaVersion !== 1
      || state.source !== "android_shared_ui"
      || state.profile !== "capyio.input.touchpad-frames/1"
      || !Array.isArray(state.contacts)) {
      throw new Error("Android touchpad bridge returned incompatible data");
    }
    return state;
  }
  async getAndroidAudioState(): Promise<UiAndroidAudioState | null> {
    const encoded = window.CapyIOAndroid?.getAudioStateJson();
    if (!encoded) return null;
    const state = JSON.parse(encoded) as UiAndroidAudioState;
    if (state.schemaVersion !== 1 || !state.nodeId
      || !state.microphone || !state.speaker) {
      throw new Error("Android audio bridge returned incompatible data");
    }
    return state;
  }
  async configureAndroidAudioPeer(direction: "microphone" | "speaker", host: string, localPort: number, peerPort: number, trustedLabConfirmed: boolean): Promise<void> {
    if (!window.CapyIOAndroid?.configureAudioPeer?.(direction, host, localPort, peerPort, trustedLabConfirmed)) {
      throw new Error("保存失败：请停止该音频功能，检查私有 IPv4 与端口，并确认可信网络限制。旧版 APK 需要更新。");
    }
  }
  async getAndroidAudioPeerSettings(direction: "microphone" | "speaker") {
    const read = window.CapyIOAndroid?.getAudioPeerSettingsJson;
    if (!read) return null;
    return parseAudioPeerSettings(window.CapyIOAndroid!.getAudioPeerSettingsJson!(direction), direction);
  }
  async getAndroidCameraSettings(): Promise<UiAndroidCameraSettings | null> {
    const encoded = window.CapyIOAndroid?.getCameraSettingsJson();
    if (!encoded) return null;
    const state = JSON.parse(encoded) as UiAndroidCameraSettings;
    if (state.schemaVersion !== 1 || !Array.isArray(state.sources)
      || !["economy", "balanced", "clear"].includes(state.quality)) {
      throw new Error("Android camera bridge returned incompatible data");
    }
    return state;
  }
  async refreshAndroidCameraSources(): Promise<UiAndroidCameraSettings> {
    if (!window.CapyIOAndroid?.refreshCameraSources()) {
      throw new Error("Android rejected camera inventory refresh");
    }
    const state = await this.getAndroidCameraSettings();
    if (!state) throw new Error("Android camera settings became unavailable");
    return state;
  }
  async selectAndroidCameraSource(sourceKey: string): Promise<UiAndroidCameraSettings> {
    if (!window.CapyIOAndroid?.selectCameraSource(sourceKey)) {
      throw new Error("Android rejected camera source selection");
    }
    const state = await this.getAndroidCameraSettings();
    if (!state) throw new Error("Android camera settings became unavailable");
    return state;
  }
  async selectAndroidCameraQuality(quality: UiAndroidCameraSettings["quality"]): Promise<UiAndroidCameraSettings> {
    if (!window.CapyIOAndroid?.selectCameraQuality(quality)) {
      throw new Error("Android rejected camera quality selection");
    }
    const state = await this.getAndroidCameraSettings();
    if (!state) throw new Error("Android camera settings became unavailable");
    return state;
  }
  async updateTouchpadState(update: TouchpadControlUpdate): Promise<UiTouchpadState> {
    const bridge = window.CapyIOAndroid;
    if (!bridge) throw new Error("Android touchpad bridge is unavailable");
    const encoded = [...update.contacts]
      .sort((left, right) => left.contactId - right.contactId)
      .map((contact) => `${contact.contactId},${contact.x},${contact.y},${contact.pressure}`)
      .join(";");
    if (!bridge.updateTouchpad(encoded)) {
      throw new Error("Android rejected the touchpad update");
    }
    const state = await this.getTouchpadState();
    if (!state) throw new Error("Android touchpad state became unavailable");
    return state;
  }
  async getQuickActions(): Promise<UiQuickAction[]> {
    const encoded = window.CapyIOAndroid?.getQuickActionsJson();
    if (!encoded) throw new Error("Android Quick Action bridge is unavailable");
    const actions = JSON.parse(encoded) as UiQuickAction[];
    if (!Array.isArray(actions)
      || actions.some((action) => action.schemaVersion !== 2
        || action.kind !== "capability_control")) {
      throw new Error("Android Quick Action bridge returned incompatible data");
    }
    return actions;
  }

  async invokeQuickAction(actionId: string, operation: QuickActionOperation): Promise<UiQuickAction> {
    if (!window.CapyIOAndroid?.invokeQuickAction(actionId, operation)) {
      throw new Error("Android rejected the Capability operation");
    }
    const action = (await this.getQuickActions()).find((candidate) => candidate.id === actionId);
    if (!action) throw new Error("Android Capability action disappeared");
    return {
      ...action,
      status: operation === "stop" ? "stopping" : "starting",
      availableOperations: [],
    };
  }

  private readOnly<T>(): Promise<T> {
    return Promise.reject(new Error("This operation is unavailable on the Android Node backend"));
  }
}

class TauriCapyIOApi extends AudioTargetPreferences implements CapyIOApi {
  workstation: import('./workstation').WorkstationApi = {
    getEdgePreferences:peer=>invoke('get_edge_preferences',{peer}),
    setEdgePreferences:(peer,preferences)=>invoke('set_edge_preferences',{peer,preferences}),
    setEdgeFlow:(peer,start,clipboardOnly=false,lanes)=>invoke('set_edge_flow',{peer,start,clipboardOnly,pointer:lanes?.pointer,keyboard:lanes?.keyboard}),
    getEdgeLiveStatus:peer=>invoke('get_edge_live_status',{peer}),
    toggleEdgeTarget:(peer,lane)=>invoke('toggle_edge_target',{peer,lane}),
    syncEdgeClipboard:peer=>invoke('sync_edge_clipboard',{peer}),
    getDeskState: id => invoke('get_desk_state', {id}),
    saveLayout: (layout, expectedRevision) => invoke('save_desk_layout', {layout, expectedRevision}),
    savePreset: (preset, expectedRevision, layoutDraft) => invoke('save_preset', {preset, expectedRevision, layoutDraft}),
    applyPreset: (id, expectedRevision, operationId, trigger) => invoke('apply_preset', {id, expectedRevision, operationId, trigger}),
    preempt: (intent, expectedOwnerFence, operationId) => invoke('preempt_remote_capability', {intent, expectedOwnerFence, operationId}),
  };
  getLoginAutostart() { return invoke<boolean>('get_login_autostart'); }
  setLoginAutostart(enabled: boolean) { return invoke<boolean>('set_login_autostart', {enabled}); }
  getAutoConnect() { return invoke<boolean>("get_auto_connect"); }
  setAutoConnect(enabled: boolean) { return invoke<void>("set_auto_connect", { enabled }); }
  connectPeerNow(nodeId: string) { return invoke<void>("connect_peer_now", { nodeId }); }
  resetV2Pairing() { return invoke<void>("reset_v2_pairing"); }
  setPeerTrustedPersonal(nodeId: string, expectedRevision: number, trustedPersonal: boolean) {
    return invoke<void>("set_peer_trusted_personal", { nodeId, expectedRevision, trustedPersonal });
  }
  getMeshStatus() { return invoke<Awaited<ReturnType<NonNullable<CapyIOApi["getMeshStatus"]>>>>("get_mesh_status"); }
  audioSelfCheck(routeId: string, requestId: string, cancel: boolean): Promise<void> {return invoke('audio_self_check',{routeId,requestId,cancel});}
  async openDeviceSettings(): Promise<void> { throw new Error('请在对应设备的系统设置中处理权限。'); }
  async getTouchpadPreferences(peer?:string){const s=peer?await this.getRemoteControllerSettings(peer):null;return s?.touchpadOptions!=null?{options:s.touchpadOptions,revision:s.revision,pending:s.pending,error:s.error}:null;}
  async setTouchpadPreferences(peer:string|undefined,revision:number,options:number){await invoke('set_remote_touchpad_settings',{peer,revision,options});}
  virtualAudioStatus(routeId: string) {
    return invoke<import('./types').VirtualAudioStatus | null>('virtual_audio_status',{routeId});
  }
  changeVirtualAudio(routeId: string, change: import('./types').VirtualAudioChange) {
    return invoke<void>('virtual_audio_change',{routeId,...change});
  }
  getCameraPreview(routeId?: string) {
    return invoke<import('./types').CameraPreview>('get_camera_preview', {routeId});
  }
  controlCamera(routeId: string, kind: number, value: number): Promise<number> {
    return invoke('camera_control', { routeId, kind, value });
  }
  getRemoteControllerSettings(nodeId: string): ReturnType<CapyIOApi['getRemoteControllerSettings']> { return invoke('get_remote_controller_settings', { nodeId }); }
  setRemoteControllerSettings(nodeId: string, expectedRevision: number, motionEnabled: boolean, hapticsStrength: number): Promise<void> { return invoke('set_remote_controller_settings', { nodeId, expectedRevision, motionEnabled, hapticsStrength }); }
  async getGamepadMotionSettings() { return null; }
  async getHapticsSettings() { return null; }
  async setHapticsStrength(_percent: number): Promise<void> { throw new Error('请在振动设备所在节点设置强度'); }
  async setGamepadTuning(_deadzone: number, _gyro: number): Promise<void> { throw new Error('请在手柄所在节点设置'); }
  async setGamepadMotionEnabled(_enabled: boolean): Promise<void> { throw new Error('请在手柄所在节点设置体感'); }
  async setAndroidControllerMode(_mode: 'touch' | 'motion' | 'stopped'): Promise<void> { throw new Error('请在 Android 手柄页选择发送模式'); }
  async getGamepadLayout(): Promise<string | null> { return localStorage.getItem('capyio.gamepad-layout.v1'); }
  async saveGamepadLayout(layout: string): Promise<void> { localStorage.setItem('capyio.gamepad-layout.v1', layout); }
  async setGamepadImmersive(_active: boolean): Promise<void> {}
  async getControlConnectionFailure(): Promise<string | null> { return null; }
  startPairedListener(nodeId: string, bindHost: string, port: number): Promise<number> {
    return invoke<number>("start_paired_listener", { request: { nodeId, bindHost, port } });
  }
  stopPairedListener(): Promise<void> { return invoke("stop_paired_listener"); }
  getPairedListenerStatus(): Promise<{nodeId: string; bindHost: string; port: number} | null> {
    return invoke("get_paired_listener_status");
  }
  async getBackgroundWaitingEnabled(): Promise<boolean> { return false; }
  async setBackgroundWaitingEnabled(): Promise<void> { throw new Error("Windows 后台节点等待尚未开放。"); }
  getControllerUse(): ReturnType<CapyIOApi['getControllerUse']> { return invoke('get_controller_use'); }
  async getCameraPeers(): ReturnType<CapyIOApi['getCameraPeers']> { return []; }
  async getCameraUse(): ReturnType<CapyIOApi['getCameraUse']> { return null; }
  async startCameraUse(): Promise<void> { throw new Error('Windows 请在远程资源中选择具体相机。'); }
  async stopCameraUse(): Promise<void> { throw new Error('Windows 请在远程资源中停止具体相机。'); }
  async getAudioPeers(): ReturnType<CapyIOApi['getAudioPeers']> { return windowsAudioPeers(await this.getSnapshot()); }
  async getMixer():Promise<import('./audio-mixer').MixerRow[]> {return invoke('audio_mix_rows');}
  async setMix(routeId:string,gain:number,muted:boolean):Promise<void> {return invoke('audio_mix_change',{routeId,gain,muted});}
  async audioProcesses():Promise<{pid:number;name:string}[]> {return invoke('audio_processes');}
  async startHubAudio(peer:string,capability:string,source:import('./audio-mixer').AudioHubSource):Promise<void> {return invoke('start_audio_hub',{peer,capability,source});}
  async stopHubAudio(routeId:string):Promise<void> {return invoke('stop_audio_hub',{routeId});}
  async getAudioUses(): ReturnType<CapyIOApi['getAudioUses']> { return windowsAudioUses(await this.getSnapshot()); }
  async startAudioUse(peerNodeId: string, direction: import('./types').AudioUseDirection): Promise<void> {
    const snapshot = await this.getSnapshot();
    const cap = snapshot.capabilities.find(c => !c.local && c.nodeId === peerNodeId && c.capabilityClass === direction && !c.simulated && c.inventorySource === 'authenticated_peer_catalog');
    if (!cap || !windowsAudioPeers(snapshot).some(p=>p.nodeId===peerNodeId && p.directions.includes(direction))) throw Error('目标设备当前不可用，请重新连接并刷新资源。');
    await this.setRemoteCapabilityUse(cap.nodeId, cap.id, true);
  }
  async stopAudioUse(direction: import('./types').AudioUseDirection, routeId?: string): Promise<void> {
    const snapshot = await this.getSnapshot();
    const use = windowsAudioUses(snapshot).find(u=>u.direction===direction && (!routeId || u.routeId===routeId) && !['idle','failed'].includes(u.status));
    if (!use) return;
    const route = snapshot.routes.find(entry => entry.id === use.routeId);
    const cap = route && snapshot.capabilities.find(c => !c.local && c.nodeId === use.peerNodeId && routeHasCapability(route, c));
    if (!cap) throw Error('资源目录已变化，请在资源详情中停止当前使用。');
    await this.setRemoteCapabilityUse(cap.nodeId, cap.id, false);
  }
  async getControllerPeers(): ReturnType<CapyIOApi['getControllerPeers']> { return []; } // Windows uses its complete Runtime snapshot.
  startControllerUse(peerNodeId: string, mode: import('./types').ControllerUseMode): Promise<void> { return invoke('start_controller_use', { peerNodeId, mode }); }
  stopControllerUse(): Promise<void> { return invoke('stop_controller_use'); }
  async getResourceRequests() { return parseResourceRequests(await invoke('get_resource_requests')); }
  async resolveResourceRequest(routeId: string, allow: boolean, remember = false): Promise<void> { return invoke('resolve_resource_request', { routeId, allow, remember }); }
  async getPairedPeers() { return parsePairedPeers(await invoke("get_paired_peers")); }
  getEnrollmentStatus(): Promise<import('./types').UiEnrollmentStatus> { return invoke('enrollment_status'); }
  async getEnrollmentAddresses(): Promise<string[]> { return (await this.getDiscoveryInterfaces()).map(item => item.ipv4); }
  enrollmentAction(request: import('./types').UiEnrollmentRequest): Promise<import('./types').UiEnrollmentStatus> { return invoke('enrollment_action', { request }); }
  checkPairedCredential(nodeId: string): Promise<void> {
    return invoke("check_paired_credential", { request: { nodeId } });
  }
  async getDiscoveryCandidates() { return parseDiscoveryCandidates(await invoke("get_discovery_candidates")); }
  async getDiscoveryInterfaces() { return parseDiscoveryInterfaces(await invoke("get_discovery_interfaces")); }
  connectDiscoveredPeer(nodeId: string): Promise<void> { return invoke("connect_discovered_peer", { request: { nodeId } }); }
  connectPairedPeerAt(nodeId: string, host: string, port: number): Promise<void> {
    return invoke("connect_paired_peer_at", { request: { nodeId, host, port } });
  }
  createPairingInvitation(nodeId: string, displayName: string, renewExisting = false): Promise<string> {
    return invoke<string>("create_pairing_invitation", { request: { nodeId, displayName, renewExisting } });
  }
  importPairingInvitation(): Promise<void> { return Promise.reject(new Error("请在 Android 端导入配对邀请。")); }
  disconnectPeer(nodeId: string): Promise<void> { return invoke("disconnect_peer", { request: { nodeId } }); }
  getDisplayPeers(): Promise<import("./types").UiDisplayPeer[]> { return invoke('get_display_peers'); }
  getDisplayUse(): Promise<import("./types").UiDisplayUse | null> { return invoke('get_display_use_state'); }
  startDisplayUse(peerNodeId: string, selection: import("./types").UiDisplaySelection): Promise<void> {
    return invoke('start_display_use', { peerNodeId, ...selection });
  }
  getDisplayOutputs(): Promise<{selected: string | null; secondary: string[]}> { return invoke('get_display_outputs'); }
  setDisplayOutput(output: string | null): Promise<void> { return invoke('set_display_output', {output}); }
  stopDisplayUse(operationId?: string): Promise<void> { return invoke('stop_display_use', {operationId}); }
  async getDisplaySenderState(): Promise<import("./types").UiDisplaySenderState | null> { return parseDisplaySenderState(await invoke("get_display_sender_state")); }
  async startDisplaySender(): Promise<import("./types").UiDisplaySenderState | null> { return parseDisplaySenderState(await invoke("start_display_sender")); }
  async stopDisplaySender(): Promise<import("./types").UiDisplaySenderState | null> { return parseDisplaySenderState(await invoke("stop_display_sender")); }
  async getDiagnostics() { const value = await invoke<import("./types").UiDiagnostics>("get_diagnostics"); parseNativeReadiness(value.readiness); return value; }
  getSnapshot(): Promise<UiSnapshot> {
    return invoke<UiSnapshot>("get_snapshot");
  }

  startDiscovery(interfaceIpv4: string): Promise<UiSnapshot> {
    return invoke<UiSnapshot>("start_discovery", { request: { interfaceIpv4 } });
  }

  stopDiscovery(): Promise<UiSnapshot> {
    return invoke<UiSnapshot>("stop_discovery");
  }

  setLocalCapabilityShared(capabilityId: string, selected: boolean): Promise<UiSnapshot> {
    return invoke<UiSnapshot>("set_local_capability_shared", {
      request: { capabilityId, selected },
    });
  }

  setRemoteCapabilityUse(peerNodeId: string, capabilityId: string, active: boolean): Promise<UiSnapshot> {
    return invoke<UiSnapshot>("set_remote_capability_use", {
      request: { peerNodeId, capabilityId, active },
    });
  }

  getGamepadState(): Promise<null> {
    return Promise.resolve(null);
  }

  updateGamepadState(): Promise<UiGamepadState> {
    return Promise.reject(new Error("手柄输入由 Android 节点提供"));
  }

  getTouchpadState(): Promise<UiTouchpadState | null> {
    return Promise.resolve(null);
  }

  updateTouchpadState(): Promise<UiTouchpadState> {
    return Promise.reject(new Error("Touchpad surface is available in the Android shared UI"));
  }

  configureAndroidController(): Promise<UiGamepadState> {
    return Promise.reject(new Error("Controller sender configuration requires the Android backend"));
  }

  getQuickActions(): Promise<UiQuickAction[]> {
    return invoke<UiQuickAction[]>("get_quick_actions");
  }

  invokeQuickAction(actionId: string, operation: QuickActionOperation): Promise<UiQuickAction> {
    return invoke<UiQuickAction>("invoke_quick_action", {
      request: { actionId, operation },
    });
  }

  getAndroidAudioState(): Promise<UiAndroidAudioState | null> {
    return Promise.resolve(null);
  }

  async getAndroidAudioPeerSettings() { return null; }
  configureAndroidAudioPeer(): Promise<void> {
    return Promise.reject(new Error("请在 Android 设备上配置本机音频连接。"));
  }

  getAndroidCameraSettings(): Promise<UiAndroidCameraSettings | null> { return Promise.resolve(null); }
  refreshAndroidCameraSources(): Promise<UiAndroidCameraSettings> { return Promise.reject(new Error("Android camera settings require the Android backend")); }
  selectAndroidCameraSource(): Promise<UiAndroidCameraSettings> { return Promise.reject(new Error("Android camera settings require the Android backend")); }
  selectAndroidCameraQuality(): Promise<UiAndroidCameraSettings> { return Promise.reject(new Error("Android camera settings require the Android backend")); }

}

export function createCapyIOApi(): CapyIOApi {
  if (window.__TAURI_INTERNALS__) return new TauriCapyIOApi();
  if (window.CapyIOAndroid) return new AndroidNodeCapyIOApi();
  return new BrowserMockCapyIOApi();
}
