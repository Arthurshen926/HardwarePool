<script setup lang="ts">
import { chooseAudioTarget, microphoneLevelPercent } from '../lib/audio-experience';
import ResourceIcon from './ResourceIcon.vue';
import AudioSelfCheck from './AudioSelfCheck.vue';
import { computed, onMounted, onUnmounted, ref } from 'vue';
import type { AudioUseDirection, CapyIOApi, UiAudioPeer, UiAudioUse } from '../lib/types';
const props = defineProps<{ api: CapyIOApi; direction?: AudioUseDirection; preferredPeer?: string; windows?: boolean }>();
const peers = ref<UiAudioPeer[]>([]);
const uses = ref<UiAudioUse[]>([]);
const selected = ref<Record<AudioUseDirection, string>>({ microphone: '', speaker: '' });
const remembered = ref<Record<AudioUseDirection, string | null>>({microphone:null,speaker:null});
const preferenceMessage = ref('');
const now = ref(Date.now());
let preferencesLoaded = false;
const errors = ref<Record<AudioUseDirection, string>>({ microphone: '', speaker: '' });
const busy = ref<AudioUseDirection | null>(null);
const readError = ref('');
const loaded = ref(false);
let polling = false;
let readGeneration = 0;
let disposed = false;
let timer: ReturnType<typeof setInterval> | undefined;
const directions = computed<AudioUseDirection[]>(() => props.direction ? [props.direction] : ['microphone', 'speaker']);
const statusLabels = { idle: '未使用', awaiting_consent: '等待设备允许', starting: '正在准备音频', active: '音频使用中', stopping: '正在停止', failed: '音频连接失败' };
function multiplePeers(direction: AudioUseDirection) { return !props.windows && direction === 'speaker'; }
function state(direction: AudioUseDirection) {
  const rows = uses.value.filter(use => use.direction === direction &&
    (!multiplePeers(direction) || !selected.value[direction] || use.peerNodeId === selected.value[direction]));
  return rows.find(use => use.status !== 'idle' && use.status !== 'failed') ?? rows.at(-1);
}
function statusLabel(direction: AudioUseDirection) {
  const use = state(direction);
  if (!use) return loaded.value ? '未使用' : '尚未读取';
  if (use.message) return use.message;
  if (use.waitingMedia && use.status === 'starting') return '音频已准备，等待声音数据；尚未确认播放';
  return statusLabels[use.status];
}
function running(direction: AudioUseDirection) { const use = state(direction); return !!use && !['idle', 'failed'].includes(use.status); }
function candidates(direction: AudioUseDirection) { return peers.value.filter(peer => peer.directions.includes(direction)); }
async function refresh(force = false) {
  if (disposed || (!force && (polling || busy.value))) return;
  const generation = ++readGeneration;
  polling = true;
  try {
    if (!preferencesLoaded && props.api.getAudioTarget) {
      const stored = await Promise.all(directions.value.map(async d=>[d,await props.api.getAudioTarget?.(d) ?? null] as const));
      if (disposed || generation !== readGeneration) return;
      for (const [d,id] of stored) remembered.value[d]=id;
      preferencesLoaded = true;
    }
    const [nextPeers, nextUses] = await Promise.all([props.api.getAudioPeers(), props.api.getAudioUses()]);
    if (generation !== readGeneration) return;
    now.value = Date.now(); peers.value = nextPeers; uses.value = nextUses; readError.value = ''; loaded.value = true;
    for (const direction of directions.value) {
      const use = state(direction);
      const choices = candidates(direction);
      if (running(direction) && use) selected.value[direction] = use.peerNodeId;
      else selected.value[direction] = chooseAudioTarget(choices.map(peer=>peer.nodeId), selected.value[direction], props.preferredPeer, remembered.value[direction]);
    }
  } catch (error) { if (generation === readGeneration) { peers.value = []; readError.value = String(error); } }
  finally { if (generation === readGeneration) polling = false; }
}
async function remember(direction: AudioUseDirection) {
  if (!selected.value[direction]) return;
  try { await props.api.rememberAudioTarget(direction,selected.value[direction]); remembered.value[direction]=selected.value[direction]; preferenceMessage.value=''; }
  catch(error) { if (!disposed) preferenceMessage.value=String(error); }
}
function peerName(direction: AudioUseDirection) { return peers.value.find(p=>p.nodeId === (running(direction) ? state(direction)?.peerNodeId : selected.value[direction]))?.displayName || (props.windows ? 'Android 设备' : 'Windows 电脑'); }
function flow(direction: AudioUseDirection) { const peer=peerName(direction); return direction === 'microphone' ? (props.windows ? `${peer} 麦克风 → 本机 Windows 录音应用` : `本机麦克风 → ${peer} 录音应用`) : (props.windows ? `本机 Windows 应用声音 → ${peer} 扬声器` : `${peer} 应用声音 → 本机扬声器`); }
function level() { return microphoneLevelPercent(state('microphone'),now.value); }
async function change(direction: AudioUseDirection) {
  if (disposed || busy.value) return;
  readGeneration++;
  polling = false;
  busy.value = direction; errors.value[direction] = '';
  try {
    if (running(direction)) await props.api.stopAudioUse(direction, state(direction)?.routeId);
    else { await remember(direction); await props.api.startAudioUse(selected.value[direction], direction); }
    await refresh(true);
  } catch (error) { if (!disposed) errors.value[direction] = String(error); }
  finally { if (!disposed) busy.value = null; }
}
function resumed() { if (!document.hidden) void refresh(); }
onMounted(() => { void refresh(); timer = setInterval(() => { now.value=Date.now(); resumed(); }, 750); document.addEventListener('visibilitychange', resumed); });
onUnmounted(() => { disposed = true; readGeneration++; if (timer) clearInterval(timer); document.removeEventListener('visibilitychange', resumed); });
</script>

