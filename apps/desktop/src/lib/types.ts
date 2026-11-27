export type BackendMode = "android_node" | "browser_mock" | "node_runtime";
export interface UiEnrollmentStatus {
  discoveryState?: string;
  discoveryMessage?: string;
  candidates?: Array<{ nodeId: string; name: string; host: string; port: number }>;
  phase: string;
  pin?: string | null;
  endpoint?: string | null;
  peerNodeId?: string | null;
  peerName?: string | null;
  peerControlHost?: string | null;
  peerControlPort?: number | null;
  message: string;
}
export interface UiEnrollmentRequest {
  trustedPersonal?: boolean;
  action: 'welcome' | 'join' | 'approve' | 'cancel' | 'recover' | 'discover';
  host?: string;
  port?: number;
  pin?: string;
}
export interface UiAndroidAudioPeerSettings {
  schemaVersion: 1;
  direction: "microphone" | "speaker";
  savedPeer: { host: string; localPort: number; peerPort: number } | null;
}

export type RouteState =
  | "draft"
  | "prepared"
  | "starting"
  | "active"
  | "stopping"
  | "stopped"
  | "failed"
  | "offline";

export interface UiMetricSet {
  estimatedLatencyMs: number | null;
  packetLossPercent: number | null;
  bufferFillMs: number | null;
  simulated: boolean;
}

export interface UiPort {
  portId: string;
  nodeId: string;
  nodeName: string;
  capabilityName: string;
  capabilityClass: string;
  portName: string;
  direction: "source" | "sink" | "control";
}

export interface UiRoute {
  id: string;
  sourceCapabilityId: string | null;
  sinkCapabilityId: string | null;
  title: string;
  summary: string;
  profile: string;
  backend: string;
  state: RouteState;
  active: boolean;
  authorization: "pending" | "authorized" | "denied" | "revoked" | "unknown";
  authorizationExpiresAtMs: number | null;
  source: UiPort;
  sink: UiPort;
  formatSummary: string | null;
  qosModes: string[];
  projectionNote: string;
  error?: string | null;
  metrics: UiMetricSet;
}

export interface UiNode {
  id: string;
  displayName: string;
  platform: string;
  platformVersion: string;
  runtimeVersion?: string;
  online: boolean;
  local: boolean;
  capabilityCount: number;
}

export type CapabilityAvailability = "available" | "busy" | "permission_required" | "offline";
export type PermissionRequirement = "none" | "user_confirmation" | "foreground_service" | "privileged";

export interface UiCapabilityPort {
  id: string;
  displayName: string;
  direction: "source" | "sink" | "control";
  profile: string;
  formats: string[];
}

export interface UiCapability {
  id: string;
  nodeId: string;
  nodeName: string;
  displayName: string;
  capabilityClass: string;
  local: boolean;
  availability: CapabilityAvailability;
  permissionRequirement: PermissionRequirement;
  inventorySource: "android_node_catalog" | "runtime_catalog" | "authenticated_peer_catalog" | "host_adapter_catalog";
  simulated: boolean;
  selectableForSharing: boolean;
  selectedForSharing: boolean;
  ports: UiCapabilityPort[];
}

export interface UiAdapter {
  nodeId: string;
  id: string;
  nodeName: string;
  displayName: string;
  adapterType: string;
  deploymentMode: string;
  state: string;
  health: string;
  capabilityCount: number;
}

export interface UiEvent {
  sequence: number;
  summary: string;
}

export type GamepadButton =
  | "south"
  | "east"
  | "west"
  | "north"
  | "left_shoulder"
  | "right_shoulder"
  | "left_stick"
  | "right_stick"
  | "select"
  | "start"
  | "guide"
  | "touchpad"
  | "paddle1"
  | "paddle2"
  | "paddle3"
  | "paddle4";

export interface UiGamepadAxis2 {
  x: number;
  y: number;
}

