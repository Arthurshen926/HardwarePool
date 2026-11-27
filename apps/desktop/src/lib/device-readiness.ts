import { routeHasCapability } from "./route-capability.ts";
import type { CapyIOApi, UiAudioUse, UiCameraUse, UiDiagnostics, UiNativeReadiness, UiReadinessCheck, UiSnapshot } from './types';

const states = ['ready', 'blocked', 'unknown', 'warning'];
const actions = ['refresh', 'permissions', 'installation', 'connection'];
function text(v: unknown, max = 1024): v is string { return typeof v === 'string' && v.length <= max; }
/** Optional v1 data: old hosts remain usable, malformed new data fails visibly. */
export function parseNativeReadiness(value: unknown): UiNativeReadiness | undefined {
  if (value === undefined) return undefined;
  const v = value as UiNativeReadiness;
  if (!v || Object.keys(v).some(k => !['schemaVersion', 'identity', 'uiIdentity', 'checks'].includes(k)) || v.schemaVersion !== 1 || !Array.isArray(v.checks) || v.checks.length > 32) throw Error('设备就绪检查返回了不兼容的数据。');
  const ids = new Set<string>();
  for (const c of v.checks) {
    if (!c || Object.keys(c).some(k => !['id', 'label', 'state', 'detail', 'action'].includes(k)) || !text(c.id, 96) || !c.id || ids.has(c.id) || !text(c.label, 128) || !c.label || !text(c.detail)
      || !states.includes(c.state) || !actions.includes(c.action)) throw Error('设备就绪检查项目无效。');
    ids.add(c.id);
  }
  for (const i of [v.identity, v.uiIdentity]) if (i !== undefined && (!i || Object.keys(i).some(k => !['applicationId', 'version', 'runtimeVersion', 'revision', 'builtAt', 'processId'].includes(k)) || !text(i.applicationId, 160) || !i.applicationId || !text(i.version, 256) || !i.version
    || !text(i.revision, 256) || !i.revision || !text(i.builtAt, 128) || !i.builtAt || (i.runtimeVersion !== undefined && !text(i.runtimeVersion, 256))
    || !Number.isSafeInteger(i.processId) || i.processId < 1 || i.processId > 0xffffffff)) throw Error('运行版本信息无效。');
  return v;
}

export interface ReadinessData {
  snapshot: UiSnapshot | null;
  diagnostics: UiDiagnostics | null;
  audioUses: UiAudioUse[] | null;
  cameraUse: UiCameraUse | null;
  problems: { label: string; detail: string }[];
  sampledAt: number;
}
/** Independent reads prevent an unavailable component from hiding the device catalog. */
export async function readDeviceReadiness(api: Pick<CapyIOApi, 'getSnapshot' | 'getDiagnostics'> & Partial<Pick<CapyIOApi, 'getAudioUses' | 'getCameraUse'>>): Promise<ReadinessData> {
  const [s, d, a, c] = await Promise.allSettled([Promise.resolve().then(() => api.getSnapshot()), Promise.resolve().then(() => api.getDiagnostics()),
    Promise.resolve().then(() => api.getAudioUses?.() ?? null), Promise.resolve().then(() => api.getCameraUse?.() ?? null)]);
  const problems: ReadinessData['problems'] = [];
  let diagnostics: UiDiagnostics | null = null;
  if (s.status === 'rejected') problems.push({ label: '节点与连接', detail: String(s.reason) });
  if (d.status === 'fulfilled') {
    try { parseNativeReadiness(d.value.readiness); diagnostics = d.value; }
    catch (error) { problems.push({ label: '版本与组件检查', detail: String(error) }); }
  } else problems.push({ label: '版本与组件检查', detail: String(d.reason) });
  if (a.status === 'rejected') problems.push({ label: '音频使用状态', detail: String(a.reason) });
  if (c.status === 'rejected') problems.push({ label: '相机使用状态', detail: String(c.reason) });
  return { snapshot: s.status === 'fulfilled' ? s.value : null, diagnostics, audioUses: a.status === 'fulfilled' ? a.value : null,
    cameraUse: c.status === 'fulfilled' ? c.value : null, problems, sampledAt: Date.now() };
}

