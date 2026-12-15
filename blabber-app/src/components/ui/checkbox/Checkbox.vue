<script setup lang="ts">
import type { CheckboxRootEmits, CheckboxRootProps } from "reka-ui"
import type { HTMLAttributes } from "vue"
import { reactiveOmit } from "@vueuse/core"
import { cn } from "@/lib/utils"
import { CheckboxIndicator, CheckboxRoot, useForwardPropsEmits } from "reka-ui"
import { frameAttrs, frameStyle } from "@/lib/pixel-ui"
import PxIcon from "@/components/pixel/PxIcon.vue"

const props = defineProps<CheckboxRootProps & { class?: HTMLAttributes["class"] }>()
const emits = defineEmits<CheckboxRootEmits>()

const delegatedProps = reactiveOmit(props, "class")

const forwarded = useForwardPropsEmits(delegatedProps, emits)
</script>

<template>
  <CheckboxRoot
    v-slot="slotProps"
    data-slot="checkbox"
    v-bind="{ ...forwarded, ...frameAttrs('checkbox') }"
    :style="frameStyle('checkbox')"
    :class="cn('px-frame grid shrink-0 cursor-pointer place-content-center text-foreground outline-none disabled:cursor-not-allowed disabled:opacity-50', props.class)"
  >
    <CheckboxIndicator
      data-slot="checkbox-indicator"
      class="grid place-content-center text-current transition-none"
    >
      <slot v-bind="slotProps">
        <PxIcon name="check" />
      </slot>
    </CheckboxIndicator>
  </CheckboxRoot>
</template>
