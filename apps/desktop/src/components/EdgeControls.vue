<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue';
import type { MeshDevice } from '../lib/spatial-desk';
import type { WorkstationApi } from '../lib/workstation';
import type { EdgeLiveStatus, EdgePreferences } from '../lib/edge-kvm';

const props = defineProps<{
  api: WorkstationApi;
  device: MeshDevice;
  placement?: 'left' | 'right' | 'top' | 'bottom';
  layoutBusy?: boolean;
}>();
const emit = defineEmits<{ place: [side: 'left' | 'right' | 'top' | 'bottom'] }>();

const sides = [
  { id: 'left', label: '左侧' },
  { id: 'right', label: '右侧' },
  { id: 'top', label: '上方' },
  { id: 'bottom', label: '下方' },
] as const;

const sideNames: Record<'left' | 'right' | 'top' | 'bottom', string> = {
  left: '左侧',
  right: '右侧',
  top: '上方',
  bottom: '下方',
};

const edgeError = ref('');
const prefs = ref<EdgePreferences | null>(null);
const live = ref<EdgeLiveStatus | null>(null);
const busy = ref(false);
const message = ref('');

const pointerStarted = computed(() => props.device.edgeFlow?.pointerStarted ?? !!props.device.edgeFlow?.started);
const keyboardStarted = computed(() => props.device.edgeFlow?.keyboardStarted ?? !!props.device.edgeFlow?.started);
const anyStarted = computed(() => pointerStarted.value || keyboardStarted.value);
const alphaHoldEnabled = computed(() => (prefs.value?.alpha_hold_switch_ms ?? 0) >= 400);

function normalizePrefs(raw?: EdgePreferences | null): EdgePreferences | null {
  if (!raw) return null;
  return {
    clipboard_sync_enabled: !!raw.clipboard_sync_enabled,
    corner_px: raw.corner_px ?? 24,
    dwell_ms: raw.dwell_ms ?? 0,
    lock_with_l: !!raw.lock_with_l,
    win_l_locks_host: !!raw.win_l_locks_host,
    keyboard_follows_pointer: raw.keyboard_follows_pointer ?? true,
    mouse_lr_chord_switch: raw.mouse_lr_chord_switch ?? true,
    touchpad_five_finger_tap_switch: raw.touchpad_five_finger_tap_switch ?? true,
    keyboard_switch_hotkey: raw.keyboard_switch_hotkey ?? 'ctrl_alt_k',
    alpha_hold_switch_ms: raw.alpha_hold_switch_ms ?? 0,
  };
}

watch(
  () => props.device.id,
  async id => {
    prefs.value = null;
    live.value = null;
    message.value = '';
    edgeError.value = '';
    try {
      const result = await props.api.getEdgePreferences?.(id);
      if (id === props.device.id) prefs.value = normalizePrefs(result);
    } catch (e) {
      if (id === props.device.id) edgeError.value = String(e);
    }
  },
  { immediate: true },
);

let liveTimer: ReturnType<typeof setInterval> | null = null;
function stopLivePoll() {
  if (liveTimer !== null) {
    clearInterval(liveTimer);
    liveTimer = null;
  }
}
async function pollLive() {
  if (!props.api.getEdgeLiveStatus || !anyStarted.value || document.hidden) return;
  const id = props.device.id;
  try {
    const status = await props.api.getEdgeLiveStatus(id);
    if (id === props.device.id) live.value = status;
  } catch {
    // Keep last observed status if transient read fails.
  }
}
watch(
  [() => props.device.id, anyStarted],
  ([, running]) => {
    stopLivePoll();
    if (!running || !props.api.getEdgeLiveStatus) {
      live.value = null;
      return;
    }
    void pollLive();
    liveTimer = setInterval(() => void pollLive(), 650);
  },
  { immediate: true },
);
onUnmounted(stopLivePoll);

async function action(f: () => Promise<string | undefined>) {
  const id = props.device.id;
  busy.value = true;
  message.value = '';
  edgeError.value = '';
  try {
    const result = await f();
    if (props.device.id === id) message.value = result ?? '';
  } catch (e) {
    if (props.device.id === id) edgeError.value = String(e);
  } finally {
    busy.value = false;
  }
}