export interface UiGamepadState {
  schemaVersion: 1;
  source: "desktop_simulator" | "android_touch";
  simulated: boolean;
  profile: "capyio.input.gamepad-state/1";
  streamEpoch: number;
  sequence: number | null;
  sourceTimestampNanos: number | null;
  pressedButtons: GamepadButton[];
  dpad: UiGamepadAxis2;
  leftStick: UiGamepadAxis2;
  rightStick: UiGamepadAxis2;
  leftTrigger: number;
  rightTrigger: number;
  lastUpdate: string;
  androidInput: UiAndroidInput;
  motion: UiGamepadMotion;
}

export interface UiGamepadMotion {
  source: "stationary_fixture" | "android_sensors" | "unavailable";
  sourceTimestampNanos: number | null;
  acceleration: [number, number, number];
  angularVelocity: [number, number, number];
}

export interface UiAndroidInput {
  supported: boolean;
  status: "unsupported" | "idle" | "listening" | "connected" | "stopped" | "failed";
  endpoint: string | null;
  lanHostHint: string | null;
  pairingToken: string | null;
  peerConnected: boolean;
  acceptedPackets: number;
  rejectedPackets: number;
  replayedPackets: number;
  peerTimeouts: number;
  projectionQueueFull: number;
  packetAgeMillis: number | null;
  remoteSequence: number | null;
  lastEvent: string;
}

export type GamepadControlUpdate =
  | { kind: "button"; button: GamepadButton; pressed: boolean }
  | { kind: "dpad"; x: number; y: number }
  | { kind: "stick"; stick: "left" | "right"; x: number; y: number }
  | { kind: "trigger"; trigger: "left" | "right"; value: number }
  | { kind: "reset" };

export interface UiTouchpadContact {
  contactId: number;
  x: number;
  y: number;
  pressure: number;
}

export interface UiTouchpadState {
  schemaVersion: 1;
  source: "android_shared_ui";
  profile: "capyio.input.touchpad-frames/1";
  streamEpoch: number;
  sequence: number;
  status: "idle" | "starting" | "active" | "stopping" | "failed";
  contacts: UiTouchpadContact[];
}

export interface TouchpadControlUpdate {
  contacts: UiTouchpadContact[];
}

export type QuickActionOperation = "start" | "retry" | "stop";

export interface UiQuickAction {
  schemaVersion: 2;
  id: string;
  kind: "capability_control" | "route_control";
  title: string;
  summary: string;
  status: "blocked" | "idle" | "starting" | "active" | "stopping" | "offline" | "failed";
  simulated: boolean;
  routeId: string | null;
  routeState: RouteState | null;
  routeEpoch: number | null;
  availableOperations: QuickActionOperation[];
  evidenceLevel: "not_started" | "process_and_route_state" | "stable_tcp_receiver_presence" | "stable_phone_tcp_presence" | "native_receiver_process_ready_only";
  connectionHint: string | null;
  problemCode: string | null;
  problem: string | null;
}

export interface UiAndroidAudioFormat {
  sampleRateHz: number;
  channelCount: number;
  encoding: string;
  framesPerBuffer: number;
}

export interface UiAndroidAudioCapability {
  state: "stopped" | "starting" | "active" | "stopping" | "failed";
  generation: number;
  framesProcessed: number;
  permissionReady: boolean;
  actualFormat: UiAndroidAudioFormat | null;
  problemCode: string | null;
}

export interface UiAndroidAudioState {
  schemaVersion: 1;
  nodeId: string;
  microphone: UiAndroidAudioCapability;
  speaker: UiAndroidAudioCapability;
}

export interface UiAndroidCameraSource {
  key: string;
  cameraId: string;
  facing: "front" | "back" | "external" | "unknown";
  zoomRatioMilli: number | null;
}

export interface UiAndroidCameraSettings {
  schemaVersion: 1;
  state: "stopped" | "starting" | "active" | "failed";
  generation: number;
  transportStatus?: string;
  capturedFrames?: number;
  encodedAccessUnits?: number;
  sentAccessUnits?: number;
  exportDroppedAccessUnits?: number;
  permissionReady: boolean;
  selectedSourceKey: string | null;
  quality: "economy" | "balanced" | "clear";
  problemCode: string | null;
  sources: UiAndroidCameraSource[];
}

