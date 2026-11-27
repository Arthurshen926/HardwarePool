<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue';
import type { CapyIOApi, UiCapability, UiSnapshot } from '../lib/types';
import { readDeviceReadiness, readinessChecks, readinessMedia, type ReadinessData } from '../lib/device-readiness';
const props = defineProps<{ api: CapyIOApi }>();
const emit = defineEmits<{ connection: []; resource: [capability?: UiCapability]; snapshot: [value: UiSnapshot] }>();
const data = ref<ReadinessData | null>(null);
const busy = ref(false);
const actionError = ref('');
let generation = 0;
let disposed = false;
let timer: ReturnType<typeof setInterval> | undefined;
const checks = computed(() => data.value ? readinessChecks(data.value) : []);
const native = computed(() => data.value?.diagnostics?.readiness);
const media = computed(() => data.value ? readinessMedia(data.value) : []);
const peers = computed(() => data.value?.snapshot?.nodes.filter(n => !n.local && data.value?.snapshot?.capabilities.some(c => c.nodeId === n.id && !c.simulated && c.inventorySource === 'authenticated_peer_catalog')) ?? []);
const summary = computed(() => {
  if (!data.value) return '尚未检查';
  if (data.value.problems.length) return '部分检查未完成，请处理或重新读取';
  if (data.value.snapshot?.backendMode === 'browser_mock') return '演示模式：未检查真实设备';
  const count = checks.value.filter(c => c.state !== 'ready').length;
  return count ? `${count} 项需要处理或进一步确认` : '只读检查已确认；实际声音和画面仍需在使用应用中确认';
});
const labels = { ready: '已确认', blocked: '需处理', warning: '需留意', unknown: '未能确认' };
async function refresh() {
  const request = ++generation;
  busy.value = true;
  try {
    const next = await readDeviceReadiness(props.api);
    if (disposed || request !== generation) return;
    data.value = next;
    if (next.snapshot) emit('snapshot', next.snapshot);
  } finally { if (!disposed && request === generation) busy.value = false; }
}
async function permissions() {
  actionError.value = '';
  try { await props.api.openDeviceSettings(); }
  catch (error) { if (!disposed) actionError.value = String(error); }
}
function resumed() { if (document.visibilityState === 'visible' && !busy.value) void refresh(); }
onMounted(() => { void refresh(); timer = setInterval(resumed, 5000); document.addEventListener('visibilitychange', resumed); window.addEventListener('focus', resumed); });
onUnmounted(() => { disposed = true; generation++; if (timer) clearInterval(timer); document.removeEventListener('visibilitychange', resumed); window.removeEventListener('focus', resumed); });
</script>

