<script setup lang="ts">
import { computed, reactive, ref, watch } from 'vue';
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogDescription } from '@/components/ui/dialog';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible';
import PxButton from '@/components/pixel/PxButton.vue';
import PxIcon from '@/components/pixel/PxIcon.vue';
import RequestRow from '@/components/space/RequestRow.vue';
import { useAppStore, type UnlockRequest } from '@/stores/app';

const open = defineModel<boolean>('open', { default: false });
const props = defineProps<{ spaceId: string }>();

const store = useAppStore();
const sending = ref<string | null>(null);
const error = ref<string | null>(null);
const collapsed = reactive<Record<string, boolean>>({});

const groups = computed(() => {
  const byRoom = new Map<string, UnlockRequest[]>();
  for (const request of store.unlockRequestsFor(props.spaceId)) {
    const list = byRoom.get(request.room_id) ?? [];
    list.push(request);
    byRoom.set(request.room_id, list);
  }
  const rooms = store.roomsFor(props.spaceId);
  return Array.from(byRoom, ([roomId, requests]) => ({
    roomId,
    name: rooms.find((r) => r.id === roomId)?.name ?? roomId.slice(0, 8),
    requests,
  }));
});

watch(open, (isOpen) => {
  if (isOpen) {
    error.value = null;
    void store.loadUnlockRequests(props.spaceId);
  }
});

function ago(ms: number) {
  const minutes = Math.floor((Date.now() - ms) / 60000);
  if (minutes < 1) return 'just now';
  if (minutes < 60) return `${minutes} min ago`;
  return `${Math.floor(minutes / 60)} h ago`;
}

async function share(key: string, requests: string[]) {
  if (sending.value) return;
  error.value = null;
  sending.value = key;
  try {
    await store.shareUnlock(props.spaceId, requests);
  } catch (e) {
    error.value = String(e);
  } finally {
    sending.value = null;
  }
}
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent class="sm:max-w-md">
      <DialogHeader>
        <DialogTitle>Unlock requests</DialogTitle>
        <DialogDescription>
          These devices want to reopen a private room's history. Only share if you're sure the request is theirs.
        </DialogDescription>
      </DialogHeader>

      <div class="flex max-h-[60vh] min-w-0 flex-col gap-3 overflow-y-auto">
        <Collapsible
          v-for="group in groups"
          :key="group.roomId"
          :open="!collapsed[group.roomId]"
          @update:open="(value) => (collapsed[group.roomId] = !value)"
        >
          <div class="flex items-center justify-between gap-2 pb-2">
            <CollapsibleTrigger class="flex min-w-0 items-center gap-1.5 text-sm font-semibold text-title">
              <PxIcon name="lock" class="shrink-0 text-muted-foreground" />
              <span class="truncate">{{ group.name }}</span>
              <PxIcon name="chevron-down" class="shrink-0 transition-transform" :class="{ 'rotate-180': !collapsed[group.roomId] }" />
            </CollapsibleTrigger>
            <PxButton
              class="shrink-0"
              :disabled="sending !== null"
              @click="share(group.roomId, group.requests.map((r) => r.request))"
            >
              {{ sending === group.roomId ? 'Sharing...' : 'Share all' }}
            </PxButton>
          </div>
          <CollapsibleContent class="flex flex-col gap-2 pl-2">
            <RequestRow
              v-for="request in group.requests"
              :key="request.request"
              :name="request.display_name || request.device.slice(0, 8)"
              label="Share"
              busy-label="Sharing..."
              :busy="sending === request.request"
              :disabled="sending !== null"
              @act="share(request.request, [request.request])"
            >
              <div class="text-xs text-muted-foreground">
                <span class="font-mono">{{ request.device.slice(0, 8) }}</span> · {{ ago(request.received_at) }}
              </div>
            </RequestRow>
          </CollapsibleContent>
        </Collapsible>
        <p v-if="groups.length === 0" class="text-sm text-muted-foreground">No pending requests.</p>
        <p v-if="error" class="text-sm text-destructive">{{ error }}</p>
      </div>
    </DialogContent>
  </Dialog>
</template>
