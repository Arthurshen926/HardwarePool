import type { AudioUseDirection, UiSnapshot, UiAudioUse, UiAudioPeer } from './types';

const key = 'capyio.audio-targets.v1';
export class AudioTargetPreferences {
  async getAudioTarget(direction: AudioUseDirection): Promise<string | null> {
    try { const v = JSON.parse(window.localStorage.getItem(key) || '{}'); return v.schemaVersion === 1 && typeof v[direction] === 'string' && /^[0-9a-f-]{36}$/i.test(v[direction]) ? v[direction] : null; }
    catch { return null; }
  }
  async rememberAudioTarget(direction: AudioUseDirection, nodeId: string): Promise<void> {
    if (!['microphone','speaker'].includes(direction) || !/^[0-9a-f-]{36}$/i.test(nodeId)) throw Error('目标设备标识无效。');
    let v: Record<string, unknown> = {};
    try { const old = JSON.parse(window.localStorage.getItem(key) || '{}'); if (old.schemaVersion === 1) for (const d of ['microphone','speaker']) if (typeof old[d] === 'string' && /^[0-9a-f-]{36}$/i.test(old[d])) v[d] = old[d]; } catch { /* Recover only public device preferences. */ }
    try { window.localStorage.setItem(key, JSON.stringify({...v,schemaVersion:1,[direction]:nodeId})); }
    catch { throw Error('无法保存目标设备，本次仍可使用；下次可能需要重新选择。'); }
  }
}
export function chooseAudioTarget(available: string[], current: string, preferred?: string, remembered?: string | null): string {
  if (preferred) return available.includes(preferred) ? preferred : '';
  if (current && available.includes(current)) return current;
  if (remembered) return available.includes(remembered) ? remembered : '';
  return available.length === 1 ? available[0] : '';
}
export function microphoneLevelPercent(use: UiAudioUse | undefined, now: number): number | null {
  const l=use?.microphoneLevel;
  if (!use || !['starting','active'].includes(use.status) || !l || l.source !== 'android_capture' || !Number.isInteger(l.peakPermille) || l.peakPermille < 0 || l.peakPermille > 1000 || !Number.isSafeInteger(l.sampledAtMs) || now < l.sampledAtMs || now-l.sampledAtMs > 2000) return null;
  return l.peakPermille / 10;
}
