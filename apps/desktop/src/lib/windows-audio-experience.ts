import { routeHasCapability } from "./route-capability.ts";
import type { UiSnapshot, UiAudioUse, UiAudioPeer } from './types';
import { hasIntegratedRemoteDataBinding } from './remote-resource-support.ts';

export function windowsAudioPeers(s: UiSnapshot): UiAudioPeer[] {
  return s.nodes.filter(n => !n.local && n.online).map(n => ({nodeId:n.id,displayName:n.displayName,
    directions: (['microphone','speaker'] as const).filter(d => s.capabilities.some(c => c.nodeId === n.id && c.capabilityClass === d && !c.simulated && c.inventorySource === 'authenticated_peer_catalog' && c.availability !== 'offline' && hasIntegratedRemoteDataBinding(c))) })).filter(p => p.directions.length);
}
export function windowsAudioUses(s: UiSnapshot): UiAudioUse[] {
  const result: UiAudioUse[] = [];
  for (const direction of ['microphone','speaker'] as const) {
    const candidates = s.routes.filter(r => !r.metrics.simulated && r.profile === 'capyio.audio.frames/1' &&
      s.capabilities.some(c => !c.local && !c.simulated && c.inventorySource === 'authenticated_peer_catalog' && c.capabilityClass === direction && routeHasCapability(r,c)));
    const live = candidates.find(r => ['draft','prepared','starting','active','stopping'].includes(r.state) && !['denied','revoked'].includes(r.authorization));
    const route = live ?? candidates.at(-1);
    if (!route) continue;
    if (route.state === 'stopped' && !route.error) continue;
    const cap = s.capabilities.find(c => !c.local && c.capabilityClass === direction && routeHasCapability(route,c))!;
    const failed = ['failed','offline'].includes(route.state) || ['denied','revoked'].includes(route.authorization) || (route.state === 'stopped' && !!route.error);
    const status = failed ? 'failed' : route.state === 'draft' && route.authorization === 'pending' ? 'awaiting_consent' : ['draft','prepared','starting'].includes(route.state) ? 'starting' : route.state === 'stopping' ? 'stopping' : 'active';
    const level = s.audioLevels?.find(l => l.routeId === route.id);
    result.push({routeId:route.id,selfCheck:s.audioChecks?.find(c=>c.routeId===route.id),peerNodeId:cap.nodeId,direction,status,message: status === 'starting' ? (direction === 'microphone' ? '正在准备或等待 Windows 录音应用；请选择 CapyIO Microphone 并开始录音。' : '正在准备或等待电脑播放；请选择 CapyIO Speaker 并开始播放。') : status === 'active' ? '通路已有媒体活动；请在实际应用中确认录音或播放。' : failed ? '保留的失败记录：处理后可重新申请使用。' : undefined,error:route.error || (failed ? '音频已中断或授权已结束，请处理后重新申请。' : null),
      microphoneLevel: direction === 'microphone' && !failed && level ? {...level,source:'android_capture'} : undefined});
  }
  return result;
}
