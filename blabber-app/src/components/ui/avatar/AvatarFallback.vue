<script setup lang="ts">
import type { AvatarFallbackProps } from "reka-ui"
import type { HTMLAttributes } from "vue"
import { reactiveOmit } from "@vueuse/core"
import { AvatarFallback } from "reka-ui"
import { cn } from "@/lib/utils"
import { frameAttrs, frameStyle } from "@/lib/pixel-ui"

const props = defineProps<AvatarFallbackProps & { class?: HTMLAttributes["class"]; own?: boolean }>()

const delegatedProps = reactiveOmit(props, "class", "own")
const frame = () => (props.own ? "ownavatar" : "avatar")
</script>

<template>
  <AvatarFallback
    data-slot="avatar-fallback"
    v-bind="{ ...delegatedProps, ...frameAttrs(frame()) }"
    :style="frameStyle(frame())"
    :class="cn('px-frame flex size-full items-center justify-center', own ? 'text-primary-foreground' : 'text-foreground', props.class)"
  >
    <slot />
  </AvatarFallback>
</template>
