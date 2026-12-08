<script setup lang="ts">
import { ref, watch } from 'vue';
import { Dialog, DialogContent, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { Checkbox } from '@/components/ui/checkbox';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { useAppStore } from '@/stores/app';

const open = defineModel<boolean>('open', { default: false });
const props = defineProps<{ spaceId: string }>();
const store = useAppStore();

// Replace with your real options
const options = [
  { value: 'members', label: 'Members only' },
  { value: 'admins', label: 'Admins only' },
  { value: 'invite', label: 'Invite only' },
];

const channelName = ref('');
const isPrivate = ref(false);
const selectedOption = ref<string | undefined>(undefined);
const creating = ref(false);
const error = ref<string | null>(null);

// Clear the selection when the checkbox is unticked
watch(isPrivate, (checked) => {
  if (!checked) selectedOption.value = undefined;
});

function reset() {
  channelName.value = '';
  isPrivate.value = false;
  selectedOption.value = undefined;
}

async function handleCreate() {
  error.value = null;
  if (!channelName.value.trim()) {
    error.value = 'Channel name is required.';
    return;
  }
  if (isPrivate.value && !selectedOption.value) {
    error.value = 'Please choose an option.';
    return;
  }
  creating.value = true;
  try {
    // Adjust to match your store's signature
    await store.createChannel(props.spaceId, channelName.value.trim(), {
      isPrivate: isPrivate.value,
      option: selectedOption.value,
    });
    reset();
    open.value = false;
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
        <DialogTitle>Create a Channel</DialogTitle>
      </DialogHeader>
      <div class="space-y-4 pt-2">
        <div class="space-y-2">
          <Label for="channel-name">Channel Name</Label>
          <Input
            id="channel-name"
            v-model="channelName"
            placeholder="general"
            @keyup.enter="handleCreate"
          />
        </div>

        <div class="flex items-center gap-2">
          <Checkbox id="private" v-model="isPrivate" />
          <Label for="private" class="cursor-pointer">Private channel</Label>
        </div>

        <div v-if="isPrivate" class="space-y-2">
          <Label for="private-option">Who can access?</Label>
          <Select v-model="selectedOption">
            <SelectTrigger id="private-option" class="w-full">
              <SelectValue placeholder="Select an option" />
            </SelectTrigger>
            <SelectContent>
              <SelectItem v-for="opt in options" :key="opt.value" :value="opt.value">
                {{ opt.label }}
              </SelectItem>
            </SelectContent>
          </Select>
        </div>

        <p v-if="error" class="text-sm text-destructive">{{ error }}</p>
        <Button class="w-full" :disabled="creating" @click="handleCreate">
          {{ creating ? 'Creating...' : 'Create Channel' }}
        </Button>
      </div>
    </DialogContent>
  </Dialog>
</template>
