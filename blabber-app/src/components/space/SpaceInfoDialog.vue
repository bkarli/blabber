<script setup lang="ts">
import { computed } from 'vue';
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogDescription } from '@/components/ui/dialog';
import { useAppStore } from '@/stores/app';

const open = defineModel<boolean>('open', { default: false });
const props = defineProps<{ spaceId: string }>();
const store = useAppStore();

const space = computed(() => store.spaces.find((s) => s.id === props.spaceId));
const encrypted = computed(() => store.isEncrypted(props.spaceId));
const members = computed(() => store.membersFor(props.spaceId));
const people = computed(() => members.value.filter((m) => !m.is_relay).length);
const rootNodes = computed(() => members.value.filter((m) => m.is_relay).length);
const admin = computed(() => {
  const id = space.value?.admin;
  return id ? store.displayNameFor(props.spaceId, id) : null;
});
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent class="sm:max-w-md">
      <DialogHeader>
        <DialogTitle>{{ space?.name ?? 'Space' }}</DialogTitle>
        <DialogDescription>{{ encrypted ? 'Encrypted space' : 'Legacy encryption space' }}</DialogDescription>
      </DialogHeader>
      <div class="space-y-3 pt-2 text-sm">
        <p v-if="encrypted" class="text-muted-foreground">
          Every device is admitted by the admin. Messages are encrypted for the current members only: a removed
          device can't read what comes after, and a newcomer can't read what came before.
        </p>
        <p v-else class="text-muted-foreground">
          All members share one space key. Anyone holding an invite can read the whole history, and everyone who ever
          had the key keeps it.
        </p>
        <p v-if="store.isPending(spaceId)" class="text-muted-foreground">
          This device is waiting for the admin to admit it.
        </p>
        <dl class="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
          <template v-if="admin">
            <dt class="text-muted-foreground">Admin</dt>
            <dd class="truncate">{{ admin }}</dd>
          </template>
          <dt class="text-muted-foreground">Members</dt>
          <dd>{{ people }}<template v-if="rootNodes"> · {{ rootNodes }} root node{{ rootNodes === 1 ? '' : 's' }}</template></dd>
        </dl>
      </div>
    </DialogContent>
  </Dialog>
</template>
