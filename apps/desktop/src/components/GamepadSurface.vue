<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { createCapyIOApi } from '../lib/api';
import { stickAxes, type StickGeometry, type StickMode } from '../lib/gamepad-stick';

import type { ControllerUseMode, UiControllerUse, GamepadButton, GamepadControlUpdate, ScreenOrientationLock, UiGamepadState } from "../lib/types";

const props = defineProps<{
  state: UiGamepadState;
  disabled?: boolean;
  fullscreen?: boolean;
  controller?: UiControllerUse | null;
  busy?: boolean;
  motion?: { enabled: boolean; available: boolean; calibrated?: boolean } | null;
  haptics?: { strength: number; available: boolean; networkActive?: boolean; rumbleCount?: number } | null;
  error?: string;
}>();
const emit = defineEmits<{
  update: [value: GamepadControlUpdate];
  switchMode: [mode: ControllerUseMode];
  motionChange: [event: Event];
  exit: [];
}>();
const modes = { ds4: 'PS4 体感 (DS4)', xbox360: 'Xbox 360', dsu: 'DSU 体感' } as const;
const statusLabels = { idle: '未连接', starting: '连接中', awaiting_consent: '等待授权',
  active: '已连接', stopping: '正在断开', failed: '连接失败' };
const activeMode = computed(() => props.controller && !['idle','failed'].includes(props.controller.status)
  ? props.controller.mode : null);
const rumblePulse = ref(false);
watch(() => props.haptics?.rumbleCount, (count, previous, cleanup) => {
  rumblePulse.value = !!props.haptics?.networkActive && previous != null && count != null && count > previous;
  if (rumblePulse.value) {
    const timer = setTimeout(() => { rumblePulse.value = false; }, 650);
    cleanup(() => clearTimeout(timer));
  }
});

const layoutLabels = { shoulders: '肩键区', left: '左手区', right: '右手区', center: '中间区',
  l1: 'L1', l2: 'L2', r1: 'R1', r2: 'R2', north: 'Y', west: 'X', east: 'B', south: 'A',
  dpad: '方向键', ls: '左摇杆', rs: '右摇杆', l3: 'L3', r3: 'R3', select: 'SELECT', start: 'START', guide: '主键' } as const;
type LayoutGroup = keyof typeof layoutLabels;
type Placement = { x: number; y: number; scale: number };
const layoutApi = createCapyIOApi();
const defaultLayout = (): Record<LayoutGroup, Placement> => Object.fromEntries(
  Object.keys(layoutLabels).map(key => [key, { x: 0, y: 0, scale: 1 }])) as Record<LayoutGroup, Placement>;
