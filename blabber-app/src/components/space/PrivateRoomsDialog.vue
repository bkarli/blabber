<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogDescription } from '@/components/ui/dialog';
import PxButton from '@/components/pixel/PxButton.vue';
import PxIcon from '@/components/pixel/PxIcon.vue';
import { useAppStore } from '@/stores/app';

const open = defineModel<boolean>('open', { default: false });
const props = defineProps<{ spaceId: string; roomId?: string }>();

const store = useAppStore();
const rooms = computed(() => store.removableArchivesFor(props.spaceId));
const confirming = ref<string | null>(null);
const removing = ref(false);
const error = ref<string | null>(null);

const confirmingName = computed(() => {
  const id = confirming.value;
  if (!id) return '';
  return (
    rooms.value.find((r) => r.id === id)?.name ??
    store.roomsFor(props.spaceId).find((r) => r.id === id)?.name ??
    ''
  );
});

watch(open, (isOpen) => {
  if (isOpen) {
    error.value = null;
    confirming.value = props.roomId ?? null;
  }
});

function cancel() {
  error.value = null;
  if (props.roomId) {
    open.value = false;
  } else {
    confirming.value = null;
  }
}

async function remove() {
  const id = confirming.value;
  if (!id || removing.value) return;
  error.value = null;
  removing.value = true;
  try {
    await store.removeArchiveRoom(props.spaceId, id);
    confirming.value = null;
    if (props.roomId || rooms.value.length === 0) open.value = false;
  } catch (e) {
    error.value = String(e);
  } finally {
    removing.value = false;
  }
}
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent class="sm:max-w-md">
      <DialogHeader>
        <DialogTitle>{{ confirming ? confirmingName : 'Private rooms' }}</DialogTitle>
        <DialogDescription v-if="confirming">
          Every device deletes this room and its history. This can't be undone.
        </DialogDescription>
        <DialogDescription v-else>Removing a private room deletes it and its history on every device.</DialogDescription>
      </DialogHeader>

      <div v-if="confirming" class="flex justify-end gap-2">
        <PxButton :disabled="removing" @click="cancel">Cancel</PxButton>
        <PxButton class="text-destructive" :disabled="removing" @click="remove">
          {{ removing ? 'Removing...' : 'Remove' }}
        </PxButton>
      </div>

      <div v-else class="flex max-h-[60vh] min-w-0 flex-col gap-2 overflow-y-auto">
        <div
          v-for="room in rooms"
          :key="room.id"
          class="flex items-center justify-between gap-3 px-line-b pb-2"
        >
          <span class="flex min-w-0 items-center gap-1.5">
            <PxIcon name="lock" class="shrink-0 text-muted-foreground" />
            <span class="truncate text-title-name">{{ room.name }}</span>
          </span>
          <PxButton class="shrink-0 text-destructive" @click="confirming = room.id">Remove</PxButton>
        </div>
        <p v-if="rooms.length === 0" class="text-sm text-muted-foreground">No private rooms.</p>
      </div>

      <p v-if="error" class="text-sm text-destructive">{{ error }}</p>
    </DialogContent>
  </Dialog>
</template>
