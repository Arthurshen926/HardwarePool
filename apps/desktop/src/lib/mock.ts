import { AudioTargetPreferences } from './audio-experience';
import type {
  CapyIOApi,
  UiAndroidAudioState,
  UiAndroidCameraSettings,
  GamepadButton,
  GamepadControlUpdate,
  UiGamepadState,
  QuickActionOperation,
  ScreenOrientationLock,
  UiQuickAction,
  UiSnapshot,
  TouchpadControlUpdate,
  UiTouchpadState,
} from "./types";

function initialSnapshot(): UiSnapshot {
  return {
    backendMode: "browser_mock",
    schemaVersion: 6,
    projectVersion: "0.1.0",
    controlPlane: {
      schemaVersion: 1,
      simulated: true,
      discoveryState: "simulated",
      pairingState: "simulated",
      transportState: "simulated",
      catalogExchangeState: "simulated",
      discoveredCandidateCount: 0,
      pairedPeerCount: 0,
      authenticatedConnectionCount: 0,
      listenPort: null,
    },
    nodes: [],
    capabilities: [],
    routes: [],
    adapters: [],
    events: [],
    warnings: [],
  };
}

export class BrowserMockCapyIOApi extends AudioTargetPreferences implements CapyIOApi {
  async getCameraPreview() {
    return { active: false, sequence: 0, width: 0, height: 0, dataUrl: null };
  }

  async audioSelfCheck(): Promise<void> {throw Error('模拟页面不能播放测试音或检查真实音频端点');}
  async openDeviceSettings(): Promise<void> { throw new Error('浏览器演示不能修改系统权限。'); }
  async getGamepadMotionSettings() { return null; }
  async getHapticsSettings() { return null; }
  async setHapticsStrength(_percent: number): Promise<void> { throw new Error('模拟页面不配置真实振动器'); }
  async setGamepadTuning(_deadzone: number, _gyro: number): Promise<void> { throw new Error('请在手柄所在节点设置'); }
  async setGamepadMotionEnabled(_enabled: boolean): Promise<void> { throw new Error('模拟页面不配置真实传感器'); }
  async calibrateGamepadGyro(): Promise<void> { throw new Error('模拟页面不校准真实传感器'); }
  async getScreenOrientationLock(): Promise<ScreenOrientationLock> { return this.orientationLock; }
  async setScreenOrientationLock(mode: ScreenOrientationLock): Promise<void> { this.orientationLock = mode; }
  async setAndroidControllerMode(_mode: 'touch' | 'motion' | 'stopped'): Promise<void> { throw new Error('模拟页面不启动真实硬件'); }
  async getRemoteControllerSettings(_nodeId: string) { return null; }
  async getControllerUse() { return null; }
  async getCameraPeers() { return []; }
  async getCameraUse() { return null; }
  async startCameraUse(): Promise<void> { throw new Error('模拟页面不启动真实相机'); }
  async stopCameraUse(): Promise<void> { throw new Error('模拟页面没有真实相机会话'); }
  async getAudioTarget() { return null; }
  async rememberAudioTarget(): Promise<void> { throw Error('演示模式不保存真实设备偏好。'); }
  async getAudioPeers() { return []; }
  async getAudioUses() { return []; }
  async startAudioUse(): Promise<void> { throw new Error('模拟页面不启动真实音频'); }
  async stopAudioUse(): Promise<void> { throw new Error('模拟页面没有真实音频会话'); }
  async getControllerPeers() { return []; }
  async startControllerUse(_peerNodeId: string, _mode: import('./types').ControllerUseMode): Promise<void> { throw new Error('模拟页面不启动跨设备手柄'); }
  async stopControllerUse(): Promise<void> { throw new Error('模拟页面没有真实手柄会话'); }
  async setRemoteControllerSettings(_nodeId: string, _expectedRevision: number, _motionEnabled: boolean, _hapticsStrength: number): Promise<void> { throw new Error('模拟页面不修改远端硬件设置'); }
  async getGamepadLayout(): Promise<string | null> { return localStorage.getItem('capyio.gamepad-layout.v1'); }
  async saveGamepadLayout(layout: string): Promise<void> { localStorage.setItem('capyio.gamepad-layout.v1', layout); }
  async setGamepadImmersive(_active: boolean): Promise<void> {}
  async getBackgroundWaitingEnabled(): Promise<boolean> { return false; }
  async setBackgroundWaitingEnabled(): Promise<void> { throw new Error("模拟模式不提供后台节点等待。"); }
  async getResourceRequests() { return []; }
  async resolveResourceRequest(): Promise<void> { throw new Error("演示目录没有真实授权请求"); }
  async getPairedPeers() { return []; }
  async getEnrollmentStatus() { return { phase: 'unavailable', message: '浏览器模拟模式不提供真实配对。' }; }
  async getEnrollmentAddresses(): Promise<string[]> { return []; }
  async enrollmentAction(): Promise<import('./types').UiEnrollmentStatus> { throw new Error('浏览器模拟模式不提供真实配对。'); }
  async getDisplayPeers() { return []; }
  async getDisplayUse() { return null; }
  async startDisplayUse(): Promise<void> { throw new Error('模拟界面不启动真实显示共享。'); }
  async stopDisplayUse(): Promise<void> { throw new Error('模拟界面不控制真实显示共享。'); }
  async getDisplaySenderState(): Promise<import("./types").UiDisplaySenderState | null> { return null; }
  async startDisplaySender(): Promise<import("./types").UiDisplaySenderState | null> { throw new Error("模拟界面不启动真实显示共享。"); }
  async stopDisplaySender(): Promise<import("./types").UiDisplaySenderState | null> { throw new Error("模拟界面不控制真实显示共享。"); }
  async getDiagnostics() {
    return { backend: "Browser Mock（模拟）", version: "未提供", revision: "未提供", builtAt: "未提供", checks: [{ label: "模拟模式", detail: "没有读取本机硬件或 Windows 依赖。" }] };
  }
  private snapshot = initialSnapshot();
  private gamepad = initialGamepadState();
  private orientationLock: ScreenOrientationLock = 'auto';

