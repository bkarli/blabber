<script setup lang="ts">
import { ref, watch, nextTick } from 'vue';
import {
  Sheet, SheetContent, SheetHeader, SheetTitle, SheetDescription, SheetFooter, SheetClose,
} from '@/components/ui/sheet';
import {
  AlertDialog, AlertDialogContent, AlertDialogHeader, AlertDialogTitle, AlertDialogDescription,
  AlertDialogFooter, AlertDialogCancel,
} from '@/components/ui/alert-dialog';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { Label } from '@/components/ui/label';
import { Separator } from '@/components/ui/separator';
import PxButton from '@/components/pixel/PxButton.vue';
import { Checkbox } from '@/components/ui/checkbox';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible';
import { api, type AudioDeviceInfo, type SoundEffect, type SoundEffectSetting } from '@/lib/tauri';
import { useAuthStore } from '@/stores/auth';
import PxIcon from '@/components/pixel/PxIcon.vue';

const SOUND_EFFECT_LABELS: Record<Exclude<SoundEffect, 'test'>, string> = {
  'message-send': 'Sending a message',
  'message-receive': 'Receiving a message',
  'call-join': 'Joining a voice channel',
  'call-leave': 'Leaving a voice channel',
  mute: 'Muting your mic',
  unmute: 'Unmuting your mic',
  click: 'play button sound',
};

const soundEffects = ref<SoundEffectSetting[]>([]);
const soundEffectsOpen = ref(false);

const open = defineModel<boolean>('open', { default: false });

const auth = useAuthStore();

const endpointId = ref<string | null>(null);
const loadingEndpointId = ref(false);
const endpointExpanded = ref(false);

const DEFAULT_DEVICE_VALUE = '__default__';

const inputDevices = ref<AudioDeviceInfo[]>([]);
const outputDevices = ref<AudioDeviceInfo[]>([]);
const selectedInput = ref<string>(DEFAULT_DEVICE_VALUE);
const selectedOutput = ref<string>(DEFAULT_DEVICE_VALUE);
const audioError = ref<string | null>(null);
const soundTestError = ref<string | null>(null);
const testingSound = ref(false);

// true while loadAudioDevices() is setting selectedInput/
// selectedOutput, so those watchers below don't re-send the value we just loaded
let suppressDeviceWatch = false;

const confirmDeleteOpen = ref(false);
const deleting = ref(false);
const deleteError = ref<string | null>(null);

async function loadEndpointId() {
  loadingEndpointId.value = true;
  try {
    endpointId.value = await api.myEndpointId();
  } catch (e) {
    endpointId.value = null;
  } finally {
    loadingEndpointId.value = false;
  }
}

async function loadAudioDevices() {
  audioError.value = null;
  suppressDeviceWatch = true;
  try {
    const devices = await api.listAudioDevices();
    inputDevices.value = devices.inputs;
    outputDevices.value = devices.outputs;
    selectedInput.value = devices.selected_input ?? DEFAULT_DEVICE_VALUE;
    selectedOutput.value = devices.selected_output ?? DEFAULT_DEVICE_VALUE;
  } catch (e) {
    audioError.value = 'Failed to load audio devices.';
  }
  await nextTick();
  suppressDeviceWatch = false;
}

async function loadSoundEffects() {
  try {
    soundEffects.value = await api.soundEffects();
  } catch (e) {
    audioError.value = 'Failed to load sound effects.';
  }
}

async function setSoundEffectEnabled(effect: SoundEffect, enabled: boolean) {
  try {
    soundEffects.value = await api.setSoundEffectEnabled(effect, enabled);
  } catch (e) {
    audioError.value = 'Failed to change sound effect.';
  }
}

watch(open, (isOpen) => {
  if (isOpen) {
    loadEndpointId();
    loadAudioDevices();
    loadSoundEffects();
  }
});

watch(selectedInput, async (name) => {
  if (suppressDeviceWatch) return;
  try {
    await api.setInputDevice(name === DEFAULT_DEVICE_VALUE ? null : name);
  } catch (e) {
    audioError.value = 'Failed to set input device.';
  }
});

watch(selectedOutput, async (name) => {
  if (suppressDeviceWatch) return;
  try {
    await api.setOutputDevice(name === DEFAULT_DEVICE_VALUE ? null : name);
  } catch (e) {
    audioError.value = 'Failed to set output device.';
  }
});

async function testSound() {
  soundTestError.value = null;
  testingSound.value = true;
  try {
    await api.playSoundEffect('test');
  } catch (e) {
    soundTestError.value = String(e);
  } finally {
    testingSound.value = false;
  }
}

async function handleDelete() {
  if (!auth.displayName) return;
  deleteError.value = null;
  deleting.value = true;
  try {
    await auth.deleteIdentity();
    confirmDeleteOpen.value = false;
    open.value = false;
  } catch (e) {
    deleteError.value = String(e);
  } finally {
    deleting.value = false;
  }
}

async function handleLogout(){
  if (!auth.displayName) return;
  try {
    await auth.logout();
    open.value = false;
  } catch (e) {
    deleteError.value = String(e);
  }
}
</script>

