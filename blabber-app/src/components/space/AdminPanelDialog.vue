<script setup lang="ts">
import { computed } from 'vue';
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogDescription } from '@/components/ui/dialog';
import PxButton from '@/components/pixel/PxButton.vue';
import PxIcon from '@/components/pixel/PxIcon.vue';
import { useAppStore } from '@/stores/app';

export type AdminAction = 'requests' | 'relay' | 'private';

const open = defineModel<boolean>('open', { default: false });
const props = defineProps<{ spaceId: string }>();
const emit = defineEmits<{ pick: [action: AdminAction] }>();
const store = useAppStore();

const requestCount = computed(() => store.joinRequestsFor(props.spaceId).length);
const canRemovePrivate = computed(() => store.removableArchivesFor(props.spaceId).length > 0);

function pick(action: AdminAction) {
  open.value = false;
  emit('pick', action);
}
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent class="sm:max-w-sm">
      <DialogHeader>
        <DialogTitle class="flex items-center gap-2 text-title-admin">
          <PxIcon name="crown" />
          Admin
        </DialogTitle>
        <DialogDescription>Only you can do these as the space's admin.</DialogDescription>
      </DialogHeader>
      <div class="flex flex-col gap-0.5">
        <PxButton
          frame="ghostrow"
          class="w-full justify-start font-normal text-muted-foreground hover:text-foreground"
          :class="{ 'text-primary': requestCount > 0 }"
          @click="pick('requests')"
        >
          <PxIcon name="user-plus" />
          <span class="truncate">Join requests</span>
          <span v-if="requestCount > 0" class="ml-auto text-xs">{{ requestCount }}</span>
        </PxButton>
        <PxButton
          frame="ghostrow"
          class="w-full justify-start font-normal text-muted-foreground hover:text-foreground"
          @click="pick('relay')"
        >
          <PxIcon name="server" />
          <span class="truncate">Add a root node</span>
        </PxButton>
        <PxButton
          v-if="canRemovePrivate"
          frame="ghostrow"
          class="w-full justify-start font-normal text-muted-foreground hover:text-destructive"
          @click="pick('private')"
        >
          <PxIcon name="trash-2" />
          <span class="truncate">Remove private rooms</span>
        </PxButton>
      </div>
    </DialogContent>
  </Dialog>
</template>
