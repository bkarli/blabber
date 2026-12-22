<script setup lang="ts">
import { ref, computed, useTemplateRef } from 'vue';
import { useElementSize } from '@vueuse/core';
import { useRouter, useRoute } from 'vue-router';
import PxButton from '@/components/pixel/PxButton.vue';
import { frameAttrs, frameStyle } from '@/lib/pixel-ui';
import { initials } from '@/lib/utils';
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '@/components/ui/tooltip';
import { ScrollArea } from '@/components/ui/scroll-area';
import { useAppStore, type BrokenSpace } from '@/stores/app';
import CreateOrJoinSpaceDialog from '@/components/space/CreateOrJoinSpaceDialog.vue';
import BrokenSpaceDialog from '@/components/space/BrokenSpaceDialog.vue';
import PxIcon from '@/components/pixel/PxIcon.vue';

const router = useRouter();
const route = useRoute();
const store = useAppStore();

const dialogOpen = ref(false);
const brokenOpen = ref(false);
const brokenSpace = ref<BrokenSpace | null>(null);

function openBroken(space: BrokenSpace) {
  brokenSpace.value = space;
  brokenOpen.value = true;
}

const activeSpaceId = computed(() => route.params.spaceId as string | undefined);

// width in css px (set by MainView, which makes it resizable). names appear next to the tiles once there is room.
const props = defineProps<{ width: number; minWidth: number }>();
// measured, not props.width: the column can be squeezed below its set width when the window is narrow.
const root = useTemplateRef<HTMLElement>('root');
const { width: renderedWidth } = useElementSize(root, undefined, { box: 'border-box' });
const showNames = computed(() => renderedWidth.value >= props.minWidth + 64);

function openSpace(spaceId: string) {
  router.push({ name: 'space', params: { spaceId } });
}
</script>

<template>
  <TooltipProvider :delay-duration="200">
    <div
      ref="root"
      v-bind="frameAttrs('segment')"
      class="px-frame flex h-full flex-col"
      :style="[frameStyle('segment'), { width: `${width}px`, minWidth: `${minWidth}px` }]"
    >
      <ScrollArea class="flex-1 w-full">
        <div class="flex flex-col gap-2 px-[calc(var(--px)*5)] py-3">
          <Tooltip v-for="space in store.spaces" :key="space.id">
            <TooltipTrigger as-child>
              <PxButton
                :frame="showNames ? 'spacebuttonwide' : 'spacebutton'"
                class="min-w-0 text-sm font-semibold text-foreground"
                :class="showNames && 'w-full justify-start'"
                :selected="activeSpaceId === space.id"
                @click="openSpace(space.id)"
              >
                <span v-if="showNames" class="truncate">{{ space.name }}</span>
                <template v-else>{{ initials(space.name) }}</template>
              </PxButton>
            </TooltipTrigger>
            <TooltipContent v-if="!showNames" side="right">{{ space.name }}</TooltipContent>
          </Tooltip>
          <Tooltip v-for="space in store.brokenSpaces" :key="space.id">
            <TooltipTrigger as-child>
              <PxButton
                :frame="showNames ? 'spacebuttonwide' : 'spacebutton'"
                class="min-w-0 text-sm font-semibold text-destructive"
                :class="showNames && 'w-full justify-start'"
                :title="showNames ? `${space.name} can't be opened` : undefined"
                @click="openBroken(space)"
              >
                <span v-if="showNames" class="truncate">{{ space.name }} (broken)</span>
                <template v-else>{{ initials(space.name) }}!</template>
              </PxButton>
            </TooltipTrigger>
            <TooltipContent v-if="!showNames" side="right">{{ space.name }} can't be opened</TooltipContent>
          </Tooltip>
        </div>
      </ScrollArea>

      <div class="flex shrink-0 flex-col px-[calc(var(--px)*5)] py-3">
        <Tooltip>
          <TooltipTrigger as-child>
            <PxButton
              :frame="showNames ? 'spacebuttonwide' : 'spacebutton'"
              class="min-w-0 text-sm text-foreground"
              :class="showNames && 'w-full justify-start'"
              @click="dialogOpen = true"
            >
              <PxIcon name="plus" />
              <span v-if="showNames" class="truncate">Add a space</span>
            </PxButton>
          </TooltipTrigger>
          <TooltipContent v-if="!showNames" side="right">Add a space</TooltipContent>
        </Tooltip>
      </div>
    </div>
  </TooltipProvider>

  <CreateOrJoinSpaceDialog v-model:open="dialogOpen" />
  <BrokenSpaceDialog v-model:open="brokenOpen" :space="brokenSpace" />
</template>
