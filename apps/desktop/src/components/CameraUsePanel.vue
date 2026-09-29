<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue';
import type { CapyIOApi, UiControllerPeer, UiCameraUse } from '../lib/types';
const props = defineProps<{ api: CapyIOApi }>();
const peers = ref<UiControllerPeer[]>([]);
const use = ref<UiCameraUse | null>(null);
const selected = ref('');
const busy = ref(false);
const error = ref('');
let reading = false;
let timer: ReturnType<typeof setInterval> | undefined;
const running = computed(() => !!use.value && !['idle', 'failed'].includes(use.value.status));
const labels = { idle: '未使用', awaiting_consent: '等待设备允许', starting: '正在准备相机', active: '相机使用中', stopping: '正在停止', failed: '相机连接失败' };
async function refresh() {
  if (reading) return;
  reading = true;
  try {
    const [nextPeers, nextUse] = await Promise.all([props.api.getCameraPeers(), props.api.getCameraUse()]);
    peers.value = nextPeers; use.value = nextUse;
    if (running.value && nextUse) selected.value = nextUse.peerNodeId;
    else if (!peers.value.some(peer => peer.nodeId === selected.value)) selected.value = peers.value.length === 1 ? peers.value[0].nodeId : '';
  } catch (failure) { peers.value = []; error.value = String(failure); }
  finally { reading = false; }
}
async function change() {
  if (busy.value) return;
  busy.value = true; error.value = '';
  try {
    if (running.value) await props.api.stopCameraUse();
    else await props.api.startCameraUse(selected.value);
    await refresh();
  } catch (failure) { error.value = String(failure); }
  finally { busy.value = false; }
}
function resumed() { if (!document.hidden) void refresh(); }
onMounted(() => { void refresh(); timer = setInterval(resumed, 1500); document.addEventListener('visibilitychange', resumed); });
onUnmounted(() => { if (timer) clearInterval(timer); document.removeEventListener('visibilitychange', resumed); });
</script>

<template>
  <section class="info-panel" aria-label="跨设备相机">
    <h2>把本机摄像头提供给电脑</h2>
    <p>选择已连接节点并开始，自动准备两端；不用在电脑上另外启动接收器。首次仍需资源授权及 Android 系统相机权限。</p>
    <p>开始使用会同时开启本机摄像头资源共享。</p>
    <div class="camera-use-controls">
      <label>已连接节点 <select v-model="selected" :disabled="busy || running"><option value="">请选择节点</option><option v-for="peer in peers" :key="peer.nodeId" :value="peer.nodeId">{{ peer.displayName }}</option></select></label>
      <button :class="running ? 'danger-button' : 'primary-button'" :disabled="busy || use?.status === 'stopping' || (!running && !peers.some(peer => peer.nodeId === selected))" @click="change">{{ busy ? '正在提交…' : running ? use?.status === 'awaiting_consent' ? '取消申请' : '停止使用' : '开始使用' }}</button>
    </div>
    <p role="status">{{ use ? labels[use.status] : '未使用' }}<span v-if="error || use?.error"> · {{ error || use?.error }}</span></p>
    <p v-if="!peers.length && !running">暂无已认证且提供真实相机接收端口的节点。</p>
    <p>在电脑相机/会议应用中选择 CapyIO 虚拟相机并检查实际画面。接收器就绪不代表应用已经显示图像。当前视频沿既有可信局域网／Tailscale 数据通道传输。</p>
  </section>
</template>

<style scoped>
.camera-use-controls { display: flex; flex-wrap: wrap; gap: 1rem; align-items: center; }
.camera-use-controls label { display: inline-flex; flex-wrap: wrap; gap: .6rem; align-items: center; }
.camera-use-controls select { min-height: 2.75rem; max-width: 100%; }
</style>
