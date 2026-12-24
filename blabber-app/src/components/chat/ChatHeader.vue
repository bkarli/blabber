<script setup lang="ts">
import { computed, ref } from 'vue';
import PxButton from '@/components/pixel/PxButton.vue';
import { useAppStore } from '@/stores/app';
import PxIcon from '@/components/pixel/PxIcon.vue';
import PrivateRoomsDialog from '@/components/space/PrivateRoomsDialog.vue';
import { archiveStatusText, unreopenableText } from '@/lib/archive';

const props = defineProps<{ spaceId: string; roomId: string }>();
const emit = defineEmits<{ 'toggle-members': [] }>();

const store = useAppStore();

const room = computed(() =>
  store.roomsFor(props.spaceId).find((r) => r.id === props.roomId)
);
const archive = computed(() => store.archiveFor(props.roomId));
const statusText = computed(() => (archive.value ? archiveStatusText(archive.value.status) : null));
const warning = computed(() => (archive.value ? unreopenableText(archive.value) : null));
const statusIcon = computed(() => {
  const state = archive.value?.status.state;
  if (state === 'setting_up' || state === 'unlocking') return 'hourglass';
  if (state === 'failed') return 'triangle-alert';
  return null;
});
const details = computed(() => {
  const view = archive.value;
  if (!view) return '';
  const lines = [archiveStatusText(view.status)];
  if (view.fingerprint) lines.push(`Fingerprint: ${view.fingerprint}`);
  lines.push(`Members: ${view.shareholders.map((device) => store.displayNameFor(props.spaceId, device)).join(', ')}`);
  if (view.status.state === 'unlocking') lines.push('Requests expire after 24 hours, lock and unlock to ask again.');
  return lines.join('\n');
});
const action = computed(() => {
  const state = archive.value?.status.state;
  if (state === 'locked') return 'unlock';
  if (state === 'unlocking' || state === 'unlocked') return 'lock';
  return null;
});
const canRemove = computed(() => !!archive.value && store.isAdmin(props.spaceId));

const busy = ref(false);
const error = ref<string | null>(null);
const removeOpen = ref(false);

async function toggleLock() {
  if (busy.value) return;
  error.value = null;
  busy.value = true;
  try {
    if (action.value === 'unlock') {
      await store.requestUnlock(props.spaceId, props.roomId);
    } else {
      await store.lockArchive(props.spaceId, props.roomId);
    }
  } catch (e) {
    error.value = String(e);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="flex h-12 shrink-0 items-center justify-between gap-2 px-line-b px-4">
    <div class="flex items-center gap-2 min-w-0">
      <PxIcon :name="archive ? 'lock' : 'hash'" class="shrink-0 text-muted-foreground" />
      <span class="truncate font-semibold text-title-name">{{ room?.name ?? 'Room' }}</span>
      <span v-if="statusText" class="flex min-w-0 items-center gap-1 text-xs text-muted-foreground" :title="details">
        <PxIcon v-if="statusIcon" :name="statusIcon" class="shrink-0" :class="{ 'text-destructive': statusIcon === 'triangle-alert' }" />
        <span class="truncate">{{ statusText }}</span>
      </span>
      <span v-if="warning" class="flex min-w-0 items-center gap-1 text-xs text-destructive" :title="warning">
        <PxIcon name="triangle-alert" class="shrink-0" />
        <span class="truncate">{{ warning }}</span>
      </span>
      <span v-if="error" class="truncate text-xs text-destructive" :title="error">{{ error }}</span>
    </div>
    <div class="flex shrink-0 items-center gap-1">
      <PxButton
        v-if="action"
        frame="ghostbutton"
        class="text-muted-foreground hover:text-foreground"
        :title="`${action === 'unlock' ? 'Unlock' : 'Lock'}\n${details}`"
        :disabled="busy"
        @click="toggleLock"
      >
        <PxIcon :name="action === 'unlock' ? 'lock-open' : 'lock'" />
      </PxButton>
      <PxButton
        v-if="canRemove"
        frame="ghostbutton"
        class="text-muted-foreground hover:text-destructive"
        title="Remove private room"
        @click="removeOpen = true"
      >
        <PxIcon name="trash-2" />
      </PxButton>
      <PxButton
        frame="ghostbutton"
        class="text-muted-foreground hover:text-foreground"
        @click="emit('toggle-members')"
      >
        <PxIcon name="users" />
      </PxButton>
    </div>
    <PrivateRoomsDialog v-if="canRemove" v-model:open="removeOpen" :space-id="spaceId" :room-id="roomId" />
  </div>
</template>