export function readinessChecks(data: ReadinessData): UiReadinessCheck[] {
  const checks: UiReadinessCheck[] = [...(data.diagnostics?.readiness?.checks ?? [])];
  const native = data.diagnostics?.readiness;
  if (!native) checks.push({ id: 'native-observer', label: '原生权限与组件检查', state: 'unknown', detail: '当前运行版本尚未提供结构化检查。请核对正在运行的应用与后台版本，再重新检查。', action: 'refresh' });
  if (native?.identity && native.uiIdentity) {
    const known = [native.identity.revision, native.uiIdentity.revision].every(r => r && r !== 'unrecorded' && r !== '未提供');
    if (!known || native.identity.revision !== native.uiIdentity.revision || native.identity.version !== native.uiIdentity.version) checks.unshift({
      id: 'build-match', label: '界面与后台版本', state: known ? 'warning' : 'unknown',
      detail: known ? '界面与后台不是同一构建。先停止共享，从“节点”菜单退出旧节点，再启动同一版本；刷新不会替换运行中的后台。' : '缺少构建标识，不能确认界面和后台是否来自同一版本。', action: 'installation',
    });
  }
  const cp = data.snapshot?.controlPlane;
  checks.push({ id: 'pairing', label: '设备配对', state: !cp || cp.simulated ? 'unknown' : cp.pairingState === 'ready' && cp.pairedPeerCount > 0 ? 'ready' : 'blocked', detail: !cp ? '尚未读取配对状态。' : cp.simulated ? '模拟配对，不代表已建立设备信任。' : cp.pairingState === 'ready' && cp.pairedPeerCount > 0 ? `已有 ${cp.pairedPeerCount} 条配对记录；配对不代表设备在线或资源已获授权。` : '尚无可用配对或配对记录读取失败。请在设备连接中处理，避免反复覆盖已有证书。', action: 'connection' });
  checks.push({ id: 'connection', label: '认证连接与资源目录', state: !cp || cp.simulated ? 'unknown' : cp.transportState === 'connected' && cp.catalogExchangeState === 'active' ? 'ready' : 'blocked', detail: !cp ? '尚未读取连接状态。' : cp.simulated ? '模拟连接，不代表真实设备。' : cp.transportState === 'connected' && cp.catalogExchangeState === 'active' ? `已认证连接 ${cp.authenticatedConnectionCount} 台设备并交换目录；资源仍分别授权。` : '尚未完成认证连接与目录交换。请打开对端 CapyIO，核对软件控制端口；无线调试端口用于开发。', action: 'connection' });
  return checks;
}

export function readinessMedia(data: ReadinessData) {
  if (data.snapshot?.backendMode === 'browser_mock') return [];
  const names: Record<string, string> = { draft: '等待资源授权或准备', awaiting_consent: '等待设备允许', prepared: '已准备，尚未确认媒体', starting: '启动中或等待应用产生/读取媒体', active: '适配器已报告媒体活动', stopping: '正在停止', stopped: '已停止', idle: '未使用', offline: '已离线，需重新申请', failed: '使用失败，可打开对应资源处理后重试' };
  if (data.snapshot?.backendMode === 'android_node') {
    const rows = (data.audioUses ?? []).map(u => ({ id: `audio-${u.direction}-${u.peerNodeId}`, title: u.direction === 'microphone' ? '本机麦克风' : '本机扬声器', state: u.status,
      detail: u.error || u.message || names[u.status] || '未提供状态', capability: data.snapshot?.capabilities.find(c => c.local && c.capabilityClass === u.direction) }));
    const u = data.cameraUse;
    if (u) rows.push({ id: `camera-${u.peerNodeId}`, title: '本机摄像头', state: u.status, detail: u.error || names[u.status] || '未提供状态', capability: data.snapshot.capabilities.find(c => c.local && c.capabilityClass === 'camera') });
    return rows;
  }
  return (data.snapshot?.routes ?? []).filter(r => !r.metrics.simulated && ['capyio.audio.frames/1', 'capyio.video.frames/1', 'capyio.display.frames/1'].includes(r.profile)
    && r.state !== 'stopped').slice(-16).map(r => ({
    id: r.id, title: r.title, state: r.state, detail: r.authorization === 'denied' ? '资源申请被拒绝，请打开对应资源核对授权后重试。' : r.error || names[r.state], capability: data.snapshot?.capabilities.find(c => !c.local && routeHasCapability(r,c)),
  }));
}
