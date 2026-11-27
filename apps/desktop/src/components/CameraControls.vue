<script setup lang="ts">
import { onUnmounted, ref, watch } from 'vue';
import type { CapyIOApi } from '../lib/types';

const props = defineProps<{ api: CapyIOApi; route: string }>();
const busy = ref(false);
const message = ref('');
const cameraError = ref('');
const maxZoom = ref(1000);
const zoom = ref(1000);
let queuedZoom: number | undefined;
let disposed = false;
function setZoom(value: number) {
  zoom.value = value;
  queuedZoom = value;
  flushZoom();
}
function flushZoom() {
  if (busy.value || disposed || queuedZoom === undefined) return;
  const value = queuedZoom;
  queuedZoom = undefined;
  void send(4, value);
}
onUnmounted(() => { disposed = true; queuedZoom = undefined; });
async function send(kind: number, value: number) {
  if (busy.value || !props.api.controlCamera) return;
  const route = props.route;
  busy.value = true;
  cameraError.value = '';
  try {
    const limit = await props.api.controlCamera(route, kind, value);
    if (route === props.route) {
      maxZoom.value = limit;
      if (kind === 1) zoom.value = 1000;
      if (kind === 4 && queuedZoom === undefined) zoom.value = value;
      message.value = kind === 8 ? '' : '相机已应用设置';
    }
  } catch (error) { if (route === props.route) cameraError.value = String(error); }
  finally { if (route === props.route) { busy.value = false; flushZoom(); } }
}
watch(() => props.route, () => { queuedZoom = undefined; busy.value = false; message.value = ''; maxZoom.value = 1000; zoom.value = 1000; void send(8,0); }, { immediate: true });
function selected(event: Event, kind: number) {
  const select = event.target as HTMLSelectElement;
  void send(kind, Number(select.value));
  select.selectedIndex = 0;
}
</script>

<template>
  <fieldset :aria-busy="busy" class="camera-controls">
    <legend>远程相机控制</legend>
    <label>镜头 <select :disabled="busy" @change="selected($event,1)"><option disabled selected>选择镜头</option>
      <option value="1">前置</option><option value="2">后置主摄</option><option value="3">超广角</option><option value="4">长焦</option>
    </select></label>
    <label>采集分辨率 <select :disabled="busy" @change="selected($event,9)"><option disabled selected>选择分辨率</option>
      <option value="720">1280 × 720</option><option value="1080">1920 × 1080</option>
    </select></label>
    <details><summary>更多相机设置</summary>
    <label>旋转 <select :disabled="busy" @change="selected($event,2)"><option disabled selected>选择角度</option>
      <option v-for="angle in [0,90,180,270]" :key="angle" :value="angle">{{ angle }}°</option>
    </select></label>
    <label>变焦 {{ (zoom/1000).toFixed(2) }}×
      <input type="range" min="1000" :max="maxZoom" step="1" :value="zoom" :disabled="maxZoom === 1000" @input="setZoom(Number(($event.target as HTMLInputElement).value))">
    </label>
    <label v-for="option in [{name:'水平镜像',kind:3},{name:'补光灯',kind:5},{name:'锁定对焦',kind:6},{name:'锁定曝光',kind:7}]" :key="option.kind">
      {{ option.name }} <select :disabled="busy" @change="selected($event,option.kind)"><option disabled selected>设置</option><option value="1">开启</option><option value="0">关闭</option></select>
    </label>
    </details>
    <p v-if="cameraError" role="alert">{{cameraError}}</p>
    <p v-else-if="message" role="status">{{ message }}</p>
  </fieldset>
</template>
<style scoped>
.camera-controls { display: grid; gap: .5rem; min-width: 0; }
.camera-controls label { display: flex; align-items: center; justify-content: space-between; gap: .5rem; }
.camera-controls input { min-width: 0; }
</style>
