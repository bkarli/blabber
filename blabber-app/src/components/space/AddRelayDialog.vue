<script setup lang="ts">
import { ref, watch } from 'vue';
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogDescription } from '@/components/ui/dialog';
import PxButton from '@/components/pixel/PxButton.vue';
import PxTextField from '@/components/pixel/PxTextField.vue';
import { Label } from '@/components/ui/label';
import { useAppStore } from '@/stores/app';

const open = defineModel<boolean>('open', { default: false });
const props = defineProps<{ spaceId: string }>();
const store = useAppStore();

const endpoint = ref('');
const name = ref('');
const busy = ref(false);
const error = ref<string | null>(null);
const approved = ref(false);
const copied = ref(false);

watch(open, (isOpen) => {
  if (isOpen) {
    endpoint.value = '';
    name.value = '';
    error.value = null;
    approved.value = false;
    copied.value = false;
  }
});

async function approve() {
  if (busy.value || approved.value) return;
  error.value = null;
  if (!endpoint.value.trim() || !name.value.trim()) {
    error.value = 'Enter the root node\'s endpoint id and a name.';
    return;
  }
  busy.value = true;
  try {
    await store.approveRelay(props.spaceId, endpoint.value.trim(), name.value.trim());
    approved.value = true;
  } catch (e) {
    error.value = String(e);
    return;
  } finally {
    busy.value = false;
  }
  await copyInvite();
}

async function copyInvite() {
  error.value = null;
  try {
    const ticket = await store.getRelayInvite(props.spaceId);
    await navigator.clipboard.writeText(ticket);
    copied.value = true;
  } catch (e) {
    error.value = String(e);
  }
}
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent class="sm:max-w-md">
      <DialogHeader>
        <DialogTitle>Add a root node</DialogTitle>
        <DialogDescription>
          A root node keeps the space's encrypted data so members can sync while others are offline. It can't read
          anything. blabber-root prints its endpoint id when it starts.
        </DialogDescription>
      </DialogHeader>
      <div class="space-y-4 pt-2">
        <div class="space-y-2">
          <Label for="relay-endpoint">Endpoint id</Label>
          <PxTextField id="relay-endpoint" v-model="endpoint" placeholder="endpoint id of the root node" />
        </div>
        <div class="space-y-2">
          <Label for="relay-name">Name</Label>
          <PxTextField id="relay-name" v-model="name" placeholder="home server" @keyup.enter="approve" />
        </div>
        <p v-if="approved || copied" class="text-sm text-muted-foreground">
          <template v-if="approved">Approved.</template>
          <template v-if="copied">The root node invite is on the clipboard: add it to the root node's config.</template>
        </p>
        <p v-if="error" class="text-sm text-destructive">{{ error }}</p>
        <div class="flex justify-end gap-2">
          <PxButton frame="ghostbutton" :disabled="busy" @click="copyInvite">Copy root node invite</PxButton>
          <PxButton v-if="!approved" :disabled="busy" @click="approve">{{ busy ? 'Approving...' : 'Approve and copy invite' }}</PxButton>
        </div>
      </div>
    </DialogContent>
  </Dialog>
</template>