<template>
  <Sheet v-model:open="open">
    <SheetContent side="right" class="flex w-full flex-col sm:max-w-md">
      <SheetHeader>
        <SheetTitle>Identity settings</SheetTitle>
        <SheetDescription>Manage your audio devices and identity.</SheetDescription>
      </SheetHeader>

      <div class="flex-1 space-y-6 overflow-y-auto px-4 py-2">
        <div class="space-y-4">
          <h3 class="text-sm font-semibold text-title-audio">Audio</h3>

          <div class="space-y-2">
            <Label class="flex items-center gap-2">
              <PxIcon name="mic" /> Input device
            </Label>
            <Select v-model="selectedInput">
              <SelectTrigger>
                <SelectValue placeholder="Select microphone" />
              </SelectTrigger>
              <SelectContent>
                <SelectItem :value="DEFAULT_DEVICE_VALUE">System default</SelectItem>
                <SelectItem
                  v-for="device in inputDevices"
                  :key="device.name"
                  :value="device.name"
                >
                  {{ device.name }}
                </SelectItem>
              </SelectContent>
            </Select>
          </div>

          <div class="space-y-2">
            <Label class="flex items-center gap-2">
              <PxIcon name="volume-2" /> Output device
            </Label>
            <div class="flex gap-2">
              <Select v-model="selectedOutput">
                <SelectTrigger class="flex-1">
                  <SelectValue placeholder="Select speaker" />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem :value="DEFAULT_DEVICE_VALUE">System default</SelectItem>
                  <SelectItem
                    v-for="device in outputDevices"
                    :key="device.name"
                    :value="device.name"
                  >
                    {{ device.name }}
                  </SelectItem>
                </SelectContent>
              </Select>
              <PxButton frame="ghostbutton" class="self-center" :disabled="testingSound" title="Test sound" @click="testSound">
                <PxIcon name="circle-play" />
              </PxButton>
            </div>
          </div>

          <p v-if="audioError" class="text-sm text-destructive">
            {{ audioError }}
          </p>
          <p v-if="soundTestError" class="text-sm text-destructive">
            {{ soundTestError }}
          </p>
        </div>

        <Separator />

        <Collapsible v-model:open="soundEffectsOpen">
          <CollapsibleTrigger class="flex w-full items-center justify-between text-sm font-semibold text-title-sound">
            Sound Effects
            <PxIcon name="chevron-down" class="transition-transform" :class="{ 'rotate-180': soundEffectsOpen }" />
          </CollapsibleTrigger>
          <CollapsibleContent class="space-y-3 pt-3">
            <div
              v-for="setting in soundEffects"
              :key="setting.effect"
              class="flex items-center justify-between gap-4"
            >
              <Label :for="`sfx-${setting.effect}`">{{ SOUND_EFFECT_LABELS[setting.effect as Exclude<SoundEffect, 'test'>] }}</Label>
              <Checkbox
                :id="`sfx-${setting.effect}`"
                :model-value="setting.enabled"
                @update:model-value="(value) => setSoundEffectEnabled(setting.effect, value === true)"
              />
            </div>
          </CollapsibleContent>
        </Collapsible>

        <Separator />

        <div class="space-y-2">
          <h3 class="text-sm font-semibold text-title-identity">Identity</h3>
          <div class="flex justify-between text-sm">
            <span class="text-muted-foreground">Display name</span>
            <span class="font-medium">{{ auth.displayName }}</span>
          </div>
          <div class="flex justify-between gap-3 text-sm">
            <span class="shrink-0 text-muted-foreground">Endpoint ID</span>
            <button
              type="button"
              class="min-w-0 cursor-pointer text-right font-mono text-xs"
              :class="endpointExpanded ? 'break-all' : 'max-w-55 truncate'"
              :title="endpointExpanded ? 'Click to collapse' : 'Click to show everything'"
              :disabled="!endpointId"
              @click="endpointExpanded = !endpointExpanded"
            >
              {{ loadingEndpointId ? 'Loading...' : (endpointId ?? 'Unavailable') }}
            </button>
          </div>
        </div>

        <Separator />

        <div class="space-y-2">
          <h3 class="text-sm font-semibold text-destructive">Danger Zone</h3>
          <PxButton class="w-full text-destructive" @click="handleLogout()">
            Log Out
          </PxButton>
          <PxButton class="w-full text-destructive" @click="confirmDeleteOpen = true">
            <PxIcon name="trash-2" />
            Delete Identity
          </PxButton>
        </div>
      </div>

      <SheetFooter>
        <SheetClose as-child>
          <PxButton>Close</PxButton>
        </SheetClose>
      </SheetFooter>
    </SheetContent>
  </Sheet>

  <AlertDialog v-model:open="confirmDeleteOpen">
    <AlertDialogContent>
      <AlertDialogHeader>
        <AlertDialogTitle>Delete this identity?</AlertDialogTitle>
        <AlertDialogDescription>
          This will permanently delete "{{ auth.displayName }}" from this device.
          This action cannot be undone, and you will lose access to this identity's
          spaces unless you have another way to rejoin them.
        </AlertDialogDescription>
      </AlertDialogHeader>
      <p v-if="deleteError" class="text-sm text-destructive">{{ deleteError }}</p>
      <AlertDialogFooter>
        <AlertDialogCancel :disabled="deleting">Cancel</AlertDialogCancel>
        <PxButton
          class="text-destructive"
          :disabled="deleting"
          @click="handleDelete"
        >
          {{ deleting ? 'Deleting...' : 'Delete Identity' }}
        </PxButton>
      </AlertDialogFooter>
    </AlertDialogContent>
  </AlertDialog>
</template>
