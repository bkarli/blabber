<script setup lang="ts">
import { initials } from '@/lib/utils';
import { frameAttrs, frameStyle } from '@/lib/pixel-ui';
import { ref } from 'vue';
import { useDraggable } from '@vueuse/core';
import PxButton from '@/components/pixel/PxButton.vue';
import { Avatar, AvatarFallback } from '@/components/ui/avatar';
import { useAppStore } from '@/stores/app';
import PxIcon from '@/components/pixel/PxIcon.vue';

const MAX_VISIBLE_AVATARS = 3;

const props = defineProps<{ spaceId: string }>();
const store = useAppStore();

const pillEl = ref<HTMLElement | null>(null);
const dragHandleEl = ref<HTMLElement | null>(null);

const { style } = useDraggable(pillEl, {
  initialValue: { x: 24, y: Math.max(24, window.innerHeight - 160) },
  handle: dragHandleEl,
  containerElement: () => document.body,
  restrictInView: true,
});

async function hangUp() {
  try {
    await store.leaveCallRoom();
  } catch (e) {
    console.error('failed to leave call room', e);
  }
}

async function toggleMute() {
  try {
    await store.setMuted(!store.isMuted);
  } catch (e) {
    console.error('failed to toggle mute', e);
  }
}

</script>

<template>
  <div
    ref="pillEl"
    v-bind="frameAttrs('panel')"
    class="px-frame fixed z-50 flex select-none items-center gap-4 px-6 py-4"
    :style="[frameStyle('panel'), style]"
  >
    <div
      ref="dragHandleEl"
      class="flex cursor-grab items-center gap-3 active:cursor-grabbing"
      title="Drag to move"
    >
      <PxIcon name="grip-vertical" class="shrink-0 text-muted-foreground/60" />

      <div class="flex -space-x-4">
        <Avatar
          v-for="participant in store.callParticipants.slice(0, MAX_VISIBLE_AVATARS)"
          :key="participant"
          class="h-14 w-14 border-2 border-card"
        >
          <AvatarFallback class="text-sm">
            {{ initials(store.displayNameForEndpoint(props.spaceId, participant)) }}
          </AvatarFallback>
        </Avatar>
      </div>
      <span v-if="store.callParticipants.length > MAX_VISIBLE_AVATARS" class="text-sm text-muted-foreground">
        +{{ store.callParticipants.length - MAX_VISIBLE_AVATARS }}
      </span>
      <span v-if="store.callParticipants.length === 0" class="text-sm text-muted-foreground">
        Call
      </span>
    </div>

    <div class="flex items-center gap-2">
      <PxButton
        frame="ghostbutton"
        class="text-muted-foreground"
        title="Expand"
        @click.stop="store.expandCall()"
      >
        <PxIcon name="maximize-2" />
      </PxButton>
      <PxButton
        frame="ghostbutton"
        :class="store.isMuted ? 'text-destructive' : 'text-muted-foreground'"
        @click.stop="toggleMute"
      >
        <PxIcon name="mic-off" v-if="store.isMuted" />
        <PxIcon name="mic" v-else />
      </PxButton>
      <PxButton
        frame="ghostbutton"
        class="text-destructive"
        @click.stop="hangUp"
      >
        <PxIcon name="phone-off" />
      </PxButton>
    </div>
  </div>
</template>
