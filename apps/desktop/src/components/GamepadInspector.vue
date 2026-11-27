<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue';
import type { CapyIOApi, ControllerUseMode, UiControllerUse } from '../lib/types';

const props = defineProps<{ api: CapyIOApi; peer: string }>();
const mode = ref<ControllerUseMode>('ds4');
const state = ref<UiControllerUse | null>(null);
const error = ref('');
const readError = ref('');
const running = computed(() => state.value && !['idle', 'failed'].includes(state.value.status));
const otherPeer = ref(false);
const busy = ref(false);
let timer: ReturnType<typeof setTimeout>;
let closed = false;
let revision = 0;
async function readState() {
  const current = ++revision;
  try {
    const value = await props.api.getControllerUse();
    if (closed || current !== revision) return;
    readError.value = '';
    const inUse = value && !['idle', 'failed'].includes(value.status);
    otherPeer.value = !!inUse && value.peerNodeId !== props.peer;
    state.value = value?.peerNodeId === props.peer ? value : null;
    if (running.value && state.value) mode.value = state.value.mode;
  } catch (e) { if (!closed && current === revision) readError.value = String(e); }
}
async function refresh() {
  await readState();
  if (!closed) timer = setTimeout(refresh, 250);
}
async function change(start: boolean) {
  if (busy.value) return;
  busy.value = true;
  try {
    if (start) await props.api.startControllerUse(props.peer, mode.value);
    else {
      const current = await props.api.getControllerUse();
      if (current?.peerNodeId !== props.peer) throw Error('手柄连接已变化，请刷新状态');
      await props.api.stopControllerUse();
    }
    error.value = '';
    await readState();
  } catch (e) { error.value = String(e); }
  finally { busy.value = false; }
}
onMounted(refresh);
onUnmounted(() => { closed = true; clearTimeout(timer); });
</script>
<template>
  <div class="gamepad-controls">
    <label>投影模式 <select v-model="mode" :disabled="busy || !!running">
      <option value="ds4">DualShock 4 (六轴陀螺仪 + 双马达震动)</option>
      <option value="xbox360">Xbox 360 (双马达震动)</option>
      <option value="dsu">DSU 六轴体感协议</option>
    </select></label>
    <button v-if="!running" :disabled="busy || otherPeer || !!readError" @click="change(true)">开启手柄</button>
    <button v-else :disabled="busy || !!readError || state?.status === 'stopping'" @click="change(false)">停止手柄</button>
    <small v-if="mode === 'ds4'">体感目标采样率 200 Hz</small>
    <p v-if="otherPeer">手柄正在另一台设备上使用</p>
    <p v-if="error || readError || state?.error" role="alert">{{ error || readError || state?.error }}</p>
    <dl v-if="state?.telemetry">
      <dt>输入序号 / 样本年龄</dt><dd>{{ state.telemetry.sequence }} / {{ state.telemetry.ageMs }} ms</dd>
      <dt>按键掩码 / 扳机</dt><dd>{{ state.telemetry.buttons.toString(16) }} / {{ state.telemetry.triggers.join(', ') }}</dd>
      <dt>左右摇杆</dt><dd>{{ state.telemetry.left.join(', ') }} / {{ state.telemetry.right.join(', ') }}</dd>
      <dt>陀螺仪 X / Y / Z (rad/s)</dt><dd>{{ state.telemetry.gyro?.map(v => v.toFixed(2)).join(', ') ?? '—' }}</dd>
      <dt>加速度 X / Y / Z (m/s²)</dt><dd>{{ state.telemetry.accel?.map(v => v.toFixed(2)).join(', ') ?? '—' }}</dd>
      <dt>小 / 大振动马达 (0–255)</dt><dd>{{ state.telemetry.motors?.join(', ') ?? '—' }}</dd>
    </dl>
  </div>
</template>

<style scoped>
.gamepad-controls { min-width: 0; display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.gamepad-controls label, select { max-width: 100%; min-width: 0; }
dl { flex-basis: 100%; display: grid; grid-template-columns: auto 1fr; gap: 6px 12px; margin: 0; font-size: 13px; }
dd { margin: 0; font-variant-numeric: tabular-nums; overflow-wrap: anywhere; }
</style>
