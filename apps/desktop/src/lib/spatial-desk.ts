import { edgeRouteState } from './edge-kvm.ts';
import type { DeskLayout, Placement, Side, SurfaceMode, SurfaceRef } from './workstation';
import type { BackendMode, UiCapability, UiMeshStatus, UiPairedPeer, UiSnapshot, UiTransport } from './types';

export const sides: Side[] = ['left', 'right', 'top', 'bottom'];
export const sideLabels: Record<Side, string> = {left: '左', right: '右', top: '上', bottom: '下'};
export interface Rect { x: number; y: number; width: number; height: number }
export interface MeshDevice {
  id: string;
  name: string;
  platform: string | undefined;
  online: boolean;
  trusted: boolean | undefined;
  transport?: UiTransport | null;
  capabilities: UiCapability[];
  active: string[];
  clipboardStarted?: boolean;
  edgeFlow?: {
    started: boolean;
    active: boolean;
    pointerStarted: boolean;
    pointerActive: boolean;
    keyboardStarted: boolean;
    keyboardActive: boolean;
  };
}

export function workspaceMode(mode: BackendMode): 'android' | 'desktop' | 'browser' {
  return mode === 'android_node' ? 'android' : mode === 'node_runtime' ? 'desktop' : 'browser';
}

export function meshDevices(snapshot: UiSnapshot, paired: UiPairedPeer[], mesh?: UiMeshStatus): MeshDevice[] {
  const records = new Map(paired.filter(p => !p.revoked).map(p => [p.nodeId, p.displayName]));
  for (const peer of mesh?.peers ?? []) {
    if (peer.revoked) records.delete(peer.nodeId);
    else if (peer.displayName) records.set(peer.nodeId, peer.displayName);
  }
  const local = snapshot.nodes.find(n => n.local)?.id ?? '';
  return Array.from(records, ([id, name]) => {
    const node = snapshot.nodes.find(n => n.id === id && !n.local);
    const peer = mesh?.peers.find(p => p.nodeId === id);
    const ready = peer ? peer.state === 'Ready' : node?.online === true;
    const active = snapshot.routes.filter(r => r.state === 'active')
      .flatMap(r => [r.source, r.sink]).filter(p => p.nodeId === id)
      .map(p => p.capabilityClass);
    return { id, name, platform: node?.platform, online: ready, trusted: peer?.trustedPersonal,
      transport: ready ? peer?.transport : undefined,
      capabilities: snapshot.capabilities.filter(c => c.nodeId === id && !c.simulated),
      active: [...new Set(active)],
      clipboardStarted: snapshot.routes.some(r => (r.state === 'active' || r.state === 'starting')
        && r.sourceCapabilityId === '84f4d85e-0c83-44b9-aba2-e5fe84f10035'
        && ((r.source.nodeId === local && r.sink.nodeId === id) || (r.source.nodeId === id && r.sink.nodeId === local))),
      edgeFlow: edgeRouteState(snapshot.routes, local, id),
    };
  });
}

export function transportLabel(transport?: UiTransport | null): string {
  if (!transport?.bearer && transport?.rttMicros == null) return '路径待测';
  const rtt = transport?.rttMicros == null ? '' : ` · ${(transport.rttMicros / 1000).toFixed(transport.rttMicros < 1000 ? 2 : 1)} ms`;
  return `${transport?.bearer ?? '链路'}${rtt}${transport?.plane === 'control' ? ' · 控制' : ''}`;
}

export const surfaceKey = (ref: SurfaceRef): string => `${ref.node}/${ref.surface}`;
const round = (value: number) => Math.sign(value) * Math.round(Math.abs(value));
const i32 = (n: number) => Number.isInteger(n) && n >= -2147483648 && n <= 2147483647;
const intersect = (a: number, al: number, b: number, bl: number) => Math.max(a, b) < Math.min(a + al, b + bl);