export interface UiControlPlaneStatus {
  schemaVersion: 1;
  simulated: boolean;
  discoveryState: "not_started" | "listening" | "simulated";
  pairingState: "IdentityUnavailable" | "RePairRequired" | "not_configured" | "ready" | "failed" | "simulated";
  transportState: "not_connected" | "connected" | "simulated";
  catalogExchangeState: "not_connected" | "active" | "simulated";
  discoveredCandidateCount: number;
  pairedPeerCount: number;
  authenticatedConnectionCount: number;
  listenPort: number | null;
  pairingStorePath?: string | null;
  processUserSid?: string | null;
}

export interface UiSnapshot {
  runtimeRevision?: number;
  observationRevision?: string;
  audioLevels?: {routeId: string; peakPermille: number; sampledAtMs: number}[];
  audioChecks?: UiAudioSelfCheck[];
  backendMode: BackendMode;
  schemaVersion: 6;
  projectVersion: string;
  controlPlane: UiControlPlaneStatus;
  nodes: UiNode[];
  capabilities: UiCapability[];
  routes: UiRoute[];
  portLeases?: UiPortLease[];
  adapters: UiAdapter[];
  events: UiEvent[];
  warnings: string[];
}

export interface UiPortLease {
  nodeId: string;
  capabilityId: string;
  portId: string;
  routeId: string;
  sessionId: string;
  expiresAtMs: number;
}

export interface UiDiagnostics {
  backend: string;
  version: string;
  revision: string;
  builtAt: string;
  checks: { label: string; detail: string }[];
  readiness?: UiNativeReadiness;
}

export interface UiBuildIdentity {
  applicationId: string;
  version: string;
  runtimeVersion?: string;
  revision: string;
  builtAt: string;
  processId: number;
}
export interface UiReadinessCheck {
  id: string;
  label: string;
  state: 'ready' | 'blocked' | 'unknown' | 'warning';
  detail: string;
  action: 'refresh' | 'permissions' | 'installation' | 'connection';
}
export interface UiNativeReadiness {
  schemaVersion: 1;
  identity?: UiBuildIdentity;
  uiIdentity?: UiBuildIdentity;
  checks: UiReadinessCheck[];
}

export interface UiDisplaySelection {
  mirror?: boolean;
  automatic?: boolean;
  width: number;
  height: number;
  refreshMillihertz: number;
  bitrateKbps: number;
}
export interface UiDisplayUse {
  state: string;
  routes?: {id: string; peer: string; state: string; diagnostics: string[]; mode?: {width:number; height:number; refreshMillihertz:number} | null}[];
}
export interface UiDisplayPeer {
  nodeId: string;
  displayName: string;
  displayAvailable?: boolean;
  modes?: {width: number; height: number; refreshMillihertz: number; scalePercent: number}[];
}

export interface UiDisplaySenderState {
  schemaVersion: 1;
  available: boolean;
  state: "unavailable" | "stopped" | "starting" | "running" | "stopping" | "failed";
  generation: number;
  problemCode: string | null;
}

export type ControllerUseMode = 'dsu' | 'xbox360' | 'ds4';
export interface UiControllerPeer { nodeId: string; displayName: string; }
export interface UiCameraUse {
  peerNodeId: string;
  status: 'idle' | 'awaiting_consent' | 'starting' | 'active' | 'stopping' | 'failed';
  error?: string | null;
}
export type AudioUseDirection = 'microphone' | 'speaker';
export interface UiAudioPeer { nodeId: string; displayName: string; directions: AudioUseDirection[]; }
export interface UiAudioUse {
  mix?: {gain:number; muted:boolean; peak:number; rms:number};
  sourceName?: string | null;
  mic_zero_frame_recovery_count?:number;
  routeId?: string;
  selfCheck?: UiAudioSelfCheck | null;
  microphoneLevel?: {peakPermille: number; sampledAtMs: number; source: 'android_capture'};
  peerNodeId: string;
  direction: AudioUseDirection;
  status: 'idle' | 'awaiting_consent' | 'starting' | 'active' | 'stopping' | 'failed';
  waitingMedia?: boolean;
  message?: string;
  error?: string | null;
}
export interface UiAudioSelfCheck {
  routeId: string; requestId: string; action: number;
  captureSeen: boolean; windowsReceived: boolean; consumerReceived: boolean; signalDetected: boolean; detail: string;
}
export interface UiControllerUse {
  telemetry?: { sequence: number; ageMs: number; buttons: number; left: number[]; right: number[];
    triggers: number[]; gyro: number[] | null; accel: number[] | null; motors: number[] | null };
  peerNodeId: string;
  mode: ControllerUseMode;
  status: 'idle' | 'awaiting_consent' | 'starting' | 'active' | 'stopping' | 'failed';
  error?: string | null;
}

