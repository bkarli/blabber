<script setup lang="ts">
import { ref, computed } from 'vue';
import { useRouter, useRoute } from 'vue-router';
import PxButton from '@/components/pixel/PxButton.vue';
import { SPACE_SIDEBAR_WIDTH, artPx, frameAttrs, frameStyle } from '@/lib/pixel-ui';
import { initials } from '@/lib/utils';
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '@/components/ui/tooltip';
import { ScrollArea } from '@/components/ui/scroll-area';
import { Plus } from 'lucide-vue-next';
import { useAppStore } from '@/stores/app';
import CreateOrJoinSpaceDialog from '@/components/space/CreateOrJoinSpaceDialog.vue';

const router = useRouter();
const route = useRoute();
const store = useAppStore();

const dialogOpen = ref(false);

const activeSpaceId = computed(() => route.params.spaceId as string | undefined);

const sidebarWidth = artPx(SPACE_SIDEBAR_WIDTH);

function openSpace(spaceId: string) {
  router.push({ name: 'space', params: { spaceId } });
}
</script>

<template>
  <TooltipProvider :delay-duration="200">
    <div
      v-bind="frameAttrs('segment')"
      class="px-frame flex h-full shrink-0 flex-col"
      :style="[frameStyle('segment'), { width: sidebarWidth }]"
    >
      <ScrollArea class="flex-1 w-full">
        <div class="flex flex-col items-center gap-2 py-3">
          <Tooltip v-for="space in store.spaces" :key="space.id">
            <TooltipTrigger as-child>
              <PxButton
                frame="spacebutton"
                class="group text-sm font-semibold text-foreground"
                :selected="activeSpaceId === space.id"
                @click="openSpace(space.id)"
              >
                <span
                  class="absolute -left-3 w-1 rounded-r-full bg-foreground transition-all"
                  :class="[
                    activeSpaceId === space.id
                      ? 'h-8 opacity-100'
                      : 'h-2 opacity-0 group-hover:h-5 group-hover:opacity-60',
                  ]"
                />
                {{ initials(space.name) }}
              </PxButton>
            </TooltipTrigger>
            <TooltipContent side="right">{{ space.name }}</TooltipContent>
          </Tooltip>
        </div>
      </ScrollArea>

      <div class="flex shrink-0 items-center justify-center py-3">
        <Tooltip>
          <TooltipTrigger as-child>
            <PxButton
              frame="spacebutton"
              class="text-foreground [&_svg]:size-[calc(var(--px)*10)]"
              @click="dialogOpen = true"
            >
              <Plus />
            </PxButton>
          </TooltipTrigger>
          <TooltipContent side="right">Add a space</TooltipContent>
        </Tooltip>
      </div>
    </div>
  </TooltipProvider>

  <CreateOrJoinSpaceDialog v-model:open="dialogOpen" />
</template>
