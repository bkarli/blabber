<script setup lang="ts">
import { computed } from 'vue';
import { ICONS, iconPath } from '@/lib/pixel-icons';

const props = withDefaults(defineProps<{
  name: string;
  scale?: number;
}>(), { scale: 1 });

const icon = computed(() => {
  const found = ICONS[props.name];
  if (!found) console.warn(`PxIcon: no src/assets/icons/${props.name}.png`);
  return found;
});

const style = computed(() => icon.value && {
  width: `calc(var(--px) * ${icon.value.width * props.scale})`,
  height: `calc(var(--px) * ${icon.value.height * props.scale})`,
});
</script>

<template>
  <svg
    v-if="icon"
    data-slot="px-icon"
    :viewBox="`0 0 ${icon.width} ${icon.height}`"
    :style="style"
    shape-rendering="crispEdges"
    aria-hidden="true"
    class="shrink-0"
  >
    <path :d="iconPath(name)" fill="currentColor" />
  </svg>
</template>