<template>
  <section class="info-panel use-panel" aria-label="跨设备音频">
    <header class="use-panel__heading"><span class="use-panel__icon"><ResourceIcon kind="speaker" /></span><div><p class="eyebrow">声音，在设备间流动</p><h2>跨设备音频</h2></div></header>
    <p>选择已连接节点并开始，自动准备两端；无需在另一端再次启动。麦克风与扬声器分别授权、分别停止。</p>
    <p v-if="!windows && (!direction || direction === 'microphone')">开始使用麦克风会同时开启本机麦克风资源共享。</p>
    <p v-if="!loaded && !readError" role="status">正在读取设备与使用状态…</p>
    <div v-if="readError" class="use-panel__empty">
      <p role="alert">暂时无法更新设备与使用状态，不能据此判断设备是否离线。{{ loaded ? '下方保留上次读取的使用状态。' : '' }}</p>
      <button type="button" class="ghost-button" :disabled="!!busy" @click="refresh()">重新读取状态</button>
      <details><summary>查看技术原因</summary><p>{{ readError }}</p></details>
    </div>
    <div class="use-panel__resources">
    <article v-for="direction in directions" :key="direction" class="audio-use-row use-panel__resource" :class="{ 'use-panel__resource--active': state(direction)?.status === 'active' }">
      <h3>{{ flow(direction) }}</h3>
      <div class="use-panel__controls"><label>选择设备 <select v-model="selected[direction]" @change="remember(direction)" :disabled="!!busy || (running(direction) && !multiplePeers(direction))"><option value="">请选择已连接设备</option><option v-for="peer in candidates(direction)" :key="peer.nodeId" :value="peer.nodeId">{{ peer.displayName }}</option></select></label>
      <button :class="running(direction) ? 'danger-button' : 'primary-button'" :disabled="!!busy || state(direction)?.status === 'stopping' || (!running(direction) && !candidates(direction).some(peer => peer.nodeId === selected[direction]))" @click="change(direction)">{{ busy === direction ? '正在提交…' : running(direction) ? state(direction)?.status === 'awaiting_consent' ? '取消申请' : '停止使用' : state(direction)?.status === 'failed' ? '重试此路音频' : '开始使用' }}</button></div>
      <p v-if="remembered[direction] && !selected[direction] && !running(direction)">上次选择的设备当前不可用；请连接该设备或手动选择其他设备，不会自动切换目标。</p>
      <div v-if="direction === 'microphone'" class="audio-level">
        <template v-if="level() !== null && !readError"><label>Android 麦克风采集电平 <meter min="0" max="100" :value="level() ?? 0" aria-label="Android 麦克风采集峰值">{{ level() }}%</meter></label><span>{{ level() }}%{{ level() === 0 ? ' · 当前采样为静音' : '' }}</span></template>
        <p v-else>{{ !running(direction) ? '开始使用后显示麦克风电平，不会为检查电平额外录音。' : '尚无新鲜的电平数据，不能据此判断静音；请检查权限和连接。' }}</p>
        <small v-if="state('microphone')?.mic_zero_frame_recovery_count">首次全零后已重新打开麦克风 {{state('microphone')?.mic_zero_frame_recovery_count}} 次</small>
        <small>显示 Android 端最近采集峰值；不是 Windows 应用已收到声音的证明。</small>
      </div>
      <AudioSelfCheck :api="api" :direction="direction" :use="state(direction)" />
      <details class="audio-app-guide"><summary>Windows 应用如何选择{{ direction === 'microphone' ? '麦克风' : '播放设备' }}</summary>
        <ol v-if="direction === 'microphone'"><li>在 CapyIO 开始使用，并在 Android 允许本次麦克风申请。</li><li>在录音、会议或语音应用的“麦克风／输入设备”列表中选择 CapyIO 虚拟输入。名称可能为 CapyIO Microphone；当前实验驱动也可能显示 CapyIO Speaker with Render Bridge。务必在输入列表中选择，不按名称中的 Speaker 判断方向。</li><li>开始录音或加入通话，检查该应用自己的输入电平或录音结果。CapyIO 可先启动，也可在应用打开后启动。</li></ol>
        <ol v-else><li>在 CapyIO 开始使用，并在 Android 允许本次扬声器申请。</li><li>在播放器或会议应用的“扬声器／输出设备”列表中选择 CapyIO Speaker；当前实验驱动也可能显示 CapyIO Speaker with Render Bridge。此处选择输出设备。</li><li>开始播放；如果应用没有输出选择，在 Windows“设置 → 系统 → 声音 → 音量混合器”中选择该应用的输出。</li></ol>
        <p>找不到设备：打开“设备就绪”检查组件。没有声音：检查应用的设备选择、静音和音量；部分应用更换设备后需重开音频。此页不会改变系统默认设备。</p>
      </details>
      <p class="use-panel__status" :data-state="state(direction)?.status ?? 'idle'" role="status">{{ statusLabel(direction) }}<span v-if="errors[direction] || state(direction)?.error"> · {{ errors[direction] || state(direction)?.error }}</span></p>
      <p v-if="loaded && !readError && !candidates(direction).length && !running(direction)" class="use-panel__empty">还没有可用的设备。请先连接目标设备，并确认它支持此项音频功能。</p>
      <p>{{ direction === 'microphone' ? '首次录音仍需系统麦克风权限；电脑应用中选择对应虚拟麦克风。' : '在电脑应用中选择 CapyIO Speaker 输出；接收器准备完成不代表已经收到可听见的声音。' }}</p>
    </article>
    </div>

    <p v-if="preferenceMessage" role="status">{{ preferenceMessage }}</p>
    <p class="use-panel__footnote">音频通过已认证节点间的加密通道传输。收到实际音频数据后才显示播放或录音状态。</p>
  </section>
</template>

<style scoped>
.audio-level{display:grid;gap:.4rem;margin-block:1rem;overflow-wrap:anywhere}.audio-level label{display:flex;flex-wrap:wrap;align-items:center;gap:.6rem}.audio-level meter{width:min(100%,240px)}.audio-app-guide{margin-block:1rem}.audio-app-guide li{margin-block:.5rem}.audio-use-row{min-width:0;overflow-wrap:anywhere}.use-panel__controls select{max-width:100%}
</style>
