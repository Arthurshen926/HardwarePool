import type { UiCapability } from './types';

export interface MixerRow { routeId: string; peerNodeId: string; name: string; gain: number; muted: boolean; peak: number; rms: number }
export type AudioHubMode = 'virtual' | 'microphone' | 'include' | 'exclude' | 'listen';
export type AudioHubSource = {mode: 'virtual'; default_output: boolean} | {mode: 'virtual_input'; default_input: boolean} | {mode: 'include'|'exclude'; pid: number} | {mode: 'microphone'|'listen'};
export function hubSource(mode: AudioHubMode, pid: number, useDefault: boolean): AudioHubSource {
  if (mode === 'include' || mode === 'exclude') {
    if (!Number.isSafeInteger(pid) || pid < 1 || pid > 0xffffffff) throw Error('请选择活动音频进程');
    return {mode, pid};
  }
  return mode === 'virtual' ? {mode, default_output: useDefault} : {mode};
}
export function audioTargets(capabilities: UiCapability[], mode: AudioHubMode) {
  const listen = mode === 'listen';
  return capabilities.filter(c => !c.local && !c.simulated && c.inventorySource === 'authenticated_peer_catalog' &&
    c.availability !== 'offline' && c.ports.some(p => p.profile === 'capyio.audio.frames/1' &&
      (!listen || p.id !== 'd41251b3-63ed-4e83-807e-4c4ab9b20d35') && p.direction === (listen ? 'source' : 'sink') &&
      (p.formats.includes('pcm-s16le-48000-stereo') || (listen && p.formats.includes('pcm-s16le-48000-mono')))));
}
export function mixGain(percent: number) {
  if (!Number.isFinite(percent) || percent < 0 || percent > 200) throw RangeError('音量范围为 0–200%');
  return percent / 100;
}