const layout = ref(defaultLayout());
const stickMode = ref<StickMode>('floating');
const stickVisibility = ref<'always' | 'touch' | 'hidden'>('always');
const triggerMode = ref<'button' | 'analog'>('button');
const activeSticks = ref({ left: false, right: false });
const stickCenters = new Map<StickName, StickGeometry>();
const stickVisual = ref<Record<StickName, Record<string, string>>>({ left: {}, right: {} });
async function loadLayout(): Promise<void> {
try {
  const saved = JSON.parse(await layoutApi.getGamepadLayout() ?? 'null');
  if (editing.value) return;
  if (['fixed', 'floating', 'follow'].includes(saved?.stickMode)) stickMode.value = saved.stickMode;
  if (['always', 'touch', 'hidden'].includes(saved?.stickVisibility)) stickVisibility.value = saved.stickVisibility;
  if (saved?.triggerMode === 'analog') triggerMode.value = 'analog';
  for (const key of Object.keys(layout.value) as LayoutGroup[]) {
    const item = saved?.[key];
    if (item && Number.isFinite(item.x) && Number.isFinite(item.y) && Number.isFinite(item.scale)) {
      layout.value[key] = { x: Math.max(-30, Math.min(30, item.x)), y: Math.max(-30, Math.min(30, item.y)), scale: Math.max(.6, Math.min(1.4, item.scale)) };
    }
  }
} catch { /* Use the default layout if local settings cannot be read. */ }
}
const editing = ref(false);
const selectedGroup = ref<LayoutGroup>('left');
const layoutMessage = ref('');
const hasGyroCalibration = typeof layoutApi.calibrateGamepadGyro === 'function';
const hasOrientationLock = typeof layoutApi.setScreenOrientationLock === 'function';
const orientationLock = ref<ScreenOrientationLock>('auto');
const gyroCalibratedNotice = ref(false);
let gyroCalibrateTimer: ReturnType<typeof setTimeout> | null = null;
async function loadOrientationLock(): Promise<void> {
  if (!hasOrientationLock || !layoutApi.getScreenOrientationLock) return;
  try { orientationLock.value = await layoutApi.getScreenOrientationLock(); }
  catch { /* Keep default auto orientation when bridge read fails. */ }
}
async function changeOrientationLock(event: Event): Promise<void> {
  const select = event.target as HTMLSelectElement;
  const next = select.value as ScreenOrientationLock;
  const previous = orientationLock.value;
  try {
    await layoutApi.setScreenOrientationLock?.(next);
    orientationLock.value = next;
    layoutMessage.value = '';
  } catch (error) {
    select.value = previous;
    layoutMessage.value = String(error);
  }
}
async function calibrateGyro(): Promise<void> {
  if (!layoutApi.calibrateGamepadGyro) return;
  try {
    await layoutApi.calibrateGamepadGyro();
    gyroCalibratedNotice.value = true;
    if (gyroCalibrateTimer !== null) clearTimeout(gyroCalibrateTimer);
    gyroCalibrateTimer = setTimeout(() => { gyroCalibratedNotice.value = false; }, 1800);
  } catch (error) {
    layoutMessage.value = String(error);
  }
}
let drag: { id: number; x: number; y: number; start: Placement; width: number; height: number; parentScale: number } | null = null;
function placementStyle(group: LayoutGroup): Record<string, string> {
  if (!props.fullscreen) return {};
  const item = layout.value[group];
  return { transform: `translate(${item.x}vw, ${item.y}vh) scale(${item.scale})`, outline: editing.value ? '1px dashed #70dfad' : '',
    zIndex: editing.value && selectedGroup.value === group ? '4' : 'auto' };
}
function beginLayout(event: PointerEvent): void {
  if (!editing.value || drag) return;
  const target = (event.target as HTMLElement).closest<HTMLElement>('[data-layout]');
  if (!target) return;
  event.preventDefault();
  event.stopPropagation();
  selectedGroup.value = target.dataset.layout as LayoutGroup;
  const root = event.currentTarget as HTMLElement;
  root.setPointerCapture(event.pointerId);
  const parentKey = target.parentElement?.closest<HTMLElement>('[data-layout]')?.dataset.layout as LayoutGroup | undefined;
  drag = { id: event.pointerId, x: event.clientX, y: event.clientY,
    start: { ...layout.value[selectedGroup.value] }, width: window.innerWidth, height: window.innerHeight,
    parentScale: parentKey ? layout.value[parentKey].scale : 1 };
}
function moveLayout(event: PointerEvent): void {
  if (!drag || drag.id !== event.pointerId) return;
  event.preventDefault();
  event.stopPropagation();
  layout.value[selectedGroup.value] = { ...drag.start,
    x: Math.max(-30, Math.min(30, drag.start.x + (event.clientX - drag.x) / drag.width / drag.parentScale * 100)),
    y: Math.max(-30, Math.min(30, drag.start.y + (event.clientY - drag.y) / drag.height / drag.parentScale * 100)) };
}
function endLayout(event: PointerEvent): void {
  if (drag?.id === event.pointerId) { drag = null; event.stopPropagation(); }
}
async function toggleLayout(): Promise<void> {
  releaseInputs();
  drag = null;
  if (editing.value) {
    try {
      const compact = Object.fromEntries(Object.entries(layout.value).map(([key, item]) => [key,
        { x: Math.round(item.x * 10) / 10, y: Math.round(item.y * 10) / 10, scale: Math.round(item.scale * 100) / 100 }]));
      await layoutApi.saveGamepadLayout(JSON.stringify({ ...compact, stickMode: stickMode.value, stickVisibility: stickVisibility.value, triggerMode: triggerMode.value }));
      layoutMessage.value = '';
    }
    catch { layoutMessage.value = '无法保存，请重试；当前布局仍保留在编辑器中'; return; }
  }
  editing.value = !editing.value;
}

type StickName = "left" | "right";
type TriggerName = "left" | "right";

const buttonPointers = new Map<GamepadButton, Set<number>>();
const dpadPointers = new Map<number | string, { x: number; y: number }>();
const stickOwners = new Map<StickName, number>();
const triggerOwners = new Map<TriggerName, number>();
const pendingStick = new Map<StickName, { x: number; y: number }>();
const stickFrames = new Map<StickName, number>();

function tapHaptic(): void {
  try { window.CapyIOAndroid?.performTouchpadHaptic?.("tap"); }
  catch { /* Input remains usable if the device rejects vibration. */ }
}

function beginButton(button: GamepadButton, event: PointerEvent): void {
  if (props.disabled || editing.value) return;
  event.preventDefault();
  capture(event);
  const pointers = buttonPointers.get(button) ?? new Set<number>();
  const wasIdle = pointers.size === 0;
  pointers.add(event.pointerId);
  buttonPointers.set(button, pointers);
  if (wasIdle) {
    tapHaptic();
    emit("update", { kind: "button", button, pressed: true });
  }
}

function endButton(button: GamepadButton, event: PointerEvent): void {
  const pointers = buttonPointers.get(button);
  if (!pointers?.delete(event.pointerId)) return;
  if (pointers.size === 0) {
    buttonPointers.delete(button);
    emit("update", { kind: "button", button, pressed: false });
  }
}

function keyboardButton(button: GamepadButton, pressed: boolean, event: KeyboardEvent): void {
  if (props.disabled || editing.value || (event.key !== " " && event.key !== "Enter")) return;
  if (event.repeat) return;
  event.preventDefault();
  emit("update", { kind: "button", button, pressed });
}

