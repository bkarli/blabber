<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { Dialog, DialogContent, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import PxButton from '@/components/pixel/PxButton.vue';
import PxTextField from '@/components/pixel/PxTextField.vue';
import { frameAttrs, frameStyle } from '@/lib/pixel-ui';
import { Label } from '@/components/ui/label';
import { Checkbox } from '@/components/ui/checkbox';
import { useAppStore } from '@/stores/app';
import { useRouter } from 'vue-router';

const open = defineModel<boolean>('open', { default: false });
const props = defineProps<{ spaceId: string }>();

const store = useAppStore();
const router = useRouter();

const roomName = ref('');
const isPrivate = ref(false);
const selectedMemberIds = ref<string[]>([]);
const memberSearch = ref('');

function toggleMember(authorId: string, checked: boolean) {
  selectedMemberIds.value = checked
    ? [...selectedMemberIds.value, authorId]
    : selectedMemberIds.value.filter((id) => id !== authorId);
}
const creating = ref(false);
const error = ref<string | null>(null);

// everyone except relays and yourself
const members = computed(() => {
  const me = store.myAuthorIdFor(props.spaceId);
  return store
    .membersFor(props.spaceId)
    .filter((m) => !m.is_relay && m.author_id !== me);
});

const filteredMembers = computed(() => {
  const q = memberSearch.value.trim().toLowerCase();
  return q
    ? members.value.filter((m) => m.display_name.toLowerCase().includes(q))
    : members.value;
});

watch(open, (isOpen) => {
  if (isOpen) store.loadMembers(props.spaceId).catch((e) => console.error(e));
});

watch(isPrivate, (checked) => {
  if (!checked) {
    selectedMemberIds.value = [];
    memberSearch.value = '';
  }
});

function reset() {
  roomName.value = '';
  isPrivate.value = false;
  selectedMemberIds.value = [];
  memberSearch.value = '';
}

async function handleCreate() {
  error.value = null;
  if (!roomName.value.trim()) {
    error.value = 'Room name is required.';
    return;
  }
  if (isPrivate.value && selectedMemberIds.value.length === 0) {
    error.value = 'Select at least one person.';
    return;
  }
  creating.value = true;
  try {
    const room = await store.createRoom(props.spaceId, roomName.value.trim());
    reset();
    open.value = false;
    router.push({ name: 'room', params: { spaceId: props.spaceId, roomId: room.id } });
  } catch (e) {
    error.value = String(e);
  } finally {
    creating.value = false;
  }
}
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent class="sm:max-w-sm">
      <DialogHeader>
        <DialogTitle>Create a room</DialogTitle>
      </DialogHeader>

      <div class="space-y-4 pt-2">
        <div class="space-y-2">
          <Label for="room-name">Room name</Label>
          <PxTextField
            id="room-name"
            v-model="roomName"
            placeholder="general"
            @keyup.enter="handleCreate"
          />
        </div>

        <div class="flex items-center gap-2">
          <Checkbox id="room-private" v-model="isPrivate" />
          <Label for="room-private" class="cursor-pointer">Private room</Label>
        </div>

        <div v-if="isPrivate" class="space-y-2">
          <div class="flex items-center justify-between">
            <Label>Who can access?</Label>
            <span class="text-xs text-muted-foreground">
              {{ selectedMemberIds.length }} selected
            </span>
          </div>
          <PxTextField v-model="memberSearch" placeholder="Search people..." />
          <div v-bind="frameAttrs('text')" :style="frameStyle('text')" class="px-frame flex max-h-48 flex-col gap-0.5 overflow-y-auto">
            <label
              v-for="m in filteredMembers"
              :key="m.author_id"
              v-bind="frameAttrs('ghostrow')"
              :style="frameStyle('ghostrow')"
              class="px-frame flex cursor-pointer items-center gap-2 text-sm"
            >
              <Checkbox
                :model-value="selectedMemberIds.includes(m.author_id)"
                @update:model-value="(checked) => toggleMember(m.author_id, checked === true)"
              />
              {{ m.display_name }}
            </label>
            <p
              v-if="filteredMembers.length === 0"
              class="px-2 py-1.5 text-sm text-muted-foreground"
            >
              No people found.
            </p>
          </div>
        </div>

        <p v-if="error" class="text-sm text-destructive">{{ error }}</p>
        <PxButton class="w-full" :disabled="creating" @click="handleCreate">
          {{ creating ? 'Creating...' : 'Create Room' }}
        </PxButton>
      </div>
    </DialogContent>
  </Dialog>
</template>
