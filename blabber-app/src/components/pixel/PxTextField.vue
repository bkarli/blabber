<script setup lang="ts">
import type { HTMLAttributes } from 'vue';
import { computed, useAttrs } from 'vue';
import { cn } from '@/lib/utils';
import { frameAttrs, frameStyle, type FrameName } from '@/lib/pixel-ui';

defineOptions({ inheritAttrs: false });

const props = withDefaults(
  defineProps<{
    frame?: FrameName;
    multiline?: boolean;
    class?: HTMLAttributes['class'];
  }>(),
  { frame: 'text', multiline: false },
);

const model = defineModel<string | number>();
const attrs = useAttrs();

const style = computed(() => frameStyle(props.frame));
const disabled = computed(() => attrs.disabled !== undefined && attrs.disabled !== false);
</script>

<template>
  <div
    data-slot="px-text-field"
    v-bind="frameAttrs(frame)"
    :style="style"
    :data-disabled="disabled || undefined"
    :class="cn('px-frame flex w-full min-w-0 text-sm text-foreground', disabled && 'text-muted-foreground', props.class)"
  >
    <textarea
      v-if="multiline"
      v-model="model"
      v-bind="attrs"
      class="h-full w-full min-w-0 resize-none bg-transparent outline-none placeholder:text-muted-foreground disabled:cursor-not-allowed"
    />
    <input
      v-else
      v-model="model"
      v-bind="attrs"
      class="w-full min-w-0 bg-transparent outline-none placeholder:text-muted-foreground disabled:cursor-not-allowed"
    >
  </div>
</template>
