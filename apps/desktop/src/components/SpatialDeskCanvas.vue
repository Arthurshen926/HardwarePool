<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import type { CapyIOApi } from '../lib/types';
import ResourceIcon from './ResourceIcon.vue';
import { fitDesk, keyboardPlacement, layoutGeometry, sideLabels, sides, snapPlacement, surfaceKey, transportLabel } from '../lib/spatial-desk';
import type { MeshDevice } from '../lib/spatial-desk';
import type { DeskLayout, Placement } from '../lib/workstation';

const props = defineProps<{layout: DeskLayout; local: MeshDevice; peers: MeshDevice[]; selected: string; busy: boolean; displayApi?: CapyIOApi}>();
const capabilityLabels: Record<string, string> = {
  display: '显示', keyboard: '键盘', pointer: '指针', microphone: '麦克风',
  speaker: '扬声器', camera: '相机', touchpad: '触控板', gamepad: '手柄', imu: '体感',
};
const emit = defineEmits<{
  select: [id: string];
  move: [id: string, placement: Pick<Placement, 'side' | 'offset_dip'>];
}>();
const board = ref<HTMLElement>();
const size = ref({width: 760, height: 415});
const rects = computed(() => layoutGeometry(props.layout));
const origin = computed(() => rects.value.get(surfaceKey(props.layout.anchor))!);
const fit = computed(() => fitDesk(rects.value, origin.value, size.value.width, size.value.height));
const current = computed(() => props.layout.placements.find(p => p.target.node === props.selected));
const cards = computed(() => [props.local, ...props.peers].flatMap(device => {
  const mode = props.layout.modes.find(m => m.surface.node === device.id);
  const rect = mode && rects.value.get(surfaceKey(mode.surface));
  if (!rect) return [];
  const {scale, x, y} = fit.value;
  return [{
    device, rect,
    style: {left: `${x + rect.x * scale}px`, top: `${y + rect.y * scale}px`,
      width: `${rect.width * scale}px`, height: `${rect.height * scale}px`},
    compact: rect.width * scale < 122 || rect.height * scale < 67,
  }];
}));
let resize: ResizeObserver | undefined;
onMounted(() => {
  resize = new ResizeObserver(([entry]) => {
    size.value = {width: entry.contentRect.width, height: entry.contentRect.height};
  });
  if (board.value) resize.observe(board.value);
});
onBeforeUnmount(() => resize?.disconnect());