<template>
  <section class="info-panel device-readiness" aria-labelledby="device-readiness-title">
    <header class="readiness-heading"><div><h2 id="device-readiness-title">设备就绪</h2><p>检查正在运行的版本、使用条件和连接进度。检查本身不会启动录音、播放或摄像头。</p></div><button type="button" class="primary-button" :disabled="busy" @click="refresh">{{ busy ? '正在检查…' : '重新检查' }}</button></header>
    <p role="status" aria-live="polite">{{ summary }}</p>
    <p v-if="busy && data">正在更新，下方保留上次检查结果。</p>
    <p v-if="data">检查时间：{{ new Date(data.sampledAt).toLocaleTimeString() }}。返回此页会重新读取。</p>
    <div v-for="problem in data?.problems ?? []" :key="problem.label" class="readiness-problem"><p role="alert">{{ problem.label }}未能读取，不能据此判断设备缺失或离线。</p><button type="button" class="ghost-button" :disabled="busy" @click="refresh">重新读取{{ problem.label }}</button><details><summary>技术原因</summary><p>{{ problem.detail }}</p></details></div>
    <p v-if="actionError" role="alert">{{ actionError }}</p>
    <template v-if="data">
      <h3>1 · 正在运行的版本</h3>
      <div class="readiness-identities">
        <article v-for="entry in [{ label: native?.uiIdentity ? '当前界面程序' : '当前应用 / 节点后台', value: native?.uiIdentity ?? native?.identity }, ...(native?.uiIdentity ? [{ label: '节点后台进程', value: native?.identity }] : [])]" :key="entry.label" class="readiness-card">
          <h4>{{ entry.label }}</h4>
          <template v-if="entry.value"><p>{{ entry.value.version }}<span v-if="entry.value.runtimeVersion"> · Runtime {{ entry.value.runtimeVersion }}</span></p><dl><dt>应用标识</dt><dd>{{ entry.value.applicationId }}</dd><dt>构建标识</dt><dd>{{ entry.value.revision }}</dd><dt>构建时间</dt><dd>{{ entry.value.builtAt }}</dd><dt>进程</dt><dd>{{ entry.value.processId }}</dd></dl></template>
          <p v-else>当前后台未提供完整构建身份。{{ data.diagnostics?.backend }} {{ data.diagnostics?.version }}；请更新对应运行版本后重新检查。</p>
        </article>
      </div>
      <p>应用标识不同可能是两个同时安装的版本。请核对正在打开的版本与配对节点，避免在另一个安装包里修改权限。</p>
      <article v-for="peer in peers" :key="peer.id" class="readiness-card"><h4>{{ peer.displayName }} · 认证目录自报版本</h4><p>{{ peer.runtimeVersion || '对端未提供运行版本' }}</p><p>{{ peer.platform }} {{ peer.platformVersion }} · {{ peer.id }}</p><small>这是对端自报的 Runtime 信息，不是二进制校验；旧端未提供构建标识时不能确认其应用构建。</small></article>
      <h3>2 · 权限、组件与连接</h3>
      <ul class="readiness-checks"><li v-for="check in checks" :key="check.id" class="readiness-card" :data-state="check.state"><div><h4>{{ check.label }} <span>{{ labels[check.state] }}</span></h4><p>{{ check.detail }}</p></div><div v-if="check.state !== 'ready'" class="readiness-actions"><button v-if="check.action === 'permissions' && data.snapshot?.backendMode === 'android_node'" type="button" class="ghost-button" @click="permissions">打开本应用权限设置</button><button v-else-if="check.action === 'connection'" type="button" class="ghost-button" @click="emit('connection')">打开设备连接处理并重试</button><button v-else type="button" class="ghost-button" :disabled="busy" @click="refresh">重新检查此项</button></div></li></ul>
      <p v-if="checks.some(c => c.action === 'installation' && c.state !== 'ready')">组件或版本问题：请核对安装包和安装检查结果。此页不会提权、安装驱动或替换后台。更新后从节点菜单退出旧节点，再启动同一版本并重新检查。</p>
      <h3>3 · 媒体使用进度</h3>
      <p v-if="!media.length">{{ data.snapshot?.backendMode === 'browser_mock' ? '模拟状态不计入真实媒体检查。' : '当前未读到正在使用的媒体。连接完成后，打开所需资源并申请使用。' }}</p>
      <article v-for="item in media" :key="item.id" class="readiness-card"><h4>{{ item.title }}</h4><p>{{ item.detail }}</p><button type="button" class="ghost-button" @click="emit('resource', item.capability)">打开对应资源处理或重试</button></article>
      <p>已配对、已连接、已授权、已准备和实际媒体活动是不同阶段。媒体活动由适配器报告；是否正常出声、录音或显示画面，请在实际应用中确认。</p>
      <button type="button" class="ghost-button" @click="emit('resource')">打开资源开始使用</button>
    </template>
  </section>
</template>

<style scoped>
.readiness-heading,.readiness-actions{display:flex;align-items:flex-start;justify-content:space-between;gap:1rem;flex-wrap:wrap}.readiness-heading h2{margin-top:0}.readiness-identities{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,260px),1fr));gap:1rem}.readiness-card{border:1px solid var(--border-color,#d5dce3);border-radius:12px;padding:1rem;margin-block:.7rem;min-width:0;overflow-wrap:anywhere}.readiness-card h4{margin:0 0 .5rem}.readiness-card h4 span{font-size:.85em;margin-inline-start:.5rem}.readiness-card[data-state="blocked"],.readiness-problem{border-inline-start:4px solid #ad3636}.readiness-card[data-state="warning"],.readiness-card[data-state="unknown"]{border-inline-start:4px solid #98701d}.readiness-checks{list-style:none;padding:0}.readiness-card dl{margin:0}.readiness-card dt{font-size:.85em;opacity:.8}.readiness-card dd{margin:0 0 .5rem}.device-readiness button{white-space:normal}.readiness-problem{padding-inline-start:1rem}
</style>
