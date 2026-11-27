<script setup lang="ts">
import AudioMixer from "./AudioMixer.vue";
import { computed, onMounted, onUnmounted, ref, shallowRef, watch } from 'vue';
import DeviceInspector from './DeviceInspector.vue';
import SpatialDeskCanvas from './SpatialDeskCanvas.vue';
import WorkstationPresetsBar from './WorkstationPresetsBar.vue';
import { centeredPlacement, changePlacement, seedDesk } from '../lib/spatial-desk';
import type { MeshDevice } from '../lib/spatial-desk';
import { applyWorkstationPreset, routeOptions } from '../lib/workstation';
import type { DeskLayout, DeskState, IntentResult, Placement, Preset, RouteIntent, SurfaceMode, WorkstationApi } from '../lib/workstation';
import type { CapyIOApi, UiCapability, UiNode, UiSnapshot } from '../lib/types';

const props = defineProps<{api: WorkstationApi; displayApi?: CapyIOApi; local: UiNode; peers: MeshDevice[]; snapshot: UiSnapshot; meshBusy?: boolean}>();
const emit = defineEmits<{
  trust: [nodeId: string, trusted: boolean];
  connection: [nodeId: string, online: boolean];
  inspect: [capability: UiCapability];
  display: [];
  pair: [];
  refresh: [];
}>();
const state = shallowRef<DeskState>();
const draft = shallowRef<DeskLayout>();
const selectedPeer = ref('');
const pending = ref('');
const message = ref('');
const readError = ref('');
const results = ref<IntentResult[]>([]);
const bar = ref<InstanceType<typeof WorkstationPresetsBar>>();
const localDevice = computed<MeshDevice>(() => ({
  id: props.local.id, name: props.local.displayName, platform: props.local.platform,
  online: props.local.online, trusted: undefined, active: [],
  capabilities: props.snapshot.capabilities.filter(c => c.local && !c.simulated),
}));
watch(() => props.peers, peers => {
  if (selectedPeer.value === props.local.id || peers.some(p => p.id === selectedPeer.value)) return;
  selectedPeer.value = (peers.find(p => p.online && p.trusted && p.platform?.toLowerCase() === 'android')
    ?? peers.find(p => p.online && p.trusted) ?? peers[0])?.id ?? '';
}, {immediate: true});
const inspected = computed(() => props.peers.find(peer => peer.id === selectedPeer.value) ?? localDevice.value);
const options = computed(() => routeOptions(props.snapshot.capabilities, props.local.id));
const initial = computed<DeskLayout>(() => {
  const anchor = {node: props.local.id, surface: props.local.id};
  const ratio = typeof window === 'undefined' ? 1 : window.devicePixelRatio || 1;
  const width = typeof window === 'undefined' ? 1600 : window.screen.width || 1600;
  const height = typeof window === 'undefined' ? 900 : window.screen.height || 900;
  return {id: props.local.id, revision: 0, anchor, placements: [],
    modes: [{surface: anchor, width_px: Math.round(width * ratio), height_px: Math.round(height * ratio), dpi: Math.round(96 * ratio)}]};
});
function peerMode(peer: MeshDevice): SurfaceMode {
  const display = peer.capabilities.find(c => c.capabilityClass === 'display' && c.ports.some(p => p.direction === 'sink'));
  const phone = peer.platform?.toLowerCase() === 'android';
  return {surface: {node: peer.id, surface: display?.id ?? peer.id},
    width_px: phone ? 480 : 1280, height_px: phone ? 800 : 720, dpi: 96};
}
const base = computed(() => state.value?.layout ?? initial.value);
const layout = computed(() => seedDesk(draft.value ?? base.value, props.peers.map(peerMode)));
const changedElsewhere = computed(() => !!draft.value && (draft.value.id !== base.value.id || draft.value.revision !== base.value.revision));

let timer: ReturnType<typeof setInterval>;
let generation = 0;
let reading = false;
async function load(force = false) {
  if (!force && (pending.value || reading || document.hidden)) return;
  const request = ++generation;
  reading = true;
  try {
    const next = await props.api.getDeskState(props.local.id);
    if (request === generation) { state.value = next; readError.value = ''; }
  } catch (error) {
    if (request === generation) readError.value = String(error);
    if (force && pending.value) throw error;
  } finally {
    if (request === generation) reading = false;
  }
}
onMounted(() => {
  void load(true);
  timer = setInterval(() => void load(), 3500);
});
onUnmounted(() => { clearInterval(timer); generation++; });