function moveDpad(event: PointerEvent): void {
  const previous = dpadPointers.get(event.pointerId);
  if (!previous) return;
  const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
  const dx = (event.clientX - rect.left) / rect.width * 2 - 1;
  const dy = 1 - (event.clientY - rect.top) / rect.height * 2;
  const distance = Math.hypot(dx, dy);
  const x = distance > .18 && Math.abs(dx) > distance * .38 ? Math.sign(dx) : 0;
  const y = distance > .18 && Math.abs(dy) > distance * .38 ? Math.sign(dy) : 0;
  if (previous.x === x && previous.y === y) return;
  dpadPointers.set(event.pointerId, {x, y});
  publishDpad();
}
function beginDpad(event: PointerEvent): void {
  if (props.disabled || editing.value) return;
  event.preventDefault();
  capture(event);
  tapHaptic();
  dpadPointers.set(event.pointerId, {x: 0, y: 0});
  moveDpad(event);
}

function endDpad(event: PointerEvent): void {
  if (!dpadPointers.delete(event.pointerId)) return;
  publishDpad();
}

function keyboardDpad(x: number, y: number, pressed: boolean, event: KeyboardEvent): void {
  if (props.disabled || editing.value || (event.key !== " " && event.key !== "Enter")) return;
  if (event.repeat) return;
  event.preventDefault();
  const key = `key:${x},${y}`;
  if (pressed) dpadPointers.set(key, {x, y});
  else dpadPointers.delete(key);
  publishDpad();
}

function publishDpad(): void {
  let x = 0;
  let y = 0;
  for (const value of dpadPointers.values()) {
    x += value.x;
    y += value.y;
  }
  emit("update", { kind: "dpad", x: Math.sign(x), y: Math.sign(y) });
}

function beginStick(stick: StickName, event: PointerEvent): void {
  if (props.disabled || editing.value || stickOwners.has(stick)) return;
  event.preventDefault();
  capture(event);
  stickOwners.set(stick, event.pointerId);
  activeSticks.value[stick] = true;
  const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
  const radius = Math.min(rect.width, rect.height) * .32;
  stickCenters.set(stick, { x: stickMode.value === 'fixed' ? rect.left + rect.width / 2 : event.clientX,
    y: stickMode.value === 'fixed' ? rect.top + rect.height / 2 : event.clientY, radius });
  updateStick(stick, event);
}

function moveStick(stick: StickName, event: PointerEvent): void {
  if (stickOwners.get(stick) !== event.pointerId) return;
  event.preventDefault();
  updateStick(stick, event);
}

function endStick(stick: StickName, event: PointerEvent): void {
  if (stickOwners.get(stick) !== event.pointerId) return;
  stickOwners.delete(stick);
  stickCenters.delete(stick);
  activeSticks.value[stick] = false;
  stickVisual.value[stick] = {};
  const frame = stickFrames.get(stick);
  if (frame !== undefined) cancelAnimationFrame(frame);
  stickFrames.delete(stick);
  pendingStick.delete(stick);
  emit("update", { kind: "stick", stick, x: 0, y: 0 });
}

function updateStick(stick: StickName, event: PointerEvent): void {
  const element = event.currentTarget as HTMLElement;
  const rect = element.getBoundingClientRect();
  const center = stickCenters.get(stick);
  if (!center) return;
  const axes = stickAxes(center, event.clientX, event.clientY, stickMode.value === 'follow');
  stickVisual.value[stick] = {
    left: `${(center.x - rect.left) / rect.width * 100}%`, top: `${(center.y - rect.top) / rect.height * 100}%`,
    transform: `translate(-50%, -50%) translate(${axes.x / 32767 * 70}%, ${-axes.y / 32767 * 70}%)`,
  };
  pendingStick.set(stick, axes);
  if (stickFrames.has(stick)) return;
  stickFrames.set(stick, requestAnimationFrame(() => {
    stickFrames.delete(stick);
    const pending = pendingStick.get(stick);
    if (pending) emit("update", { kind: "stick", stick, ...pending });
  }));
}

function beginTrigger(trigger: TriggerName, event: PointerEvent): void {
  if (props.disabled || editing.value || triggerOwners.has(trigger)) return;
  event.preventDefault();
  capture(event);
  tapHaptic();
  triggerOwners.set(trigger, event.pointerId);
  updateTrigger(trigger, event);
}

function moveTrigger(trigger: TriggerName, event: PointerEvent): void {
  if (triggerOwners.get(trigger) !== event.pointerId) return;
  event.preventDefault();
  updateTrigger(trigger, event);
}

function endTrigger(trigger: TriggerName, event: PointerEvent): void {
  if (triggerOwners.get(trigger) !== event.pointerId) return;
  triggerOwners.delete(trigger);
  emit("update", { kind: "trigger", trigger, value: 0 });
}

function keyboardTrigger(trigger: TriggerName, pressed: boolean, event: KeyboardEvent): void {
  if (props.disabled || editing.value || event.repeat || !['Enter', ' '].includes(event.key)) return;
  event.preventDefault();
  emit('update', {kind: 'trigger', trigger, value: pressed ? 65535 : 0});
}
function updateTrigger(trigger: TriggerName, event: PointerEvent): void {
  if (triggerMode.value === 'button') {
    emit('update', { kind: 'trigger', trigger, value: 65535 });
    return;
  }
  const element = event.currentTarget as HTMLElement;
  const rect = element.getBoundingClientRect();
  const normalized = 1 - Math.max(0, Math.min(1, (event.clientY - rect.top) / rect.height));
  emit("update", { kind: "trigger", trigger, value: Math.round(normalized * 65535) });
}

