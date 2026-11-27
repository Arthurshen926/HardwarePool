<script setup lang="ts">
import { routeHasCapability } from "./lib/route-capability";
import { computed, nextTick, onMounted, onUnmounted, reactive, ref, watch } from "vue";
import { listen } from "@tauri-apps/api/event";

import AndroidCameraSurface from './components/AndroidCameraSurface.vue';
import AndroidMeshHub from './components/AndroidMeshHub.vue';
import DesktopMeshWorkspace from './components/DesktopMeshWorkspace.vue';
import LoginAutostartSettings from './components/LoginAutostartSettings.vue';
import ResourceIcon from "./components/ResourceIcon.vue";
import AndroidAudioConnection from "./components/AndroidAudioConnection.vue";
import AudioUsePanel from './components/AudioUsePanel.vue';
import FrequentDevices from './components/FrequentDevices.vue';
import DeviceReadiness from './components/DeviceReadiness.vue';
import { androidResourceEntry, controllerResourceMode } from './lib/android-resource-entry';
import CameraUsePanel from './components/CameraUsePanel.vue';
import DisplayReceiverPanel from "./components/DisplayReceiverPanel.vue";
import CapabilityCatalog from "./components/CapabilityCatalog.vue";
import PairedPeerDiagnostics from "./components/PairedPeerDiagnostics.vue";
import PeerEnrollmentPanel from "./components/PeerEnrollmentPanel.vue";
import GamepadSurface from "./components/GamepadSurface.vue";
import GamepadTelemetry from "./components/GamepadTelemetry.vue";
import ControllerSettingsPanel from './components/ControllerSettingsPanel.vue';
import GamepadPreferences from './components/GamepadPreferences.vue';
import ControllerUsePanel from './components/ControllerUsePanel.vue';
import QuickActionCard from "./components/QuickActionCard.vue";
import StatusPill from "./components/StatusPill.vue";
import TouchpadPreferences from "./components/TouchpadPreferences.vue";
import TouchpadSurface from "./components/TouchpadSurface.vue";
import { enqueueTouchpadUpdate } from "./lib/touchpadQueue";
import { createCapyIOApi } from "./lib/api";
import { encodeTrustedEndpointHints, parseTrustedEndpointHints, rememberAuthenticatedEndpoint,
  retainActivelyPairedEndpoints, type TrustedEndpointHint } from "./lib/trusted-endpoints";
import { controlConnectionError, requiresConnectionAttention } from "./lib/peer-connection";
import { automaticConnectionStatus } from "./lib/automatic-connection-status";
import { hasIntegratedRemoteDataBinding, knownRouteUsage } from "./lib/remote-resource-support";
import { clearConnectionProfile, readConnectionProfile, saveConnectionProfile } from "./lib/connection-profile";
import { actionPresentation, backResourceNavigation, createResourceNavigation, initialResourceView, isHomeView, localResourceBindings, moveResourceNavigation, peerResourceGroups, primaryHardwareResources, resourceActions, type ResourceView } from "./lib/resource-navigation";
import type { ControllerUseMode, GamepadControlUpdate, QuickActionOperation, TouchpadControlUpdate, UiAndroidAudioCapability, UiAndroidAudioState, UiAndroidCameraSettings, UiCapability, UiGamepadState, UiQuickAction, UiSnapshot, UiTouchpadState } from "./lib/types";
import { meshDevices, workspaceMode } from './lib/spatial-desk';
import type { MeshDevice } from './lib/spatial-desk';
import { surfaceTitle } from './lib/android-desk-surface';
import type { AndroidDeskSurface } from './lib/android-desk-surface';

const api = createCapyIOApi();
let initialPreferredPeerHost = "";
let initialConnectionProfileMessage = "";
try { initialPreferredPeerHost = readConnectionProfile(window.localStorage)?.preferredPeerIpv4 ?? ""; }
catch { initialConnectionProfileMessage = "已保存的首选对端地址无效，请重新填写。"; }
const TRUSTED_ENDPOINT_STORAGE_KEY = "capyio.authenticated-endpoints.v1";
let initialTrustedEndpointHints: TrustedEndpointHint[] = [];
try { initialTrustedEndpointHints = parseTrustedEndpointHints(window.localStorage.getItem(TRUSTED_ENDPOINT_STORAGE_KEY)); }
catch { /* Corrupt routing hints are ignored; native pairing remains authoritative. */ }
const diagnostics = ref<import("./lib/types").UiDiagnostics | null>(null);
const diagnosticsError = ref("");
async function refreshDiagnostics() {
  diagnosticsError.value = "";
  try { diagnostics.value = await api.getDiagnostics(); }
  catch (error) { diagnosticsError.value = String(error); }
}
const snapshot = ref<UiSnapshot | null>(null);
const loading = ref(true);
const errorMessage = ref("");
const initializationProblems = ref<{ label: string; detail: string }[]>([]);
type PrimaryView = ResourceView;
const requestedView = new URLSearchParams(window.location.search).get("view");
let savedView: string | null = null;
try { savedView = window.localStorage.getItem("capyio.home-view"); } catch { /* Some native hosts disable web storage. */ }
const initialView = initialResourceView(window.CapyIOAndroid && requestedView === 'quick' ? 'remote' : requestedView, savedView);
const navigation = ref(createResourceNavigation(initialView));
const view = computed(() => navigation.value.current.view);
const parentView = computed(() => navigation.value.home);
const selectedActionId = computed(() => navigation.value.current.actionId);
const backLabel = computed(() => {
  const previous = navigation.value.history.at(-1);
  if (previous?.view === "quick") {
    const action = quickActions.value.find(item => item.id === previous.actionId);
    return action ? actionPresentation(action).title : "资源详情";
  }
  return { local: "本机共享", remote: "远程资源", settings: "设置", readiness: "设备就绪", controller: "手柄与体感", touchpad: "触控板", display: "显示共享", imu: "兼容 IMU 接入", workspace: "开发诊断", quick: "资源详情", capability: "资源详情", "audio-settings": "音频连接设置" }[previous?.view ?? parentView.value];
});
const pageHeading = ref<HTMLElement | null>(null);
const selectedAction = computed(() => quickActions.value.find((action) => action.id === selectedActionId.value));
const selectedLocalAudioDirection = computed(() => {
  if (!androidNode.value) return undefined;
  if (selectedActionId.value === 'capyio.quick-action.android-speaker') return 'speaker';
  if (selectedActionId.value === 'capyio.quick-action.android-microphone') return 'microphone';
  return undefined;
});
function capabilityKey(c: UiCapability) { return c.nodeId + "/" + c.id; }
const selectedCatalogCapability = computed(() => (snapshot.value?.capabilities ?? []).find(capability => capabilityKey(capability) === selectedActionId.value && !capability.simulated));
const selectedCatalogNode = computed(() => (snapshot.value?.nodes ?? []).find(node => node.id === selectedCatalogCapability.value?.nodeId));
const selectedCatalogRoutes = computed(() => (snapshot.value?.routes ?? []).filter(route => selectedCatalogCapability.value && routeHasCapability(route,selectedCatalogCapability.value)));
const selectedRemoteCapabilityInUse = computed(() => !selectedCatalogCapability.value?.local && selectedCatalogRoutes.value.some(route => ['prepared', 'starting', 'active', 'stopping'].includes(route.state)));
const selectedRemoteCapabilityPending = computed(() => !selectedCatalogCapability.value?.local && selectedCatalogRoutes.value.some(route => route.state === "draft" && route.authorization === "pending"));
const selectedCatalogLeases = computed(() => (snapshot.value?.portLeases ?? []).filter(lease => lease.nodeId === selectedCatalogCapability.value?.nodeId && lease.capabilityId === selectedCatalogCapability.value?.id));
const pageTitle = computed(() => ({ local: "本机共享", remote: androidNode.value ? '设备中枢' : '空间桌面', settings: "设置", readiness: '设备就绪', quick: selectedAction.value ? actionPresentation(selectedAction.value).title : "资源操作", capability: selectedCatalogCapability.value?.displayName ?? "资源详情", workspace: "开发诊断", controller: "手柄与体感", touchpad: "触控板", display: "显示共享", imu: "兼容 IMU 接入", "audio-settings": "音频连接设置" })[view.value]);
const isPrimaryView = computed(() => isHomeView(view.value));
const workflowPeer = ref<string>();
const workflowControllerMode = ref<import('./lib/types').ControllerUseMode>();
async function navigate(next: PrimaryView, actionId: string | null = selectedActionId.value, peer?: string): Promise<void> {
  workflowControllerMode.value = next === 'controller' && peer ? controllerResourceMode(selectedCatalogCapability.value ?? null) : undefined;
  workflowPeer.value = peer;
  navigation.value = moveResourceNavigation(navigation.value, next, actionId);
  if (isHomeView(next)) {
    try { window.localStorage.setItem("capyio.home-view", next); } catch { /* Navigation remains available without storage. */ }
  }
  await focusPage();
}
async function focusPage(): Promise<void> {
  await nextTick();
  pageHeading.value?.focus({ preventScroll: true });
  pageHeading.value?.scrollIntoView({ block: 'start', behavior: 'instant' });
  document.scrollingElement?.scrollTo({ top: 0, behavior: 'instant' });
  window.scrollTo({ top: 0, behavior: 'instant' });
}
async function goBack(): Promise<void> {
  navigation.value = backResourceNavigation(navigation.value);
  await focusPage();
}
function openAction(action: UiQuickAction): void {
  const controllerAction = ['capyio.quick-action.android-gamepad', 'capyio.quick-action.android-imu', 'capyio.quick-action.android-haptics'].includes(action.id);
  void navigate(controllerAction ? 'controller' : 'quick', action.id);
}
function inspectCapability(capability: UiCapability): void {
  void navigate("capability", capabilityKey(capability));
}
const gamepad = ref<UiGamepadState | null>(null);
const controllerUse = ref<import('./lib/types').UiControllerUse | null>(null);
const controllerUseBusy = ref(false);
const controllerUseError = ref('');
const controllerPeers = ref<import('./lib/types').UiControllerPeer[]>([]);
const controllerUseNodes = computed(() => {
  if (androidNode.value) return controllerPeers.value.map(peer => ({ id: peer.nodeId, displayName: peer.displayName, platform: 'windows', platformVersion: '', online: true, local: false, capabilityCount: 0 }));
  const catalogNodes = (snapshot.value?.nodes ?? []).filter(node => !node.local && node.online
    && activePairedPeers.value.some(peer => peer.nodeId === node.id)
    && node.platform.toLowerCase() === 'android');
  return catalogNodes;
});
let controllerUseReading = false;
let controllerFullscreenPending = false;
let controllerRevision = 0;
const gamepadPeer = ref('');
const surfaceChanging = ref(false);
const suspendSurfaceInput = ref(false);
const surfaceController = computed(() => controllerUse.value?.peerNodeId === gamepadPeer.value ? controllerUse.value : null);
async function refreshControllerUse(): Promise<void> {
  if (controllerUseReading) return;
  controllerUseReading = true;
  const revision = controllerRevision;
  try {
    if (androidNode.value) controllerPeers.value = await api.getControllerPeers();
    const previous = controllerUse.value;
    const observed = await api.getControllerUse();
    if (revision !== controllerRevision || surfaceChanging.value) return;
    controllerUse.value = observed;
    if (hubSurface.value === 'gamepad') { controllerFullscreenPending = false; return; }
    if (androidNode.value && controllerUse.value?.status === 'active' && controllerUse.value.mode !== 'dsu'
      && (previous?.status !== 'active' || previous.peerNodeId !== controllerUse.value.peerNodeId)) controllerFullscreenPending = true;
    if (controllerUse.value?.status !== 'active') controllerFullscreenPending = false;
    if (controllerFullscreenPending && !resourceRequests.value.length) {
      if (await enterGamepadFullscreen()) controllerFullscreenPending = false;
    }
    if (previous?.status === 'active' && controllerUse.value?.status !== 'active' && gamepadFullscreenRequested.value) exitGamepadFullscreen();
  } catch (error) { if (androidNode.value) controllerPeers.value = []; controllerUseError.value = normalizeError(error); }
  finally { controllerUseReading = false; }
}
async function startControllerUse(peerNodeId: string, mode: import('./lib/types').ControllerUseMode): Promise<void> {
  if (controllerUseBusy.value) return;
  controllerUseBusy.value = true; controllerUseError.value = '';
  try { await api.startControllerUse(peerNodeId, mode); await refreshControllerUse(); }
  catch (error) { controllerUseError.value = normalizeError(error); }
  finally { controllerUseBusy.value = false; }
}
async function stopControllerUse(): Promise<void> {
  if (controllerUseBusy.value) return;
  controllerUseBusy.value = true; controllerUseError.value = '';
  try { await api.stopControllerUse(); exitGamepadFullscreen(); await refreshControllerUse(); }
  catch (error) { controllerUseError.value = normalizeError(error); }
  finally { controllerUseBusy.value = false; }
}
const gamepadBusy = ref(false);
const gamepadMotion = ref<Awaited<ReturnType<typeof api.getGamepadMotionSettings>>>(null);
const gamepadMotionBusy = ref(false);
const androidControllerMode = ref<'touch' | 'motion'>('touch');
const androidControllerModeBusy = ref(false);
const androidControllerModeMessage = ref('');
const androidControllerActions = computed(() => quickActions.value.filter(action =>
  !action.simulated && ['capyio.quick-action.android-gamepad', 'capyio.quick-action.android-imu'].includes(action.id)));
const androidTouchControllerActive = computed(() => androidControllerActions.value.some(action =>
  action.id === 'capyio.quick-action.android-gamepad' && action.status === 'active'));
async function applyAndroidControllerMode(stop = false): Promise<void> {
  if (androidControllerModeBusy.value) return;
  androidControllerModeBusy.value = true;
  androidControllerModeMessage.value = '';
  try {
    exitGamepadFullscreen();
    await api.setAndroidControllerMode(stop ? 'stopped' : androidControllerMode.value);
    quickActions.value = await api.getQuickActions();
    await refreshGamepad();
    androidControllerModeMessage.value = '命令已提交，实际采集状态见下方。';
  } catch (error) { androidControllerModeMessage.value = normalizeError(error); }
  finally { androidControllerModeBusy.value = false; }
}
const hapticsSettings = ref<Awaited<ReturnType<typeof api.getHapticsSettings>>>(null);
const hapticsBusy = ref(false);
const controllerSettingsNodes = computed(() => (snapshot.value?.nodes ?? []).filter(node => !node.local && node.online
  && snapshot.value?.capabilities.some(capability => !capability.simulated && capability.nodeId === node.id
    && ['gamepad', 'imu', 'haptics'].includes(capability.capabilityClass))));
