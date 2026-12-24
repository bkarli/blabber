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
import PxIcon from '@/components/pixel/PxIcon.vue';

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

const MAX_SHAREHOLDERS = 16;
const encrypted = computed(() => store.isEncrypted(props.spaceId));
const myDevice = computed(() => store.spaceById(props.spaceId)?.device ?? null);
const picked = ref<string[]>([]);
const k = ref(1);
const kEdited = ref(false);

const shareholderCandidates = computed(() =>
  store.membersFor(props.spaceId).filter((m) => !m.is_relay)
);
const n = computed(() => picked.value.length);
const excludesMe = computed(() => !!myDevice.value && !picked.value.includes(myDevice.value));

function toggleShareholder(authorId: string, checked: boolean) {
  picked.value = checked
    ? [...picked.value, authorId]
    : picked.value.filter((id) => id !== authorId);
}

function stepK(delta: number) {
  kEdited.value = true;
  k.value = Math.min(Math.max(k.value + delta, 1), Math.max(n.value, 1));
}

watch(n, (count) => {
  k.value = kEdited.value ? Math.min(Math.max(k.value, 1), Math.max(count, 1)) : Math.floor(count / 2) + 1;
});

// everyone except relays and yourself
const members = computed(() =>
  store.membersFor(props.spaceId).filter((m) => !m.is_relay && !m.is_me)
);

const filteredMembers = computed(() => {
  const q = memberSearch.value.trim().toLowerCase();
  return q
    ? members.value.filter((m) => m.display_name.toLowerCase().includes(q))
    : members.value;
});

watch(isPrivate, (checked) => {
  if (!checked) {
    selectedMemberIds.value = [];
    memberSearch.value = '';
  }
  picked.value = checked && myDevice.value ? [myDevice.value] : [];
  kEdited.value = false;
  k.value = Math.floor(picked.value.length / 2) + 1;
});

function reset() {
  roomName.value = '';
  isPrivate.value = false;
  selectedMemberIds.value = [];
  memberSearch.value = '';
  picked.value = [];
  kEdited.value = false;
}

async function createPrivate(name: string) {
  if (n.value === 0) {
    error.value = 'Pick at least one device.';
    return;
  }
  creating.value = true;
  try {
    const room = await store.createArchiveRoom(props.spaceId, name, k.value, picked.value);
    reset();
    open.value = false;
    if (room) router.push({ name: 'room', params: { spaceId: props.spaceId, roomId: room.id } });
  } catch (e) {
    error.value = String(e);
  } finally {
    creating.value = false;
  }
}

async function handleCreate() {
  if (creating.value) return;
  error.value = null;
  if (!roomName.value.trim()) {
    error.value = 'Room name is required.';
    return;
  }
  if (isPrivate.value && encrypted.value) {
    await createPrivate(roomName.value.trim());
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

        <div v-if="isPrivate && encrypted" class="space-y-2">
          <div class="flex items-center justify-between">
            <Label>Who can access?</Label>
            <span class="text-xs text-muted-foreground">{{ n }} selected</span>
          </div>
          <div v-bind="frameAttrs('text')" :style="frameStyle('text')" class="px-frame flex max-h-48 flex-col gap-0.5 overflow-y-auto">
            <label
              v-for="m in shareholderCandidates"
              :key="m.author_id"
              v-bind="frameAttrs('ghostrow')"
              :style="frameStyle('ghostrow')"
              class="px-frame flex cursor-pointer items-center gap-2 text-sm"
            >
              <Checkbox
                :model-value="picked.includes(m.author_id)"
                :disabled="!picked.includes(m.author_id) && n >= MAX_SHAREHOLDERS"
                @update:model-value="(checked) => toggleShareholder(m.author_id, checked === true)"
              />
              <span class="truncate">{{ m.display_name }}</span>
              <span class="ml-auto font-mono text-xs text-muted-foreground">{{ m.author_id.slice(0, 8) }}</span>
            </label>
          </div>
          <div v-if="n > 0" class="flex items-center justify-between gap-2">
            <Label>Needed to reopen</Label>
            <div class="flex items-center gap-1">
              <PxButton frame="ghostbutton" :disabled="k <= 1" title="Fewer" @click="stepK(-1)">
                <PxIcon name="minus" />
              </PxButton>
              <span class="w-12 text-center text-sm">{{ k }} of {{ n }}</span>
              <PxButton frame="ghostbutton" :disabled="k >= n" title="More" @click="stepK(1)">
                <PxIcon name="plus" />
              </PxButton>
            </div>
          </div>
          <p v-if="n > 0" class="text-xs text-muted-foreground">
            Only the devices you choose can read the room. Other devices of the same people can't, and no one can be added
            later. Its history reopens after a restart only when {{ k }} of them confirm. If too many of these devices are
            lost, the history is gone.
          </p>
          <p v-if="n > 0 && k === 1" class="text-xs text-muted-foreground">Any one of them can reopen the history alone because k = 1.</p>
          <p v-if="excludesMe" class="text-xs text-destructive">You won't be able to read this room.</p>
        </div>

        <div v-else-if="isPrivate" class="space-y-2">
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