function capture(event: PointerEvent): void {
  (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
}

function stickOffset(stick: StickName): Record<string, string> {
  if (activeSticks.value[stick]) return stickVisual.value[stick];
  const value = stick === "left" ? props.state.leftStick : props.state.rightStick;
  return {
    left: '50%', top: '50%', transform: `translate(-50%, -50%) translate(${(value.x / 32767) * 70}%, ${(-value.y / 32767) * 70}%)`,
  };
}

function isPressed(button: GamepadButton): boolean {
  return props.state.pressedButtons.includes(button);
}

function releaseInputs(): void {
  for (const frame of stickFrames.values()) cancelAnimationFrame(frame);
  stickFrames.clear();
  pendingStick.clear();
  buttonPointers.clear();
  dpadPointers.clear();
  stickOwners.clear();
  stickCenters.clear();
  activeSticks.value = { left: false, right: false };
  stickVisual.value = { left: {}, right: {} };
  triggerOwners.clear();
  if (!props.disabled) emit("update", { kind: "reset" });
}
watch(() => props.disabled, disabled => { if (disabled) releaseInputs(); }, { flush: 'sync' });
function visibilityChanged(): void { if (document.hidden) releaseInputs(); }
onMounted(() => {
  void loadLayout();
  void loadOrientationLock();
  window.addEventListener('blur', releaseInputs);
  window.addEventListener('resize', surfaceResized);
  document.addEventListener('visibilitychange', visibilityChanged);
});
onUnmounted(() => {
  if (gyroCalibrateTimer !== null) clearTimeout(gyroCalibrateTimer);
  window.removeEventListener('blur', releaseInputs);
  window.removeEventListener('resize', surfaceResized);
  document.removeEventListener('visibilitychange', visibilityChanged);
  releaseInputs();
});
function surfaceResized(): void {
  drag = null;
  releaseInputs();
}
</script>

<template>
  <div class="gamepad-surface" :class="{ 'gamepad-surface--disabled': disabled && !fullscreen, 'gamepad-surface--fullscreen': fullscreen, 'gamepad-surface--editing': editing }" aria-label="触控手柄" @pointerdown.capture="beginLayout" @pointermove.capture="moveLayout" @pointerup.capture="endLayout" @pointercancel.capture="endLayout" @lostpointercapture="endLayout">
    <header v-if="fullscreen" class="layout-toolbar">
      <div role="group" aria-label="手柄模式" class="mode-switch">
        <button v-for="(label, mode) in modes" :key="mode" :data-mode="mode" type="button"
          :aria-pressed="mode === activeMode" :disabled="busy || mode === activeMode || controller?.status === 'stopping'"
          @click="emit('switchMode', mode)">{{ label }}</button>
      </div>
      <label class="motion-toggle"><input type="checkbox" :checked="motion?.enabled ?? false"
        :disabled="busy || !motion" @change="emit('motionChange', $event)">体感开关</label>
      <button v-if="hasGyroCalibration" type="button" data-action="calibrate-gyro"
        :disabled="busy || !motion?.enabled" @click="calibrateGyro">
        {{ gyroCalibratedNotice ? '零偏已重置' : '校准陀螺仪' }}
      </button>
      <label v-if="hasOrientationLock" class="orientation-lock">方向
        <select :value="orientationLock" aria-label="屏幕方向" :disabled="busy" @change="changeOrientationLock">
          <option value="auto">跟随系统</option>
          <option value="locked">锁定当前</option>
          <option value="landscape">锁定横屏</option>
          <option value="reverse_landscape">锁定反横屏</option>
          <option value="sensor_landscape">双向横屏</option>
        </select>
      </label>
      <small class="connection-status" role="status" :class="{ pulsing: activeMode && rumblePulse }">
        {{ activeMode?.toUpperCase() }} {{ statusLabels[controller?.status ?? 'idle'] }}
        · {{ !motion ? '体感状态未知' : !motion.enabled ? '体感已暂停' : motion.calibrated ? '六轴已校准' : motion.available ? '六轴体感运行中' : '等待体感采样' }}
        <template v-if="activeMode && activeMode !== 'dsu'"> · {{ haptics?.networkActive && haptics.available && haptics.strength ? '双马达震动就绪' : '震动未就绪' }}</template>
      </small>
      <button type="button" @click="toggleLayout">{{ editing ? '保存布局，开始操作' : '调整布局' }}</button>
      <button type="button" class="exit-pad" :disabled="busy" @click="emit('exit')">退出手柄</button>
    </header>
    <div v-if="error || controller?.error" role="alert" class="surface-error">{{ error || controller?.error }}</div>
    <div v-if="editing" class="layout-options">
        <span>拖动按键或摇杆调整位置（不会发送按键）</span>
        <select v-model="selectedGroup" aria-label="调整控件"><option v-for="(label, key) in layoutLabels" :key="key" :value="key">{{ label }}</option></select>
        <label>横向 <input v-model.number="layout[selectedGroup].x" aria-label="控件横向位置" type="range" min="-30" max="30" step="0.5" /></label>
        <label>纵向 <input v-model.number="layout[selectedGroup].y" aria-label="控件纵向位置" type="range" min="-30" max="30" step="0.5" /></label>
        <label>大小 <input v-model.number="layout[selectedGroup].scale" type="range" min="0.6" max="1.4" step="0.05" /></label>
        <label>摇杆 <select v-model="stickMode"><option value="fixed">固定中心</option><option value="floating">落指定位</option><option value="follow">跟随手指</option></select></label>
        <label>显示 <select v-model="stickVisibility"><option value="always">始终显示</option><option value="touch">触摸时显示</option><option value="hidden">隐藏摇杆</option></select></label>
        <label>扳机 <select v-model="triggerMode"><option value="button">按下全按</option><option value="analog">滑动控制力度</option></select></label>
        <button type="button" @click="layout = defaultLayout()">恢复默认</button>
      <slot name="preferences"/>
      <span role="status">{{ layoutMessage }}</span>
    </div>
    <div class="gamepad-shoulders" data-layout="shoulders" :style="placementStyle('shoulders')">
      <button data-layout="l1" :style="placementStyle('l1')" class="shoulder" :class="{ pressed: isPressed('left_shoulder') }" type="button" @pointerdown="beginButton('left_shoulder', $event)" @pointerup="endButton('left_shoulder', $event)" @pointercancel="endButton('left_shoulder', $event)" @lostpointercapture="endButton('left_shoulder', $event)" @keydown="keyboardButton('left_shoulder', true, $event)" @keyup="keyboardButton('left_shoulder', false, $event)">L1</button>
      <div data-layout="l2" :style="placementStyle('l2')" class="trigger" role="slider" aria-label="L2" aria-valuemin="0" aria-valuemax="65535" :aria-valuenow="state.leftTrigger" tabindex="0" @pointerdown="beginTrigger('left', $event)" @pointermove="moveTrigger('left', $event)" @pointerup="endTrigger('left', $event)" @pointercancel="endTrigger('left', $event)" @lostpointercapture="endTrigger('left', $event)" @keydown="keyboardTrigger('left', true, $event)" @keyup="keyboardTrigger('left', false, $event)"><i :style="{ height: `${state.leftTrigger / 655.35}%` }"></i><span>L2</span></div>
      <small v-if="state.simulated" class="simulation-label">模拟手柄</small>
      <div data-layout="r2" :style="placementStyle('r2')" class="trigger" role="slider" aria-label="R2" aria-valuemin="0" aria-valuemax="65535" :aria-valuenow="state.rightTrigger" tabindex="0" @pointerdown="beginTrigger('right', $event)" @pointermove="moveTrigger('right', $event)" @pointerup="endTrigger('right', $event)" @pointercancel="endTrigger('right', $event)" @lostpointercapture="endTrigger('right', $event)" @keydown="keyboardTrigger('right', true, $event)" @keyup="keyboardTrigger('right', false, $event)"><i :style="{ height: `${state.rightTrigger / 655.35}%` }"></i><span>R2</span></div>
      <button data-layout="r1" :style="placementStyle('r1')" class="shoulder" :class="{ pressed: isPressed('right_shoulder') }" type="button" @pointerdown="beginButton('right_shoulder', $event)" @pointerup="endButton('right_shoulder', $event)" @pointercancel="endButton('right_shoulder', $event)" @lostpointercapture="endButton('right_shoulder', $event)" @keydown="keyboardButton('right_shoulder', true, $event)" @keyup="keyboardButton('right_shoulder', false, $event)">R1</button>
    </div>

    <div class="gamepad-body">
      <div class="gamepad-side gamepad-side--left" data-layout="left" :style="placementStyle('left')">
        <div data-layout="dpad" :style="placementStyle('dpad')" class="dpad" role="group" aria-label="方向键"
          @pointerdown="beginDpad" @pointermove="moveDpad" @pointerup="endDpad" @pointercancel="endDpad" @lostpointercapture="endDpad">
          <button class="dpad__up" type="button" aria-label="上" :class="{ pressed: state.dpad.y === 1 }"
            @keydown="keyboardDpad(0, 1, true, $event)" @keyup="keyboardDpad(0, 1, false, $event)">▲</button>
          <button class="dpad__left" type="button" aria-label="左" :class="{ pressed: state.dpad.x === -1 }"
            @keydown="keyboardDpad(-1, 0, true, $event)" @keyup="keyboardDpad(-1, 0, false, $event)">◀</button>
          <button class="dpad__right" type="button" aria-label="右" :class="{ pressed: state.dpad.x === 1 }"
            @keydown="keyboardDpad(1, 0, true, $event)" @keyup="keyboardDpad(1, 0, false, $event)">▶</button>
          <button class="dpad__down" type="button" aria-label="下" :class="{ pressed: state.dpad.y === -1 }"
            @keydown="keyboardDpad(0, -1, true, $event)" @keyup="keyboardDpad(0, -1, false, $event)">▼</button>
        </div>
        <div data-layout="ls" :style="placementStyle('ls')" class="touch-stick" :class="{ 'stick-invisible': !editing && (stickVisibility === 'hidden' || (stickVisibility === 'touch' && !activeSticks.left)) }" role="slider" aria-label="左摇杆" tabindex="0" @pointerdown="beginStick('left', $event)" @pointermove="moveStick('left', $event)" @pointerup="endStick('left', $event)" @pointercancel="endStick('left', $event)" @lostpointercapture="endStick('left', $event)"><span :style="stickOffset('left')">L</span></div>
        <button data-layout="l3" :style="placementStyle('l3')" class="stick-click" :class="{ pressed: isPressed('left_stick') }" type="button" @pointerdown="beginButton('left_stick', $event)" @pointerup="endButton('left_stick', $event)" @pointercancel="endButton('left_stick', $event)" @lostpointercapture="endButton('left_stick', $event)" @keydown="keyboardButton('left_stick', true, $event)" @keyup="keyboardButton('left_stick', false, $event)">L3</button>
      </div>

      <div class="gamepad-center" data-layout="center" :style="placementStyle('center')">
        <button data-layout="select" :style="placementStyle('select')" type="button" :class="{ pressed: isPressed('select') }" @pointerdown="beginButton('select', $event)" @pointerup="endButton('select', $event)" @pointercancel="endButton('select', $event)" @lostpointercapture="endButton('select', $event)" @keydown="keyboardButton('select', true, $event)" @keyup="keyboardButton('select', false, $event)">SELECT</button>
        <button data-layout="guide" :style="placementStyle('guide')" class="guide" type="button" :class="{ pressed: isPressed('guide') }" @pointerdown="beginButton('guide', $event)" @pointerup="endButton('guide', $event)" @pointercancel="endButton('guide', $event)" @lostpointercapture="endButton('guide', $event)" @keydown="keyboardButton('guide', true, $event)" @keyup="keyboardButton('guide', false, $event)">IO</button>
        <button data-layout="start" :style="placementStyle('start')" type="button" :class="{ pressed: isPressed('start') }" @pointerdown="beginButton('start', $event)" @pointerup="endButton('start', $event)" @pointercancel="endButton('start', $event)" @lostpointercapture="endButton('start', $event)" @keydown="keyboardButton('start', true, $event)" @keyup="keyboardButton('start', false, $event)">START</button>
      </div>

      <div class="gamepad-side gamepad-side--right" data-layout="right" :style="placementStyle('right')">
        <div class="face-buttons" aria-label="功能按键">
          <button data-layout="north" :style="placementStyle('north')" class="face face--north" :class="{ pressed: isPressed('north') }" type="button" @pointerdown="beginButton('north', $event)" @pointerup="endButton('north', $event)" @pointercancel="endButton('north', $event)" @lostpointercapture="endButton('north', $event)" @keydown="keyboardButton('north', true, $event)" @keyup="keyboardButton('north', false, $event)"><b>Y</b><small>△</small></button>
          <button data-layout="west" :style="placementStyle('west')" class="face face--west" :class="{ pressed: isPressed('west') }" type="button" @pointerdown="beginButton('west', $event)" @pointerup="endButton('west', $event)" @pointercancel="endButton('west', $event)" @lostpointercapture="endButton('west', $event)" @keydown="keyboardButton('west', true, $event)" @keyup="keyboardButton('west', false, $event)"><b>X</b><small>□</small></button>
          <button data-layout="east" :style="placementStyle('east')" class="face face--east" :class="{ pressed: isPressed('east') }" type="button" @pointerdown="beginButton('east', $event)" @pointerup="endButton('east', $event)" @pointercancel="endButton('east', $event)" @lostpointercapture="endButton('east', $event)" @keydown="keyboardButton('east', true, $event)" @keyup="keyboardButton('east', false, $event)"><b>B</b><small>○</small></button>
          <button data-layout="south" :style="placementStyle('south')" class="face face--south" :class="{ pressed: isPressed('south') }" type="button" @pointerdown="beginButton('south', $event)" @pointerup="endButton('south', $event)" @pointercancel="endButton('south', $event)" @lostpointercapture="endButton('south', $event)" @keydown="keyboardButton('south', true, $event)" @keyup="keyboardButton('south', false, $event)"><b>A</b><small>×</small></button>
        </div>
        <div data-layout="rs" :style="placementStyle('rs')" class="touch-stick" :class="{ 'stick-invisible': !editing && (stickVisibility === 'hidden' || (stickVisibility === 'touch' && !activeSticks.right)) }" role="slider" aria-label="右摇杆" tabindex="0" @pointerdown="beginStick('right', $event)" @pointermove="moveStick('right', $event)" @pointerup="endStick('right', $event)" @pointercancel="endStick('right', $event)" @lostpointercapture="endStick('right', $event)"><span :style="stickOffset('right')">R</span></div>
        <button data-layout="r3" :style="placementStyle('r3')" class="stick-click" :class="{ pressed: isPressed('right_stick') }" type="button" @pointerdown="beginButton('right_stick', $event)" @pointerup="endButton('right_stick', $event)" @pointercancel="endButton('right_stick', $event)" @lostpointercapture="endButton('right_stick', $event)" @keydown="keyboardButton('right_stick', true, $event)" @keyup="keyboardButton('right_stick', false, $event)">R3</button>
      </div>
    </div>
  </div>
</template>

<style scoped>
.gamepad-surface {
  container-type: inline-size;
  display: grid;
  grid-template: "toolbar toolbar" auto "error error" auto "options options" auto
                 "shoulders shoulders" auto "left right" 1fr / minmax(0, 1fr) minmax(0, 1fr);
  min-width: 0;
  border-radius: 24px;
  background: radial-gradient(ellipse at 0% 100%, #27453c, transparent 42%),
              radial-gradient(ellipse at 100% 100%, #263c45, transparent 42%), #142323;
  color: #edf5ef;
  font-family: "Barlow", system-ui, sans-serif;
  user-select: none;
}
.gamepad-surface--fullscreen { flex: 1; min-height: 0; overflow: auto; border-radius: 0; }
.gamepad-surface--disabled { opacity: .6; pointer-events: none; }
.gamepad-surface [data-layout] { position: relative; touch-action: none; }
.layout-toolbar, .layout-options {
  z-index: 5; display: flex; flex-wrap: wrap; align-items: center; justify-content: center;
  gap: 6px 12px; padding: 6px 12px; background: #122020; font-size: 13px;
}
.layout-toolbar { position: relative; grid-area: toolbar; border-bottom: 1px solid #3b514c; }
.mode-switch { display: flex; gap: 2px; border: 1px solid #46615a; border-radius: 24px; padding: 2px; }
.layout-toolbar button, .layout-toolbar select, .layout-options button, .layout-options select {
  min-height: 40px; padding: 4px 12px; border: 1px solid #526963; border-radius: 20px; color: #edf5ef; background: #293c37;
}
.mode-switch button { border: 0; background: transparent; }
.mode-switch [aria-pressed=true] { opacity: 1; color: #112b22; background: #a5e8c9; font-weight: 700; }
.layout-toolbar label, .layout-options label { display: inline-flex; align-items: center; gap: 5px; }
.connection-status { border-radius: 18px; background: #233832; color: #d6ebdf; padding: 6px 10px; font-size: 12px; }
.connection-status::before { content: ''; display: inline-block; width: 7px; height: 7px; margin-right: 4px; background: #8da399; border-radius: 50%; }
.connection-status.pulsing::before { background: #93ffbc; box-shadow: 0 0 0 4px #93ffbc44, 0 0 10px #93ffbc; }
.layout-options { grid-area: options; max-height: 25dvh; overflow-y: auto; }
.surface-error { grid-area: error; color: #ffd1af; background: #422c24; text-align: center; overflow-wrap: anywhere; }
.gamepad-surface--editing [data-layout] { cursor: move; pointer-events: auto; }
@media (min-height: 560px) and (orientation: landscape) {
  .gamepad-surface--fullscreen {
    grid-template-rows: auto auto auto auto minmax(0, 1fr) auto;
    grid-template-areas: "toolbar toolbar" "error error" "options options" "shoulders shoulders" "bridge bridge" "left right";
  }
  .gamepad-surface--fullscreen .gamepad-center { grid-area: bridge; }
  .gamepad-surface--fullscreen :is(.dpad, .face-buttons) { margin-bottom: clamp(32px, 8vh, 96px); }
}
.gamepad-body { display: contents; }
.gamepad-shoulders {
  grid-area: shoulders; display: grid; justify-content: space-between;
  grid-template: "l2 . r2" auto "l1 . r1" auto / clamp(110px, 16cqw, 232px) 1fr clamp(110px, 16cqw, 232px);
  gap: 5px; padding: clamp(6px, 1.2vh, 16px) clamp(8px, 1.6cqw, 32px);
  pointer-events: none;
}
.shoulder, .trigger {
  display: grid; place-items: center; pointer-events: auto; min-height: clamp(62px, 8.5vh, 88px);
  border: 1px solid #688177; background: linear-gradient(#425950, #2a3e38);
  box-shadow: inset 0 2px #ffffff1c, inset 0 -4px #10251f88; color: #eff8f2; font-weight: 750; font-size: 18px;
}
[data-layout=l2] { grid-area: l2; border-radius: 56px 18px 14px 16px; }
[data-layout=r2] { grid-area: r2; border-radius: 18px 56px 16px 14px; }
[data-layout=l1] { grid-area: l1; border-radius: 14px 14px 30px 14px; }
[data-layout=r1] { grid-area: r1; border-radius: 14px 14px 14px 30px; }
.trigger { overflow: hidden; }
.trigger i { position: absolute; inset: auto 0 0; background: #518f73; border-top: 2px solid #9be9bc; pointer-events: none; }
.trigger span { position: relative; }
.simulation-label { grid-column: 2; grid-row: 1; justify-self: center; color: #c9d9d6; font-size: 11px; }
.gamepad-center { grid-area: shoulders; align-self: center; justify-self: center; display: flex; align-items: center; gap: clamp(3px, .8cqw, 12px); }
.gamepad-center button, .stick-click { min-height: 44px; padding: 4px 10px; border-radius: 24px; border: 1px solid #60766d; background: #2c3b37; color: #e7efea; font-weight: 750; font-size: 11px; }
.gamepad-center .guide { width: 48px; height: 48px; border-radius: 50%; background: #a9e4c9; color: #173228; box-shadow: 0 0 15px #76d5ad3d, inset 0 -4px #599d83; font-size: 16px; }
.gamepad-side {
  --cell: clamp(44px, 6.2cqw, 76px); --face: clamp(44px, 6.4cqw, 92px); --stick: clamp(108px, 16cqw, 216px);
  display: grid; align-self: end; align-items: end; justify-items: center;
  grid-template: "pad stick" auto "pad click" auto / auto auto;
  gap: 8px clamp(8px, 1.5cqw, 28px); padding: 6px clamp(8px, 2.4cqw, 48px) clamp(8px, 3.5vh, 40px);
}
.gamepad-side--left { grid-area: left; justify-self: start; }
.gamepad-side--right { grid-area: right; justify-self: end; grid-template-areas: "stick pad" "click pad"; }
.dpad, .face-buttons {
  grid-area: pad; display: grid; align-self: start;
  grid-template: ". up ." 1fr "left mid right" 1fr ". down ." 1fr / 1fr 1fr 1fr;
}
.dpad { width: calc(3 * var(--cell)); aspect-ratio: 1; border-radius: 50%; background: #1b2b29; box-shadow: inset 0 1px 8px #061510; }
.dpad::before { content: ''; grid-area: mid; background: #45534d; }
.dpad button { border: 0; border-radius: 8px; background: #45534d; color: #f3f8f5; font-size: 18px; }
.dpad__up, .face--north { grid-area: up; }
.dpad__left, .face--west { grid-area: left; }
.dpad__right, .face--east { grid-area: right; }
.dpad__down, .face--south { grid-area: down; }
.face-buttons { gap: 3px; }
.face {
  display: grid; place-content: center; width: var(--face); height: var(--face); padding: 0;
  border: 1px solid currentColor; border-radius: 50%; background: radial-gradient(circle at 40% 26%, #425251, #212f30);
  box-shadow: inset 0 -4px #0e191a88, 0 4px 9px #07131066;
}
.face b { font-size: clamp(18px, 2.1cqw, 26px); line-height: 1; }
.face small { font-size: clamp(14px, 1.4cqw, 20px); line-height: 1.1; }
.face--north { color: #f2d28e; }.face--west { color: #9acfff; }
.face--east { color: #ffada6; }.face--south { color: #9fe5bb; }
.touch-stick {
  grid-area: stick; width: var(--stick); aspect-ratio: 1; border: 2px solid #709286; border-radius: 50%;
  background: repeating-radial-gradient(circle, #293e37 0 19%, #30483f 20% 21%);
  box-shadow: inset 0 3px 12px #07151099, 0 0 0 4px #83ceac17;
}
.touch-stick span { position: absolute; display: grid; place-items: center; width: 49%; aspect-ratio: 1; border-radius: 50%; color: #d5eae0;
  background: radial-gradient(circle at 48% 58%, #41554c, #536b60 75%, #33483e);
  border: 1px solid #829d90; box-shadow: 0 5px 9px #071811aa; font-weight: 750; pointer-events: none; }
.stick-invisible { opacity: 0; }
.stick-click { grid-area: click; min-width: 64px; }
.gamepad-surface button.pressed { background: #97e1bb; color: #182f24; box-shadow: inset 0 3px 5px #193c2844; }
button:focus-visible, [role=slider]:focus-visible { outline: 3px solid #b9f6cf; outline-offset: 2px; }
@container (max-width: 760px) {
  .gamepad-side { --cell: clamp(44px, 5.6cqw, 54px); --face: clamp(44px, 5.8cqw, 58px); --stick: clamp(98px, 15cqw, 140px); }
  .layout-toolbar { gap: 4px 6px; }
  .layout-toolbar button { padding-inline: 8px; }
}
@container (max-width: 590px) {
  .gamepad-side { grid-template: "pad" auto "stick" auto "click" auto / auto; align-self: center; justify-self: center; gap: 8px; }
  .gamepad-center { flex-wrap: wrap; max-width: calc(100cqw - 246px); justify-content: center; }
  .gamepad-center button { padding-inline: 5px; }
  .gamepad-center .guide { width: 40px; height: 40px; }
  .connection-status { order: 1; width: 100%; text-align: center; }
}
@media (orientation: landscape) and (max-height: 520px) {
  .gamepad-side { --cell: clamp(44px, 10vh, 55px); --face: clamp(44px, 11vh, 60px); --stick: clamp(96px, 28vh, 156px); padding-block: 3px 5px; gap: 4px 12px; }
  .layout-toolbar { gap: 2px 5px; padding: 3px 6px; font-size: 11px; }
  .layout-toolbar button, .layout-toolbar select { min-height: 30px; padding: 2px 6px; font-size: 11px; white-space: nowrap; }
  .layout-toolbar label { gap: 3px; white-space: nowrap; }
  .connection-status { position: absolute; top: calc(100% + 4px); left: 50%; transform: translateX(-50%);
    max-width: calc(100% - 250px); width: max-content; text-align: center; font-size: 11px; padding-block: 3px; }
  .gamepad-shoulders { padding-block: 4px; }
}
</style>
