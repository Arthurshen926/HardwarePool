<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue';
import type { CapyIOApi, UiCameraUse } from '../lib/types';

const props = defineProps<{api: CapyIOApi; peer: string; name: string}>();
const emit = defineEmits<{ exit: [] }>();
const state = ref<UiCameraUse | null>(null);
const problem = ref('');
const busy = ref(true);
const dim = ref(false);
const owned = computed(() => state.value?.peerNodeId === props.peer);
const active = computed(() => owned.value && state.value?.status === 'active');
const states = {idle: '相机已停止', awaiting_consent: '等待电脑授权', starting: '正在准备相机',
  active: '正在共享相机', stopping: '正在停止', failed: '相机连接失败'};
let disposed = false;
let timer: ReturnType<typeof setInterval>;

async function setDim(value: boolean) {
  try {
    await props.api.setCameraPowerSaving?.(value);
    if (disposed && value) {
      await props.api.setCameraPowerSaving?.(false);
      return;
    }
    dim.value = value;
  } catch (error) { problem.value = String(error); }
}
async function refresh() {
  const next = await props.api.getCameraUse();
  if (disposed) return;
  state.value = next;
  if (dim.value && !active.value) await setDim(false);
}
async function start() {
  try {
    await refresh();
    if (disposed) return;
    if (state.value && !['idle', 'failed'].includes(state.value.status)) {
      if (!owned.value) problem.value = '相机正在为另一台设备使用。';
      return;
    }
    if (!(await props.api.getCameraPeers()).some(p => p.nodeId === props.peer)) {
      problem.value = '此设备未提供可用的相机接收资源。';
      return;
    }
    if (disposed) return;
    await props.api.startCameraUse(props.peer);
    await refresh();
  } catch (error) { problem.value = String(error); }
  finally { busy.value = false; }
}
async function stop() {
  busy.value = true;
  try {
    await refresh();
    if (owned.value) await props.api.stopCameraUse();
    await setDim(false);
    await refresh();
  } catch (error) { problem.value = String(error); }
  finally { busy.value = false; }
}
onMounted(() => {
  void start();
  timer = setInterval(() => {
    if (!busy.value && !document.hidden) void refresh().catch(error => { problem.value = String(error); });
  }, 800);
});
onUnmounted(() => { disposed = true; clearInterval(timer); if (dim.value) void setDim(false); });
</script>

<template>
  <section class="camera-surface" :class="{dim}" aria-label="用作电脑摄像头">
    <template v-if="!dim">
      <h1>用作电脑摄像头</h1>
      <p>{{ name }} · {{ owned && state ? states[state.status] : busy ? '正在读取相机状态' : '相机待机' }}</p>
      <p v-if="problem || (owned && state?.error)" role="alert">{{ problem || state?.error }}</p>
      <p v-if="active">显示黑色界面并降低亮度，轻触屏幕可返回控制。采集由 Android 相机服务管理。</p>
    </template>
    <button v-if="active && !dim" type="button" :disabled="busy" @click="setDim(true)">进入黑屏省电</button>
    <button v-if="dim" class="wake" type="button" aria-label="唤醒界面" @click="setDim(false)"></button>
    <button v-if="!dim && owned && state && !['idle', 'failed'].includes(state.status)" type="button" :disabled="busy" @click="stop">停止相机</button>
    <button v-if="!dim" type="button" :disabled="busy" @click="emit('exit')">返回设备中枢</button>
  </section>
</template>

<style scoped>
.camera-surface { position: fixed; inset: 0; display: grid; place-content: center; gap: 12px; padding: 22px;
  min-width: 0; overflow: auto; background: #101b17; color: #eff9f2; text-align: center; z-index: 30; }
.camera-surface.dim { background: #000; color: #b2b2b2; }
.camera-surface h1, .camera-surface p { margin: 0; overflow-wrap: anywhere; }
.camera-surface button { min-height: 48px; border: 1px solid #527265; background: #273c33; color: inherit; border-radius: 12px; padding: 7px 16px; }
.camera-surface.dim .wake { position: absolute; inset: 0; width: 100%; height: 100%; background: #000; border: 0; border-radius: 0; }
</style>
