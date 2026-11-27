<script setup lang="ts">
import { computed, ref } from 'vue';
import { intentKey, operationStatus, restoreIntent } from '../lib/workstation';
import type { IntentResult, Preset, RouteIntent, RouteOption } from '../lib/workstation';

const props = defineProps<{presets: Preset[]; selected: [string, number] | null; options: RouteOption[];
  pending: string; results: IntentResult[]}>();
const emit = defineEmits<{
  apply: [preset: Preset];
  save: [preset: Preset | undefined, name: string, routes: RouteIntent[]];
}>();
const editing = ref<boolean>(false);
const original = ref<Preset>();
const name = ref('');
const routes = ref<RouteIntent[]>([]);
const choice = ref('');
const options = computed(() => new Map(props.options.map(o => [intentKey(o.intent), o])));
const available = computed(() => props.options.filter(o => !routes.value.some(r => intentKey(r) === intentKey(o.intent))));
const label = (intent: RouteIntent) => options.value.get(intentKey(intent))?.label ?? `${intent.profile.name}/${intent.profile.major} · 保存的资源`;

function edit(preset?: Preset) {
  original.value = preset;
  name.value = preset?.name ?? '';
  routes.value = preset?.routes.slice() ?? [];
  choice.value = '';
  editing.value = true;
}
function add() {
  const option = options.value.get(choice.value);
  if (option && !routes.value.some(r => intentKey(r) === choice.value) && routes.value.length < 32) {
    routes.value = [...routes.value, restoreIntent(option, false)];
  }
  choice.value = '';
}
function restore(index: number, enabled: boolean) {
  const option = options.value.get(intentKey(routes.value[index]));
  if (option) routes.value[index] = restoreIntent(option, enabled);
}
function close() { editing.value = false; }
function save() {
  const next = routes.value.map(route => {
    const option = options.value.get(intentKey(route));
    return option ? restoreIntent(option, route.restore === 'on_trusted_reconnect') : route;
  });
  emit('save', original.value, name.value.trim(), next);
}
defineExpose({ close });
</script>

<template>
  <section class="presets" aria-labelledby="workstation-presets">
    <header>
      <h2 id="workstation-presets">工作台预设</h2>
      <button type="button" class="ghost-button" :disabled="!!pending" @click="edit()">＋ 新建预设</button>
    </header>
    <div class="preset-list">
      <article v-for="preset in presets" :key="preset.id">
        <button type="button" :disabled="!!pending" :aria-pressed="selected?.[0] === preset.id && selected[1] === preset.revision"
          @click="emit('apply', preset)">{{ pending === preset.id ? '正在应用…' : preset.name }}</button>
        <button class="edit-preset" type="button" :disabled="!!pending" :aria-label="`编辑 ${preset.name}`" @click="edit(preset)">编辑</button>
      </article>
      <p v-if="!presets.length">保存布局和常用资源，方便在设备之间切换。</p>
    </div>
    <form v-if="editing" class="preset-editor" @submit.prevent="save">
      <label>预设名称 <input v-model="name" required maxlength="128" placeholder="例如：副屏办公" :disabled="!!pending"></label>
      <div v-if="available.length" class="preset-add">
        <label>添加资源
          <select v-model="choice" :disabled="!!pending"><option value="">选择已知的兼容资源</option>
            <option v-for="option in available" :key="intentKey(option.intent)" :value="intentKey(option.intent)">{{ option.label }}</option>
          </select>
        </label>
        <button type="button" class="ghost-button" :disabled="!choice || !!pending || routes.length >= 32" @click="add">添加</button>
      </div>
      <ul v-if="routes.length" class="preset-routes">
        <li v-for="(route, index) in routes" :key="intentKey(route)">
          <div>
            <strong>{{ label(route) }}</strong>
            <label v-if="options.get(intentKey(route))?.canRestore" class="checkbox-row">
              <input type="checkbox" :disabled="!!pending" :checked="route.restore === 'on_trusted_reconnect'"
                @change="restore(index, ($event.target as HTMLInputElement).checked)"> 可信设备重连时恢复
            </label>
            <small v-else-if="route.restore === 'on_trusted_reconnect'">已保存重连恢复设置，待设备在线验证</small>
            <small v-else>仅手动启动</small>
          </div>
          <button type="button" class="ghost-button" :disabled="!!pending" :aria-label="`移除 ${label(route)}`" @click="routes.splice(index, 1)">移除</button>
        </li>
      </ul>
      <div class="preset-editor-actions">
        <button class="primary-button" type="submit" :disabled="!name.trim() || !!pending">{{ original ? '保存修改' : '保存当前布局和资源' }}</button>
        <button class="ghost-button" type="button" :disabled="!!pending" @click="close">取消</button>
      </div>
    </form>
    <ul v-if="results.length" class="preset-results" aria-label="预设应用结果" aria-live="polite">
      <li v-for="(result, index) in results" :key="index">
        <span>{{ label(result.intent) }}</span>
        <strong :data-tone="operationStatus(result.status).tone">{{ operationStatus(result.status).label }}</strong>
      </li>
    </ul>
  </section>
</template>

<style scoped>
.presets { padding: 16px; border: 1px solid var(--line); border-radius: 18px; background: #fcfdfb; min-width: 0; }
.presets header, .preset-editor-actions, .preset-add { display: flex; flex-wrap: wrap; align-items: end; gap: 10px; justify-content: space-between; }
.presets h2 { font-size: 17px; margin: 0; align-self: center; }
.preset-list { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 10px; }
.preset-list p { color: var(--muted); font-size: 14px; margin: 4px 0; }
.preset-list article { display: flex; max-width: 100%; min-width: 0; border: 1px solid #c4d7cb; border-radius: 9px; overflow: hidden; background: #eff6f1; }
.preset-list button { padding: 8px 12px; min-height: 44px; border: 0; background: transparent; color: #23473a; cursor: pointer; overflow-wrap: anywhere; }
.preset-list button:first-child { min-width: 0; }
.preset-list button[aria-pressed="true"] { color: #fff; background: #155c43; }
.preset-list .edit-preset { flex-shrink: 0; border-left: 1px solid #c4d7cb; font-size: 13px; }
.preset-editor, .preset-results { display: grid; gap: 12px; border-top: 1px solid var(--line); padding: 14px 0 0; margin: 14px 0 0; }
.preset-editor > label, .preset-add label { display: grid; gap: 5px; font-size: 14px; min-width: 0; }
.preset-add label { flex: 1 1 220px; }
.preset-editor input:not([type="checkbox"]), .preset-editor select { width: 100%; min-height: 42px; max-width: 100%; border: 1px solid #b5cec0; border-radius: 8px; background: #fff; padding: 8px; }
.preset-editor-actions { justify-content: flex-start; }
.preset-routes { padding: 0; margin: 0; }
.preset-routes li, .preset-results li { list-style: none; display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 5px 12px; padding: 8px 0; overflow-wrap: anywhere; }
.preset-routes small { display: block; color: var(--muted); }
.preset-results { font-size: 14px; }
.preset-results strong[data-tone="warning"] { color: #83510c; }
@media (max-width: 560px) { .presets button { min-height: 44px; } }
</style>
