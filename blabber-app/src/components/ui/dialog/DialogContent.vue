<script setup lang="ts">
import type { DialogContentEmits, DialogContentProps } from "reka-ui"
import type { HTMLAttributes } from "vue"
import { reactiveOmit } from "@vueuse/core"
import {
  DialogClose,
  DialogContent,
  DialogPortal,
  useForwardPropsEmits,
} from "reka-ui"
import { cn } from "@/lib/utils"
import { frameAttrs, frameStyle } from "@/lib/pixel-ui"
import DialogOverlay from "./DialogOverlay.vue"
import PxIcon from "@/components/pixel/PxIcon.vue"
import PxButton from "@/components/pixel/PxButton.vue"

defineOptions({
  inheritAttrs: false,
})

const props = withDefaults(defineProps<DialogContentProps & { class?: HTMLAttributes["class"], showCloseButton?: boolean }>(), {
  showCloseButton: true,
})
const emits = defineEmits<DialogContentEmits>()

const delegatedProps = reactiveOmit(props, "class")

const forwarded = useForwardPropsEmits(delegatedProps, emits)
</script>

<template>
  <DialogPortal>
    <DialogOverlay />
    <DialogContent
      data-slot="dialog-content"
      v-bind="{ ...$attrs, ...forwarded, ...frameAttrs('panel') }"
      :style="frameStyle('panel')"
      :class="
        cn(
          'px-frame data-[state=open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:fade-in-0 data-[state=closed]:zoom-out-95 data-[state=open]:zoom-in-95 fixed top-[50%] left-[50%] z-50 grid w-full max-w-[calc(100%-2rem)] translate-x-[-50%] translate-y-[-50%] gap-4 p-6 duration-200 sm:max-w-lg',
          props.class,
        )"
    >
      <slot />

      <DialogClose v-if="showCloseButton" data-slot="dialog-close" as-child>
        <PxButton frame="ghostbutton" class="absolute top-4 right-4 text-muted-foreground hover:text-foreground" title="Close" aria-label="Close">
          <PxIcon name="x" />
        </PxButton>
      </DialogClose>
    </DialogContent>
  </DialogPortal>
</template>
