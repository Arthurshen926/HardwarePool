<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue';
import type { AudioUseDirection, CapyIOApi, UiAudioPeer, UiAudioUse } from '../lib/types';
const props = defineProps<{ api: CapyIOApi; direction?: AudioUseDirection }>();
const peers = ref<UiAudioPeer[]>([]);
const uses = ref<UiAudioUse[]>([]);
const selected = ref<Record<AudioUseDirection, string>>({ microphone: '', speaker: '' });
const errors = ref<Record<AudioUseDirection, string>>({ microphone: '', speaker: '' });
const busy = ref<AudioUseDirection | null>(null);
const readError = ref('');
let polling = false;
let timer: ReturnType<typeof setInterval> | undefined;
const directions = computed<AudioUseDirection[]>(() => props.direction ? [props.direction] : ['microphone', 'speaker']);
const statusLabels = { idle: '未使用', awaiting_consent: '等待设备允许', starting: '正在准备音频', active: '音频使用中', stopping: '正在停止', failed: '音频连接失败' };
function state(direction: AudioUseDirection) { return uses.value.find(use => use.direction === direction); }
function statusLabel(direction: AudioUseDirection) {
  const use = state(direction);
  if (!use) return '未使用';
  if (use.message) return use.message;
  if (use.waitingMedia && use.status === 'starting') return '音频已准备，等待声音数据；尚未确认播放';
  return statusLabels[use.status];
}
function running(direction: AudioUseDirection) { const use = state(direction); return !!use && !['idle', 'failed'].includes(use.status); }
function candidates(direction: AudioUseDirection) { return peers.value.filter(peer => peer.directions.includes(direction)); }
async function refresh() {
  if (polling) return;
  polling = true;
  try {
    const [nextPeers, nextUses] = await Promise.all([props.api.getAudioPeers(), props.api.getAudioUses()]);
    peers.value = nextPeers; uses.value = nextUses; readError.value = '';
    for (const direction of directions.value) {
      const use = state(direction);
      const choices = candidates(direction);
      if (running(direction) && use) selected.value[direction] = use.peerNodeId;
      else if (!choices.some(peer => peer.nodeId === selected.value[direction])) selected.value[direction] = choices.length === 1 ? choices[0].nodeId : '';
    }
  } catch (error) { peers.value = []; readError.value = String(error); }
  finally { polling = false; }
}
async function change(direction: AudioUseDirection) {
  if (busy.value) return;
  busy.value = direction; errors.value[direction] = '';
  try {
    if (running(direction)) await props.api.stopAudioUse(direction);
    else await props.api.startAudioUse(selected.value[direction], direction);
    await refresh();
  } catch (error) { errors.value[direction] = String(error); }
  finally { busy.value = null; }
}
onMounted(() => { void refresh(); timer = setInterval(() => { if (!document.hidden) void refresh(); }, 1500); });
onUnmounted(() => { if (timer) clearInterval(timer); });
</script>

<template>
  <section class="info-panel" aria-label="跨设备音频">
    <h2>跨设备音频</h2>
    <p>选择已连接节点并开始，自动准备两端；无需在另一端再次启动。麦克风与扬声器分别授权、分别停止。</p>
    <p v-if="!direction || direction === 'microphone'">开始使用麦克风会同时开启本机麦克风资源共享。</p>
    <article v-for="direction in directions" :key="direction" class="audio-use-row">
      <h3>{{ direction === 'microphone' ? '把本机麦克风提供给电脑' : '用本机扬声器播放电脑声音' }}</h3>
      <label>已连接节点 <select v-model="selected[direction]" :disabled="!!busy || running(direction)"><option value="">请选择节点</option><option v-for="peer in candidates(direction)" :key="peer.nodeId" :value="peer.nodeId">{{ peer.displayName }}</option></select></label>
      <button :class="running(direction) ? 'danger-button' : 'primary-button'" :disabled="!!busy || state(direction)?.status === 'stopping' || (!running(direction) && !selected[direction])" @click="change(direction)">{{ busy === direction ? '正在提交…' : running(direction) ? state(direction)?.status === 'awaiting_consent' ? '取消申请' : '停止使用' : '开始使用' }}</button>
      <p role="status">{{ statusLabel(direction) }}<span v-if="errors[direction] || state(direction)?.error"> · {{ errors[direction] || state(direction)?.error }}</span></p>
      <p v-if="!candidates(direction).length && !running(direction)">暂无已认证且提供配套音频端口的节点。</p>
      <p>{{ direction === 'microphone' ? '首次录音仍需系统麦克风权限；电脑应用中选择对应虚拟麦克风。' : '在电脑应用中选择 CapyIO Speaker 输出；接收器准备完成不代表已经收到可听见的声音。' }}</p>
    </article>
    <p role="alert" v-if="readError">{{ readError }}</p>
    <p>当前媒体使用既有可信局域网／Tailscale UDP 通道，不是应用层加密音频。准备中不代表播放或录音已成功。</p>
  </section>
</template>

<style scoped>
.audio-use-row { padding-block: 1rem; border-top: 1px solid var(--border); }
.audio-use-row label { display: inline-flex; flex-wrap: wrap; gap: .6rem; align-items: center; margin: 0 1rem 1rem 0; }
.audio-use-row select { min-height: 2.75rem; max-width: 100%; }
</style>
