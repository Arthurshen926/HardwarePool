import type { UiCapability } from './types';

export interface SurfaceRef { node: string; surface: string }
export type Side = 'left' | 'right' | 'top' | 'bottom';
export interface Placement { anchor: SurfaceRef; target: SurfaceRef; side: Side; offset_dip: number }
export interface SurfaceMode { surface: SurfaceRef; width_px: number; height_px: number; dpi: number; refresh_millihz?: number }
export interface DeskLayout {
  id: string;
  revision: number;
  anchor: SurfaceRef;
  placements: Placement[];
  modes: SurfaceMode[];
  mirrors?: {source: SurfaceRef; surface: SurfaceRef}[];
}

interface PortRef { node_id: string; capability_id: string; port_id: string }
export interface RouteIntent {
  source: PortRef;
  sink: PortRef;
  profile: { name: string; major: number };
  restore: 'manual_only' | 'on_trusted_reconnect';
}
export interface Preset { id: string; revision: number; name: string; layout: string; routes: RouteIntent[] }
export interface DeskState { presets: Preset[]; selected: [string, number] | null; layout: DeskLayout | null }
export interface IntentResult { intent: RouteIntent; status: string; owner_fence: number | null; route: string | null }
export interface PreemptResult {
  outcome: 'prepared' | 'committed' | 'conflict' | 'denied' | 'cleanup_pending' | 'failed';
  owner_fence: number;
}
export interface WorkstationApi {
  getEdgePreferences?(peer:string):Promise<import('./edge-kvm').EdgePreferences>;
  setEdgePreferences?(peer:string,preferences:import('./edge-kvm').EdgePreferences):Promise<void>;
  setEdgeFlow?(peer:string,start:boolean,clipboardOnly?:boolean,lanes?:{pointer?:boolean;keyboard?:boolean}):Promise<string[]>;
  getEdgeLiveStatus?(peer:string):Promise<import('./edge-kvm').EdgeLiveStatus>;
  toggleEdgeTarget?(peer:string,lane:'pointer'|'keyboard'):Promise<import('./edge-kvm').EdgeLiveStatus>;
  syncEdgeClipboard?(peer:string):Promise<void>;
  getDeskState(id: string): Promise<DeskState>;
  saveLayout(layout: DeskLayout, expectedRevision: number): Promise<DeskLayout>;
  savePreset(preset: Preset, expectedRevision: number, layoutDraft?: DeskLayout): Promise<Preset>;
  applyPreset(id: string, expectedRevision: number, operationId: string, trigger: 'manual'): Promise<IntentResult[]>;
  preempt(intent: RouteIntent, expectedOwnerFence: number | null, operationId: string): Promise<PreemptResult>;
}

export interface RouteOption { intent: RouteIntent; label: string; canRestore: boolean }
const restoreClasses = new Set(['display', 'keyboard', 'pointer', 'touchpad', 'speaker']);

export function intentKey(intent: RouteIntent): string {
  const port = (p: PortRef) => [p.node_id, p.capability_id, p.port_id].join('/');
  return [port(intent.source), port(intent.sink), intent.profile.name, intent.profile.major].join(':');
}

export function routeOptions(capabilities: UiCapability[], localId: string): RouteOption[] {
  const local = capabilities.filter(c => c.nodeId === localId && !c.simulated);
  const remote = capabilities.filter(c => c.nodeId !== localId && !c.simulated);
  const result: RouteOption[] = [];
  for (const peer of remote) {
    for (const host of local) {
      for (const port of peer.ports) {
        if (port.direction === 'control') continue;
        const profile = /^(.+)\/([1-9][0-9]*)$/.exec(port.profile);
        if (!profile) continue;
        for (const other of host.ports) {
          if (other.direction === 'control' || other.direction === port.direction || other.profile !== port.profile) continue;
          const peerRef = {node_id: peer.nodeId, capability_id: peer.id, port_id: port.id};
          const hostRef = {node_id: host.nodeId, capability_id: host.id, port_id: other.id};
          const outgoing = other.direction === 'source';
          const [source, sink] = outgoing ? [hostRef, peerRef] : [peerRef, hostRef];
          const [from, to] = outgoing ? [host, peer] : [peer, host];
          result.push({
            intent: {source, sink, profile: {name: profile[1], major: Number(profile[2])}, restore: 'manual_only'},
            label: `${from.nodeName} · ${from.displayName} → ${to.nodeName} · ${to.displayName}`,
            canRestore: restoreClasses.has(peer.capabilityClass) && restoreClasses.has(host.capabilityClass),
          });
        }
      }
    }
  }
  return result;
}

export function restoreIntent(option: RouteOption, checked: boolean): RouteIntent {
  return { ...option.intent, restore: checked && option.canRestore ? 'on_trusted_reconnect' : 'manual_only' };
}

export function applyWorkstationPreset(api: WorkstationApi, preset: Preset, operationId: string) {
  return api.applyPreset(preset.id, preset.revision, operationId, 'manual');
}

export function takeOver(api: WorkstationApi, intent: RouteIntent, fence: number | null, operationId: string) {
  return api.preempt({ ...intent, restore: 'manual_only' }, fence, operationId);
}

export function operationStatus(status: string): { label: string; tone: 'success' | 'warning' | 'neutral' } {
  switch (status.toLowerCase()) {
    case 'committed': return {label: '已接管，等待流就绪', tone: 'success'};
    case 'reused': return {label: '沿用当前连接', tone: 'success'};
    case 'removed': return {label: '已停止原连接', tone: 'success'};
    case 'conflict': return {label: '资源归属已变化，请重试', tone: 'warning'};
    case 'cleanup_pending': case 'cleanuppending': return {label: '等待原连接释放资源', tone: 'warning'};
    case 'denied': return {label: '对端拒绝，检查个人设备信任及资源授权', tone: 'warning'};
    case 'prepared': return {label: '等待资源切换', tone: 'neutral'};
    case 'failed': return {label: '资源切换失败', tone: 'warning'};
    default: return {label: status, tone: 'warning'};
  }
}