function start(on: boolean) {
  return action(async () => {
    if (!props.api.setEdgeFlow) throw Error('穿屏接口不可用');
    const notices = await props.api.setEdgeFlow(props.device.id, on);
    return notices?.length ? notices.join(' · ') : on ? '已请求连接键鼠' : '穿屏已停止';
  });
}

function setLane(lane: 'pointer' | 'keyboard', on: boolean) {
  return action(async () => {
    if (!props.api.setEdgeFlow) throw Error('穿屏接口不可用');
    const lanes = lane === 'pointer' ? { pointer: on } : { keyboard: on };
    const notices = await props.api.setEdgeFlow(props.device.id, on, false, lanes);
    const label = lane === 'pointer' ? '跨屏鼠标' : '跨屏键盘';
    return notices?.length ? notices.join(' · ') : on ? `已请求开启${label}` : `${label}已停止`;
  });
}

function toggleTarget(lane: 'pointer' | 'keyboard') {
  return action(async () => {
    if (!props.api.toggleEdgeTarget) throw Error('手动切换接口不可用');
    const updated = await props.api.toggleEdgeTarget(props.device.id, lane);
    live.value = updated;
    const remote = lane === 'pointer' ? updated.pointerRemote : updated.keyboardRemote;
    return `${lane === 'pointer' ? '鼠标' : '键盘'}焦点已切换至${remote ? '平板' : '本机'}`;
  });
}

async function clipboard(event: Event) {
  const input = event.target as HTMLInputElement;
  const next = input.checked;
  input.checked = !!prefs.value?.clipboard_sync_enabled;
  await action(async () => {
    if (!prefs.value || !props.api.setEdgePreferences || !props.api.setEdgeFlow) throw Error('剪贴板接口不可用');
    const saved = { ...prefs.value, clipboard_sync_enabled: next };
    await props.api.setEdgePreferences(props.device.id, saved);
    prefs.value = saved;
    const result = await props.api.setEdgeFlow(props.device.id, next, true);
    return result?.join(' · ');
  });
}

function toggleAlphaHold(event: Event) {
  if (!prefs.value) return;
  const checked = (event.target as HTMLInputElement).checked;
  prefs.value.alpha_hold_switch_ms = checked ? 900 : 0;
  void save('已保存长按字母键切换设置');
}

function save(notice = '设置已保存') {
  return action(async () => {
    if (prefs.value) await props.api.setEdgePreferences?.(props.device.id, { ...prefs.value });
    return notice;
  });
}
</script>

