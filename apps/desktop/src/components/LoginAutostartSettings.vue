<script setup lang="ts">
import { onMounted, ref } from 'vue';
import type { CapyIOApi } from '../lib/types';

const props = defineProps<{api: CapyIOApi}>();
const enabled = ref<boolean>();
const pending = ref(false);
const message = ref('');
async function load() {
  try { enabled.value = await props.api.getLoginAutostart?.(); }
  catch (error) { message.value = String(error); }
}
onMounted(load);

async function toggle(event: Event) {
  const input = event.target as HTMLInputElement;
  if (!props.api.setLoginAutostart || pending.value) return;
  pending.value = true;
  message.value = '';
  try {
    enabled.value = await props.api.setLoginAutostart(input.checked);
  } catch (error) {
    message.value = String(error);
    await load();
  } finally {
    input.checked = enabled.value === true;
    pending.value = false;
  }
}
</script>

<template>
  <section class="info-panel" aria-labelledby="login-startup">
    <h2 id="login-startup">Windows 托盘</h2>
    <label class="checkbox-row">
      <input type="checkbox" :checked="enabled === true" :disabled="pending || enabled === undefined" @change="toggle">
      登录 Windows 后在托盘启动 CapyIO
    </label>
    <p>关闭窗口后，后台节点保持连接。可从托盘打开空间桌面或退出节点。</p>
    <p v-if="message" role="alert">{{ message }}</p>
  </section>
</template>
