<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue';
import type { CapyIOApi, UiDisplayPeer, UiDisplayUse } from '../lib/types';
const props = defineProps<{api: CapyIOApi; peerId?: string; compact?: boolean; online?:boolean}>();
const peers = ref<UiDisplayPeer[]>([]);
const state = ref<UiDisplayUse | null>(null);
const busy = ref(false);
const error = ref('');
const target = ref('');
const outputs = ref<{selected: string | null; secondary: string[]}>();
const mirrorMode=ref(false);
const modeIndex = ref(-1);
const peer = computed(() => peers.value.find(p => p.nodeId === (props.peerId || target.value)));
const modes = computed(() => [...new Map((peer.value?.modes ?? []).map(m => [m.width+'x'+m.height+'@'+m.refreshMillihertz, m])).values()]);
const active = computed(() => state.value?.routes?.filter(r => ['starting','active','stopping'].includes(r.state.toLowerCase()) && (!props.peerId || r.peer === props.peerId)) ?? []);
const displayMode = computed(() => active.value[0]?.mode ?? modes.value[0]);
async function refresh() {
  [peers.value, state.value] = await Promise.all([props.api.getDisplayPeers(), props.api.getDisplayUse()]);
  if (!props.peerId && props.api.getDisplayOutputs) outputs.value = await props.api.getDisplayOutputs();
  if (!peers.value.some(p => p.nodeId === target.value)) target.value = peers.value[0]?.nodeId ?? '';
}
async function action(work: () => Promise<unknown>) {
  if (busy.value) return;
  busy.value = true;
  error.value = '';
  try { await work(); await refresh(); } catch (e) { error.value = String(e); }
  finally { busy.value = false; }
}
function start(mirror = false) {
  const id = peer.value?.nodeId;
  if (!id) return;
  const mode = modes.value[modeIndex.value];
  void action(() => props.api.startDisplayUse(id, {
    mirror, automatic: !mode, width: mode?.width ?? 0, height: mode?.height ?? 0,
    refreshMillihertz: mode?.refreshMillihertz ?? 0, bitrateKbps: 48000,
  }));
}
watch(() => peer.value?.nodeId, () => { modeIndex.value = -1; });
let alive=true, timer:ReturnType<typeof setTimeout>;
async function poll(){
  try{if(!busy.value && !document.hidden)await refresh();}catch(e){if(alive)error.value=String(e);}
  if(alive && props.compact)timer=setTimeout(poll,1200);
}
onMounted(poll);
onUnmounted(()=>{alive=false;clearTimeout(timer);});
</script>
<template>
  <section class="info-panel" aria-label="显示共享">
    <template v-if="compact">
      <label>模式 <select v-model="mirrorMode" :disabled="busy || !!active.length"><option :value="false">扩展</option><option :value="true">镜像</option></select></label>
      <small v-if="displayMode">{{active[0]?.mode ? "当前" : "支持"}} {{displayMode.width}} × {{displayMode.height}} @ {{displayMode.refreshMillihertz/1000}}Hz</small>
      <button v-if="active.length" type="button" class="primary-button" :disabled="busy" @click="action(() => api.stopDisplayUse(active[0].id))">停止扩展</button>
      <button v-else type="button" class="primary-button" :disabled="busy || !peer || !online" @click="start(mirrorMode)">{{mirrorMode?'开启镜像':'开启扩展屏幕'}}</button>
      <small>已配对的平板会自动打开接收画面。</small>
      <p v-for="r in state?.routes?.filter(r=>r.peer===peerId && r.state.toLowerCase()==='failed')" :key="r.id" role="alert">{{r.diagnostics.join(' · ') || '显示路由启动失败'}}</p>
    </template>
    <template v-else>
    <h3>显示共享</h3>
    <button v-if="api.openOfficeDisplay" type="button" @click="action(() => api.openOfficeDisplay!())">全屏接收</button>
    <template v-else>
      <label v-if="outputs && !peerId">本机接收方式
        <select :value="outputs.selected ?? ''" :disabled="busy" @change="action(() => api.setDisplayOutput!(($event.target as HTMLSelectElement).value || null))">
          <option value="">主屏无边框预览</option>
          <option v-for="name in outputs.secondary" :key="name" :value="name">副屏全屏 · {{ name }}</option>
        </select>
      </label>
      <label v-if="!peerId">接收屏
        <select v-model="target" :disabled="busy"><option v-for="p in peers" :key="p.nodeId" :value="p.nodeId">{{ p.displayName }}</option></select>
      </label>
      <label v-if="peer">分辨率和刷新率
        <select v-model.number="modeIndex" :disabled="busy">
          <option :value="-1">自动匹配原生模式</option>
          <option v-for="(m, index) in modes" :key="index" :value="index">{{ m.width }} × {{ m.height }} · {{ m.refreshMillihertz / 1000 }} Hz · {{ m.scalePercent }}%</option>
        </select>
      </label>
      <button v-if="peer" type="button" :disabled="busy" @click="start()">扩展／接管此屏幕</button>
      <button v-if="peer" type="button" :disabled="busy" @click="start(true)">选择窗口或桌面镜像</button>
      <button type="button" :disabled="busy" @click="action(async () => {})">刷新接收屏</button>
      <p v-if="!peer">等待已配对设备发布接收屏。Android 设备可在设备中心打开全屏接收。</p>
      <button v-for="r in active" :key="r.id" type="button" :disabled="busy" @click="action(() => api.stopDisplayUse(r.id))">停止 {{ peers.find(p => p.nodeId === r.peer)?.displayName ?? r.peer }}</button>
    </template>
    </template>
    <p v-if="error" role="alert">{{ error }}</p>
  </section>
</template>
