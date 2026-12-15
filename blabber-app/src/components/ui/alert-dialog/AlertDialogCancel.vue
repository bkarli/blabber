<script setup lang="ts">
import type { AlertDialogCancelProps } from "reka-ui"
import type { HTMLAttributes } from "vue"
import { reactiveOmit } from "@vueuse/core"
import { AlertDialogCancel } from "reka-ui"
import { cn } from "@/lib/utils"
import PxButton from '@/components/pixel/PxButton.vue'

const props = defineProps<AlertDialogCancelProps & { class?: HTMLAttributes["class"] }>()

const delegatedProps = reactiveOmit(props, "class")
</script>

<template>
  <AlertDialogCancel v-bind="delegatedProps" as-child>
    <PxButton :class="cn('mt-2 sm:mt-0', props.class)">
      <slot />
    </PxButton>
  </AlertDialogCancel>
</template>
