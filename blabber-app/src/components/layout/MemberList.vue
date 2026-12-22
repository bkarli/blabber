<script setup lang="ts">
import { initials } from '@/lib/utils';
import { frameAttrs, frameStyle } from '@/lib/pixel-ui';
import { computed, ref } from 'vue';
import { ScrollArea } from '@/components/ui/scroll-area';
import { Avatar, AvatarFallback } from '@/components/ui/avatar';
import { useAppStore, type Member } from '@/stores/app';
import PxIcon from '@/components/pixel/PxIcon.vue';
import PxButton from '@/components/pixel/PxButton.vue';
import {
  AlertDialog, AlertDialogContent, AlertDialogHeader, AlertDialogTitle, AlertDialogDescription,
  AlertDialogFooter, AlertDialogCancel, AlertDialogAction,
} from '@/components/ui/alert-dialog';

const props = defineProps<{ spaceId: string }>();
const store = useAppStore();

const members = computed(() =>
  [...store.membersFor(props.spaceId)].sort((a, b) => {
    if (a.is_relay !== b.is_relay) return a.is_relay ? 1 : -1;
    return a.display_name.localeCompare(b.display_name);
  })
);

const humanCount = computed(() => members.value.filter((m) => !m.is_relay).length);
const relayCount = computed(() => members.value.filter((m) => m.is_relay).length);
const isAdmin = computed(() => store.isAdmin(props.spaceId));

const promoting = ref<Member | null>(null);
const promoteBusy = ref(false);
const promoteError = ref<string | null>(null);

function canPromote(member: Member) {
  const device = store.spaces.find((s) => s.id === props.spaceId)?.device;
  return isAdmin.value && !member.is_relay && member.author_id !== device;
}

function askPromote(member: Member) {
  promoteError.value = null;
  promoting.value = member;
}

async function promote() {
  const member = promoting.value;
  if (!member) return;
  promoteError.value = null;
  promoteBusy.value = true;
  try {
    await store.makeAdmin(props.spaceId, member.author_id, false);
    promoting.value = null;
  } catch (e) {
    promoteError.value = String(e);
  } finally {
    promoteBusy.value = false;
  }
}

const removing = ref<Member | null>(null);
const removeBusy = ref(false);
const removeError = ref<string | null>(null);

function canRemove(member: Member) {
  return isAdmin.value && !store.isSpaceAdmin(props.spaceId, member.author_id);
}

function askRemove(member: Member) {
  removeError.value = null;
  removing.value = member;
}

async function remove(allDevices: boolean) {
  const member = removing.value;
  if (!member) return;
  removeError.value = null;
  removeBusy.value = true;
  try {
    if (member.is_relay) {
      await store.removeRelay(props.spaceId, member.endpoint_id);
    } else if (allDevices) {
      await store.removeMember(props.spaceId, member.endpoint_id);
    } else {
      await store.removeDevice(props.spaceId, member.author_id);
    }
    removing.value = null;
  } catch (e) {
    removeError.value = String(e);
  } finally {
    removeBusy.value = false;
  }
}

function statusColor(member: Member) {
  if (!member.online) return 'bg-red-500';
  return member.connection === 'relayed' ? 'bg-orange-500' : 'bg-green-500';
}

function statusTitle(member: Member) {
  if (!member.online) return 'Offline';
  return member.connection === 'relayed'
    ? 'Online - connected via relay (NAT traversal fallback)'
    : 'Online - direct connection';
}
</script>

