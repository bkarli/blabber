<script setup lang="ts">
import type { PrimitiveProps } from 'reka-ui';
import type { HTMLAttributes } from 'vue';
import { computed } from 'vue';
import { Primitive } from 'reka-ui';
import { cn } from '@/lib/utils';
import { frameAttrs, frameStyle, type FrameName } from '@/lib/pixel-ui';
import { usePressSound, type PressSound } from '@/lib/pressSound';


interface Props extends PrimitiveProps {
  frame?: FrameName;
  class?: HTMLAttributes['class'];
  selected?: boolean;
  sound?: PressSound;
}

const props = withDefaults(defineProps<Props>(), {
  as: 'button',
  frame: 'button',
  sound: 'auto',
});

const style = computed(() => frameStyle(props.frame));

const onPress = usePressSound(() => props.frame, () => props.sound);
</script>

<template>
  <Primitive
    data-slot="px-button"
    :as="as"
    :as-child="asChild"
    :style="style"
    :data-selected="selected || undefined"
    v-bind="frameAttrs(frame)"
    @pointerdown="onPress"
    @keydown.enter.space="onPress"
    :class="cn(
      'px-frame inline-flex shrink-0 items-center justify-center gap-2 whitespace-nowrap text-sm font-medium text-foreground',
      'cursor-pointer select-none outline-none focus-visible:ring-2 focus-visible:ring-ring/50',
      'disabled:cursor-default disabled:text-muted-foreground [&_svg]:pointer-events-none [&_svg]:size-[calc(var(--px)*8)] [&_svg]:shrink-0',
      props.class,
    )"
  >
    <slot />
  </Primitive>
</template>
