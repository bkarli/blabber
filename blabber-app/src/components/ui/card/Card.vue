<script setup lang="ts">
import type { HTMLAttributes } from "vue"
import { cn } from "@/lib/utils"
import { frameAttrs, frameStyle } from "@/lib/pixel-ui"

const props = defineProps<{
  class?: HTMLAttributes["class"]
}>()
</script>

<template>
  <div
    data-slot="card"
    v-bind="frameAttrs('panel')"
    :style="frameStyle('panel')"
    :class="
      cn(
        'px-frame text-card-foreground flex flex-col gap-6 py-6',
        props.class,
      )
    "
  >
    <slot />
  </div>
</template>