export function place(anchor: Rect, width: number, height: number, side: Side, offset: number): Rect {
  switch (side) {
    case 'left': return {x: anchor.x - width, y: anchor.y + offset, width, height};
    case 'right': return {x: anchor.x + anchor.width, y: anchor.y + offset, width, height};
    case 'top': return {x: anchor.x + offset, y: anchor.y - height, width, height};
    case 'bottom': return {x: anchor.x + offset, y: anchor.y + anchor.height, width, height};
  }
}

function modeRect(mode: SurfaceMode, pixel: boolean): Rect {
  return {x: 0, y: 0,
    width: pixel ? mode.width_px : round(mode.width_px * 96 / mode.dpi),
    height: pixel ? mode.height_px : round(mode.height_px * 96 / mode.dpi)};
}

export function layoutGeometry(layout: DeskLayout, pixel = false): Map<string, Rect> {
  const modes = new Map(layout.modes.map(m => [surfaceKey(m.surface), m]));
  const anchor = modes.get(surfaceKey(layout.anchor));
  if (!anchor || layout.placements.length + (layout.mirrors?.length ?? 0) > 32
      || layout.modes.length !== layout.placements.length + 1 || modes.size !== layout.modes.length
      || layout.modes.some(m => ![m.width_px, m.height_px].every(n => Number.isInteger(n) && n >= 1 && n <= 65535)
        || !Number.isInteger(m.dpi) || m.dpi < 24 || m.dpi > 960
        || (m.refresh_millihz !== undefined && (!Number.isInteger(m.refresh_millihz) || m.refresh_millihz < 1_000 || m.refresh_millihz > 1_000_000))
        || modeRect(m, pixel).width < 1 || modeRect(m, pixel).height < 1)) throw new Error('布局尺寸或锚点无效');
  const mirrors = new Set<string>();
  for (const mirror of layout.mirrors ?? []) {
    const key = surfaceKey(mirror.surface);
    if (modes.has(key) || mirrors.has(key) || !modes.has(surfaceKey(mirror.source))) throw new Error('镜像目标无效');
    mirrors.add(key);
  }
  const rects = new Map([[surfaceKey(layout.anchor), modeRect(anchor, pixel)]]);
  const todo = [...layout.placements];
  while (todo.length) {
    const index = todo.findIndex(p => rects.has(surfaceKey(p.anchor)));
    if (index < 0) throw new Error('设备摆放出现断开的分支或环');
    const [p] = todo.splice(index, 1);
    const key = surfaceKey(p.target);
    const parent = rects.get(surfaceKey(p.anchor))!;
    const target = modes.get(key);
    if (!target || rects.has(key) || !i32(p.offset_dip) || !sides.includes(p.side)) throw new Error('设备摆放无效或重复');
    const {width, height} = modeRect(target, pixel);
    const offset = pixel ? round(p.offset_dip * modes.get(surfaceKey(p.anchor))!.dpi / 96) : p.offset_dip;
    const rect = place(parent, width, height, p.side, offset);
    const vertical = p.side === 'left' || p.side === 'right';
    if (![offset, rect.x, rect.y, rect.x + width, rect.y + height].every(i32)) throw new Error('摆放坐标超出范围');
    if (!(vertical ? intersect(rect.y, height, parent.y, parent.height) : intersect(rect.x, width, parent.x, parent.width))) {
      throw new Error('设备与锚点须共用一段边缘');
    }
    if ([...rects.values()].some(other => intersect(rect.x, width, other.x, other.width) && intersect(rect.y, height, other.y, other.height))) {
      throw new Error('设备区域不能重叠');
    }
    rects.set(key, rect);
  }
  return rects;
}

export function changePlacement(layout: DeskLayout, mode: SurfaceMode, placement: Placement): DeskLayout {
  const key = surfaceKey(mode.surface);
  const next = { ...layout,
    modes: [...layout.modes.filter(m => surfaceKey(m.surface) !== key), mode],
    placements: [...layout.placements.filter(p => surfaceKey(p.target) !== key), placement] };
  layoutGeometry(next);
  layoutGeometry(next, true);
  return next;
}