const drag = ref<{id: string; pointer: number; x: number; y: number; dx: number; dy: number}>();
const dragging = computed(() => !!drag.value && Math.hypot(drag.value.dx, drag.value.dy) >= 5);
function start(event: PointerEvent, id: string) {
  if (event.button !== 0 || id === props.local.id || props.busy) return;
  (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
  drag.value = {id, pointer: event.pointerId, x: event.clientX, y: event.clientY, dx: 0, dy: 0};
}
function move(event: PointerEvent) {
  const active = drag.value;
  if (!active || event.pointerId !== active.pointer) return;
  active.dx = event.clientX - active.x;
  active.dy = event.clientY - active.y;
}
function finish(event: PointerEvent) {
  const active = drag.value;
  if (!active || event.pointerId !== active.pointer) return;
  const card = cards.value.find(c => c.device.id === active.id);
  if (dragging.value && card) {
    const {rect} = card;
    emit('select', active.id);
    emit('move', active.id, snapPlacement(origin.value, rect,
      rect.x + rect.width / 2 + active.dx / fit.value.scale,
      rect.y + rect.height / 2 + active.dy / fit.value.scale));
  }
  drag.value = undefined;
}

function keydown(event: KeyboardEvent, id: string) {
  if (id === props.local.id || props.busy) return;
  const next = keyboardPlacement(props.layout.placements.find(p => p.target.node === id), event.key, event.shiftKey);
  if (!next) return;
  event.preventDefault();
  emit('select', id);
  emit('move', id, next);
}
</script>

<template>
  <section class="desk-canvas" aria-label="空间设备排列">
    <header class="canvas-header">
      <h2>设备排列</h2>
      <span><i :class="{online: peers.some(p => p.online)}" /> {{ peers.filter(p => p.online).length }} 台在线</span>
    </header>
    <div ref="board" class="canvas-board">
      <div class="board-axis" aria-hidden="true"></div>
      <button v-for="card in cards" :key="card.device.id" type="button"
        class="desk-screen" :class="{anchor: card.device.id === local.id, online: card.device.online, compact: card.compact, dragging: dragging && drag?.id === card.device.id}"
        :style="{...card.style, transform: dragging && drag?.id === card.device.id ? `translate(${drag.dx}px,${drag.dy}px)` : undefined}"
        :aria-pressed="selected === card.device.id"
        :aria-label="`${card.device.name}，${card.device.id === local.id ? '本机' : card.device.online ? transportLabel(card.device.transport) : '离线'}`"
        @click="emit('select', card.device.id)" @keydown="keydown($event, card.device.id)"
        @pointerdown="start($event, card.device.id)" @pointermove="move" @pointerup="finish"
        @pointercancel="drag = undefined" @lostpointercapture="drag = undefined">
        <ResourceIcon :kind="card.device.platform?.toLowerCase() === 'android' ? 'device' : 'display'" />
        <strong>{{ card.device.name }}</strong>
        <small>{{ card.device.id === local.id ? '本机' : card.device.online ? transportLabel(card.device.transport) : '离线' }}</small>
      </button>
    </div>
    <div v-if="peers.length" class="canvas-devices" aria-label="设备连接与活动">
      <button v-for="peer in peers" :key="peer.id" type="button" :aria-pressed="selected === peer.id"
        @click="emit('select', peer.id)" @keydown="keydown($event, peer.id)">
        <span class="device-name">{{ peer.name }}</span>
        <span class="link-badge" :class="{offline: !peer.online}">{{ peer.online ? transportLabel(peer.transport) : '离线' }}</span>
        <span v-for="cap in peer.active" :key="cap" class="cap-badge" :aria-label="`正在使用 ${capabilityLabels[cap] ?? cap}`">{{ capabilityLabels[cap] ?? cap }}</span>
      </button>
    </div>
    <footer v-if="selected && selected !== local.id" class="alignment">
      <span>相对本机</span>
      <div class="edges" aria-label="贴靠边缘">
        <button v-for="side in sides" :key="side" type="button" :disabled="busy" :aria-pressed="current?.side === side"
          @click="emit('move', selected, {side, offset_dip: current?.side === side ? current.offset_dip : 0})">{{ sideLabels[side] }}</button>
      </div>
      <label>偏移 (DIP) <input type="number" :value="current?.offset_dip ?? 0" :disabled="busy || !current" step="1"
        @change="current && emit('move', selected, {side: current.side, offset_dip: ($event.target as HTMLInputElement).valueAsNumber})"></label>
      <small>方向键贴靠 · Shift + 方向键微调</small>
    </footer>
  </section>
</template>

<style scoped>
.desk-canvas { min-width: 0; overflow: hidden; border-radius: 22px; color: #e8f7f1; background: #10251f; }
.canvas-header { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 20px 22px 0; }
.canvas-header h2 { margin: 0; font-size: 17px; font-weight: 650; }
.canvas-header span { display: flex; align-items: center; gap: 7px; color: #a8c7bc; font-size: 13px; white-space: nowrap; }
.canvas-header i { height: 7px; width: 7px; border-radius: 50%; background: #688078; }
.canvas-header i.online { background: #8df0bb; }
.canvas-board { position: relative; height: 405px; margin: 10px 14px; overflow: hidden; border-radius: 12px; isolation: isolate;
  background-image: radial-gradient(#55756a 0.6px, transparent 0.6px); background-size: 16px 16px; }
.board-axis { position: absolute; inset: 0; background: linear-gradient(transparent calc(50% - 1px), #40645460 50%, transparent calc(50% + 1px)),
  linear-gradient(90deg, transparent calc(50% - 1px), #40645460 50%, transparent calc(50% + 1px)); }
.desk-screen { position: absolute; display: flex; min-width: 0; min-height: 0; gap: 4px; flex-direction: column; justify-content: center; align-items: center;
  border: 1px solid #45675c; border-radius: 10px; background: #243f37; padding: 4px; color: #d8eee6; overflow: hidden; cursor: grab; touch-action: none; }
.desk-screen.online { background: #234e40; border-color: #65ad91; }
.desk-screen.anchor { cursor: pointer; color: #152e25; background: #a6e9c6; border: 1px solid #b8f4d4; }
.desk-screen[aria-pressed="true"] { outline: 2px solid #f7d79c; outline-offset: -3px; z-index: 1; }
.desk-screen:focus-visible { outline: 3px solid #fff1be; outline-offset: 1px; z-index: 2; }
.desk-screen.dragging { z-index: 3; opacity: .86; cursor: grabbing; }
.desk-screen strong, .desk-screen small { max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.desk-screen strong { font-size: 13px; }
.desk-screen small { font-size: 11px; opacity: .86; }
.desk-screen.compact small, .desk-screen.compact svg { display: none; }
.canvas-devices { display: flex; flex-wrap: wrap; gap: 7px; padding: 0 14px 14px; }
.canvas-devices button, .edges button { background: #223e35; border: 1px solid #40675a; color: #e8f7f1; border-radius: 8px; cursor: pointer; }
.canvas-devices button { min-width: 0; max-width: 100%; display: flex; flex-wrap: wrap; gap: 6px; align-items: center; min-height: 40px; padding: 6px 9px; }
.canvas-devices button[aria-pressed="true"], .edges button[aria-pressed="true"] { border-color: #91dab5; background: #355a49; }
.device-name { overflow-wrap: anywhere; font-size: 13px; }
.link-badge { border-radius: 5px; background: #112e25; color: #ace7c9; padding: 3px 6px; font-size: 11px; }
.link-badge.offline { color: #b7c9c1; }
.cap-badge { border: 1px solid #658c75; border-radius: 5px; padding: 2px 5px; color: #e1f5bb; font-size: 11px; }
.alignment { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; padding: 12px 14px; border-top: 1px solid #38584d; font-size: 13px; }
.alignment small { color: #a8c7bc; }
.alignment label, .edges { display: flex; align-items: center; gap: 4px; }
.edges button { width: 35px; min-height: 35px; }
.alignment input { width: 74px; border: 1px solid #41665a; padding: 6px; border-radius: 7px; color: #e8f7f1; background: #19352b; }
@media (max-width: 560px) {
  .canvas-board { height: 270px; }
  .canvas-devices button, .edges button { min-height: 44px; }
  .edges button { width: 44px; }
}
</style>
