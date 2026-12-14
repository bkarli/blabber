<script setup lang="ts">
import { computed } from 'vue';
import PxButton from '@/components/pixel/PxButton.vue';
import { useAppStore } from '@/stores/app';
import PxIcon from '@/components/pixel/PxIcon.vue';

const props = defineProps<{ spaceId: string; roomId: string }>();
const emit = defineEmits<{ 'toggle-members': [] }>();

const store = useAppStore();

const room = computed(() =>
  store.roomsFor(props.spaceId).find((r) => r.id === props.roomId)
);
</script>

<template>
  <div class="flex h-12 shrink-0 items-center justify-between px-line-b px-4">
    <div class="flex items-center gap-2 min-w-0">
      <PxIcon name="hash" class="shrink-0 text-muted-foreground" />
      <span class="truncate font-semibold text-title-name">{{ room?.name ?? 'Room' }}</span>
    </div>
    <PxButton
      frame="ghostbutton"
      class="text-muted-foreground hover:text-foreground"
      @click="emit('toggle-members')"
    >
      <PxIcon name="users" />
    </PxButton>
  </div>
</template>