export function centeredPlacement(layout: DeskLayout, mode: SurfaceMode, side: Side): Pick<Placement, 'side' | 'offset_dip'> {
  const rects = layoutGeometry(layout);
  const anchorRect = rects.get(surfaceKey(layout.anchor));
  const targetRect = modeRect(mode, false);
  if (!anchorRect) return { side, offset_dip: 0 };
  const centered = side === 'left' || side === 'right'
    ? round((anchorRect.height - targetRect.height) / 2)
    : round((anchorRect.width - targetRect.width) / 2);
  try {
    changePlacement(layout, mode, { anchor: layout.anchor, target: mode.surface, side, offset_dip: centered });
    return { side, offset_dip: centered };
  } catch {
    return { side, offset_dip: 0 };
  }
}

export function snapPlacement(anchor: Rect, target: Rect, x: number, y: number): Pick<Placement, 'side' | 'offset_dip'> {
  const dx = (x - anchor.x) / anchor.width - 0.5;
  const dy = (y - anchor.y) / anchor.height - 0.5;
  const vertical = Math.abs(dx) >= Math.abs(dy);
  const side = vertical ? (dx < 0 ? 'left' : 'right') : (dy < 0 ? 'top' : 'bottom');
  const [center, size, length] = vertical
    ? [y - anchor.y, target.height, anchor.height] : [x - anchor.x, target.width, anchor.width];
  return {side, offset_dip: Math.min(length - 1, Math.max(1 - size, round(center - size / 2)))};
}

const arrows: Record<string, Side> = {ArrowLeft: 'left', ArrowRight: 'right', ArrowUp: 'top', ArrowDown: 'bottom'};
export function keyboardPlacement(p: Placement | undefined, key: string, shift: boolean): Pick<Placement, 'side' | 'offset_dip'> | undefined {
  const side = arrows[key];
  if (!side) return;
  if (!shift || !p) return {side, offset_dip: p?.side === side ? p.offset_dip : 0};
  const vertical = p.side === 'left' || p.side === 'right';
  if (vertical !== (side === 'top' || side === 'bottom')) return;
  return {side: p.side, offset_dip: p.offset_dip + (side === 'top' || side === 'left' ? -24 : 24)};
}

export function seedDesk(layout: DeskLayout, peers: SurfaceMode[]): DeskLayout {
  const root = layoutGeometry(layout).get(surfaceKey(layout.anchor))!;
  for (const mode of peers) {
    if (layout.modes.some(m => m.surface.node === mode.surface.node)) continue;
    const first = (sides.indexOf('right') + layout.placements.length) % sides.length;
    for (const side of [...sides.slice(first), ...sides.slice(0, first)]) {
      const vertical = side === 'left' || side === 'right';
      const {width, height} = modeRect(mode, false);
      const offsets = [0, (vertical ? root.height - height : root.width - width)];
      const spots = layoutGeometry(layout);
      for (const rect of spots.values()) {
        offsets.push(vertical ? rect.y + rect.height : rect.x + rect.width);
      }
      const next = offsets.find(offset_dip => {
        try {
          layout = changePlacement(layout, mode, {anchor: layout.anchor, target: mode.surface, side, offset_dip});
          return true;
        } catch {
          return false;
        }
      });
      if (next !== undefined) break;
    }
  }
  return layout;
}

export function fitDesk(rects: Map<string, Rect>, anchor: Rect, width: number, height: number) {
  const cx = anchor.x + anchor.width / 2;
  const cy = anchor.y + anchor.height / 2;
  const values = [...rects.values()];
  const radiusX = Math.max(...values.map(r => Math.max(cx - r.x, r.x + r.width - cx)));
  const radiusY = Math.max(...values.map(r => Math.max(cy - r.y, r.y + r.height - cy)));
  const padding = width <= 450 ? 10 : 24;
  const scale = Math.min(Math.max(1, width / 2 - padding) / radiusX, Math.max(1, height / 2 - padding) / radiusY);
  return {scale, x: width / 2 - cx * scale, y: height / 2 - cy * scale};
}
