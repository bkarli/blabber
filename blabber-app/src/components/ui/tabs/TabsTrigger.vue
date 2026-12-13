<script setup lang="ts">
import type { TabsTriggerProps } from "reka-ui"
import type { HTMLAttributes } from "vue"
import { reactiveOmit } from "@vueuse/core"
import { TabsTrigger, useForwardProps } from "reka-ui"
import { cn } from "@/lib/utils"
import { frameAttrs, frameStyle } from "@/lib/pixel-ui"
import { usePressSound } from "@/lib/pressSound"

const props = defineProps<TabsTriggerProps & { class?: HTMLAttributes["class"] }>()

const delegatedProps = reactiveOmit(props, "class")

const forwardedProps = useForwardProps(delegatedProps)

const onPress = usePressSound('tab')
</script>

<template>
  <TabsTrigger
    data-slot="tabs-trigger"
    :style="frameStyle('tab')"
    :class="cn(
      'px-frame text-foreground inline-flex flex-1 cursor-pointer items-center justify-center gap-1.5 text-sm font-medium whitespace-nowrap outline-none disabled:pointer-events-none disabled:opacity-50 [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*=\'size-\'])]:size-4',
      props.class,
    )"
    v-bind="{ ...forwardedProps, ...frameAttrs('tab') }"
    @pointerdown="onPress"
    @keydown.enter.space="onPress"
  >
    <slot />
  </TabsTrigger>
</template>