<template>
  <div v-bind="frameAttrs('segment')" :style="frameStyle('segment')" class="px-frame flex h-full w-60 shrink-0 flex-col">
    <div class="flex h-12 shrink-0 items-center px-line-b px-4">
      <span class="text-xs font-semibold tracking-wide uppercase text-title">
        {{ humanCount }} Members<template v-if="relayCount"> · {{ relayCount }} Relay{{ relayCount > 1 ? 's' : '' }}</template>
      </span>
    </div>

    <ScrollArea class="flex-1 px-2 py-3">
      <div class="flex flex-col gap-0.5">
        <div
          v-for="member in members"
          :key="member.author_id"
          v-bind="frameAttrs('ghostrow')"
          :style="frameStyle('ghostrow')"
          class="px-frame flex items-center gap-2"
        >
          <div v-if="!member.is_relay" class="relative shrink-0">
            <Avatar class="h-8 w-8">
              <AvatarFallback class="text-xs">{{ initials(member.display_name) }}</AvatarFallback>
            </Avatar>
            <span
              class="absolute -bottom-0.5 -right-0.5 h-2.5 w-2.5 rounded-full border-2 border-sidebar"
              :class="statusColor(member)"
              :title="statusTitle(member)"
            />
          </div>
          <div
            v-else
            v-bind="frameAttrs('avatar')"
            :style="frameStyle('avatar')"
            class="px-frame relative flex h-8 w-8 shrink-0 items-center justify-center text-muted-foreground"
            title="Blind relay - can seed this space's data but never decrypt it"
          >
            <PxIcon name="server" />
            <span
              class="absolute -bottom-0.5 -right-0.5 h-2.5 w-2.5 rounded-full border-2 border-sidebar"
              :class="statusColor(member)"
              :title="statusTitle(member)"
            />
          </div>
          <span class="truncate text-sm">
            {{ member.display_name }}
            <span v-if="member.is_me" class="text-muted-foreground">(you)</span>
            <span v-else-if="member.is_relay" class="text-muted-foreground">(relay)</span>
            <span v-if="store.isSpaceAdmin(spaceId, member.author_id)" class="text-muted-foreground">(admin)</span>
          </span>
          <PxButton
            v-if="canPromote(member)"
            frame="ghostbutton"
            class="ml-auto shrink-0 text-muted-foreground hover:text-title"
            :title="`Make ${member.display_name} admin`"
            @click="askPromote(member)"
          >
            <PxIcon name="crown" />
          </PxButton>
          <PxButton
            v-if="canRemove(member)"
            frame="ghostbutton"
            class="shrink-0 text-muted-foreground hover:text-destructive"
            :class="{ 'ml-auto': !canPromote(member) }"
            :title="`Remove ${member.display_name}`"
            @click="askRemove(member)"
          >
            <PxIcon name="trash-2" />
          </PxButton>
        </div>

        <p v-if="members.length === 0" class="px-2 py-1.5 text-sm text-muted-foreground">
          No members yet.
        </p>
      </div>
    </ScrollArea>

    <AlertDialog :open="promoting !== null" @update:open="(value) => { if (!value) promoting = null; }">
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Make {{ promoting?.display_name }} admin?</AlertDialogTitle>
          <AlertDialogDescription>
            This device hands the admin role to that device: from then on only it admits and removes devices, creates
            rooms and channels and approves relays. You stay in the space as a member and can't take the role back.
          </AlertDialogDescription>
        </AlertDialogHeader>
        <p v-if="promoteError" class="text-sm text-destructive">{{ promoteError }}</p>
        <AlertDialogFooter>
          <AlertDialogCancel :disabled="promoteBusy">Cancel</AlertDialogCancel>
          <AlertDialogAction :disabled="promoteBusy" @click.prevent="promote">
            {{ promoteBusy ? 'Handing over...' : 'Make admin' }}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>

    <AlertDialog :open="removing !== null" @update:open="(value) => { if (!value) removing = null; }">
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Remove {{ removing?.display_name }}?</AlertDialogTitle>
          <AlertDialogDescription v-if="removing?.is_relay">
            Members no longer list it or fetch from it first, and it can't be approved again. It keeps what it already synced.
          </AlertDialogDescription>
          <AlertDialogDescription v-else>
            A removed device reads nothing sent after its removal and gets no new rooms. To come back it has to ask to
            join again.
          </AlertDialogDescription>
        </AlertDialogHeader>
        <p v-if="removeError" class="text-sm text-destructive">{{ removeError }}</p>
        <AlertDialogFooter>
          <AlertDialogCancel :disabled="removeBusy">Cancel</AlertDialogCancel>
          <AlertDialogAction v-if="removing?.is_relay" class="text-destructive" :disabled="removeBusy" @click.prevent="remove(false)">
            Remove relay
          </AlertDialogAction>
          <template v-else>
            <AlertDialogAction class="text-destructive" :disabled="removeBusy" @click.prevent="remove(false)">
              This device
            </AlertDialogAction>
            <AlertDialogAction class="text-destructive" :disabled="removeBusy" @click.prevent="remove(true)">
              All their devices
            </AlertDialogAction>
          </template>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  </div>
</template>
