<script setup lang="ts">
import type { UiPairedPeer } from '../lib/types';

const props = defineProps<{
  peers: UiPairedPeer[];
  meshPeers?: { nodeId: string; state: string }[];
  connected: ReadonlySet<string>;
  endpoints: ReadonlySet<string>;
  disconnected: ReadonlySet<string>;
  previouslyConnected: ReadonlySet<string>;
  failures: ReadonlyMap<string, string>;
  attention: ReadonlyMap<string, string>;
  busyPeer: string | null;
  busy: boolean;
  waitingPeer: string;
  error: string;
}>();

function nativeStatus(nodeId: string) {
  const phase = props.meshPeers?.find(p => p.nodeId === nodeId)?.state;
  return phase && ({ Ready: '已连接 · 资源目录已同步', Dialing: '正在连接', Authenticating: '正在验证设备身份', Racing: '正在确认连接', Backoff: '连接中断 · 等待重试', Discovering: '正在发现设备', Idle: '离线' } as Record<string,string>)[phase];
}
defineEmits<{ retry: [nodeId: string]; address: [nodeId: string]; resources: [nodeId: string]; pair: []; refresh: [] }>();
</script>

<template>
  <section class="info-panel frequent-devices" aria-label="常用设备">
    <h2>常用设备</h2>
    <p v-if="error" role="alert">无法读取已配对设备。{{ error }} <button type="button" class="ghost-button" @click="$emit('refresh')">重新读取</button></p>
    <p v-else-if="!peers.length">配对后的设备会显示在这里。 <button type="button" class="ghost-button" @click="$emit('pair')">添加设备</button></p>
    <ul v-else class="discovery-candidate-list">
      <li v-for="peer in peers" :key="peer.nodeId">
        <strong>{{ peer.displayName }}</strong>
        <div role="status">
          <span v-if="nativeStatus(peer.nodeId)">{{ nativeStatus(peer.nodeId) }}</span>
          <span v-else-if="busyPeer === peer.nodeId">正在验证身份并同步资源目录…</span>
          <span v-else-if="connected.has(peer.nodeId)">已连接 · 资源目录已同步</span>
          <span v-else-if="waitingPeer === peer.nodeId">正在等待此设备主动连接</span>
          <span v-else-if="attention.has(peer.nodeId)">离线 · 自动重试已暂停，请检查配对或凭据</span>
          <span v-else-if="failures.has(peer.nodeId)">离线 · 上次连接失败</span>
          <span v-else-if="disconnected.has(peer.nodeId)">离线 · 已手动断开</span>
          <span v-else-if="previouslyConnected.has(peer.nodeId)">离线 · 连接已断开，原因未确认</span>
          <span v-else-if="!endpoints.has(peer.nodeId)">离线 · 暂无可用连接地址</span>
          <span v-else>离线 · 当前未建立认证连接</span>
        </div>
        <details v-if="!connected.has(peer.nodeId) && failures.has(peer.nodeId)">
          <summary>查看离线原因</summary>
          <p class="connection-reason">{{ failures.get(peer.nodeId) }}</p>
        </details>
        <button v-if="connected.has(peer.nodeId)" type="button" class="ghost-button" @click="$emit('resources', peer.nodeId)">查看资源</button>
        <template v-else>
          <button v-if="meshPeers || endpoints.has(peer.nodeId)" type="button" class="ghost-button" :disabled="busy || waitingPeer === peer.nodeId" @click="$emit('retry', peer.nodeId)">重试此设备</button>
          <button type="button" class="ghost-button" :disabled="busy" @click="$emit('address', peer.nodeId)">{{ endpoints.has(peer.nodeId) ? '检查连接地址' : '填写连接地址' }}</button>
        </template>
      </li>
    </ul>
  </section>
</template>

<style scoped>
.frequent-devices li { min-width: 0; overflow-wrap: anywhere; }
.frequent-devices button { margin: .25rem .5rem .25rem 0; }
.connection-reason { white-space: pre-line; }
</style>