<template>
  <div class="edge-controls">
    <div v-if="placement" class="edge-sides" role="group" aria-label="穿屏边缘">
      <span>穿屏边缘</span>
      <button v-for="s in sides" :key="s.id" type="button" :aria-pressed="placement === s.id"
        :disabled="busy || layoutBusy" @click="emit('place', s.id)">{{ s.label }}</button>
    </div>
    <small v-if="placement" class="edge-tip">将鼠标推到屏幕{{ sideNames[placement] }}边缘可自动穿屏</small>

    <button type="button" :disabled="busy || !device.online || !device.trusted" @click="start(!device.edgeFlow?.started)">
      {{ device.edgeFlow?.started ? '关闭穿屏键鼠' : '开启穿屏键鼠' }}
    </button>

    <div class="edge-lanes" role="group" aria-label="独立键鼠控制">
      <div class="edge-lane">
        <span><strong>跨屏鼠标</strong><small v-if="pointerStarted"> · {{ live?.pointerRemote ? '当前：平板' : '当前：本机' }}</small></span>
        <div class="edge-lane-actions">
          <button type="button" data-lane="pointer" :disabled="busy || !device.online || !device.trusted"
            @click="setLane('pointer', !pointerStarted)">{{ pointerStarted ? '关闭鼠标' : '开启鼠标' }}</button>
          <button v-if="pointerStarted && api.toggleEdgeTarget" type="button" data-toggle-target="pointer"
            :disabled="busy" @click="toggleTarget('pointer')">切换鼠标目标</button>
        </div>
      </div>
      <div class="edge-lane">
        <span><strong>跨屏键盘</strong><small v-if="keyboardStarted"> · {{ live?.keyboardRemote ? '当前：平板' : '当前：本机' }}</small></span>
        <div class="edge-lane-actions">
          <button type="button" data-lane="keyboard" :disabled="busy || !device.online || !device.trusted"
            @click="setLane('keyboard', !keyboardStarted)">{{ keyboardStarted ? '关闭键盘' : '开启键盘' }}</button>
          <button v-if="keyboardStarted && api.toggleEdgeTarget" type="button" data-toggle-target="keyboard"
            :disabled="busy" @click="toggleTarget('keyboard')">切换键盘目标</button>
        </div>
      </div>
    </div>

    <div v-if="prefs" class="edge-switches">
      <label><input type="checkbox" v-model="prefs.keyboard_follows_pointer" :disabled="busy" @change="save()">键盘跟随鼠标穿屏（自动注意力跟随）</label>
      <label><input type="checkbox" v-model="prefs.mouse_lr_chord_switch" :disabled="busy" @change="save()">鼠标左+右键同时点击切换指针</label>
      <label><input type="checkbox" v-model="prefs.touchpad_five_finger_tap_switch" :disabled="busy" @change="save()">触控板五指轻点切换指针</label>
      <label>键盘手动切换快捷键
        <select v-model="prefs.keyboard_switch_hotkey" :disabled="busy" @change="save()">
          <option value="off">关闭</option>
          <option value="ctrl_alt_k">Ctrl+Alt+K</option>
          <option value="ctrl_alt_space">Ctrl+Alt+Space</option>
          <option value="scroll_lock">ScrollLock</option>
        </select>
      </label>
      <label><input type="checkbox" :checked="alphaHoldEnabled" :disabled="busy" @change="toggleAlphaHold">连续长按字母键 (A–Z) 切换键盘</label>
      <div v-if="alphaHoldEnabled" class="edge-alpha-row">
        <label>触发时长 (ms) <input type="number" v-model.number="prefs.alpha_hold_switch_ms" min="400" max="3000" step="50" :disabled="busy"></label>
        <button type="button" :disabled="busy" @click="save()">应用</button>
      </div>
      <small v-if="alphaHoldEnabled" class="edge-tip">按住触发切换后自动屏蔽重复输出，并退格清除起始单字符</small>
    </div>

    <label v-if="prefs"><input type="checkbox" :checked="prefs.clipboard_sync_enabled" :disabled="busy || !device.online || !device.trusted" @change="clipboard">双向剪贴板</label>
    <button type="button" :disabled="busy || !device.clipboardStarted" @click="action(async () => { await api.syncEdgeClipboard?.(device.id); return '已请求同步'; })">立即同步</button>

    <details v-if="prefs"><summary>高级设置</summary><fieldset :disabled="busy">
        <label>边缘保护像素 <input type="number" v-model.number="prefs.corner_px" min="0" max="256"></label>
        <label>停留延迟 (ms) <input type="number" v-model.number="prefs.dwell_ms" min="0" max="2000"></label>
        <label><input type="checkbox" v-model="prefs.win_l_locks_host">穿屏时用 Win+L 锁定本机</label>
        <label>锁定指针热键 <select v-model="prefs.lock_with_l"><option :value="false">Ctrl+Alt+ScrollLock</option><option :value="true">Ctrl+Alt+L</option></select></label>
        <button type="button" @click="save()">保存</button>
      </fieldset>
    </details>
    <p v-if="edgeError" role="alert">{{ edgeError }}</p>
    <small v-if="message" role="status">{{ message }}</small>
  </div>
</template>

<style scoped>
.edge-controls, fieldset, .edge-lanes, .edge-switches { display: grid; gap: 7px; }
.edge-sides, .edge-lane-actions, .edge-alpha-row { display: flex; align-items: center; gap: 5px; flex-wrap: wrap; }
.edge-lane { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; padding: 6px 8px; border: 1px solid #e2ebe5; border-radius: 8px; background: #f8fbf9; }
.edge-lane span { font-size: 13px; }
.edge-sides span, .edge-tip { font-size: 12px; color: var(--muted); }
.edge-sides button[aria-pressed=true] { background: #19382d; color: #eefbf5; border-color: #19382d; }
fieldset { border: 0; padding: 0; margin: 8px 0; }
input[type=number] { width: 5.5em; }
label { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
</style>