async function changeHapticsStrength(event: Event): Promise<void> {
  hapticsBusy.value = true;
  try {
    await api.setHapticsStrength(Number((event.target as HTMLInputElement).value));
    hapticsSettings.value = await api.getHapticsSettings();
  } catch (error) { errorMessage.value = normalizeError(error); }
  finally {
    (event.target as HTMLInputElement).value = String(hapticsSettings.value?.strength ?? 70);
    hapticsBusy.value = false;
  }
}
async function changeTuning(event: Event, key: 'deadzone' | 'gyroPercent') {
  if (!gamepadMotion.value) return;
  const settings = { ...gamepadMotion.value, [key]: Number((event.target as HTMLInputElement).value) };
  try {
    await api.setGamepadTuning(settings.deadzone, settings.gyroPercent);
    gamepadMotion.value = await api.getGamepadMotionSettings();
  } catch (error) { errorMessage.value = normalizeError(error); }
}
async function toggleRumble(event: Event) {
  try {
    await api.setHapticsStrength((event.target as HTMLInputElement).checked ? 70 : 0);
    hapticsSettings.value = await api.getHapticsSettings();
  } catch (error) { errorMessage.value = normalizeError(error); }
}
async function changeGamepadMotion(event: Event): Promise<void> {
  gamepadMotionBusy.value = true;
  try {
    await api.setGamepadMotionEnabled((event.target as HTMLInputElement).checked);
    gamepadMotion.value = await api.getGamepadMotionSettings();
  } catch (error) { errorMessage.value = normalizeError(error); }
  finally {
    (event.target as HTMLInputElement).checked = gamepadMotion.value?.enabled ?? false;
    gamepadMotionBusy.value = false;
  }
}
const controllerOrientationLock = ref<import('./lib/types').ScreenOrientationLock>('auto');
const controllerGyroMessage = ref('');
async function loadControllerOrientationLock(): Promise<void> {
  if (!androidNode.value || !api.getScreenOrientationLock) return;
  try { controllerOrientationLock.value = await api.getScreenOrientationLock(); }
  catch { /* Keep default auto orientation if bridge read fails. */ }
}
async function changeControllerOrientationLock(event: Event): Promise<void> {
  const select = event.target as HTMLSelectElement;
  const next = select.value as import('./lib/types').ScreenOrientationLock;
  const previous = controllerOrientationLock.value;
  controllerGyroMessage.value = '';
  try {
    await api.setScreenOrientationLock?.(next);
    controllerOrientationLock.value = next;
  } catch (error) {
    select.value = previous;
    controllerGyroMessage.value = normalizeError(error);
  }
}
async function calibrateControllerGyro(): Promise<void> {
  if (!api.calibrateGamepadGyro) return;
  controllerGyroMessage.value = '';
  try {
    await api.calibrateGamepadGyro();
    controllerGyroMessage.value = '已重置陀螺仪零偏。';
  } catch (error) {
    controllerGyroMessage.value = normalizeError(error);
  }
}
const gamepadFullscreenRequested = ref(false);
async function enterGamepadFullscreen(): Promise<boolean> {
  try {
    quickActions.value = await api.getQuickActions();
    gamepad.value = await api.getGamepadState();
    if (hubSurface.value === 'gamepad') return true;
    if (!androidTouchControllerActive.value || gamepad.value?.androidInput.status !== 'connected') {
      androidControllerModeMessage.value = '请先启动触控手柄并连接 Windows 接收器；仅体感模式不需要触控界面。';
      await navigate('controller');
      return false;
    }
    gamepadPeer.value = controllerUse.value?.peerNodeId ?? workflowPeer.value ?? '';
    gamepadFullscreenRequested.value = true;
    await navigate('controller');
    return true;
  } catch (error) { errorMessage.value = normalizeError(error); return false; }
}
function exitGamepadFullscreen(): void {
  updateGamepad({ kind: 'reset' });
  gamepadFullscreenRequested.value = false;
}
const touchpad = ref<UiTouchpadState | null>(null);
const touchpadBusy = ref(false);
const touchpadHapticStrength = ref(50);
const touchpadHapticMessage = ref("");
function saveTouchpadHapticStrength(): void {
  const strength = touchpadHapticStrength.value;
  if (!Number.isInteger(strength) || strength < 0 || strength > 100
    || !window.CapyIOAndroid?.setTouchpadHapticStrength?.(strength)) {
    touchpadHapticMessage.value = "未能保存触控板震动强度，请重试。";
    return;
  }
  touchpadHapticMessage.value = strength === 0 ? "触控板震动已关闭。" : "触控板震动强度已保存。";
}
watch(() => touchpad.value?.status, (status, previous) => {
  if (androidNode.value && status === "active" && previous !== "active" && !hubSurface.value) void navigate("touchpad");
});
const androidAudio = ref<UiAndroidAudioState | null>(null);
const androidCamera = ref<UiAndroidCameraSettings | null>(null);
const cameraSettingsBusy = ref(false);
const preferredPeerHost = ref(initialPreferredPeerHost);
const lastSavedPreferredPeerHost = ref(initialPreferredPeerHost);
const connectionProfileMessage = ref(initialConnectionProfileMessage);
const discoveryCandidates = ref<import("./lib/types").UiDiscoveryCandidate[]>([]);
const discoveryCandidatesError = ref("");
const peerConnectionBusy = ref<string | null>(null);
const autoConnectPaired = ref(true);
const autoConnectionMessage = ref("");
const connectionAttention = ref(new Map<string, string>());
const connectionFailures = ref(new Map<string, string>());
const previouslyConnectedPeers = reactive(new Set<string>());
const pairingMessage = ref("");
const backgroundWaitingEnabled = ref(false);
const backgroundWaitingBusy = ref(false);
const backgroundWaitingMessage = ref("");
const manualControlNodeId = ref("");
const manualControlHost = ref(initialPreferredPeerHost);
const manualControlPort = ref(0);
const manualControlBusy = ref(false);
const manualControlMessage = ref("");
const pairedListenerActive = ref(false);
const pairedListenerMessage = ref("");
const pendingAndroidDials = reactive(new Map<string, TrustedEndpointHint>());
const androidDialPending = computed(() => pendingAndroidDials.has(manualControlNodeId.value));
const pairedPeers = ref<import("./lib/types").UiPairedPeer[]>([]);
const pairedPeersError = ref("");
const credentialCheckBusy = ref(false);
const credentialCheckMessage = ref("");
const trustedEndpointHints = ref(initialTrustedEndpointHints);
const activePairedPeers = computed(() => pairedPeers.value.filter(peer => !peer.revoked));
const automaticConnectionSummary = computed(() => automaticConnectionStatus({
  enabled: autoConnectPaired.value,
  listening: pairedListenerActive.value,
  connected: (snapshot.value?.controlPlane?.authenticatedConnectionCount ?? 0) > 0,
  paired: activePairedPeers.value.length > 0,
  hasEndpoint: trustedEndpointHints.value.some(hint => activePairedPeers.value.some(peer => peer.nodeId === hint.nodeId)),
  hasInterface: controlPlane.value?.discoveryState === "listening",
}));
const manuallyDisconnectedPeerIds = reactive(new Set<string>());
const frequentDeviceEndpoints = computed(() => new Set(activePairedPeers.value.filter(peer =>
  trustedEndpointHints.value.some(hint => hint.nodeId === peer.nodeId)
  || discoveryCandidates.value.some(candidate => candidate.nodeId === peer.nodeId && candidate.pairingState === 'paired'),
).map(peer => peer.nodeId)));
const frequentDeviceBusyPeer = computed(() => peerConnectionBusy.value);
const frequentDeviceBusy = computed(() => Boolean(frequentDeviceBusyPeer.value || manualControlBusy.value));
const quickActions = ref<UiQuickAction[]>([]);
const busyActionId = ref<string | null>(null);
const busyCapabilityId = ref<string | null>(null);
const remoteUseBusy = ref(false);
const resourceRequests = ref<import("./lib/types").UiResourceRequest[]>([]);
const resourceRequestPanel = ref<HTMLElement | null>(null);
const resourceRequestBusy = ref(false);
const resourceRequestError = ref("");
const rememberResourcePermission = ref(true);
const rememberedPermissionMessage = ref("");
let resourceRequestPolling = false;
async function refreshResourceRequests(): Promise<void> {
  if (resourceRequestPolling || resourceRequestBusy.value) return;
  resourceRequestPolling = true;
  try {
    const previous = new Set(resourceRequests.value.map(request => request.routeId));
    resourceRequests.value = await api.getResourceRequests();
    const newlyArrived = resourceRequests.value.some(request => !previous.has(request.routeId));
    if (gamepadFullscreenRequested.value && newlyArrived) exitGamepadFullscreen();
    if (newlyArrived) {
      await nextTick();
      resourceRequestPanel.value?.focus({ preventScroll: true });
      resourceRequestPanel.value?.scrollIntoView({ block: 'start', behavior: 'instant' });
    }
  }
  catch (error) { resourceRequests.value = []; resourceRequestError.value = normalizeError(error); }
  finally { resourceRequestPolling = false; }
}
async function resolveResourceRequest(routeId: string, allow: boolean): Promise<void> {
  if (resourceRequestBusy.value) return;
  resourceRequestBusy.value = true;
  resourceRequestError.value = "";
  try { await api.resolveResourceRequest(routeId, allow, allow && rememberResourcePermission.value); }
  catch (error) { resourceRequestError.value = normalizeError(error); }
  finally { resourceRequestBusy.value = false; await refreshResourceRequests(); }
}
async function clearRememberedResourcePermissions(): Promise<void> {
  try {
    if (!api.clearRememberedResourcePermissions) throw new Error("当前节点尚不支持此设置。");
    await api.clearRememberedResourcePermissions();
    rememberedPermissionMessage.value = "已清除触控板的自动允许记录。下次使用需要确认；当前正在使用的连接不受影响，可用“停止使用”结束。";
  } catch (error) { rememberedPermissionMessage.value = normalizeError(error); }
}
const catalogRefreshing = ref(false);
const catalogUpdatedAt = ref<Date | null>(null);
let livePoll: ReturnType<typeof setInterval> | null = null;
let catalogPoll: ReturnType<typeof setInterval> | null = null;
let controllerPoll: ReturnType<typeof setInterval> | null = null;
let lastControllerRefresh = 0;
function refreshControllerLifecycle(force = false): void {
  const usingController = controllerUse.value !== null && !['idle', 'failed'].includes(controllerUse.value.status);
  if (document.hidden && !usingController && !force) return;
  const now = Date.now();
  if (!force && now - lastControllerRefresh < (document.hidden ? 2000 : 1000)) return;
  lastControllerRefresh = now;
  // Runtime lifetime continues while the WebView is occluded. Keep its compact
  // status separate from unrelated panels and refresh immediately on return.
  void refreshControllerUse();
  if (view.value === 'controller' || usingController) void refreshGamepad();
}
function controllerWindowResumed(event: Event): void {
  if (event.type === 'focus' || !document.hidden) refreshControllerLifecycle(true);
}

const localNode = computed(() => snapshot.value?.nodes.find((node) => node.local));
const recentEvents = computed(() => [...(snapshot.value?.events ?? [])].reverse());
const localCapabilities = computed(() => (snapshot.value?.capabilities ?? []).filter((capability) => capability.local));
const peerCapabilities = computed(() => (snapshot.value?.capabilities ?? []).filter((capability) => !capability.local));
const androidNode = computed(() => snapshot.value?.backendMode === "android_node");
const mode = computed(() => snapshot.value ? workspaceMode(snapshot.value.backendMode) : undefined);
const hubSurface = ref<AndroidDeskSurface>();
const cameraPeer = ref<MeshDevice>();
const hubSurfaceHeading = ref<HTMLElement>();
const deskPeers = computed(() => snapshot.value ? meshDevices(snapshot.value, activePairedPeers.value, meshStatus.value) : []);
const meshOperationBusy = ref(false);
const meshMessage = ref('');
async function launchSurface(surface: AndroidDeskSurface, peer?: MeshDevice) {
  errorMessage.value = '';
  if (!peer) return;
  if (surface === 'display') return; // Native OfficeDisplaySession owns its dialog.
  cameraPeer.value = peer;
  hubSurface.value = surface;
  if (surface === 'gamepad') {
    gamepadPeer.value = peer.id;
    controllerUseError.value = '';
    await Promise.all([refreshGamepad(), refreshControllerUse()]);
  }
  await nextTick();
  hubSurfaceHeading.value?.focus();
}
async function closeSurface() {
  const surface = hubSurface.value;
  hubSurface.value = undefined;
  try {
    if (surface === 'touchpad') await api.stopTouchpadUse?.();
  } catch (error) { meshMessage.value = normalizeError(error); }
  cameraPeer.value = undefined;
  await focusPage();
}
async function changeSurfaceRoute(nextMode?: ControllerUseMode) {
  if (surfaceChanging.value || controllerUseBusy.value) return;
  const observed = surfaceController.value;
  if (nextMode && observed?.mode === nextMode && !['idle','failed'].includes(observed.status)) return;
  const peer = gamepadPeer.value;
  surfaceChanging.value = true;
  controllerRevision++;
  controllerFullscreenPending = false;
  controllerUseError.value = '';
  try {
    const current = await api.getControllerUse();
    const running = current && !['idle', 'failed'].includes(current.status);
    if (running && current.peerNodeId === peer && nextMode === current.mode) return;
    if (nextMode && running && current.peerNodeId !== peer) throw Error('手柄正在另一台设备上使用');
    suspendSurfaceInput.value = true;
    if (running && current.peerNodeId === peer) {
      if (gamepad.value?.androidInput.status === 'connected') updateGamepad({kind: 'reset'});
      await gamepadUpdates;
      await api.stopControllerUse();
      controllerUse.value = null;
    }
    if (nextMode) {
      if (!peer) throw Error('请先在设备中枢选择电脑');
      await api.startControllerUse(peer, nextMode);
    } else {
      gamepadFullscreenRequested.value = false;
      hubSurface.value = undefined;
      cameraPeer.value = undefined;
      gamepadPeer.value = '';
      await navigate('remote');
    }
  } catch (error) {
    controllerUseError.value = normalizeError(error);
  } finally {
    try { controllerUse.value = await api.getControllerUse(); }
    catch (error) { controllerUseError.value ||= normalizeError(error); }
    controllerRevision++;
    suspendSurfaceInput.value = false;
    surfaceChanging.value = false;
  }
}
async function meshConnection(nodeId: string, online: boolean) {
  if (meshOperationBusy.value) return;
  meshOperationBusy.value = true;
  meshMessage.value = '';
  try {
    if (online) await api.disconnectPeer(nodeId);
    else await api.connectPeerNow?.(nodeId);
    await refreshCatalog();
  } catch (error) { meshMessage.value = normalizeError(error); }
  finally { meshOperationBusy.value = false; }
}
async function meshTrust(nodeId: string, trusted: boolean) {
  if (!meshStatus.value || meshOperationBusy.value) return;
  meshOperationBusy.value = true;
  meshMessage.value = '';
  try { await api.setPeerTrustedPersonal?.(nodeId, meshStatus.value.revision, trusted); }
  catch (error) { meshMessage.value = normalizeError(error); }
  finally {
    await refreshPairedPeers();
    meshOperationBusy.value = false;
  }
}
const gamepadImmersive = computed(() => androidNode.value && view.value === 'controller'
  && gamepadFullscreenRequested.value && gamepad.value !== null);
const touchpadImmersive = computed(() => androidNode.value
  && (view.value === "touchpad" || hubSurface.value === 'touchpad')
  && touchpad.value?.status === "active");
const immersiveSurfaceActive = computed(() => touchpadImmersive.value
  || gamepadImmersive.value
  || hubSurface.value === 'touchpad'
  || hubSurface.value === 'gamepad');
watch(touchpadImmersive, active => api.setTouchpadSurfaceVisible?.(active));
watch(() => gamepadImmersive.value || touchpadImmersive.value || !!hubSurface.value, active => {
  if (androidNode.value) void api.setGamepadImmersive(active);
});
const realLocalCapabilities = computed(() => localCapabilities.value.filter((capability) => !capability.simulated));
const primaryLocalCapabilities = computed(() => primaryHardwareResources(realLocalCapabilities.value));
const controllerLocalOptions = computed(() => realLocalCapabilities.value.filter(c =>
  ['imu', 'haptics'].includes(c.capabilityClass) && c.selectableForSharing));
const realPeerGroups = computed(() => peerResourceGroups(snapshot.value?.nodes ?? [], snapshot.value?.capabilities ?? []));
const selectedWindowsAudioDirection = computed(() => !androidNode.value && !selectedCatalogCapability.value?.local && ['microphone','speaker'].includes(selectedCatalogCapability.value?.capabilityClass ?? '') ? selectedCatalogCapability.value!.capabilityClass as 'microphone' | 'speaker' : null);
const selectedAndroidEntry = computed(() => androidNode.value ? androidResourceEntry(selectedCatalogCapability.value ?? null) : null);
const controlPlane = computed(() => snapshot.value?.controlPlane ?? null);
const discoveryStatus = computed(() => controlPlane.value?.discoveryState === "listening" && androidNode.value
  ? "正在广播本机节点"
  : ({ not_started: "未启动监听", listening: "正在监听", simulated: "模拟" })[controlPlane.value?.discoveryState ?? "not_started"]);
const pairingStatus = computed(() => ({ IdentityUnavailable: "本机硬件密钥不可用", RePairRequired: "旧版配对需要重新确认", not_configured: "未配置凭据存储", ready: "已就绪", failed: "存储不可用", simulated: "模拟" })[controlPlane.value?.pairingState ?? "not_configured"]);
const transportStatus = computed(() => ({ not_connected: "没有认证连接", connected: "已有认证连接", simulated: "模拟" })[controlPlane.value?.transportState ?? "not_connected"]);
const catalogExchangeStatus = computed(() => ({ not_connected: "未交换目录", active: "正在交换目录", simulated: "模拟" })[controlPlane.value?.catalogExchangeState ?? "not_connected"]);
const connectedPeerIds = computed(() => new Set((snapshot.value?.nodes ?? []).filter(node => !node.local && node.online).map(node => node.id)));
const synchronizedPairedPeerIds = computed(() => controlPlane.value?.simulated === false
  && controlPlane.value.authenticatedConnectionCount > 0 && controlPlane.value.catalogExchangeState === 'active'
  ? new Set(activePairedPeers.value.filter(peer => connectedPeerIds.value.has(peer.nodeId)).map(peer => peer.nodeId))
  : new Set<string>());