  async getSnapshot(): Promise<UiSnapshot> {
    return structuredClone(this.snapshot);
  }

  async getDiscoveryInterfaces() { return []; }
  async getDiscoveryCandidates() { return []; }
  connectDiscoveredPeer(): Promise<void> { return Promise.reject(new Error("模拟界面不建立认证连接。")); }
  connectPairedPeerAt(): Promise<void> { return Promise.reject(new Error("模拟界面不建立认证连接。")); }
  checkPairedCredential(): Promise<void> { return Promise.reject(new Error("模拟界面没有真实配对凭据。")); }
  async getControlConnectionFailure(): Promise<string | null> { return null; }
  startPairedListener(): Promise<number> { return Promise.reject(new Error("模拟界面不监听认证连接。")); }
  stopPairedListener(): Promise<void> { return Promise.reject(new Error("模拟界面没有认证监听。")); }
  async getPairedListenerStatus(): Promise<null> { return null; }
  disconnectPeer(): Promise<void> { return Promise.reject(new Error("模拟界面没有真实认证连接。")); }
  startDiscovery(): Promise<UiSnapshot> { return Promise.reject(new Error("模拟界面不打开网络监听。")); }
  stopDiscovery(): Promise<UiSnapshot> { return Promise.reject(new Error("模拟界面没有真实发现监听。")); }

  async setLocalCapabilityShared(): Promise<UiSnapshot> {
    throw new Error("浏览器预览没有连接本机 Node。");
  }

  async setRemoteCapabilityUse(_peerNodeId: string, _capabilityId: string, _active: boolean): Promise<UiSnapshot> {
    throw new Error("Browser mock has no authenticated remote control connection");
  }

  async getGamepadState(): Promise<UiGamepadState> {
    return structuredClone(this.gamepad);
  }