function move(id: string, next: Pick<Placement, 'side' | 'offset_dip'>) {
  if (!state.value || pending.value || changedElsewhere.value) return;
  const peer = props.peers.find(p => p.id === id);
  if (!peer) return;
  const mode = layout.value.modes.find(m => m.surface.node === id) ?? peerMode(peer);
  try {
    draft.value = changePlacement(layout.value, mode, {anchor: layout.value.anchor, target: mode.surface, ...next});
    void saveLayout();
  } catch (error) { message.value = String(error); }
}
function moveSide(id: string, side: Placement['side']) {
  if (!state.value || pending.value || changedElsewhere.value) return;
  const peer = props.peers.find(p => p.id === id);
  if (!peer) return;
  const mode = layout.value.modes.find(m => m.surface.node === id) ?? peerMode(peer);
  move(id, centeredPlacement(layout.value, mode, side));
}

async function run(id: string, work: () => Promise<void>) {
  if (pending.value) return;
  generation++;
  reading = false;
  pending.value = id;
  message.value = '';
  try { await work(); }
  catch (error) { message.value = String(error); }
  finally { pending.value = ''; }
}
async function saveLayout() {
  const current = layout.value;
  await run('layout', async () => {
    const saved = await props.api.saveLayout(current, current.revision);
    if (state.value) state.value = {...state.value, layout: saved};
    draft.value = undefined;
    message.value = '布局已保存';
    await load(true);
  });
}
async function savePreset(preset: Preset | undefined, name: string, routes: RouteIntent[]) {
  await run('save-preset', async () => {
    if (preset) await props.api.savePreset({...preset, name, routes}, preset.revision);
    else {
      const arrangement = {...layout.value, id: crypto.randomUUID(), revision: 0};
      await props.api.savePreset({id: crypto.randomUUID(), revision: 0, name, layout: arrangement.id, routes}, 0, arrangement);
    }
    bar.value?.close();
    message.value = '预设已保存';
    await load(true);
  });
}
async function applyPreset(preset: Preset) {
  await run(preset.id, async () => {
    results.value = [];
    results.value = await applyWorkstationPreset(props.api, preset, crypto.randomUUID());
    draft.value = undefined;
    message.value = `已切换到「${preset.name}」`;
    await load(true);
    emit('refresh');
  });
}
</script>

<template>
  <div class="desktop-mesh">
    <div class="desk-columns">
      <div class="desk-main">
        <div v-if="displayApi?.getMixer">
          <button type="button" class="ghost-button" popovertarget="desk-audio-mixer">混音台</button>
          <div id="desk-audio-mixer" popover><AudioMixer :api="displayApi"/></div>
        </div>
        <SpatialDeskCanvas :display-api="displayApi" :layout="layout" :local="localDevice" :peers="peers" :selected="inspected.id"
          :busy="!!pending || !state || changedElsewhere" @select="selectedPeer = $event" @move="move" />
        <div class="desk-actions">
          <button type="button" class="ghost-button" @click="emit('pair')">配对设备</button>
          <button v-if="draft" type="button" class="ghost-button" :disabled="!!pending"
            @click="draft = undefined; message = ''">放弃布局修改</button>
          <small>首次开启穿屏时默认置于右侧，拖动后自动保存。</small>
          <button v-if="draft && !pending" type="button" class="primary-button" :disabled="changedElsewhere"
            @click="saveLayout">{{ pending === 'layout' ? '正在保存…' : '保存布局' }}</button>
        </div>
      </div>
      <DeviceInspector :key="inspected.id" :placement="layout.placements.find(p => p.target.node === inspected.id)?.side" @place="side => moveSide(inspected.id, side)" @refresh="emit('refresh')" :routes="snapshot.routes" :display-api="displayApi" :device="inspected" :local="inspected.id === local.id" :options="options" :api="api" :mesh-busy="!!meshBusy"
        @trust="(id, trusted) => emit('trust', id, trusted)" @connection="(id, online) => emit('connection', id, online)"
        @inspect="emit('inspect', $event)" @display="emit('display')" />
    </div>
    <p v-if="changedElsewhere" role="alert">后台布局已更新。放弃这次编辑后可加载新布局。</p>
    <p v-if="message" role="status">{{ message }}</p>
    <p v-if="readError" role="alert">无法读取工作台 · {{ readError }}</p>
    <WorkstationPresetsBar v-if="state" ref="bar" :presets="state.presets" :selected="state.selected"
      :options="options" :pending="pending" :results="results" @save="savePreset" @apply="applyPreset" />
  </div>
</template>

<style scoped>
.desktop-mesh, .desk-main { min-width: 0; display: grid; align-content: start; gap: 12px; }
.desktop-mesh { margin-block: 8px 18px; }
.desk-columns { min-width: 0; display: grid; grid-template-columns: minmax(0, 1.05fr) minmax(340px, .95fr); align-items: start; gap: 14px; }
.desk-actions { display: flex; gap: 8px; flex-wrap: wrap; justify-content: flex-end; }
.desk-actions > :first-child { margin-right: auto; }
.desktop-mesh p { margin: 0; overflow-wrap: anywhere; }
@media (max-width: 900px) {
  .desk-columns { grid-template-columns: minmax(0, 1fr); }
  .desk-actions button { min-height: 44px; }
}
</style>
