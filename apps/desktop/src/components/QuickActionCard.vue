<script setup lang="ts">
import { computed } from "vue";

import type { QuickActionOperation, UiQuickAction } from "../lib/types";
import StatusPill from "./StatusPill.vue";
import { actionPresentation } from "../lib/resource-navigation";

const props = defineProps<{ action: UiQuickAction; busy: boolean }>();
const emit = defineEmits<{
  invoke: [action: UiQuickAction, operation: QuickActionOperation];
}>();

const tone = computed(() => {
  if (props.action.status === "active") return "success" as const;
  if (["offline", "failed", "blocked"].includes(props.action.status)) return "danger" as const;
  if (["starting", "stopping"].includes(props.action.status)) return "warning" as const;
  return "neutral" as const;
});

const evidenceLabel = computed(() => ({
  not_started: "尚无数据到达证明",
  process_and_route_state: "进程及连接状态已确认",
  stable_tcp_receiver_presence: "接收端连接已确认",
  stable_phone_tcp_presence: "手机连接已确认",
  native_receiver_process_ready_only: "原生接收进程已就绪",
})[props.action.evidenceLevel]);

const actionIcon = computed(() => {
  if (props.action.id.includes("microphone")) return "MIC";
  if (props.action.id.includes("imu")) return "IMU";
  if (props.action.id.includes("gamepad")) return "PAD";
  if (props.action.id.includes("camera")) return "CAM";
  if (props.action.id.includes("touchpad")) return "PAD";
  return "AUD";
});

function operationLabel(operation: QuickActionOperation): string {
  if (operation === "retry") return "重试";
  if (operation === "stop") return props.action.id === "capyio.quick-action.android-touchpad"
    && props.action.status === "failed" ? "清除错误" : "停止";
  return "启动";
}

</script>

<template>
  <article class="capability-card quick-action-card" :aria-labelledby="`${action.id}-title`">
    <header class="capability-card__header">
      <div class="capability-card__identity">
        <div class="capability-card__icon" aria-hidden="true">{{ actionIcon }}</div>
        <div><p class="eyebrow">{{ action.kind === 'capability_control' ? '本机功能' : '连接功能' }}</p><h3 :id="`${action.id}-title`">{{ actionPresentation(action).title }}</h3></div>
      </div>
      <StatusPill :tone="tone" :label="action.status" />
    </header>
    <p>{{ actionPresentation(action).summary }}</p>
    <dl class="capability-card__facts">
      <div v-if="action.connectionHint"><dt>提示</dt><dd>{{ action.connectionHint }}</dd></div>
    </dl>
    <details><summary>运行诊断</summary><p>状态 {{ action.routeState ?? action.status }}<span v-if="action.routeEpoch !== null"> · 运行代次 {{ action.routeEpoch }}</span> · {{ evidenceLabel }}</p><p>启动状态不代表远端已收到数据或系统应用已可用。</p></details>
    <p v-if="action.problem" class="error-banner" role="status"><strong v-if="action.problemCode">{{ action.problemCode }} · </strong>{{ action.problem }}</p>
    <div class="capability-card__footer">
      <span class="capability-card__qos-label">{{ action.simulated ? "模拟投影" : "真实宿主边界" }}</span>
      <div class="quick-action-card__buttons">
        <button v-for="operation in action.availableOperations" :key="operation" class="primary-button" :class="{ 'primary-button--stop': operation === 'stop' }" type="button" :disabled="busy" @click="emit('invoke', action, operation)">
          {{ busy ? "处理中…" : operationLabel(operation) }}
        </button>
      </div>
    </div>
  </article>
</template>