export interface UiTransport {
  bearer: 'USB' | 'LAN' | 'Tailscale' | null;
  rttMicros: number | null;
  plane: 'data' | 'control';
}
export interface UiMeshStatus {
  revision: number;
  peers: {nodeId: string; displayName?: string; revoked?: boolean; trustedPersonal: boolean;
    state: string; transport?: UiTransport | null; error?: string}[];
  autoConnect: boolean;
}

export type AudioCodingMode = "auto" | "opus" | "pcm";
export interface VirtualAudioStatus {
  gain: number; muted: boolean; peak: number; rms: number; quality: string | null;
  defaultOutput: boolean; defaultInput: boolean; codingMode: AudioCodingMode;
  listen: boolean; error: string | null;
}
export type VirtualAudioChange = Partial<Pick<VirtualAudioStatus,'gain'|'muted'|'defaultOutput'|'defaultInput'|'codingMode'|'listen'>>;
export interface CameraPreview { active: boolean; sequence: number; width: number; height: number; dataUrl: string | null }

export type ScreenOrientationLock = 'auto' | 'locked' | 'landscape' | 'reverse_landscape' | 'sensor_landscape';
export type AccessibilityKvmState = 'ready' | 'unbound' | 'disabled';

export interface CapyIOApi {
  virtualAudioStatus?(routeId: string): Promise<VirtualAudioStatus | null>;
  changeVirtualAudio?(routeId: string, change: VirtualAudioChange): Promise<void>;
  getCameraPreview?(routeId?: string): Promise<CameraPreview>;
  setTouchpadSurfaceVisible?(visible: boolean): void;
  startTouchpadUse?(peerNodeId: string): Promise<void>;
  stopTouchpadUse?(): Promise<void>;
  touchpadUseStatus?(): Promise<string>;
  getMeshStatus?(): Promise<UiMeshStatus>;
  workstation?: import('./workstation').WorkstationApi;
  getLoginAutostart?(): Promise<boolean>;
  setLoginAutostart?(enabled: boolean): Promise<boolean>;
  controlCamera?(routeId: string, kind: number, value: number): Promise<number>;
  setCameraPowerSaving?(enabled: boolean): Promise<void>;
  getAutoConnect?(): Promise<boolean>;
  setAutoConnect?(enabled: boolean): Promise<void>;
  connectPeerNow?(nodeId: string): Promise<void>;
  setPeerTrustedPersonal?(nodeId: string, expectedRevision: number, trustedPersonal: boolean): Promise<void>;
  resetV2Pairing?(): Promise<void>;
  audioSelfCheck(routeId: string, requestId: string, cancel: boolean): Promise<void>;
  getAudioTarget(direction: AudioUseDirection): Promise<string | null>;
  rememberAudioTarget(direction: AudioUseDirection, nodeId: string): Promise<void>;
  getCameraPeers(): Promise<UiControllerPeer[]>;
  getCameraUse(): Promise<UiCameraUse | null>;
  startCameraUse(peerNodeId: string): Promise<void>;
  stopCameraUse(): Promise<void>;
  getAudioPeers(): Promise<UiAudioPeer[]>;
  getAudioUses(): Promise<UiAudioUse[]>;
  getMixer?(): Promise<import('./audio-mixer').MixerRow[]>;
  setMix?(routeId: string, gain: number, muted: boolean): Promise<void>;
  audioProcesses?(): Promise<{pid:number;name:string}[]>;
  startHubAudio?(peer:string,capability:string,source:import('./audio-mixer').AudioHubSource):Promise<void>;
  stopHubAudio?(routeId:string):Promise<void>;
  startAudioUse(peerNodeId: string, direction: AudioUseDirection): Promise<void>;
  stopAudioUse(direction: AudioUseDirection, routeId?: string): Promise<void>;
  getControllerPeers(): Promise<UiControllerPeer[]>;
  getControllerUse(): Promise<UiControllerUse | null>;
  startControllerUse(peerNodeId: string, mode: ControllerUseMode): Promise<void>;
  stopControllerUse(): Promise<void>;
  getGamepadMotionSettings(): Promise<{ enabled: boolean; available: boolean; calibrated?: boolean; independentActive: boolean; deadzone: number; gyroPercent: number } | null>;
  setGamepadTuning(deadzone: number, gyro: number): Promise<void>;
  setGamepadMotionEnabled(enabled: boolean): Promise<void>;
  calibrateGamepadGyro?(): Promise<void>;
  getScreenOrientationLock?(): Promise<ScreenOrientationLock>;
  setScreenOrientationLock?(mode: ScreenOrientationLock): Promise<void>;
  setAndroidControllerMode(mode: 'touch' | 'motion' | 'stopped'): Promise<void>;
  sendPeerClipboard?(peer:string):Promise<void>;
  accessibilityKvmEnabled?(): Promise<boolean>;
  accessibilityKvmState?(): Promise<AccessibilityKvmState>;
  openAccessibilitySettings?(): Promise<void>;
  getPeerClipboardEnabled?(peer:string):Promise<boolean>;
  setPeerClipboardEnabled?(peer:string,enabled:boolean):Promise<void>;
  getTouchpadPreferences?(peer?:string):Promise<{options:number;revision:number;pending?:boolean;error?:string|null}|null>;
  setTouchpadPreferences?(peer:string|undefined,revision:number,options:number):Promise<void>;
  getRemoteControllerSettings(nodeId: string): Promise<{nodeId: string; revision: number; motionEnabled: boolean; hapticsStrength: number; touchpadOptions?:number|null; pending: boolean; error?: string | null} | null>;
  setRemoteControllerSettings(nodeId: string, expectedRevision: number, motionEnabled: boolean, hapticsStrength: number): Promise<void>;
  getHapticsSettings(): Promise<{ strength: number; available: boolean; executedFrames?: number; rumbleCount?: number; networkActive?: boolean } | null>;
  setHapticsStrength(percent: number): Promise<void>;
  setGamepadImmersive(active: boolean): Promise<void>;
  openOfficeDisplay?(peer?: string): Promise<void>;
  getGamepadLayout(): Promise<string | null>;
  saveGamepadLayout(layout: string): Promise<void>;
  getResourceRequests(): Promise<UiResourceRequest[]>;
  resolveResourceRequest(routeId: string, allow: boolean, remember?: boolean): Promise<void>;
  clearRememberedResourcePermissions?(): Promise<void>;
  getPairedPeers(): Promise<UiPairedPeer[]>;
  getEnrollmentStatus(): Promise<UiEnrollmentStatus>;
  getEnrollmentAddresses(): Promise<string[]>;
  enrollmentAction(request: UiEnrollmentRequest): Promise<UiEnrollmentStatus>;
  checkPairedCredential(nodeId: string): Promise<void>;
  getDiscoveryCandidates(): Promise<UiDiscoveryCandidate[]>;
  getDiscoveryInterfaces(): Promise<UiDiscoveryInterface[]>;
  connectDiscoveredPeer(nodeId: string): Promise<void>;
  connectPairedPeerAt(nodeId: string, host: string, port: number): Promise<void>;
  getControlConnectionFailure(): Promise<string | null>;
  startPairedListener(nodeId: string, bindHost: string, port: number): Promise<number>;
  stopPairedListener(): Promise<void>;
  getPairedListenerStatus(): Promise<{nodeId: string; bindHost: string; port: number} | null>;
  disconnectPeer(nodeId: string): Promise<void>;
  createPairingInvitation(nodeId: string, displayName: string, renewExisting?: boolean): Promise<string>;
  importPairingInvitation(): Promise<void>;
  getDisplayPeers(): Promise<UiDisplayPeer[]>;
  getDisplayUse(): Promise<UiDisplayUse | null>;
  startDisplayUse(peerNodeId: string, selection: UiDisplaySelection): Promise<void>;
  getDisplayOutputs?(): Promise<{selected: string | null; secondary: string[]}>;
  setDisplayOutput?(output: string | null): Promise<void>;
  stopDisplayUse(operationId?: string): Promise<void>;
  getDisplaySenderState(): Promise<UiDisplaySenderState | null>;
  startDisplaySender(): Promise<UiDisplaySenderState | null>;
  stopDisplaySender(): Promise<UiDisplaySenderState | null>;