  async updateGamepadState(update: GamepadControlUpdate): Promise<UiGamepadState> {
    const next = structuredClone(this.gamepad);
    switch (update.kind) {
      case "button": {
        const pressed = new Set<GamepadButton>(next.pressedButtons);
        if (update.pressed) pressed.add(update.button);
        else pressed.delete(update.button);
        next.pressedButtons = [...pressed];
        break;
      }
      case "dpad":
        if (!isDpadValue(update.x) || !isDpadValue(update.y)) throw new Error("D-pad axes must be -1, 0, or 1.");
        next.dpad = { x: update.x, y: update.y };
        break;
      case "stick":
        if (!isAxisValue(update.x) || !isAxisValue(update.y)) throw new Error("Stick axes must be -32767..=32767.");
        if (update.stick === "left") next.leftStick = { x: update.x, y: update.y };
        else next.rightStick = { x: update.x, y: update.y };
        break;
      case "trigger":
        if (!Number.isInteger(update.value) || update.value < 0 || update.value > 65535) throw new Error("Trigger must be 0..=65535.");
        if (update.trigger === "left") next.leftTrigger = update.value;
        else next.rightTrigger = update.value;
        break;
      case "reset":
        next.pressedButtons = [];
        next.dpad = { x: 0, y: 0 };
        next.leftStick = { x: 0, y: 0 };
        next.rightStick = { x: 0, y: 0 };
        next.leftTrigger = 0;
        next.rightTrigger = 0;
        break;
    }
    next.sequence = (next.sequence ?? -1) + 1;
    next.sourceTimestampNanos = Math.max(1, Math.round(performance.now() * 1_000_000));
    next.lastUpdate = update.kind === "reset" ? "reset.neutral" : "control.update";
    this.gamepad = next;
    return structuredClone(next);
  }

  configureAndroidController(): Promise<UiGamepadState> {
    return Promise.reject(new Error("Controller sender configuration requires the Android backend"));
  }

  async getTouchpadState(): Promise<UiTouchpadState | null> {
    return null;
  }

  async updateTouchpadState(_update: TouchpadControlUpdate): Promise<UiTouchpadState> {
    throw new Error("Touchpad surface is available in the Android shared UI.");
  }

  async getQuickActions(): Promise<UiQuickAction[]> {
    return [];
  }

  async invokeQuickAction(_actionId: string, _operation: QuickActionOperation): Promise<UiQuickAction> {
    throw new Error("Physical Quick Actions require the Tauri desktop backend.");
  }

  async getAndroidAudioState(): Promise<UiAndroidAudioState | null> {
    return null;
  }

  async createPairingInvitation(): Promise<string> { throw new Error("模拟界面不签发真实配对凭据。"); }
  async importPairingInvitation(): Promise<void> { throw new Error("模拟界面不导入真实配对邀请。"); }

  async getAndroidAudioPeerSettings() { return null; }
  async configureAndroidAudioPeer(): Promise<void> {
    throw new Error("浏览器模拟不配置真实 Android 音频连接。");
  }

  async getAndroidCameraSettings(): Promise<UiAndroidCameraSettings | null> { return null; }
  async refreshAndroidCameraSources(): Promise<UiAndroidCameraSettings> {
    throw new Error("Android camera inventory requires the Android backend.");
  }
  async selectAndroidCameraSource(): Promise<UiAndroidCameraSettings> {
    throw new Error("Android camera selection requires the Android backend.");
  }
  async selectAndroidCameraQuality(): Promise<UiAndroidCameraSettings> {
    throw new Error("Android camera quality requires the Android backend.");
  }


}

function initialGamepadState(): UiGamepadState {
  return {
    schemaVersion: 1,
    source: "desktop_simulator",
    simulated: true,
    profile: "capyio.input.gamepad-state/1",
    streamEpoch: 1,
    sequence: null,
    sourceTimestampNanos: null,
    pressedButtons: [],
    dpad: { x: 0, y: 0 },
    leftStick: { x: 0, y: 0 },
    rightStick: { x: 0, y: 0 },
    leftTrigger: 0,
    rightTrigger: 0,
    lastUpdate: "neutral.initial",
    androidInput: {
      supported: false,
      status: "unsupported",
      endpoint: null,
      lanHostHint: null,
      pairingToken: null,
      peerConnected: false,
      acceptedPackets: 0,
      rejectedPackets: 0,
      replayedPackets: 0,
      peerTimeouts: 0,
      projectionQueueFull: 0,
      packetAgeMillis: null,
      remoteSequence: null,
      lastEvent: "not_started",
    },
    motion: {
      source: "stationary_fixture",
      sourceTimestampNanos: null,
      acceleration: [0, 0, 9.80665],
      angularVelocity: [0, 0, 0],
    },
  };
}

function isDpadValue(value: number): boolean {
  return Number.isInteger(value) && value >= -1 && value <= 1;
}

function isAxisValue(value: number): boolean {
  return Number.isInteger(value) && value >= -32767 && value <= 32767;
}
