<script setup lang="ts">
import PxButton from '@/components/pixel/PxButton.vue';

defineProps<{ name: string; label: string; busyLabel: string; busy: boolean; disabled: boolean }>();
const emit = defineEmits<{ act: [] }>();
</script>

<template>
  <div class="flex items-center justify-between gap-3 px-line-b pb-2">
    <div class="min-w-0 flex-1">
      <div class="truncate text-title-name">{{ name }}</div>
      <slot />
    </div>
    <PxButton class="shrink-0" :disabled="disabled" @click="emit('act')">
      {{ busy ? busyLabel : label }}
    </PxButton>
  </div>
</template>