const activeRemoteCapabilities = computed(() => {
  return (snapshot.value?.capabilities ?? []).filter(cap => !cap.local && snapshot.value?.routes.some(route => route.active && routeHasCapability(route, cap)));
});
const localBindings = computed(() => localResourceBindings(localNode.value?.id ?? null, realLocalCapabilities.value, quickActions.value));
const visibleActions = computed(() => {
  const boundIds = new Set(Object.values(localBindings.value).map(action => action.id));
  return resourceActions(quickActions.value, isHomeView(view.value) ? view.value : "settings")
    .filter(action => view.value !== "local" || !boundIds.has(action.id));
});
const selectedCapability = computed(() => realLocalCapabilities.value.find(capability => localBindings.value[capability.id]?.id === selectedActionId.value));
const panelActions = computed(() => quickActions.value.filter(action => !action.simulated && action.kind === "capability_control"
  && view.value === "touchpad" && action.id === "capyio.quick-action.android-touchpad"));

function openAndroidNativeDiagnostics(): void {
  if (!window.CapyIOAndroid?.openNativeDiagnostics()) {
    errorMessage.value = "Android 原生诊断界面不可用";
  }
}

function recordConnectionFailure(nodeId: string, error: unknown): string {
  const reason = controlConnectionError(error);
  connectionFailures.value.set(nodeId, reason);
  if (requiresConnectionAttention(error)) connectionAttention.value.set(nodeId, reason);
  return reason;
}

function recordConnectedEndpoint(endpoint: TrustedEndpointHint): void {
  saveAuthenticatedEndpointHint(endpoint);
  manuallyDisconnectedPeerIds.delete(endpoint.nodeId);
  connectionAttention.value.delete(endpoint.nodeId);
  connectionFailures.value.delete(endpoint.nodeId);
}

async function connectManualControlEndpoint(): Promise<void> {
  const endpoint = {
    nodeId: manualControlNodeId.value.trim(),
    host: manualControlHost.value.trim(),
    port: manualControlPort.value,
  };
  await dialManualEndpoint(endpoint);
}

async function dialManualEndpoint(endpoint: TrustedEndpointHint): Promise<void> {
  if (frequentDeviceBusy.value || pendingAndroidDials.has(endpoint.nodeId) || !activePairedPeers.value.some(peer => peer.nodeId === endpoint.nodeId)) return;
  manualControlBusy.value = true;
  peerConnectionBusy.value = endpoint.nodeId;
  manualControlMessage.value = "正在验证设备身份并交换资源目录…";
  try {
    await api.connectPairedPeerAt(endpoint.nodeId, endpoint.host, endpoint.port);
    if (androidNode.value) {
      pendingAndroidDials.set(endpoint.nodeId, endpoint);
      manualControlMessage.value = "已提交连接请求，正在后台校验配对证书并同步资源。";
      return;
    }
    recordConnectedEndpoint(endpoint);
    snapshot.value = await api.getSnapshot();
    manualControlMessage.value = "已认证连接并同步资源目录。";
  } catch (error) { manualControlMessage.value = recordConnectionFailure(endpoint.nodeId, error); }
  finally {
    manualControlBusy.value = false;
    peerConnectionBusy.value = null;
  }
}

let enrollmentNeedsHandoff = true;
let enrollmentHandoffBusy = false;
const handledEnrollments = new Set<string>();
function enrollmentProgress(status: import("./lib/types").UiEnrollmentStatus): void {
  enrollmentNeedsHandoff = !['idle', 'failed', 'cancelled', 'unavailable', 'recovery_pending'].includes(status.phase);
}
async function refreshEnrollmentHandoff(): Promise<void> {
  if (!enrollmentNeedsHandoff || enrollmentHandoffBusy || document.hidden
    || touchpadImmersive.value || gamepadImmersive.value) return;
  try {
    const status = await api.getEnrollmentStatus();
    enrollmentProgress(status);
    if (status.phase === 'complete' || status.phase === 'recovered') await completeFilelessPairing(status);
  } catch { /* Pairing errors remain visible in the settings panel. */ }
}
async function completeFilelessPairing(status: import("./lib/types").UiEnrollmentStatus): Promise<void> {
  if (!['complete', 'recovered'].includes(status.phase)) return;
  const key = `${status.phase}:${status.peerNodeId}:${status.peerControlHost}:${status.peerControlPort}`;
  if (handledEnrollments.has(key)) { enrollmentNeedsHandoff = false; return; }
  // Keep the completion pending while another connection action owns the form.
  if (enrollmentHandoffBusy || manualControlBusy.value || peerConnectionBusy.value) return;
  enrollmentHandoffBusy = true;
  try {
  await refreshPairedPeers();
  handledEnrollments.add(key);
  enrollmentNeedsHandoff = false;
  if (status.phase !== "complete" || !status.peerNodeId || !status.peerControlHost || !status.peerControlPort) return;
  if (connectedPeerIds.value.has(status.peerNodeId)) return;
  manualControlNodeId.value = status.peerNodeId;
  manualControlHost.value = status.peerControlHost;
  manualControlPort.value = status.peerControlPort;
  manualControlMessage.value = "配对已完成，已填入对方实际控制地址。";
  } finally { enrollmentHandoffBusy = false; }
}

async function refreshPairedListenerStatus(): Promise<void> {
  if (snapshot.value?.backendMode !== "node_runtime") return;
  try {
    const status = await api.getPairedListenerStatus();
    pairedListenerActive.value = status !== null;
    if (status) {
      pairedListenerMessage.value = `后台节点正在端口 ${status.port} 接受已配对设备连接。`;
    }
  } catch (error) { pairedListenerMessage.value = normalizeError(error); }
}

function persistTrustedEndpointHints(): void {
  try { window.localStorage.setItem(TRUSTED_ENDPOINT_STORAGE_KEY, encodeTrustedEndpointHints(trustedEndpointHints.value)); }
  catch { /* The authenticated Session remains usable even if hints cannot be persisted. */ }
}

function saveAuthenticatedEndpointHint(endpoint: TrustedEndpointHint): void {
  try {
    trustedEndpointHints.value = rememberAuthenticatedEndpoint(trustedEndpointHints.value, endpoint);
    persistTrustedEndpointHints();
  } catch { /* A rejected routing hint never turns an authenticated connection into a failure. */ }
}

async function refreshPairedPeers(): Promise<void> {
  try {
    pairedPeers.value = await api.getPairedPeers();
    if (api.getMeshStatus) meshStatus.value = await api.getMeshStatus();
    pairedPeersError.value = "";
    const validIds = new Set(activePairedPeers.value.map(peer => peer.nodeId));
    for (const nodeId of pendingAndroidDials.keys()) if (!validIds.has(nodeId)) pendingAndroidDials.delete(nodeId);
    for (const records of [connectionFailures.value, connectionAttention.value]) {
      for (const nodeId of records.keys()) if (!validIds.has(nodeId)) records.delete(nodeId);
    }
    for (const nodeId of manuallyDisconnectedPeerIds) if (!validIds.has(nodeId)) manuallyDisconnectedPeerIds.delete(nodeId);
    for (const nodeId of previouslyConnectedPeers) if (!validIds.has(nodeId)) previouslyConnectedPeers.delete(nodeId);
    const retained = retainActivelyPairedEndpoints(trustedEndpointHints.value, pairedPeers.value);
    if (retained.length !== trustedEndpointHints.value.length) {
      trustedEndpointHints.value = retained;
      persistTrustedEndpointHints();
    }
    if (!activePairedPeers.value.some(peer => peer.nodeId === manualControlNodeId.value)) {
      manualControlNodeId.value = activePairedPeers.value.length === 1 ? activePairedPeers.value[0]!.nodeId : "";
      useDiscoveredEndpoint();
    }
  } catch (error) {
    meshStatus.value = undefined;
    pairedPeers.value = [];
    manualControlNodeId.value = "";
    pairedPeersError.value = normalizeError(error);
  }
}

async function checkCurrentPairedCredential(): Promise<void> {
  if (!manualControlNodeId.value || credentialCheckBusy.value) return;
  const checkedNodeId = manualControlNodeId.value;
  credentialCheckBusy.value = true;
  credentialCheckMessage.value = "正在检查当前 Windows 账号是否能读取该配对凭据…";
  try {
    await api.checkPairedCredential(checkedNodeId);
    if (manualControlNodeId.value === checkedNodeId) credentialCheckMessage.value = "当前进程可以读取该设备的配对凭据；连接仍需对端证书匹配。";
  } catch (error) {
    if (manualControlNodeId.value === checkedNodeId) credentialCheckMessage.value = normalizeError(error);
  }
  finally { credentialCheckBusy.value = false; }
}

async function refreshBackgroundWaiting(): Promise<void> {
  if (!androidNode.value) return;
  try { backgroundWaitingEnabled.value = await api.getBackgroundWaitingEnabled(); }
  catch (error) { backgroundWaitingMessage.value = normalizeError(error); }
}

async function toggleBackgroundWaiting(): Promise<void> {
  if (backgroundWaitingBusy.value) return;
  const requested = backgroundWaitingEnabled.value;
  backgroundWaitingBusy.value = true;
  backgroundWaitingMessage.value = "";
  try {
    await api.setBackgroundWaitingEnabled(requested);
    backgroundWaitingMessage.value = requested
      ? "正在保持节点在线；通知和连接状态将在服务就绪后更新。"
      : "已关闭后台等待；正在使用的其他资源仍按各自开关运行。";
  } catch (error) {
    backgroundWaitingEnabled.value = !requested;
    backgroundWaitingMessage.value = normalizeError(error);
  } finally {
    backgroundWaitingBusy.value = false;
    window.setTimeout(() => { void refreshBackgroundWaiting(); }, 500);
  }
}

function useDiscoveredEndpoint(): void {
  credentialCheckMessage.value = "";
  manualControlMessage.value = "";
  const candidate = discoveryCandidates.value.find(item => item.nodeId === manualControlNodeId.value && item.pairingState === "paired");
  const cached = trustedEndpointHints.value.find(item => item.nodeId === manualControlNodeId.value);
  if (candidate || cached) {
    manualControlHost.value = (candidate ?? cached)!.host;
    manualControlPort.value = candidate?.controlPort ?? cached!.port;
  } else {
    manualControlHost.value = "";
    manualControlPort.value = 0;
  }
}

async function inspectAttentionPeer(nodeId: string): Promise<void> {
  if (!activePairedPeers.value.some(peer => peer.nodeId === nodeId)) {
    autoConnectionMessage.value = "该设备已不在有效配对列表中，请先刷新已配对设备。";
    return;
  }
  manualControlNodeId.value = nodeId;
  useDiscoveredEndpoint();
  await navigate("settings");
  const addressField = document.getElementById(androidNode.value ? "android-control-host" : "paired-control-host");
  const panel = addressField?.closest("details");
  if (panel) panel.open = true;
  addressField?.focus();
}

watch([view, () => snapshot.value?.backendMode], () => {
  if (view.value === "settings" && snapshot.value?.backendMode === "node_runtime") {
    void refreshPairedPeers();
  }
  if (view.value === "controller" && androidNode.value) {
    void loadControllerOrientationLock();
  }
});

async function load(): Promise<void> {
  if (loading.value && snapshot.value) return;
  loading.value = true;
  errorMessage.value = "";
  initializationProblems.value = [];
  try {
    snapshot.value = await api.getSnapshot();
    catalogUpdatedAt.value = new Date();
    void loadControllerOrientationLock();
    // Optional capability queries must not prevent the device catalog from opening.
    const requests = [
      { label: '手柄状态', read: async () => { gamepad.value = await api.getGamepadState(); } },
      { label: '触控板状态', read: async () => { touchpad.value = await api.getTouchpadState(); } },
      { label: '本机音频状态', read: async () => { androidAudio.value = await api.getAndroidAudioState(); } },
      { label: '本机相机设置', read: async () => { androidCamera.value = await api.getAndroidCameraSettings(); } },
      { label: '资源操作入口', read: async () => { quickActions.value = await api.getQuickActions(); } },
    ];
    const results = await Promise.allSettled(requests.map(request => request.read()));
    initializationProblems.value = results.flatMap((result, index) => result.status === 'rejected'
      ? [{ label: requests[index].label, detail: normalizeError(result.reason) }] : []);
  }
  catch (error) { errorMessage.value = normalizeError(error); }
  finally { loading.value = false; }
}

async function refreshCatalog(): Promise<void> {
  if (catalogRefreshing.value) return;
  catalogRefreshing.value = true;
  errorMessage.value = "";
  try {
    await refreshPairedPeers();
    await refreshDiscoveryCandidates();
    snapshot.value = await api.getSnapshot();
    await refreshPairedListenerStatus();
    for (const [nodeId, endpoint] of pendingAndroidDials) {
      if (synchronizedPairedPeerIds.value.has(nodeId)) {
        recordConnectedEndpoint(endpoint);
        pendingAndroidDials.delete(nodeId);
        if (manualControlNodeId.value === nodeId) manualControlMessage.value = "已认证连接并同步资源目录。";
      } else {
        const failure = meshStatus.value?.peers.find(peer => peer.nodeId === nodeId)?.error;
        if (failure) {
          pendingAndroidDials.delete(nodeId);
          const reason = recordConnectionFailure(nodeId, failure);
          if (manualControlNodeId.value === nodeId) manualControlMessage.value = reason;
        }
      }
    }
    for (const nodeId of synchronizedPairedPeerIds.value) {
      previouslyConnectedPeers.add(nodeId);
      connectionFailures.value.delete(nodeId);
      connectionAttention.value.delete(nodeId);
    }
    catalogUpdatedAt.value = new Date();
    await refreshBackgroundWaiting();
  } catch (error) { errorMessage.value = normalizeError(error); }
  finally { catalogRefreshing.value = false; }
}

async function retryPairedPeer(nodeId: string): Promise<void> {
  if (frequentDeviceBusy.value) return;
  if (api.connectPeerNow) {
    peerConnectionBusy.value = nodeId;
    try { await api.connectPeerNow(nodeId); await refreshCatalog(); }
    catch (error) { manualControlMessage.value = recordConnectionFailure(nodeId, error); }
    finally { peerConnectionBusy.value = null; }
    return;
  }
  const target = trustedEndpointHints.value.find(hint => hint.nodeId === nodeId);
  if (!target) {
    if (!synchronizedPairedPeerIds.value.has(nodeId)) await inspectAttentionPeer(nodeId);
    return;
  }
  if (androidNode.value) {
    await dialManualEndpoint(target);
    return;
  }

}

async function openPairedResources(nodeId: string): Promise<void> {
  await navigate("remote");
  const group = document.getElementById(`peer-${nodeId}-title`);
  if (!group) return;
  group.setAttribute("tabindex", "-1");
  group.focus();
}

const meshStatus = ref<Awaited<ReturnType<NonNullable<typeof api.getMeshStatus>>>>();
async function refreshNativeAutoConnect() {
  if (!api.getAutoConnect) return;
  try {
    autoConnectPaired.value = await api.getAutoConnect();
    meshStatus.value = await api.getMeshStatus?.();
  } catch (error) { autoConnectionMessage.value = normalizeError(error); }
}
async function updateAutoConnectPreference() {
  try { await api.setAutoConnect?.(autoConnectPaired.value); }
  catch (error) { autoConnectPaired.value = !autoConnectPaired.value; autoConnectionMessage.value = normalizeError(error); }
}
async function resetPairing() {
  try { await api.resetV2Pairing?.(); await refreshPairedPeers(); await refreshNativeAutoConnect(); }
  catch (error) { pairingMessage.value = normalizeError(error); }
}
async function changePersonal(nodeId: string, event: Event) {
  if (!meshStatus.value) return;
  try { await api.setPeerTrustedPersonal?.(nodeId, meshStatus.value.revision, (event.target as HTMLInputElement).checked); }
  catch (error) { pairingMessage.value = normalizeError(error); }
  await refreshNativeAutoConnect();
}

