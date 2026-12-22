<script setup lang="ts">
import { ref, watch } from 'vue';
import { useRouter } from 'vue-router';
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogDescription } from '@/components/ui/dialog';
import PxButton from '@/components/pixel/PxButton.vue';
import { useAppStore, type BrokenSpace } from '@/stores/app';

const open = defineModel<boolean>('open', { default: false });
const props = defineProps<{ space: BrokenSpace | null }>();

const store = useAppStore();
const router = useRouter();
const busy = ref(false);
const error = ref<string | null>(null);
const confirmRemove = ref(false);

watch(
  () => props.space?.id,
  () => {
    confirmRemove.value = false;
  },
);

watch(open, (isOpen) => {
  if (isOpen) {
    error.value = null;
    confirmRemove.value = false;
  }
});

async function rejoin() {
  if (!props.space) return;
  error.value = null;
  busy.value = true;
  try {
    const info = await store.rejoinBrokenSpace(props.space.id);
    open.value = false;
    router.push({ name: 'space', params: { spaceId: info.id } });
  } catch (e) {
    error.value = String(e);
  } finally {
    busy.value = false;
  }
}

async function remove() {
  if (!props.space) return;
  if (props.space.admin && !confirmRemove.value) {
    confirmRemove.value = true;
    return;
  }
  error.value = null;
  busy.value = true;
  try {
    await store.removeBrokenSpace(props.space.id);
    open.value = false;
  } catch (e) {
    error.value = String(e);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent class="sm:max-w-md">
      <DialogHeader>
        <DialogTitle>"{{ space?.name }}" can't be opened</DialogTitle>
        <DialogDescription>
          The space could not be loaded on this device. If its encryption state is missing or older than what the space
          has seen from this device (for example after restoring a backup), using it again would weaken the encryption,
          so it stays closed. If the error below is a temporary problem such as a full disk, logging in again may be
          enough.
        </DialogDescription>
      </DialogHeader>
      <p class="break-all font-mono text-xs text-muted-foreground">{{ space?.error }}</p>
      <p v-if="space?.admin" class="text-sm text-destructive">
        This device is the space's admin. No other device can admit or remove members, so rejoining is not possible.
        Removing the space from this device leaves the space without an admin for good.
      </p>
      <p v-else class="text-sm text-muted-foreground">
        Rejoin asks the admin to admit this device again as a new device; messages from before are not on this device
        afterwards. Remove deletes the space from this device.
      </p>
      <p class="text-sm text-muted-foreground">
        If the space still works on another device restored from the same backup, removing or rejoining it here also
        removes it there, because both use the same device key.
      </p>
      <p v-if="error" class="text-sm text-destructive">{{ error }}</p>
      <div class="flex justify-end gap-2">
        <PxButton frame="ghostbutton" class="text-destructive" :disabled="busy" @click="remove">
          {{ confirmRemove ? 'Remove for good' : 'Remove' }}
        </PxButton>
        <PxButton v-if="!space?.admin" :disabled="busy" @click="rejoin">{{ busy ? 'Working...' : 'Rejoin' }}</PxButton>
      </div>
    </DialogContent>
  </Dialog>
</template>