  getDiagnostics(): Promise<UiDiagnostics>;
  openDeviceSettings(): Promise<void>;
  getSnapshot(): Promise<UiSnapshot>;
  startDiscovery(interfaceIpv4: string): Promise<UiSnapshot>;
  stopDiscovery(): Promise<UiSnapshot>;

  setLocalCapabilityShared(capabilityId: string, selected: boolean): Promise<UiSnapshot>;
  getBackgroundWaitingEnabled(): Promise<boolean>;
  setBackgroundWaitingEnabled(enabled: boolean): Promise<void>;
  setRemoteCapabilityUse(peerNodeId: string, capabilityId: string, active: boolean): Promise<UiSnapshot>;

  getGamepadState(): Promise<UiGamepadState | null>;

  updateGamepadState(update: GamepadControlUpdate): Promise<UiGamepadState>;
  getTouchpadState(): Promise<UiTouchpadState | null>;
  updateTouchpadState(update: TouchpadControlUpdate): Promise<UiTouchpadState>;

  configureAndroidController(host: string, port: number, token: string): Promise<UiGamepadState>;
  getQuickActions(): Promise<UiQuickAction[]>;
  invokeQuickAction(actionId: string, operation: QuickActionOperation): Promise<UiQuickAction>;

  getAndroidAudioState(): Promise<UiAndroidAudioState | null>;
  configureAndroidAudioPeer(direction: "microphone" | "speaker", host: string, localPort: number, peerPort: number, trustedLabConfirmed: boolean): Promise<void>;
  getAndroidAudioPeerSettings(direction: "microphone" | "speaker"): Promise<UiAndroidAudioPeerSettings | null>;
  getAndroidCameraSettings(): Promise<UiAndroidCameraSettings | null>;
  refreshAndroidCameraSources(): Promise<UiAndroidCameraSettings>;
  selectAndroidCameraSource(sourceKey: string): Promise<UiAndroidCameraSettings>;
  selectAndroidCameraQuality(quality: UiAndroidCameraSettings["quality"]): Promise<UiAndroidCameraSettings>;

}

export interface UiDiscoveryInterface {
  ipv4: string;
  interfaceIndex: number;
}

/** Non-secret pairing metadata, not proof of a live authenticated connection. */
export interface UiPairedPeer {
  nodeId: string;
  displayName: string;
  revoked: boolean;
  /** Invitation issuance time; absent on older hosts, never a credential. */
  pairedAtMs?: number;
}

export interface UiResourceRequest {
  capabilityId?: string;
  resourceKind?: "imu" | "touchpad" | "haptics" | "gamepad" | "microphone" | "speaker" | "camera" | "display";
  routeId: string;
  peerNodeId: string;
  peerName: string;
  capabilityName: string;
  expiresAtMs: number;
}

export interface UiDiscoveryCandidate {
  nodeId: string;
  host: string;
  controlPort: number;
  lastSeenAgeMs: number;
  pairingState: "unpaired" | "paired" | "revoked";
}