async function refreshDiscoveryCandidates(): Promise<void> {
  try {
    discoveryCandidates.value = await api.getDiscoveryCandidates();
    discoveryCandidatesError.value = "";
  } catch (error) {
    discoveryCandidates.value = [];
    discoveryCandidatesError.value = normalizeError(error);
  }
}

async function connectCandidate(nodeId: string): Promise<void> {
  if (peerConnectionBusy.value || manualControlBusy.value) return;
  peerConnectionBusy.value = nodeId;
  errorMessage.value = "";
  const candidate = discoveryCandidates.value.find(item => item.nodeId === nodeId && item.pairingState === "paired");
  try {
    await api.connectDiscoveredPeer(nodeId);
    if (candidate) recordConnectedEndpoint({ nodeId, host: candidate.host, port: candidate.controlPort });
    await refreshCatalog();
  } catch (error) { errorMessage.value = recordConnectionFailure(nodeId, error); }
  finally { peerConnectionBusy.value = null; }
}

async function disconnectCandidate(nodeId: string): Promise<void> {
  if (peerConnectionBusy.value) return;
  peerConnectionBusy.value = nodeId;
  errorMessage.value = "";
  try {
    await api.disconnectPeer(nodeId);
    manuallyDisconnectedPeerIds.add(nodeId);
    connectionFailures.value.delete(nodeId);
    await refreshCatalog();
  } catch (error) { errorMessage.value = normalizeError(error); }
  finally { peerConnectionBusy.value = null; }
}

async function disconnectSelectedPairedPeer(): Promise<void> {
  const nodeId = manualControlNodeId.value;
  if (!nodeId || manualControlBusy.value || peerConnectionBusy.value || !connectedPeerIds.value.has(nodeId)) return;
  manualControlBusy.value = true;
  try {
    await api.disconnectPeer(nodeId);
    manuallyDisconnectedPeerIds.add(nodeId);
    connectionFailures.value.delete(nodeId);
    await refreshCatalog();
    manualControlMessage.value = "已断开认证连接。现在可以启动入站监听，让该设备主动连接本机。";
  } catch (error) {
    manualControlMessage.value = normalizeError(error);
  } finally {
    manualControlBusy.value = false;
  }
}

async function refreshQuickActions(): Promise<void> {
  try { quickActions.value = await api.getQuickActions(); }
  catch (error) { errorMessage.value = normalizeError(error); }
}

async function invokeQuickAction(action: UiQuickAction, operation: QuickActionOperation): Promise<void> {
  busyActionId.value = action.id;
  errorMessage.value = "";
  try {
    const updated = await api.invokeQuickAction(action.id, operation);
    quickActions.value = quickActions.value.map((item) => item.id === updated.id ? updated : item);
    snapshot.value = await api.getSnapshot();
  }
  catch (error) { errorMessage.value = normalizeError(error); }
  finally { busyActionId.value = null; }
}

let gamepadReading = false;
async function refreshGamepad(): Promise<void> {
  if (gamepadReading) return;
  gamepadReading = true;
  try {
    if (androidNode.value && !gamepadMotionBusy.value) gamepadMotion.value = await api.getGamepadMotionSettings();
    if (androidNode.value && !hapticsBusy.value) hapticsSettings.value = await api.getHapticsSettings();
    gamepad.value = await api.getGamepadState();
  }
  catch (error) { errorMessage.value = normalizeError(error); }
  finally { gamepadReading = false; }
}

async function refreshTouchpad(): Promise<void> {
  try {
    const busySending = touchpadBusy.value || touchpadUpdateInFlight || pendingTouchpadUpdates.length > 0;
    if (!touchpadImmersive.value || !busySending) {
      touchpad.value = await api.getTouchpadState();
    }
    if (hubSurface.value === 'touchpad') {
      const detail = await api.touchpadUseStatus?.() || (touchpad.value?.status === 'failed' ? 'Android 触控板输入启动失败' : '');
      if (detail) { await closeSurface(); meshMessage.value = detail; }
    }
  }
  catch (error) { errorMessage.value = normalizeError(error); }
}

async function refreshAndroidAudio(): Promise<void> {
  try { androidAudio.value = await api.getAndroidAudioState(); }
  catch (error) { errorMessage.value = normalizeError(error); }
}

async function refreshAndroidCamera(): Promise<void> {
  try { androidCamera.value = await api.getAndroidCameraSettings(); }
  catch (error) { errorMessage.value = normalizeError(error); }
}

async function refreshCameraSources(): Promise<void> {
  cameraSettingsBusy.value = true;
  errorMessage.value = "";
  try { androidCamera.value = await api.refreshAndroidCameraSources(); }
  catch (error) { errorMessage.value = normalizeError(error); }
  finally { cameraSettingsBusy.value = false; }
}

async function selectCameraSource(event: Event): Promise<void> {
  cameraSettingsBusy.value = true;
  errorMessage.value = "";
  try { androidCamera.value = await api.selectAndroidCameraSource((event.target as HTMLSelectElement).value); }
  catch (error) { errorMessage.value = normalizeError(error); }
  finally { cameraSettingsBusy.value = false; }
}

async function selectCameraQuality(event: Event): Promise<void> {
  cameraSettingsBusy.value = true;
  errorMessage.value = "";
  try { androidCamera.value = await api.selectAndroidCameraQuality((event.target as HTMLSelectElement).value as UiAndroidCameraSettings["quality"]); }
  catch (error) { errorMessage.value = normalizeError(error); }
  finally { cameraSettingsBusy.value = false; }
}

function cameraSourceLabel(source: UiAndroidCameraSettings["sources"][number]): string {
  const zoom = source.zoomRatioMilli === null ? "auto" : `${(source.zoomRatioMilli / 1000).toFixed(3)}x`;
  return `Camera2 ${source.cameraId} · ${source.facing} · ${zoom}`;
}

function describeAudio(capability: UiAndroidAudioCapability): string {
  const format = capability.actualFormat;
  if (!format) return "等待平台协商";
  return `${format.sampleRateHz} Hz · ${format.channelCount} ch · ${format.encoding} · ${format.framesPerBuffer} frames/buffer`;
}

async function toggleCapability(capability: UiCapability, selected: boolean): Promise<void> {
  busyCapabilityId.value = capability.id;
  errorMessage.value = "";
  try { snapshot.value = await api.setLocalCapabilityShared(capability.id, selected); }
  catch (error) { errorMessage.value = normalizeError(error); }
  finally { busyCapabilityId.value = null; }
}

async function toggleRemoteCapabilityUse(): Promise<void> {
  const capability = selectedCatalogCapability.value;
  if (!capability || capability.local || remoteUseBusy.value) return;
  remoteUseBusy.value = true;
  errorMessage.value = "";
  try {
    snapshot.value = await api.setRemoteCapabilityUse(capability.nodeId, capability.id, !selectedRemoteCapabilityInUse.value && !selectedRemoteCapabilityPending.value);
  } catch (error) { errorMessage.value = normalizeError(error); }
  finally { remoteUseBusy.value = false; }
}

async function stopRemoteCapabilityUse(capability: UiCapability): Promise<void> {
  if (remoteUseBusy.value) return;
  remoteUseBusy.value = true;
  errorMessage.value = "";
  try { snapshot.value = await api.setRemoteCapabilityUse(capability.nodeId, capability.id, false); }
  catch (error) { errorMessage.value = normalizeError(error); }
  finally { remoteUseBusy.value = false; }
}

let gamepadUpdates = Promise.resolve();
function updateGamepad(update: GamepadControlUpdate): void {
  if (suspendSurfaceInput.value && update.kind !== 'reset') return;
  gamepadBusy.value = true;
  gamepadUpdates = gamepadUpdates
    .then(async () => { gamepad.value = await api.updateGamepadState(update); })
    .catch(async (error: unknown) => {
      // A surface unmount releases controls, but native Stop may already have
      // completed. Do not present that expected final reset as an input failure.
      if (androidNode.value && update.kind === 'reset') {
        try {
          quickActions.value = await api.getQuickActions();
          if (!androidTouchControllerActive.value) return;
        } catch { /* Preserve the actual update failure when state is unknown. */ }
      }
      errorMessage.value = normalizeError(error);
    })
    .finally(() => { gamepadBusy.value = false; });
}

const pendingTouchpadUpdates: TouchpadControlUpdate[] = [];
let touchpadUpdateInFlight = false;

function updateTouchpad(update: TouchpadControlUpdate): void {
  enqueueTouchpadUpdate(pendingTouchpadUpdates, update);
  touchpadBusy.value = true;
  void drainTouchpadUpdates();
}

async function drainTouchpadUpdates(): Promise<void> {
  if (touchpadUpdateInFlight) return;
  const next = pendingTouchpadUpdates.shift();
  if (!next) {
    touchpadBusy.value = false;
    return;
  }
  touchpadUpdateInFlight = true;
  try {
    touchpad.value = await api.updateTouchpadState(next);
  } catch (error) {
    pendingTouchpadUpdates.splice(0);
    errorMessage.value = normalizeError(error);
  } finally {
    touchpadUpdateInFlight = false;
    if (pendingTouchpadUpdates.length > 0) void drainTouchpadUpdates();
    else touchpadBusy.value = false;
  }
}

async function exitImmersiveTouchpad(): Promise<void> {
  updateTouchpad({ contacts: [] });
  if (hubSurface.value === 'touchpad') { await closeSurface(); return; }
  try {
    if (api.stopTouchpadUse) await api.stopTouchpadUse();
    else {
      const updated = await api.invokeQuickAction("capyio.quick-action.android-touchpad", "stop");
      quickActions.value = quickActions.value.map(action => action.id === updated.id ? updated : action);
    }
    touchpad.value = await api.getTouchpadState();
  } catch (error) {
    errorMessage.value = normalizeError(error);
  }
  await navigate("remote");
}

function savePreferredPeer(): void {
  connectionProfileMessage.value = "";
  try {
    const previous = lastSavedPreferredPeerHost.value;
    const profile = saveConnectionProfile(window.localStorage, preferredPeerHost.value);
    preferredPeerHost.value = profile.preferredPeerIpv4;
    lastSavedPreferredPeerHost.value = profile.preferredPeerIpv4;
    connectionProfileMessage.value = "首选地址已保存在本机，并用于尚未单独保存地址的功能表单。";
  } catch (error) { connectionProfileMessage.value = normalizeError(error); }
}

function clearPreferredPeer(): void {
  connectionProfileMessage.value = "";
  try {
    clearConnectionProfile(window.localStorage);
    preferredPeerHost.value = "";
    lastSavedPreferredPeerHost.value = "";
    connectionProfileMessage.value = "已清除本机首选地址；各功能原先保存的配置没有改变。";
  } catch (error) { connectionProfileMessage.value = normalizeError(error); }
}

