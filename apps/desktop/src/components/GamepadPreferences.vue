<script setup lang="ts">
defineProps<{
  motion: { deadzone: number; gyroPercent: number } | null;
  haptics: { strength: number; available: boolean } | null }>();
const emit = defineEmits<{
  tuning: [event: Event, field: 'deadzone' | 'gyroPercent']; rumble: [event: Event] }>();
</script>
<template>
  <details class="hub-input-controls"><summary>手柄灵敏度与振动</summary>
    <template v-if="motion">
      <label>摇杆死区 {{ motion.deadzone }}% <input type="range" min="0" max="40"
        :value="motion.deadzone" @change="emit('tuning', $event, 'deadzone')" /></label>
      <label>陀螺仪灵敏度 {{ motion.gyroPercent }}% <input type="range" min="25" max="300" step="5"
        :value="motion.gyroPercent" @change="emit('tuning', $event, 'gyroPercent')" /></label>
    </template>
    <label v-if="haptics"><input type="checkbox" :checked="haptics.strength > 0"
      :disabled="!haptics.available" @change="emit('rumble', $event)" /> 游戏振动</label>
  </details>
</template>
