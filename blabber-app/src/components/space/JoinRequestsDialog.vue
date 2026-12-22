<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogDescription } from '@/components/ui/dialog';
import PxButton from '@/components/pixel/PxButton.vue';
import { useAppStore, type JoinRequest } from '@/stores/app';

const open = defineModel<boolean>('open', { default: false });
const props = defineProps<{ spaceId: string }>();

const store = useAppStore();
const requests = computed(() => store.joinRequestsFor(props.spaceId));
const admitting = ref<string | null>(null);
const error = ref<string | null>(null);

watch(open, (isOpen) => {
  if (isOpen) {
    error.value = null;
    void store.loadJoinRequests(props.spaceId);
  }
});

async function admit(request: JoinRequest) {
  error.value = null;
  admitting.value = request.device;
  try {
    await store.admit(props.spaceId, request);
  } catch (e) {
    error.value = String(e);
  } finally {
    admitting.value = null;
  }
}
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent class="sm:max-w-md">
      <DialogHeader>
        <DialogTitle>Join requests</DialogTitle>
        <DialogDescription>
          Every device asks to join on its own. Admit only devices you recognise: compare the endpoint id with the one
          the person sees in their settings.
        </DialogDescription>
      </DialogHeader>

      <div class="flex max-h-[60vh] min-w-0 flex-col gap-2 overflow-y-auto">
        <div
          v-for="request in requests"
          :key="request.device"
          class="flex items-center justify-between gap-3 px-line-b pb-2"
        >
          <div class="min-w-0 flex-1">
            <div class="truncate text-name">{{ request.display_name }}</div>
            <div class="font-mono text-xs break-all text-muted-foreground">
              {{ request.endpoint_id }}
            </div>
            <div v-if="request.known_identity" class="text-xs text-muted-foreground">
              Another device of a current member
            </div>
          </div>
          <PxButton class="shrink-0" :disabled="admitting !== null" @click="admit(request)">
            {{ admitting === request.device ? 'Admitting...' : 'Admit' }}
          </PxButton>
        </div>
        <p v-if="requests.length === 0" class="text-sm text-muted-foreground">No pending requests.</p>
        <p v-if="error" class="text-sm text-destructive">{{ error }}</p>
      </div>
    </DialogContent>
  </Dialog>
</template>