function normalizeError(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

let stopDeskWake: (() => void) | undefined;
let appMounted = false;
onMounted(() => {
  appMounted = true;
  if (api.workstation) void listen('open-spatial-desk', () => { void navigate('remote'); }).then(unlisten => {
    if (appMounted) stopDeskWake = unlisten;
    else unlisten();
  }).catch(error => { errorMessage.value = normalizeError(error); });
  const savedHapticStrength = window.CapyIOAndroid?.getTouchpadHapticStrength?.();
  if (typeof savedHapticStrength === "number" && Number.isInteger(savedHapticStrength)
    && savedHapticStrength >= 0 && savedHapticStrength <= 100) {
    touchpadHapticStrength.value = savedHapticStrength;
  }
  void load().then(refreshPairedPeers).then(refreshPairedListenerStatus).then(refreshBackgroundWaiting).then(refreshNativeAutoConnect);
  catalogPoll = setInterval(() => {
    if (immersiveSurfaceActive.value) return;
    void refreshEnrollmentHandoff();
    void refreshResourceRequests();
    if (!loading.value && (view.value === 'settings' || view.value === 'remote' || view.value === 'capability')) void refreshCatalog();
  }, 2000);
  controllerPoll = setInterval(() => {
    if (touchpadImmersive.value || hubSurface.value === 'touchpad') return;
    refreshControllerLifecycle();
  }, 1000);
  window.addEventListener('focus', controllerWindowResumed);
  document.addEventListener('visibilitychange', controllerWindowResumed);
  let lastActiveTouchpadPollAt = 0;
  livePoll = setInterval(() => {
    if (document.hidden || liveRefreshRunning) return;
    if (hubSurface.value) {
      const surface = hubSurface.value;
      if (surface === 'touchpad') {
        const now = Date.now();
        if (touchpadImmersive.value && now - lastActiveTouchpadPollAt < 2000) return;
        lastActiveTouchpadPollAt = now;
        liveRefreshRunning = true;
        void refreshTouchpad().finally(() => { liveRefreshRunning = false; });
      } else if (surface === 'gamepad') {
        liveRefreshRunning = true;
        void refreshGamepad().finally(() => { liveRefreshRunning = false; });
      }
      return;
    }
    // The full-screen input surface needs only its own lifecycle poll. Reading
    // unrelated hardware state every 500 ms competes with the WebView input
    // thread on Android; resume ordinary panel refresh as soon as it exits.
    if (touchpadImmersive.value) {
      const now = Date.now();
      if (now - lastActiveTouchpadPollAt < 2000) return;
      lastActiveTouchpadPollAt = now;
      liveRefreshRunning = true;
      void refreshTouchpad().finally(() => { liveRefreshRunning = false; });
      return;
    }
    if (gamepadImmersive.value) {
      liveRefreshRunning = true;
      void Promise.all([refreshGamepad(), refreshControllerUse()]).finally(() => { liveRefreshRunning = false; });
      return;
    }
    liveRefreshRunning = true;
    void refreshVisibleState().finally(() => { liveRefreshRunning = false; });
  }, 500);
  window.addEventListener("capyio-native-state", refreshSnapshot);
});
function nativeTouchpadExit() {
  if (hubSurface.value === 'touchpad') {
    hubSurface.value = undefined;
    cameraPeer.value = undefined;
    void focusPage();
  } else if (view.value === 'touchpad') void navigate('remote');
}
onMounted(() => window.addEventListener('capyio-touchpad-exit', nativeTouchpadExit));
onUnmounted(() => {
  window.removeEventListener('capyio-touchpad-exit', nativeTouchpadExit);
  api.setTouchpadSurfaceVisible?.(false);
  if (hubSurface.value === 'touchpad' || touchpadImmersive.value) void api.stopTouchpadUse?.().catch(e => { errorMessage.value = normalizeError(e); });
  appMounted = false;
  stopDeskWake?.();
  if (livePoll) clearInterval(livePoll);
  if (catalogPoll) clearInterval(catalogPoll);
  if (controllerPoll) clearInterval(controllerPoll);
  window.removeEventListener('focus', controllerWindowResumed);
  document.removeEventListener('visibilitychange', controllerWindowResumed);
  window.removeEventListener("capyio-native-state", refreshSnapshot);
});

let liveRefreshRunning = false;
let snapshotDirty = false;
let lastSummaryRefresh = 0;
function refreshSnapshot(): void { snapshotDirty = true; }

async function refreshVisibleState(): Promise<void> {
  const jobs: Promise<void>[] = [];
  if (Date.now() - lastSummaryRefresh >= 1000) {
    lastSummaryRefresh = Date.now();
    jobs.push(refreshQuickActions());
    if (snapshotDirty) {
      snapshotDirty = false;
      jobs.push(api.getSnapshot().then(value => { snapshot.value = value; }).catch(error => { errorMessage.value = normalizeError(error); }));
    }
  }
  if (view.value === "controller") jobs.push(refreshGamepad());
  if (view.value === "touchpad") jobs.push(refreshTouchpad());
  if (view.value === "quick") {
    if (selectedActionId.value?.includes("camera")) jobs.push(refreshAndroidCamera());
    if (/microphone|speaker/.test(selectedActionId.value ?? "")) jobs.push(refreshAndroidAudio());
  }
  await Promise.all(jobs);
}
</script>

<template>
  <main class="app-shell" :class="{ 'app-shell--touchpad': touchpadImmersive, 'app-shell--workspace': view === 'remote' && mode === 'desktop' }">
    <template v-if="touchpadImmersive && touchpad">
      <TouchpadPreferences class="immersive-pad-settings" :api="api" />
      <TouchpadSurface
      :state="touchpad"
      :disabled="false"
      immersive
      @update="updateTouchpad"
      @exit="exitImmersiveTouchpad"
      />
    </template>
    <AndroidCameraSurface v-else-if="hubSurface === 'camera' && cameraPeer"
      :api="api" :peer="cameraPeer.id" :name="cameraPeer.name" @exit="closeSurface" />
    <section v-else-if="hubSurface === 'gamepad' || gamepadImmersive" class="gamepad-fullscreen" aria-label="全屏手柄">
      <GamepadSurface v-if="gamepad" :state="gamepad" fullscreen
        :controller="surfaceController" :motion="gamepadMotion" :haptics="hapticsSettings"
        :busy="surfaceChanging || controllerUseBusy || gamepadMotionBusy"
        :disabled="suspendSurfaceInput || (!!gamepadPeer && surfaceController?.status !== 'active') || gamepad.androidInput.status !== 'connected'"
        :error="controllerUseError || errorMessage" @switch-mode="changeSurfaceRoute" @motion-change="changeGamepadMotion"
        @exit="changeSurfaceRoute()" @update="updateGamepad">
        <template #preferences>
          <GamepadPreferences :motion="gamepadMotion" :haptics="hapticsSettings"
            @tuning="changeTuning" @rumble="toggleRumble"/>
        </template>
      </GamepadSurface>
      <template v-else>
        <p role="status">等待读取手柄状态…</p>
        <p v-if="controllerUseError || errorMessage" role="alert">{{ controllerUseError || errorMessage }}</p>
        <button type="button" :disabled="surfaceChanging" @click="changeSurfaceRoute()">退出手柄</button>
      </template>
    </section>
    <section v-else-if="hubSurface" class="hub-fullscreen" :aria-label="surfaceTitle[hubSurface]">
      <header>
        <h1 ref="hubSurfaceHeading" tabindex="-1">{{ surfaceTitle[hubSurface] }}</h1>
        <button class="ghost-button" type="button" @click="closeSurface">返回设备中枢</button>
      </header>
      <template v-if="hubSurface === 'touchpad'">
        <TouchpadPreferences :api="api" />
        <p>正在连接 {{ cameraPeer?.name }} 的触控板接收器…</p>
        <article v-for="request in resourceRequests.filter(item => item.resourceKind === 'touchpad')" :key="request.routeId" class="info-panel">
          <h2>{{ request.peerName }} 请求触控板</h2>
          <button class="primary-button" type="button" :disabled="resourceRequestBusy" @click="rememberResourcePermission = false; resolveResourceRequest(request.routeId, true)">允许本次</button>
          <button class="ghost-button" type="button" :disabled="resourceRequestBusy" @click="resolveResourceRequest(request.routeId, false)">拒绝</button>
        </article>
        <p v-if="resourceRequestError" role="alert">{{ resourceRequestError }}</p>
      </template>
      <DisplayReceiverPanel :api="api" v-else-if="hubSurface === 'display'" />
    </section>
    <template v-else>
    <header class="topbar">
      <a class="brand" href="#overview" aria-label="CapyIO 主页" @click.prevent="navigate('remote')">
        <span class="brand__mark" aria-hidden="true">IO</span>
        <span><strong>CapyIO</strong><small>跨设备硬件共享</small></span>
      </a>
      <nav class="view-switch" aria-label="主导航">
        <button v-for="item in ([['remote', androidNode ? '设备中枢' : '空间桌面'], ['local', '本机共享'], ['settings', '设置']] as const)" :key="item[0]" type="button" :class="{ active: view !== 'readiness' && (isPrimaryView ? view : parentView) === item[0] }" :aria-current="view !== 'readiness' && (isPrimaryView ? view : parentView) === item[0] ? 'page' : undefined" @click="navigate(item[0])">{{ item[1] }}</button>
        <button type="button" :class="{active: view === 'readiness'}" :aria-current="view === 'readiness' ? 'page' : undefined" @click="navigate('readiness')">设备就绪</button>
      </nav>
      <div class="topbar__actions">
        <StatusPill v-if="snapshot" :tone="snapshot.backendMode === 'browser_mock' ? 'warning' : 'neutral'" :label="androidNode ? 'Android' : snapshot.backendMode === 'browser_mock' ? '浏览器演示' : 'Windows 测试版'" />
      </div>
    </header>

    <section id="overview" class="page-heading">
      <button v-if="!isPrimaryView" type="button" class="ghost-button" @click="goBack">← 返回{{ backLabel }}</button>
      <h1 ref="pageHeading" tabindex="-1">{{ pageTitle }}</h1>
      <p v-if="view === 'local'">选择本机要共享的硬件，并独立管理各项功能。</p>
      <p v-else-if="view === 'settings'">连接配置、应用信息与运行诊断。</p>
    </section>

    <section v-if="resourceRequests.length || resourceRequestError" ref="resourceRequestPanel" tabindex="-1" class="info-panel" aria-label="待确认资源请求" aria-live="polite" style="scroll-margin-top: 1rem">
      <h2>有设备申请使用本机资源</h2>
      <p>首次使用每项资源由你确认。选择记住后，只自动允许这台设备再次使用当前资源；触控板许可不会同时开放振动器或其他硬件。</p>
      <article v-for="request in resourceRequests" :key="request.routeId" class="pairing-panel">
        <h3>{{ request.peerName }} → {{ request.capabilityName }}</h3>
        <p>已认证节点：<code>{{ request.peerNodeId }}</code></p>
        <p v-if="request.resourceKind === 'haptics'">此请求仅授权对端向本机振动器发送游戏反馈，不授权其他硬件。授权不代表振动数据通道已启动；本机强度设置仍然有效。</p>
        <p v-else-if="request.resourceKind === 'imu'">允许将加速度和角速度发送至此手柄接收端。</p>
        <p v-else-if="request.resourceKind === 'gamepad'">{{ androidNode ? '此请求允许向该设备发送触控手柄输入及已开启的体感。' : '此请求允许对方在本机启动所选手柄输出并发送输入。' }}不包含振动器授权。允许请求不代表数据通道已经就绪；启动结果会单独显示。</p>
        <p v-else-if="request.resourceKind === 'microphone'">允许此麦克风音频连接。录音仍需要 Android 系统麦克风权限；此许可不开放扬声器、摄像头或其他硬件。</p>
        <p v-else-if="request.resourceKind === 'speaker'">允许此扬声器音频连接。仅开放本项播放资源，不同时授权麦克风采集或其他硬件。</p>
        <p v-else-if="request.resourceKind === 'camera'">允许此相机视频连接；Android 系统相机权限仍需确认。不包含麦克风录音或其他硬件授权。接收器启动后还需在应用内检查实际图像。</p>
        <p v-else-if="request.resourceKind === 'display'">{{ androidNode ? '允许在本机屏幕接收对方的扩展桌面。' : '允许创建本机扩展屏幕并把其中的桌面画面发送给对方。' }}仅授权本次显示共享，不同时开放音频、摄像头或远程输入；任一端都可以停止。</p>
        <p v-else>允许后，申请设备可在本次授权有效期内建立加密触控连接。成功启动后将自动打开触控板面板；停止共享或断线会释放触点。</p>
        <label class="checkbox-row"><input v-model="rememberResourcePermission" type="checkbox" :disabled="resourceRequestBusy"> 记住此设备对此项资源的许可</label>
        <button class="primary-button" type="button" :disabled="resourceRequestBusy" @click="resolveResourceRequest(request.routeId, true)">{{ rememberResourcePermission ? '允许并记住' : '仅允许本次' }}</button>
        <button class="ghost-button" type="button" :disabled="resourceRequestBusy" @click="resolveResourceRequest(request.routeId, false)">拒绝</button>
      </article>
      <p v-if="resourceRequestError" role="alert">{{ resourceRequestError }}</p>
    </section>
    <template v-if="view === 'local'">
      <CapabilityCatalog catalog-id="local-resources" eyebrow="本机硬件" title="硬件资源" description="打开共享开关，让已连接设备看到这项资源。共享不会自动开始录音或采集，首次使用仍需你允许。" :capabilities="primaryLocalCapabilities" :busy-id="busyCapabilityId" :action-bindings="localBindings" @toggle="toggleCapability" @open="openAction" @inspect="inspectCapability" />
      <p v-if="!androidNode && !realLocalCapabilities.length" class="info-panel">当前未探测到可发布的 Windows 宿主适配器资源。兼容 fixture 位于设置中的开发诊断，不会作为真实硬件显示。</p>
    </template>
    <template v-if="view === 'remote'">
      <AndroidMeshHub :api="api" v-if="mode === 'android'" :peers="deskPeers" :busy="meshOperationBusy" :error="pairedPeersError"
        @pair="navigate('settings')" @trust="meshTrust" @connection="meshConnection" @launch="launchSurface" />
      <DesktopMeshWorkspace v-else-if="mode === 'desktop' && api.workstation && localNode && snapshot"
        :api="api.workstation" :display-api="api" :local="localNode" :peers="deskPeers" :snapshot="snapshot" :mesh-busy="meshOperationBusy"
        @pair="navigate('settings')" @trust="meshTrust" @connection="meshConnection" @refresh="refreshCatalog"
        @inspect="inspectCapability" @display="navigate('display')" />
      <p v-if="meshMessage" role="alert">{{ meshMessage }}</p>
      <details v-if="mode !== 'android' && mode !== 'browser'" class="info-panel">
      <summary>连接管理</summary>
      <FrequentDevices v-if="snapshot && snapshot.backendMode !== 'browser_mock'"
        :mesh-peers="meshStatus?.peers" :peers="activePairedPeers" :connected="synchronizedPairedPeerIds" :endpoints="frequentDeviceEndpoints"
        :disconnected="manuallyDisconnectedPeerIds" :previously-connected="previouslyConnectedPeers"
        :failures="connectionFailures" :attention="connectionAttention"
        :busy-peer="frequentDeviceBusyPeer" :busy="frequentDeviceBusy" waiting-peer=""
        :error="pairedPeersError" @retry="retryPairedPeer" @address="inspectAttentionPeer"
        @resources="openPairedResources" @pair="navigate('settings')" @refresh="refreshPairedPeers" />
      </details>
      <section v-if="mode === 'browser' && !activePairedPeers.length" class="start-guide" :class="{ 'start-guide--connected': realPeerGroups.length }" aria-labelledby="start-guide-title">
        <div class="start-guide__copy">
          <p class="eyebrow">YOUR DEVICES. WORKING TOGETHER.</p>
          <h2 id="start-guide-title">{{ realPeerGroups.length ? '设备已就位，选一个开始。' : '让身边的设备，\n成为你的新搭档。' }}</h2>
          <p>{{ realPeerGroups.length ? '选择下方资源申请使用。每项共享独立控制，用完随时停止。' : '把平板变成麦克风、摄像头或触控板。连接一次，让设备之间的协作更简单。' }}</p>
          <button class="primary-button" type="button" @click="navigate('settings')">{{ activePairedPeers.length ? '管理设备连接' : '连接我的设备' }} <span aria-hidden="true">↗</span></button>
          <span class="start-guide__privacy">首次使用由你确认 · 随时停止共享</span>
        </div>
        <div v-if="!realPeerGroups.length" class="device-scene" aria-hidden="true">
          <div class="device-scene__orbit"></div>
          <div class="device-scene__desktop"><div class="device-scene__screen"><span class="device-scene__logo">IO</span><span>CapyIO</span><i></i></div><div class="device-scene__stand"></div></div>
          <div class="device-scene__tablet"><span class="device-scene__camera"></span><ResourceIcon kind="microphone" /><span>一起，做更多</span><div class="device-scene__wave"><i></i><i></i><i></i><i></i><i></i><i></i><i></i></div></div>
          <span class="device-scene__chip device-scene__chip--camera"><ResourceIcon kind="camera" /></span>
          <span class="device-scene__chip device-scene__chip--touch"><ResourceIcon kind="touchpad" /></span>
        </div>
      </section>
      <ol v-if="mode === 'browser' && !realPeerGroups.length && !activePairedPeers.length" class="onboarding-steps" aria-label="使用步骤">
        <li><span>01</span><div><strong>连接设备</strong><small>两端打开 CapyIO，用 PIN 配对</small></div></li>
        <li><span>02</span><div><strong>选择资源</strong><small>在对方设备开启你需要的共享</small></div></li>
        <li><span>03</span><div><strong>开始协作</strong><small>申请使用，对方确认后开始</small></div></li>
      </ol>
      <section v-if="mode !== 'desktop' && activeRemoteCapabilities.length" class="info-panel" aria-labelledby="active-remote-use-title">
        <h2 id="active-remote-use-title">正在使用的远程资源</h2>
        <p>用完后直接停止，不影响其他正在使用的资源。</p>
        <ul class="discovery-candidate-list">
          <li v-for="capability in activeRemoteCapabilities" :key="capabilityKey(capability)">
            <strong>{{ capability.displayName }}</strong>
            <small>{{ capability.nodeName }}</small>
            <button class="ghost-button" type="button" :disabled="remoteUseBusy" @click="stopRemoteCapabilityUse(capability)">{{ remoteUseBusy ? '正在停止…' : '停止使用' }}</button>
          </li>
        </ul>
      </section>
      <details v-if="snapshot?.backendMode === 'node_runtime'" class="info-panel" aria-labelledby="discovered-devices-title">
        <summary id="discovered-devices-title">查找设备与连接诊断</summary>
        <p>以下是网络广播中的候选，不是已连接节点。配对状态来自本机目录；即使显示已配对，也必须完成认证连接后才能使用硬件。首次配对可在设置中生成并导入邀请。</p>
        <p v-if="discoveryCandidatesError" role="alert">{{ discoveryCandidatesError }}</p>
        <p v-else-if="!discoveryCandidates.length">{{ controlPlane?.discoveryState === 'listening' ? '暂未发现设备。请确认对端已完成配对、正在发布发现广播，且当前网络允许局域网组播。' : '发现监听未运行或候选已过期。请先到设置选择本机网络并启动发现。' }}</p>
        <ul v-else class="discovery-candidate-list">
          <li v-for="candidate in discoveryCandidates" :key="candidate.nodeId">
            <strong>{{ candidate.pairingState === 'paired' ? '已配对，等待认证' : candidate.pairingState === 'revoked' ? '已吊销设备' : '未配对设备' }}</strong>
            <span>{{ candidate.host }} · 控制端口 {{ candidate.controlPort }}</span>
            <small>节点 {{ candidate.nodeId }}</small>
            <small>最近 {{ Math.floor(candidate.lastSeenAgeMs / 1000) }} 秒内收到广播 · 不代表已认证或可用</small>
            <button v-if="candidate.pairingState === 'unpaired'" class="ghost-button" type="button" @click="navigate('settings')">使用 PIN 配对</button>
            <button v-if="candidate.pairingState === 'paired' && !connectedPeerIds.has(candidate.nodeId)" class="primary-button" type="button" :disabled="peerConnectionBusy !== null" @click="connectCandidate(candidate.nodeId)">{{ peerConnectionBusy === candidate.nodeId ? '认证并交换目录中…' : '认证连接' }}</button>
            <button v-else-if="connectedPeerIds.has(candidate.nodeId)" class="ghost-button" type="button" :disabled="peerConnectionBusy !== null" @click="disconnectCandidate(candidate.nodeId)">{{ peerConnectionBusy === candidate.nodeId ? '断开中…' : '断开连接' }}</button>
          </li>
        </ul>
        <button type="button" class="ghost-button" @click="navigate('settings')">发现与连接设置</button>
      </details>
      <details v-if="realPeerGroups.length" class="info-panel">
      <summary>远程资源</summary>
      <section class="catalog-toolbar" aria-label="远程资源目录状态">
        <div>
          <strong v-if="androidNode">{{ controlPlane?.authenticatedConnectionCount ?? 0 }} 条已认证设备连接</strong>
          <strong v-else>{{ realPeerGroups.length }} 个含资源的远程节点</strong>
          <span v-if="!androidNode">{{ (snapshot?.nodes ?? []).filter(node => !node.local && node.online).length }} 个在线 · {{ (snapshot?.nodes ?? []).filter(node => !node.local && !node.online).length }} 个离线</span>
          <details><summary>连接详情</summary><small>发现：{{ discoveryStatus }} · 配对：{{ pairingStatus }} · {{ transportStatus }}</small></details>
          <small>{{ catalogUpdatedAt ? `目录刷新于 ${catalogUpdatedAt.toLocaleTimeString()}` : '目录尚未刷新' }}</small>
        </div>
        <button class="ghost-button" type="button" :disabled="catalogRefreshing" @click="refreshCatalog">{{ catalogRefreshing ? '刷新中…' : '刷新资源' }}</button>
      </section>
      <CapabilityCatalog v-for="group in realPeerGroups" :key="group.node.id" :catalog-id="`peer-${group.node.id}`" :eyebrow="group.node.online ? '远程设备 · 在线' : '远程设备 · 离线目录'" :title="group.node.displayName" :description="group.node.online ? '选择要使用的资源，首次使用需对方允许。' : '设备已离线。重新连接后可继续使用。'" :capabilities="primaryHardwareResources(group.capabilities)" :busy-id="busyCapabilityId" @toggle="toggleCapability" @inspect="inspectCapability" />
      </details>
    </template>
    <section v-if="view === 'capability' && selectedCatalogCapability" class="info-panel resource-detail" aria-labelledby="capability-detail-title">
      <div class="resource-detail__heading">
        <div>
          <p class="eyebrow">{{ selectedCatalogCapability.local ? '本机资源' : '远程资源' }}</p>
          <h2 id="capability-detail-title">{{ selectedCatalogCapability.displayName }}</h2>
          <p>{{ selectedCatalogNode?.displayName ?? selectedCatalogCapability.nodeName }} · {{ selectedCatalogNode?.platform ?? '未知平台' }}</p>
        </div>
        <StatusPill :tone="selectedCatalogCapability.availability === 'available' ? 'success' : selectedCatalogCapability.availability === 'offline' ? 'danger' : 'warning'" :label="selectedCatalogCapability.availability" />
      </div>
      <dl class="detail-grid">
        <div><dt>节点状态</dt><dd>{{ selectedCatalogNode?.online ? '在线' : '离线或未确认' }}</dd></div>
        <div><dt>使用状态</dt><dd>{{ selectedCatalogCapability.availability === 'busy' ? '宿主报告忙碌' : selectedCatalogCapability.availability === 'available' ? '目录报告可用' : '当前不可直接使用' }}</dd></div>
        <div><dt>本节点已知使用状态</dt><dd>{{ knownRouteUsage(selectedCatalogRoutes, selectedCatalogLeases.length) }}</dd></div>
        <div><dt>远程授权</dt><dd>{{ selectedCatalogCapability.local ? '由本机启动流程确认' : selectedAndroidEntry ? '通过下方功能面板申请；授权与运行状态见面板' : selectedRemoteCapabilityPending ? '等待对端确认，允许后自动继续' : selectedCatalogRoutes.some(route => route.authorization === 'authorized') ? '已有已授权 Route；准备和媒体状态见下方' : selectedCatalogCapability.capabilityClass === 'gamepad' ? '在手柄与体感中选择节点并申请' : hasIntegratedRemoteDataBinding(selectedCatalogCapability) ? '可通过下方按钮申请' : '兼容入口独立启动；尚未接入统一 Route 授权' }}</dd></div>
      </dl>
      <template v-if="selectedCatalogRoutes.length">
        <h3>本节点已知 Route</h3>
        <ul class="route-usage-list">
          <li v-for="route in selectedCatalogRoutes" :key="route.id"><strong>{{ route.title }}</strong><span>{{ route.state }} · {{ route.authorization }}</span><p v-if="route.error" role="alert">{{ route.error }}</p></li>
        </ul>
      </template>
      <template v-if="selectedCatalogLeases.length">
        <h3>本机端口租约</h3>
        <ul class="route-usage-list">
          <li v-for="lease in selectedCatalogLeases" :key="`${lease.portId}:${lease.routeId}`"><strong>Route {{ lease.routeId.slice(0, 8) }}</strong><span>到期 {{ lease.expiresAtMs }} ms</span></li>
        </ul>
      </template>
      <h3>端口与方向</h3>
      <ul class="port-list" aria-label="资源端口">
        <li v-for="port in selectedCatalogCapability.ports" :key="port.id">
          <span class="port-direction" :class="`port-direction--${port.direction}`">{{ port.direction }}</span>
          <div><strong>{{ port.displayName }}</strong><small>{{ port.profile }} · {{ port.formats.join(', ') || '格式由适配器协商' }}</small></div>
        </li>
      </ul>
      <AudioUsePanel v-if="selectedWindowsAudioDirection" :key="selectedCatalogCapability.nodeId + selectedWindowsAudioDirection" :api="api" :windows="true" :direction="selectedWindowsAudioDirection" :preferred-peer="selectedCatalogCapability.nodeId" />
      <AudioUsePanel v-if="selectedAndroidEntry === 'microphone' || selectedAndroidEntry === 'speaker'" :key="selectedCatalogCapability.nodeId + selectedAndroidEntry" :api="api" :direction="selectedAndroidEntry" :preferred-peer="selectedCatalogCapability.nodeId" />
      <CameraUsePanel v-else-if="selectedAndroidEntry === 'camera'" :key="selectedCatalogCapability.nodeId" :api="api" :preferred-peer="selectedCatalogCapability.nodeId" />
      <div v-else-if="!selectedCatalogCapability.local" class="resource-detail-links" aria-label="远程资源控制">
        <button v-if="selectedCatalogCapability.capabilityClass === 'gamepad'" class="primary-button" type="button" @click="navigate('controller', null, selectedCatalogCapability.nodeId)">打开手柄与体感 · 使用此节点</button>
        <button v-else-if="selectedCatalogCapability.capabilityClass === 'display'" class="primary-button" type="button" @click="navigate('display', null, selectedCatalogCapability.nodeId)">打开显示共享 · 使用此节点</button>
        <button v-else-if="!selectedWindowsAudioDirection" class="primary-button" type="button" :disabled="remoteUseBusy || (!selectedRemoteCapabilityInUse && !selectedRemoteCapabilityPending && (!hasIntegratedRemoteDataBinding(selectedCatalogCapability) || !selectedCatalogNode?.online || selectedCatalogCapability.availability === 'offline'))" @click="toggleRemoteCapabilityUse">{{ remoteUseBusy ? '正在协商…' : selectedRemoteCapabilityInUse ? '停止使用' : selectedRemoteCapabilityPending ? '取消申请' : hasIntegratedRemoteDataBinding(selectedCatalogCapability) ? '申请并使用' : '尚未接入自动使用' }}</button>
      </div>
      <button v-if="selectedCatalogCapability.local && selectedCatalogCapability.capabilityClass === 'display'" class="primary-button" type="button" @click="navigate('display')">打开显示共享</button>
      <p v-if="!selectedCatalogCapability.local && ['microphone', 'speaker'].includes(selectedCatalogCapability.capabilityClass)" class="resource-detail__notice">一次申请自动准备两端，停止使用会清理对应方向；麦克风和扬声器可分别控制。当前音频数据沿既有可信局域网／Tailscale UDP 通道传输，并非应用层加密音频。Starting 表示正在准备，不能当作已收到声音；请同时检查实际录音或播放。</p>
      <p v-else-if="!selectedCatalogCapability.local && selectedCatalogCapability.capabilityClass === 'camera'" class="resource-detail__notice">一次申请自动准备相机发送和系统接收；在 Windows 应用中选择 CapyIO 虚拟相机检查实际画面，不需要再分别启动。停止或断线清理对应连接；相机许可不包含录音。当前使用既有可信局域网／Tailscale 视频通道。</p>
      <p v-else-if="!selectedCatalogCapability.local" class="resource-detail__notice">资源授权与配对独立；停止或断线会清理当前使用。触控板使用加密数据通道；其他未接入自动连接的资源保留独立兼容入口。</p>
      <p v-if="!selectedCatalogCapability.local && selectedCatalogCapability.capabilityClass === 'microphone' && selectedCatalogRoutes.some(route => route.state === 'starting')" role="status">正在准备或等待录音应用读取音频。请在 Windows 录音应用中选择 CapyIO 虚拟麦克风；确认收到新的音频帧后才显示使用中。可随时停止当前申请。</p>
      <p v-if="!selectedCatalogCapability.local && selectedCatalogCapability.capabilityClass === 'speaker' && selectedCatalogRoutes.some(route => route.state === 'starting')" role="status">正在准备或等待电脑播放音频。请将应用输出设为 CapyIO Speaker 并开始播放；对端确认收到声音数据后才显示使用中。可随时停止当前申请。</p>
    </section>
    <section v-else-if="view === 'capability'" class="info-panel empty-state">
      <h2>资源已不可用</h2>
      <p>目录刷新后找不到该资源。返回资源列表查看节点当前公开的项目。</p>
    </section>
    <template v-if="view === 'local'">
      <AudioUsePanel v-if="androidNode" :api="api" :windows="!androidNode" />
      <CameraUsePanel v-if="androidNode" :api="api" />
      <section class="section-heading"><div><h2>更多玩法</h2></div><p>选择一种方式，拓展设备的用途。</p></section>
      <section class="resource-grid">
        <button v-for="action in visibleActions" :key="action.id" type="button" class="resource-entry" @click="openAction(action)"><strong>{{ actionPresentation(action).title }}</strong><StatusPill :tone="action.status === 'active' ? 'success' : ['failed', 'blocked', 'offline'].includes(action.status) ? 'warning' : 'neutral'" :label="action.status" /><span>{{ actionPresentation(action).summary }}</span><small>配置与使用 →</small></button>
        <button v-if="androidNode" type="button" class="resource-entry" @click="navigate('display')"><span class="resource-entry__icon"><ResourceIcon kind="display" /></span><strong>显示共享</strong><span>{{ androidNode ? '使用本机屏幕接收电脑画面' : '多一块屏幕，多一点工作空间。' }}</span><small>实验功能 · 需要额外显示组件 →</small></button>
      </section>
    </template>
    <LoginAutostartSettings v-if="view === 'settings' && api.getLoginAutostart" :api="api" />
    <DeviceReadiness v-if="view === 'readiness'" :api="api" @connection="navigate('settings')" @resource="cap => cap ? inspectCapability(cap) : navigate('remote')" @snapshot="snapshot = $event" />
    <section v-if="view === 'settings'" class="info-panel">
      <h2>设备连接</h2>
      <p><button type="button" class="ghost-button" @click="navigate('readiness')">设备就绪：检查版本、权限、组件和连接</button></p>
        <PeerEnrollmentPanel v-if="!pairedPeersError.includes('RePairRequired')" :api="api" @progress="enrollmentProgress" @paired="completeFilelessPairing" />

      <div v-if="api.setAutoConnect">
        <label class="checkbox-row"><input v-model="autoConnectPaired" type="checkbox" @change="updateAutoConnectPreference"> 自动连接已配对设备（包括重启后）</label>
        <p role="status" aria-live="polite">{{ automaticConnectionSummary }}</p>
        <p v-if="autoConnectionMessage" role="status" aria-live="polite">{{ autoConnectionMessage }}</p>
        <article v-for="[nodeId, reason] in connectionAttention" :key="nodeId" class="pairing-panel">
          <h3>{{ activePairedPeers.find(peer => peer.nodeId === nodeId)?.displayName ?? nodeId }}：自动重试已暂停</h3>
          <p>修正地址或配对后可重新尝试。暂停仅限当前窗口，不会断开其他设备或删除配对。</p>
          <details><summary>原因与处理建议</summary><p style="white-space: pre-line">{{ reason }}</p></details>
          <button class="ghost-button" type="button" :disabled="peerConnectionBusy !== null || manualControlBusy" @click="inspectAttentionPeer(nodeId)">检查此设备的地址与配对</button>
          <button class="ghost-button" type="button" :disabled="peerConnectionBusy !== null || manualControlBusy" @click="retryPairedPeer(nodeId)">问题已处理，重新尝试</button>
        </article>
      </div>
      <details v-if="snapshot?.backendMode === 'node_runtime'" class="pairing-panel" aria-labelledby="connect-peer-title" :open="!!manualControlMessage || !!credentialCheckMessage || connectionAttention.size > 0">
        <summary id="connect-peer-title">手动连接与配对检查</summary>
        <p>优先自动发现；若网络不支持发现，会重试上次成功认证的地址。首次连接或端口变化时才需要填写对方 CapyIO 的地址和“本机控制端口”，不是 Android 无线调试端口。</p>
        <p v-if="pairedPeersError" role="alert">{{ pairedPeersError }}</p>
        <button class="ghost-button" type="button" @click="refreshPairedPeers">刷新已配对设备</button>
        <button class="ghost-button" type="button" :disabled="!manualControlNodeId || credentialCheckBusy" @click="checkCurrentPairedCredential">检查当前账号配对凭据</button>
        <p role="status" aria-live="polite">{{ credentialCheckMessage }}</p>
        <p v-if="!activePairedPeers.length">尚无可连接的配对设备。请使用「连接一台新设备」：任一端显示 PIN，另一端输入，双方确认后保存信任。</p>
        <form v-else class="connection-profile-form" @submit.prevent="connectManualControlEndpoint">
          <label>要连接的已配对设备<select v-model="manualControlNodeId" required :disabled="manualControlBusy" @change="useDiscoveredEndpoint"><option disabled value="">请选择设备</option><option v-for="peer in activePairedPeers" :key="peer.nodeId" :value="peer.nodeId">{{ peer.displayName }} · {{ peer.nodeId }}</option></select></label>
          <PairedPeerDiagnostics :peer="activePairedPeers.find(peer => peer.nodeId === manualControlNodeId)" />
          <label>设备 IP 地址<input id="paired-control-host" v-model="manualControlHost" required maxlength="45" autocomplete="off" :disabled="manualControlBusy" placeholder="例如 192.168.1.20"></label>
          <label>CapyIO 本机控制端口<input v-model.number="manualControlPort" required type="number" min="1" max="65535" :disabled="manualControlBusy" aria-describedby="control-port-help"></label>
          <p id="control-port-help">到平板 CapyIO → 设置 → 设备连接状态查看。应用重启后端口可能变化。</p>
          <div><button class="primary-button" type="submit" :disabled="manualControlBusy || peerConnectionBusy !== null || !manualControlNodeId || connectedPeerIds.has(manualControlNodeId)">{{ connectedPeerIds.has(manualControlNodeId) ? '设备已连接' : manualControlBusy ? '认证并同步中…' : '连接设备' }}</button><button v-if="connectedPeerIds.has(manualControlNodeId)" class="ghost-button" type="button" :disabled="manualControlBusy || peerConnectionBusy !== null" @click="disconnectSelectedPairedPeer">断开当前连接</button><button class="ghost-button" type="button" :disabled="manualControlBusy" @click="useDiscoveredEndpoint">使用发现的地址</button><button class="ghost-button" type="button" @click="navigate('remote')">查看远程资源</button></div>
        </form>
        <p role="status" aria-live="polite" style="white-space: pre-line">{{ manualControlMessage }}</p>
        <p>连接仍校验配对证书和设备身份；不会因填写 IP 自动授权控制 Windows。</p>
      </details>
      <details v-if="snapshot?.backendMode === 'node_runtime'" class="pairing-panel" aria-labelledby="paired-listener-title" :open="pairedListenerActive || !!pairedListenerMessage">
        <summary id="paired-listener-title">后台控制监听</summary>

        <p role="status" aria-live="polite">{{ pairedListenerMessage }}</p>
      </details>
      <details v-if="androidNode" class="pairing-panel" aria-labelledby="android-connect-peer-title" :open="!!manualControlMessage || androidDialPending">
        <summary id="android-connect-peer-title">自动连接失败？手动填写地址</summary>
        <p>填写对端设备的局域网地址和 CapyIO 后台控制监听端口。</p>
        <p v-if="pairedPeersError" role="alert">{{ pairedPeersError }}</p>
        <form v-if="activePairedPeers.length" class="connection-profile-form" @submit.prevent="connectManualControlEndpoint">
          <label>目标设备<select v-model="manualControlNodeId" required @change="useDiscoveredEndpoint"><option disabled value="">请选择设备</option><option v-for="peer in activePairedPeers" :key="peer.nodeId" :value="peer.nodeId">{{ peer.displayName }} · {{ peer.nodeId }}</option></select></label>
          <PairedPeerDiagnostics :peer="activePairedPeers.find(p => p.nodeId === manualControlNodeId)" />
          <label>对端 IP 地址<input id="android-control-host" v-model="manualControlHost" required maxlength="45" autocomplete="off" :disabled="manualControlBusy || androidDialPending" placeholder="例如 192.168.1.20"></label>
          <label>对端 CapyIO 控制端口<input v-model.number="manualControlPort" required type="number" min="1" max="65535" :disabled="manualControlBusy || androidDialPending"></label>
          <div><button class="primary-button" type="submit" :disabled="!manualControlNodeId || manualControlBusy || androidDialPending || connectedPeerIds.has(manualControlNodeId)">连接设备</button>
          <button v-if="connectedPeerIds.has(manualControlNodeId)" class="ghost-button" type="button" @click="disconnectSelectedPairedPeer">断开当前连接</button></div>
        </form>
        <p role="status" aria-live="polite">{{ manualControlMessage }}</p>
      </details>
      <details>
      <summary>旧功能兼容地址（不是设备连接）</summary>
      <p>首选对端地址可复用于尚未单独保存地址的功能。端口、token 和显示凭据仍按功能隔离；保存地址不建立连接、配对或授权。</p>
      <form class="connection-profile-form" @submit.prevent="savePreferredPeer">
        <label>首选对端私有或覆盖网络 IPv4
          <input v-model="preferredPeerHost" required maxlength="15" inputmode="decimal" autocomplete="off" placeholder="例如 192.168.1.20">
        </label>
        <div><button class="primary-button" type="submit">保存首选地址</button><button class="ghost-button" type="button" @click="clearPreferredPeer">清除</button></div>
        <p role="status" aria-live="polite">{{ connectionProfileMessage }}</p>
      </form>
      <p>{{ androidAudio ? '本机音频连接在下方设置。' : 'Windows 音频网络参数目前由后台宿主配置，尚不能在此修改。' }}这些是旧版专项配置，不是统一节点的正常使用流程。统一触控板使用认证网络连接，不需要 ADB；其余硬件的自动连接仍在整合中。</p>
      </details>
      <section v-if="androidNode" class="pairing-panel" aria-labelledby="background-waiting-title">
        <h3 id="background-waiting-title">后台节点连接</h3>
        <label class="checkbox-row"><input v-model="backgroundWaitingEnabled" type="checkbox" :disabled="backgroundWaitingBusy" @change="toggleBackgroundWaiting"> 后台保持节点在线</label>
        <p>开启后，即使未选择共享硬件，平板也会显示运行通知并等待已配对设备连接。关闭仅撤销后台等待，不会自动启动或停止任何硬件。首次配对请使用上方 PIN 入口。</p>
        <p role="status" aria-live="polite">{{ backgroundWaitingMessage }}</p>
        <h3>已记住的资源权限</h3>
        <p>“允许并记住”按设备和具体资源保存。重新配对后需要重新允许；触控板许可不会自动开放振动器、麦克风或摄像头。</p>
        <button class="ghost-button" type="button" @click="clearRememberedResourcePermissions">清除触控板自动允许记录</button>
        <p role="status" aria-live="polite">{{ rememberedPermissionMessage }}</p>
      </section>
      <h3>设备连接状态</h3>
      <dl class="detail-grid">
        <div><dt>局域网发现</dt><dd>{{ discoveryStatus }} · {{ controlPlane?.discoveredCandidateCount ?? 0 }} 个候选</dd></div>
        <div><dt>配对目录</dt><dd>{{ pairingStatus }} · {{ controlPlane?.pairedPeerCount ?? 0 }} 个节点</dd></div>
        <div><dt>认证控制连接</dt><dd>{{ transportStatus }} · {{ controlPlane?.authenticatedConnectionCount ?? 0 }} 个连接</dd></div>
        <div><dt>本机控制端口</dt><dd>{{ controlPlane?.listenPort ?? (androidNode ? '尚未监听' : '由对端发现') }}</dd></div>
        <div><dt>能力目录交换</dt><dd>{{ catalogExchangeStatus }}</dd></div>
      </dl>
      <details v-if="snapshot?.backendMode === 'node_runtime'">
        <summary>Windows 配对身份诊断</summary>
        <p>当前进程身份 SID：<code>{{ controlPlane?.processUserSid ?? '读取失败' }}</code></p>
        <p>当前进程配对目录：<code>{{ controlPlane?.pairingStorePath ?? '不可用' }}</code></p>
        <p>这里显示的是诊断信息，不表示已发现账号不匹配。若管理员窗口的 SID 或目录不同，原账号的 DPAPI 凭据不能直接迁移；若两项相同但仍报证书错误，应核对已选设备与双方的配对邀请。不会自动信任证书；切勿手工复制私钥文件。</p>
      </details>
      <details :open="!!pairingMessage || pairedPeersError.includes('RePairRequired')" class="pairing-panel" aria-labelledby="pairing-title">
        <summary id="pairing-title">配对与个人设备信任</summary>
        <template v-if="api.resetV2Pairing">
          <p v-if="pairedPeersError.includes('RePairRequired')">本机保存了旧版配对。启用 v2 后，请与每台设备重新确认 PIN。旧记录会保留。</p>
          <button v-if="pairedPeersError.includes('RePairRequired')" class="primary-button" @click="resetPairing">启用 v2 并重新配对</button>
          <label v-for="peer in meshStatus?.peers.filter(p => activePairedPeers.some(a => a.nodeId === p.nodeId))" :key="peer.nodeId" class="checkbox-row">
            <input type="checkbox" :checked="peer.trustedPersonal" @change="changePersonal(peer.nodeId, $event)">
            将 {{ activePairedPeers.find(p => p.nodeId === peer.nodeId)?.displayName ?? peer.nodeId }} 标记为个人设备
          </label>
        </template>
        <p v-if="pairingMessage" role="status" aria-live="polite">{{ pairingMessage }}</p>
      </details>
      <p v-if="api.getMeshStatus">后台节点会在可用 IPv4 网卡上发现并公告设备。</p>
      <p>配对后连接设备，即可查看对方共享的资源。连接不会自动启动硬件，首次使用每项资源仍需授权。</p>
      <button class="ghost-button" type="button" @click="navigate('controller')">手柄连接设置</button>
      <button class="ghost-button" type="button" @click="navigate('display')">显示连接设置</button>
    </section>

    <section v-if="view === 'settings' && androidNode" class="info-panel" aria-labelledby="touchpad-haptic-title">
      <template v-if="hapticsSettings">
        <h2>手柄振动器</h2>
        <label for="gamepad-haptic-strength">强度：{{ hapticsSettings.strength }}%</label>
        <input id="gamepad-haptic-strength" type="range" min="0" max="100" step="5" :value="hapticsSettings.strength" :disabled="hapticsBusy || !hapticsSettings.available" @change="changeHapticsStrength" />
        <p>0% 关闭；本机保存。Windows 启动手柄后，在远程资源申请本机“振动反馈”，首次需在这里允许。设备不支持振幅控制时可能无法体现强度差异。</p>
      </template>
      <h2 id="touchpad-haptic-title">触控板反馈</h2>
      <label for="touchpad-haptic-strength">震动强度：{{ touchpadHapticStrength === 0 ? '关闭' : `${touchpadHapticStrength}%` }}</label>
      <input id="touchpad-haptic-strength" v-model.number="touchpadHapticStrength" type="range" min="0" max="100" step="10" aria-describedby="touchpad-haptic-help" @change="saveTouchpadHapticStrength">
      <p id="touchpad-haptic-help">用于点击和双击拖动反馈，保存在本机。设备不支持振幅控制时，系统可能忽略强度差异。</p>
      <p role="status" aria-live="polite">{{ touchpadHapticMessage }}</p>
      <p>全屏触控板会尽量避开导航手势，但 Android 或设备厂商保留的三指系统手势无法由普通应用完全屏蔽。</p>
    </section>

    <section v-if="view === 'workspace' && snapshot?.warnings.length" class="warning-stack" aria-label="运行提示">
      <p v-for="warning in snapshot.warnings" :key="warning">{{ warning }}</p>
    </section>
    <details v-if="view === 'settings'" class="info-panel">
      <summary>功能支持与使用条件</summary>
      <p>首次使用请先连接设备，再选择资源。应用安装完成不代表系统投影组件已经安装；缺少组件时请按功能页提示处理，无需反复配对。</p>
      <ul>
        <li>音频与触控板：电脑需已配置对应驱动和服务。</li>
        <li>摄像头：电脑需已注册虚拟相机；普通权限使用还需配置相机共享服务。</li>
        <li>手柄与体感（实验）：电脑需相应输出后端。DS4、Xbox 360 和仅体感模式的游戏支持不同，收到数据不等于游戏已经使用。</li>
        <li>振动（实验）：需设备支持和单独授权；不同设备的强度与效果可能不同。</li>
        <li>显示共享（实验）：需额外显示组件，Core 包未包含显示引擎；已有短时验收，完整恢复验证仍待完成。</li>
      </ul>
      <p>实验功能已有部分实机验证，但尚未覆盖完整兼容与恢复场景。当前适用于可信局域网或 Tailscale。</p>
    </details>
    <details v-if="view === 'settings'" class="info-panel">
      <summary>版本与运行检查</summary>
      <button class="ghost-button" type="button" @click="refreshDiagnostics">刷新检查</button>
      <p v-if="diagnosticsError" role="alert">{{ diagnosticsError }}</p>
      <template v-if="diagnostics">
        <p>{{ diagnostics.backend }} · {{ diagnostics.version }}</p>
        <p>源码：{{ diagnostics.revision }} · 构建时间：{{ diagnostics.builtAt }}</p>
        <dl><template v-for="check in diagnostics.checks" :key="check.label"><dt>{{ check.label }}</dt><dd>{{ check.detail }}</dd></template></dl>
      </template>
    </details>
    <details v-if="view === 'settings'" class="info-panel">
      <summary>节点诊断</summary>
      <p>{{ localNode?.displayName }} · {{ snapshot?.backendMode }}。</p>
      <button class="ghost-button" type="button" @click="navigate('workspace')">节点目录与运行事件</button>
      <button v-if="androidNode" class="ghost-button" type="button" @click="openAndroidNativeDiagnostics">原生诊断</button>
    </details>
    <p v-if="errorMessage" class="error-banner" role="alert">{{ errorMessage }}</p>
    <section v-if="!snapshot" class="loading-panel" role="status">
      <p>{{ loading ? '正在连接本机节点…' : '暂时无法读取本机节点，请重试。' }}</p>
      <button v-if="!loading" type="button" class="ghost-button" @click="load">重新读取</button>
    </section>
    <section v-if="initializationProblems.length" class="info-panel" aria-label="部分状态未能读取">
      <p role="status">部分功能状态暂未读到，已读取的设备目录仍可使用。</p>
      <button type="button" class="ghost-button" :disabled="loading" @click="load">重新读取功能状态</button>
      <details><summary>查看受影响的功能</summary><ul><li v-for="problem in initializationProblems" :key="problem.label">{{ problem.label }}：{{ problem.detail }}</li></ul></details>
    </section>

    <template v-if="view === 'quick'">
      <AudioUsePanel v-if="selectedLocalAudioDirection" :api="api" :direction="selectedLocalAudioDirection" />
      <details v-if="selectedLocalAudioDirection && selectedAction" :open="['active', 'starting', 'stopping'].includes(selectedAction.status)">
        <summary>高级：本机音频诊断与停止</summary>
        <p>此处只控制旧本机音频 worker，不会连接 Windows，也不会创建跨设备 Route。若旧功能正在运行，请先在此停止，再使用上方跨设备入口。</p>
        <QuickActionCard :action="selectedAction" :busy="busyActionId === selectedAction.id" @invoke="invokeQuickAction" />
        <button class="ghost-button" type="button" @click="navigate('audio-settings')">旧音频连接诊断设置</button>
      </details>
      <CameraUsePanel v-if="androidNode && selectedActionId?.includes('camera')" :api="api" />
      <details v-if="androidNode && selectedActionId?.includes('camera') && selectedAction"><summary>高级：仅启动本机相机采集</summary><QuickActionCard :action="selectedAction" :busy="busyActionId === selectedAction.id" @invoke="invokeQuickAction" /></details>
      <section v-else-if="!selectedLocalAudioDirection" class="capability-grid">
        <QuickActionCard v-if="selectedAction" :action="selectedAction" :busy="busyActionId === selectedAction.id" @invoke="invokeQuickAction" />
      </section>
      <p v-if="!selectedAction" class="info-panel">此功能当前不可用，请返回资源列表刷新后重试。</p>
      <div class="resource-detail-links" aria-label="资源操作入口">
        <button v-if="androidNode && selectedActionId?.includes('gamepad')" class="primary-button" type="button" @click="enterGamepadFullscreen">进入全屏手柄</button>
        <button v-if="selectedActionId?.includes('gamepad') || selectedActionId?.includes('imu')" class="ghost-button" type="button" @click="navigate('controller')">手柄与体感设置</button>
        <button v-if="selectedActionId?.includes('touchpad') && touchpad" class="ghost-button" type="button" @click="navigate('touchpad')">打开触控板面板</button>
        <button v-if="androidAudio && !selectedLocalAudioDirection && (selectedActionId?.includes('microphone') || selectedActionId?.includes('speaker'))" class="ghost-button" type="button" @click="navigate('audio-settings')">音频连接设置</button>
      </div>
    </template>

    <section v-if="view === 'quick' && selectedCapability" class="info-panel">
      <p>所属设备：{{ selectedCapability.nodeName }}</p>
      <p>共享意向：{{ selectedCapability.selectableForSharing ? selectedCapability.selectedForSharing ? '已选择' : '未选择' : '当前不可选择共享' }} · 远程使用者：尚未同步</p>
      <p v-if="selectedCapability.ports.some(port => port.direction === 'source')">共享选择与运行相互独立。停止当前功能不会取消共享选择，取消共享选择也不会自动停止正在运行的功能。</p>
    </section>
    <section v-if="panelActions.length" class="capability-grid" aria-label="面板功能控制">
      <QuickActionCard v-for="action in panelActions" :key="action.id" :action="action" :busy="busyActionId === action.id" @invoke="invokeQuickAction" />
    </section>

    <section v-if="view === 'quick' && androidAudio && (selectedActionId?.includes('microphone') || selectedActionId?.includes('speaker'))" class="info-panel imu-lab" aria-labelledby="android-audio-title">
      <header class="imu-lab__header">
        <div>
          <p class="eyebrow">Android Node · platform-owned audio</p>
          <h2 id="android-audio-title">{{ selectedActionId?.includes('microphone') ? '麦克风状态' : '扬声器状态' }}</h2>
          <p>显示实际协商格式与处理帧数；接收效果仍需在另一台设备确认。</p>
        </div>
      </header>
      <div class="imu-lab__grid">
        <article v-if="selectedActionId?.includes('microphone')">
          <h3>本机声音采集</h3>
          <p><StatusPill :tone="androidAudio.microphone.state === 'active' ? 'success' : androidAudio.microphone.state === 'failed' ? 'danger' : 'warning'" :label="androidAudio.microphone.state" /></p>
          <p class="imu-lab__detail">{{ describeAudio(androidAudio.microphone) }}</p>
          <p class="imu-lab__detail">{{ androidAudio.microphone.framesProcessed }} frames · generation {{ androidAudio.microphone.generation }} · permission {{ androidAudio.microphone.permissionReady ? 'ready' : 'required on Start' }}</p>
          <p v-if="androidAudio.microphone.problemCode" class="error-banner">{{ androidAudio.microphone.problemCode }}</p>
        </article>
        <article v-if="selectedActionId?.includes('speaker')">
          <h3>本机声音播放</h3>
          <p><StatusPill :tone="androidAudio.speaker.state === 'active' ? 'success' : androidAudio.speaker.state === 'failed' ? 'danger' : 'warning'" :label="androidAudio.speaker.state" /></p>
          <p class="imu-lab__detail">{{ describeAudio(androidAudio.speaker) }}</p>
          <p class="imu-lab__detail">{{ androidAudio.speaker.framesProcessed }} frames · generation {{ androidAudio.speaker.generation }} · notification {{ androidAudio.speaker.permissionReady ? 'ready' : 'required on Start' }}</p>
          <p v-if="androidAudio.speaker.problemCode" class="error-banner">{{ androidAudio.speaker.problemCode }}</p>
        </article>
      </div>
    </section>

    <section v-if="view === 'quick' && androidCamera && selectedActionId?.includes('camera')" class="info-panel imu-lab" aria-labelledby="android-camera-title">
      <header class="imu-lab__header">
        <div>
          <p class="eyebrow">Android Node · Camera2 Source</p>
          <h2 id="android-camera-title">本机摄像头设置</h2>
          <p>选择只在停止状态生效；权限、采集生命周期、共享勾选与 Route 保持分离。</p>
        </div>
        <StatusPill :tone="androidCamera.state === 'active' ? 'success' : androidCamera.state === 'failed' ? 'danger' : 'warning'" :label="androidCamera.state" />
      </header>
      <form class="imu-live__controls" @submit.prevent="refreshCameraSources">
        <label>具体 Camera2 来源
          <select :value="androidCamera.selectedSourceKey ?? ''" :disabled="cameraSettingsBusy || ['starting', 'active'].includes(androidCamera.state) || !androidCamera.permissionReady" @change="selectCameraSource">
            <option value="">自动（优先后置）</option>
            <option v-for="source in androidCamera.sources" :key="source.key" :value="source.key">{{ cameraSourceLabel(source) }}</option>
          </select>
        </label>
        <label>AVC 质量
          <select :value="androidCamera.quality" :disabled="cameraSettingsBusy || ['starting', 'active'].includes(androidCamera.state)" @change="selectCameraQuality">
            <option value="economy">Economy · 2 Mbit/s 基准</option>
            <option value="balanced">Balanced · 4 Mbit/s 基准</option>
            <option value="clear">Clear · 6 Mbit/s 基准</option>
          </select>
        </label>
        <button class="ghost-button" type="submit" :disabled="cameraSettingsBusy || ['starting', 'active'].includes(androidCamera.state) || !androidCamera.permissionReady">刷新硬件来源</button>
      </form>
      <p v-if="!androidCamera.permissionReady" class="gamepad-lab__note">首次在此页启动摄像头后由 Android 请求权限；停止后即可刷新并选择具体摄像头。</p>
      <p v-if="androidCamera.transportStatus" class="imu-lab__detail">视频传输：{{ androidCamera.transportStatus }}</p>
      <p v-if="androidCamera.sentAccessUnits !== undefined" class="imu-lab__detail">采集 {{ androidCamera.capturedFrames }} 帧 · 编码 {{ androidCamera.encodedAccessUnits }} · 已发送 {{ androidCamera.sentAccessUnits }} · 发送队列丢弃 {{ androidCamera.exportDroppedAccessUnits }}。已发送不等于 Windows 相机应用已显示画面。</p>
      <p v-if="androidCamera.problemCode" class="error-banner" role="status">{{ androidCamera.problemCode }}</p>
    </section>

    <AndroidAudioConnection v-if="(view === 'settings' || view === 'audio-settings') && androidAudio" :key="view" :api="api" :state="androidAudio" :suggested-host="preferredPeerHost" :initial-direction="view === 'audio-settings' && selectedActionId === 'capyio.quick-action.android-speaker' ? 'speaker' : 'microphone'" :expanded="view === 'audio-settings'" />
    <DisplayReceiverPanel :api="api" v-if="view === 'display'" />

      <ControllerUsePanel v-if="view === 'controller'" :key="`${workflowPeer ?? 'default'}:${workflowControllerMode ?? 'default'}`" :nodes="controllerUseNodes" :state="controllerUse" :busy="controllerUseBusy" :error="controllerUseError" :preferred-peer="workflowPeer" :preferred-mode="workflowControllerMode" @start="startControllerUse" @stop="stopControllerUse" />
    <ControllerSettingsPanel v-if="view === 'controller' && !androidNode" :api="api" :nodes="controllerSettingsNodes" />
    <section v-if="view === 'controller' && gamepad" class="info-panel gamepad-lab gamepad-lab--primary" aria-labelledby="gamepad-lab-title">
      <header class="imu-lab__header">
        <div>
          <p class="eyebrow">CapyIO Controller · touch + motion composition</p>
          <h1 id="gamepad-lab-title">触控体感手柄</h1>
          <p>{{ gamepad.profile }} · epoch {{ gamepad.streamEpoch }} · sequence {{ gamepad.sequence ?? "尚未输入" }}</p>
        </div>
        <div class="gamepad-lab__actions">
          <button v-if="androidNode" class="primary-button" type="button" :disabled="!androidTouchControllerActive || gamepad.androidInput.status !== 'connected'" @click="enterGamepadFullscreen">进入全屏手柄</button>
          <StatusPill :tone="gamepad.simulated ? 'warning' : 'success'" :label="gamepad.simulated ? 'simulated source' : 'android live source'" />
          <button class="ghost-button" type="button" :disabled="gamepadBusy || (androidNode ? gamepad.androidInput.status !== 'connected' : ['listening', 'connected'].includes(gamepad.androidInput.status))" @click="updateGamepad({ kind: 'reset' })">全部归零</button>
        </div>
      </header>
      <template v-if="androidNode">
      <details><summary>高级：仅启动本机采集</summary>
      <div class="resource-detail__notice">
        <h3>使用模式</h3>
        <label>发送内容 <select v-model="androidControllerMode" :disabled="androidControllerModeBusy"><option value="touch">触控手柄（可含体感与游戏振动）</option><option value="motion">仅体感（配合实体手柄／DSU）</option></select></label>
        <button class="primary-button" type="button" :disabled="androidControllerModeBusy" @click="applyAndroidControllerMode(false)">启动／切换所选模式</button>
        <button class="ghost-button" type="button" :disabled="androidControllerModeBusy" @click="applyAndroidControllerMode(true)">停止手柄、体感和振动</button>
        <p>切换会先停止不再使用的采集。仅体感模式不发送触控按键，并停止本机游戏振动；实体手柄直接接入电脑，无需 CapyIO 转发。Windows 端仍需选择相应的 DSU 或虚拟手柄输出。</p>
        <p role="status">{{ androidControllerModeMessage }}</p>
        <p v-for="action in androidControllerActions" :key="action.id">{{ action.id.endsWith('android-imu') ? '仅体感采集' : '触控手柄采集' }}：{{ action.status }} <span v-if="action.status === 'failed'">· 可先停止后重试</span></p>
      </div>
      </details>
      <div class="resource-detail__notice">
        <label><input type="checkbox" :checked="gamepadMotion?.enabled ?? false" :disabled="!gamepadMotion || gamepadMotionBusy" @change="changeGamepadMotion" /> 启用手柄体感</label>
        <label v-if="hapticsSettings">平板振动强度：{{ hapticsSettings.strength }}%
          <input aria-label="平板振动强度" type="range" min="0" max="100" step="5" :value="hapticsSettings.strength" :disabled="hapticsBusy || !hapticsSettings.available" @change="changeHapticsStrength" />
        </label>
        <p v-if="hapticsSettings">{{ hapticsSettings.available ? '0% 关闭振动；强度保存在平板。Windows 启动手柄时可一起申请游戏振动，首次在这里确认。两路游戏马达合成为本机振动器强度。' : '设备未报告可用振动器。' }}</p>
        <label v-for="capability in controllerLocalOptions" :key="capabilityKey(capability)"><input type="checkbox" :checked="capability.selectedForSharing" :disabled="busyCapabilityId === capability.id" @change="toggleCapability(capability, ($event.target as HTMLInputElement).checked)" /> 向已连接节点公开{{ capability.capabilityClass === 'imu' ? '仅体感模式' : '游戏振动' }}</label>
        <p>启动触控手柄时自动采集加速度和陀螺仪，无需再启动独立 IMU。关闭后仅发送手柄操作；不会停止另行启动的运动传感器。</p>
        <label v-if="api.setScreenOrientationLock">屏幕方向锁定
          <select :value="controllerOrientationLock" aria-label="控制器屏幕方向锁定" @change="changeControllerOrientationLock">
            <option value="auto">跟随系统自动旋转</option>
            <option value="locked">锁定当前方向（抑制旋转）</option>
            <option value="landscape">锁定横屏</option>
            <option value="reverse_landscape">锁定反向横屏</option>
            <option value="sensor_landscape">横屏双向感应</option>
          </select>
        </label>
        <button v-if="api.calibrateGamepadGyro" class="ghost-button" type="button" @click="calibrateControllerGyro">校准陀螺仪零偏</button>
        <small v-if="controllerGyroMessage" role="status">{{ controllerGyroMessage }}</small>
        <p v-if="gamepadMotion">体感状态：{{ !gamepadMotion.enabled ? '关闭' : gamepadMotion.available ? '实时采集中' : '未采集或等待有效采样' }} · 独立 IMU：{{ gamepadMotion.independentActive ? '使用中' : '未启动' }}</p>
      </div>
      <p class="gamepad-lab__note">手柄使用与所选电脑配对的加密连接。体感和游戏振动分别请求授权。</p>
      <p class="gamepad-lab__note">当前目标：{{ gamepad.androidInput.endpoint ?? '等待已连接的 Windows 开启监听' }}</p>
      </template>
      <div class="gamepad-lab__grid">
        <div><h3>{{ androidNode ? '本机触控手柄' : gamepad.simulated ? '模拟手柄输入' : '平板输入状态' }}</h3><GamepadSurface :state="gamepad" :disabled="androidNode ? gamepad.androidInput.status !== 'connected' : !gamepad.simulated" @update="updateGamepad" /></div>
        <details><summary>按键与体感诊断</summary><GamepadTelemetry :state="gamepad" /></details>
      </div>
    </section>

    <section v-if="view === 'touchpad' && touchpad && !touchpadImmersive" class="info-panel gamepad-lab gamepad-lab--primary" aria-labelledby="touchpad-title">
      <header class="imu-lab__header">
        <div>
          <p class="eyebrow">CapyIO · 本机触控板</p>
          <h1 id="touchpad-title">多点触控板</h1>
          <p>{{ touchpad.profile }} · epoch {{ touchpad.streamEpoch }} · sequence {{ touchpad.sequence }}</p>
        </div>
        <div class="gamepad-lab__actions">
          <StatusPill :tone="touchpad.status === 'active' ? 'success' : touchpad.status === 'failed' ? 'danger' : 'warning'" :label="touchpad.status" />
          <button class="ghost-button" type="button" :disabled="touchpadBusy || touchpad.status !== 'active'" @click="updateTouchpad({ contacts: [] })">释放全部触点</button>
        </div>
      </header>
      <p class="gamepad-lab__note">先共享本机触控板，再由已连接的 Windows 节点申请使用并在本机确认。加密连接成功后会自动打开此面板。离开面板会释放全部触点，但不会停止后台共享；Windows 是否收到输入仍需实机确认。</p>
      <p class="gamepad-lab__note">若三、四指同时落下时触点立即消失，请检查平板系统的多指截图、分屏或切换手势。系统取消的触点必须释放，应用不能把它继续发送为按住状态。</p>
      <div class="gamepad-lab__grid">
        <div><h3>触控区域</h3><TouchpadPreferences :api="api" /><TouchpadSurface :state="touchpad" :disabled="touchpad.status !== 'active'" @update="updateTouchpad" @exit="exitImmersiveTouchpad" /></div>
        <details>
          <summary>触点诊断</summary>
          <dl class="imu-lab__sinks">
            <div><dt>运行状态</dt><dd><StatusPill :tone="touchpad.status === 'active' ? 'success' : 'warning'" :label="touchpad.status" /><span>generation {{ touchpad.streamEpoch }}</span></dd></div>
            <div><dt>数据序号</dt><dd><span>{{ touchpad.sequence }}</span></dd></div>
            <div><dt>触点数量</dt><dd><span>{{ touchpad.contacts.length }} / 5 个</span></dd></div>
            <div v-for="contact in touchpad.contacts" :key="contact.contactId"><dt>触点 {{ contact.contactId + 1 }}</dt><dd><span>x {{ contact.x }} · y {{ contact.y }} · 压力 {{ contact.pressure }}</span></dd></div>
          </dl>
        </details>
      </div>
    </section>

    <template v-if="view === 'workspace'">
      <section class="section-heading">
        <div><p class="eyebrow">设备与资源</p><h2>共享本机硬件，使用远端能力</h2></div>
        <p>界面按任务分区，但不会把整台 Node 固定成发送端或接收端；实际方向始终属于每个 Port。</p>
      </section>

      <section class="catalog-pair">
        <CapabilityCatalog
          catalog-id="local-capabilities"
          eyebrow="Local capability catalog"
          title="本机能力"
          description="Runtime 从本机 Adapter 目录汇总能力。Source Port 可以逐项勾选；Sink 与 Control Port 仍作为接收、投影或控制目标显示。"
          :capabilities="localCapabilities"
          :busy-id="busyCapabilityId"
          @toggle="toggleCapability"
        />
        <CapabilityCatalog
          catalog-id="peer-capabilities"
          eyebrow="Peer capability catalog"
          title="远端节点公开的能力"
          description="目录来自已连接节点并保持只读。Source 表示可从远端使用，Sink 表示可将本机能力路由到远端；授权在建立具体 Route 时单独完成。"
          :capabilities="peerCapabilities"
          :busy-id="busyCapabilityId"
          @toggle="toggleCapability"
        />
      </section>

      <section class="workspace-grid">
        <article class="info-panel">
          <p class="eyebrow">节点</p><h2>对等节点目录</h2>
          <ul class="workspace-list">
            <li v-for="node in snapshot?.nodes ?? []" :key="node.id">
              <div><strong>{{ node.displayName }}</strong><span>{{ node.platform }} · {{ node.local ? "local" : "peer" }}</span></div>
              <StatusPill :tone="node.online ? 'success' : 'warning'" :label="node.online ? 'online' : 'offline'" />
            </li>
          </ul>
        </article>
        <article class="info-panel">
          <p class="eyebrow">适配器</p><h2>显式部署边界</h2>
          <ul class="workspace-list">
            <li v-for="adapter in snapshot?.adapters ?? []" :key="adapter.nodeId + '/' + adapter.id">
              <div><strong>{{ adapter.displayName }}</strong><span>{{ adapter.nodeName }} · {{ adapter.deploymentMode }} · {{ adapter.capabilityCount }} capabilities</span></div>
              <StatusPill :tone="adapter.health === 'healthy' ? 'success' : 'warning'" :label="adapter.state" />
            </li>
          </ul>
        </article>
      </section>

      <article class="info-panel route-table-panel">
        <p class="eyebrow">资源连接</p><h2>强类型连接</h2>
        <div class="route-table-wrap">
          <table class="route-table">
            <thead><tr><th>Source Port</th><th>Profile</th><th>Sink Port</th><th>Backend</th><th>State</th></tr></thead>
            <tbody><tr v-for="route in snapshot?.routes ?? []" :key="route.id"><td>{{ route.source.nodeName }}<small>{{ route.source.portName }}</small></td><td>{{ route.profile }}</td><td>{{ route.sink.nodeName }}<small>{{ route.sink.portName }}</small></td><td>{{ route.backend }}</td><td>{{ route.state }}</td></tr></tbody>
          </table>
        </div>
      </article>
    </template>

    <section v-if="view === 'workspace'" class="lower-grid">
      <article class="info-panel">
        <p class="eyebrow">Architecture contract</p><h2>共享语义，隔离平台实现</h2>
        <ol class="contract-list">
          <li><strong>Core</strong><span>Node、Capability、Port、Route、Session、Problem</span></li>
          <li><strong>Adapter</strong><span>硬件枚举、权限、数据面和系统投影</span></li>
          <li><strong>Profile</strong><span>格式、QoS、时钟与互操作语义</span></li>
          <li><strong>Panel</strong><span>当系统投影不可用时的应用内 Sink</span></li>
        </ol>
      </article>
      <article class="event-panel">
        <header><div><p class="eyebrow">运行事件</p><h2>可追踪状态变化</h2></div><span>{{ snapshot?.events.length ?? 0 }} retained</span></header>
        <ol class="event-list"><li v-for="event in recentEvents" :key="event.sequence"><span>#{{ event.sequence.toString().padStart(3, "0") }}</span><p>{{ event.summary }}</p></li></ol>
      </article>
    </section>

    <footer v-if="view === 'settings'" class="app-footer"><span>CapyIO · 本地 Alpha</span><span>当前实验传输仅限可信网络</span></footer>
    </template>
  </main>
</template>

<style scoped>
@media (min-width: 1280px) { .app-shell--workspace { width: min(1520px, calc(100% - 64px)); } }
.immersive-pad-settings { position: fixed; z-index: 1001; inset-block-start: max(8px, env(safe-area-inset-top)); inset-inline-start: 12px; padding: 6px 10px; border-radius: 8px; color: #eef5f0; background: #1a2823; }
</style>
