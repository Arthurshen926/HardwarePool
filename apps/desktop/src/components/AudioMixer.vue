<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue';
import type { CapyIOApi } from '../lib/types';
import { mixGain, type MixerRow } from '../lib/audio-mixer';

const props = defineProps<{ api: CapyIOApi; peer?: string }>();
const rows = ref<MixerRow[]>([]);
const visible = computed(() => rows.value.filter(row => !props.peer || row.peerNodeId === props.peer));
const error = ref('');
const busy = ref(false);
let timer: ReturnType<typeof setInterval>;
let generation = 0;

async function refresh() {
  if (document.hidden || busy.value) return;
  const current = ++generation;
  try {
    const list = await props.api.getMixer?.() ?? [];
    if (current === generation) {
      rows.value = list;
      error.value = '';
    }
  } catch (e) {
    if (current === generation) error.value = String(e);
  }
}

async function change(row: MixerRow, gain: number, muted: boolean) {
  if (!props.api.setMix || busy.value) return;
  generation++;
  busy.value = true;
  try {
    await props.api.setMix(row.routeId, gain, muted);
    error.value = '';
  } catch (e) {
    error.value = String(e);
    return;
  } finally {
    busy.value = false;
  }
  await refresh();
}

onMounted(() => {
  void refresh();
  timer = setInterval(() => void refresh(), 300);
});
onUnmounted(() => {
  clearInterval(timer);
  generation++;
});
</script>

<template>
  <section aria-label="音频混音">
    <div v-for="row in visible" :key="row.routeId" class="mixer-input">
      <strong>{{ row.name }}</strong>
      <label>
        音量 {{ Math.round(row.gain * 100) }}%
        <input type="range" min="0" max="200" step="1" :value="Math.round(row.gain * 100)" :disabled="busy"
          @change="change(row, mixGain(Number(($event.target as HTMLInputElement).value)), row.muted)">
      </label>
      <button type="button" class="ghost-button" :aria-pressed="row.muted" :disabled="busy"
        @click="change(row, row.gain, !row.muted)">静音</button>
      <label>峰值 <meter min="0" max="2" :value="row.peak" /></label>
      <label>均方根 <meter min="0" max="2" :value="row.rms" /></label>
    </div>
    <p v-if="!visible.length">暂无正在混音的输入</p>
    <p v-if="error" role="alert">{{ error }}</p>
  </section>
</template>

<style scoped>
.mixer-input { display: flex; align-items: center; gap: .6rem; flex-wrap: wrap; padding-block: .6rem; }
.mixer-input label { display: grid; gap: .25rem; }
.mixer-input meter { max-width: 6rem; }
.mixer-input input { max-width: 9rem; }
</style>
