export type KeyboardSwitchHotkey = 'off' | 'ctrl_alt_k' | 'ctrl_alt_space' | 'scroll_lock';

export interface EdgePreferences {
  clipboard_sync_enabled: boolean;
  corner_px: number;
  dwell_ms: number;
  lock_with_l: boolean;
  win_l_locks_host?: boolean;
  keyboard_follows_pointer?: boolean;
  mouse_lr_chord_switch?: boolean;
  touchpad_five_finger_tap_switch?: boolean;
  keyboard_switch_hotkey?: KeyboardSwitchHotkey;
  alpha_hold_switch_ms?: number;
}

export interface EdgeLiveStatus {
  pointerReady: boolean;
  keyboardReady: boolean;
  pointerRemote: boolean;
  keyboardRemote: boolean;
}

export interface TouchpadPreferences {
  sensitivity: number;
  acceleration: boolean;
  naturalScrolling: boolean;
  tap: boolean;
  rightClick: boolean;
}

export function decodeTouchpad(value: number): TouchpadPreferences | null {
  const sensitivity = value & 511;
  if (!Number.isInteger(value) || value < 0 || value > 8191 || sensitivity < 25 || sensitivity > 300) return null;
  return { sensitivity, acceleration: !!(value & 512), naturalScrolling: !!(value & 1024),
    tap: !!(value & 2048), rightClick: !!(value & 4096) };
}

export function encodeTouchpad(p: TouchpadPreferences): number {
  if (!Number.isInteger(p.sensitivity) || p.sensitivity < 25 || p.sensitivity > 300) throw new RangeError('灵敏度须在 25–300% 之间');
  return p.sensitivity | (p.acceleration ? 512 : 0) | (p.naturalScrolling ? 1024 : 0)
    | (p.tap ? 2048 : 0) | (p.rightClick ? 4096 : 0);
}

interface EdgeRouteView {
  source: { nodeId: string };
  sink: { nodeId: string };
  sourceCapabilityId: string | null;
  sinkCapabilityId: string | null;
  state: string;
}
export function edgeRouteState(routes: readonly EdgeRouteView[], local: string, peer: string) {
  const prefix = '84f4d85e-0c83-44b9-aba2-e5fe84f100';
  const match = (kind: '1' | '2') => routes.filter(r => r.source.nodeId === local && r.sink.nodeId === peer
    && (r.state === 'active' || r.state === 'starting')
    && r.sourceCapabilityId === prefix + kind + '5' && r.sinkCapabilityId === prefix + kind + '1');
  const ptr = match('1');
  const kbd = match('2');
  const pointerStarted = ptr.length > 0;
  const keyboardStarted = kbd.length > 0;
  const pointerActive = ptr.some(r => r.state === 'active');
  const keyboardActive = kbd.some(r => r.state === 'active');
  return {
    started: pointerStarted || keyboardStarted,
    active: (pointerStarted || keyboardStarted) && (!pointerStarted || pointerActive) && (!keyboardStarted || keyboardActive),
    pointerStarted,
    pointerActive,
    keyboardStarted,
    keyboardActive,
  };
}
