<script setup lang="ts">
import { initials } from '@/lib/utils';
import { frameAttrs, frameStyle } from '@/lib/pixel-ui';
import { ref, computed } from 'vue';
import { useRouter } from 'vue-router';
import { ScrollArea } from '@/components/ui/scroll-area';
import PxButton from '@/components/pixel/PxButton.vue';
import {
  AlertDialog, AlertDialogContent, AlertDialogHeader, AlertDialogTitle, AlertDialogDescription,
  AlertDialogFooter, AlertDialogCancel,
} from '@/components/ui/alert-dialog';
import { Avatar, AvatarFallback } from '@/components/ui/avatar';
import { useAppStore } from '@/stores/app';
import CreateRoomDialog from '@/components/room/CreateRoomDialog.vue';
import CreateChannelDialog from '@/components/room/CreateChannelDialog.vue';
import UserProfileBar from '@/components/layout/UserProfileBar.vue';
import PxIcon from '@/components/pixel/PxIcon.vue';
import JoinRequestsDialog from '@/components/space/JoinRequestsDialog.vue';
import AddRelayDialog from '@/components/space/AddRelayDialog.vue';
import UnlockRequestsDialog from '@/components/space/UnlockRequestsDialog.vue';
import PrivateRoomsDialog from '@/components/space/PrivateRoomsDialog.vue';
import AdminPanelDialog, { type AdminAction } from '@/components/space/AdminPanelDialog.vue';

const MAX_VISIBLE_PARTICIPANTS = 5;


const props = defineProps<{ spaceId: string; activeRoomId?: string }>();

const router = useRouter();
const store = useAppStore();

const createRoomOpen = ref(false);
const createChannelOpen = ref(false);
const confirmLeaveOpen = ref(false);
const joinRequestsOpen = ref(false);
const addRelayOpen = ref(false);
const unlockRequestsOpen = ref(false);
const privateRoomsOpen = ref(false);
const adminOpen = ref(false);

function pickAdmin(action: AdminAction) {
  if (action === 'requests') joinRequestsOpen.value = true;
  else if (action === 'relay') addRelayOpen.value = true;
  else privateRoomsOpen.value = true;
}
const leaving = ref(false);
const leaveError = ref<string | null>(null);
const successor = ref<string | null>(null);
const successors = computed(() =>
  isAdmin.value && encrypted.value
    ? store.membersFor(props.spaceId).filter((m) => !m.is_relay && m.author_id !== space.value?.device)
    : [],
);

const space = computed(() => store.spaces.find((s) => s.id === props.spaceId));
const rooms = computed(() => store.roomsFor(props.spaceId));
const channels = computed(() => store.channelsFor(props.spaceId));
const encrypted = computed(() => store.isEncrypted(props.spaceId));
const isAdmin = computed(() => store.isAdmin(props.spaceId));
const canCreate = computed(() => store.canCreateRooms(props.spaceId));
const requestCount = computed(() => store.joinRequestsFor(props.spaceId).length);
const hasArchives = computed(() => store.hasArchives(props.spaceId));
const unlockCount = computed(() => store.unlockRequestsFor(props.spaceId).length);
const canRemovePrivate = computed(
  () => encrypted.value && isAdmin.value && store.removableArchivesFor(props.spaceId).length > 0,
);

const copied = ref(false);
const relayCopied = ref(false);

async function handleShare() {
  try {
    const ticket = await store.getInvite(props.spaceId);
    await navigator.clipboard.writeText(ticket);
    copied.value = true;
    setTimeout(() => { copied.value = false; }, 1500);
  } catch (e) {
    console.error('failed to copy invite', e);
  }
}

async function handleShareRelay() {
  try {
    const ticket = await store.getRelayInvite(props.spaceId);
    await navigator.clipboard.writeText(ticket);
    relayCopied.value = true;
    setTimeout(() => { relayCopied.value = false; }, 1500);
  } catch (e) {
    console.error('failed to copy relay invite', e);
  }
}
function openRoom(roomId: string) {
  router.push({ name: 'room', params: { spaceId: props.spaceId, roomId } });
}

async function handleLeave() {
  leaveError.value = null;
  if (successors.value.length > 0 && !successor.value) {
    leaveError.value = 'Pick a new admin first.';
    return;
  }
  leaving.value = true;
  try {
    if (successors.value.length > 0 && successor.value) {
      await store.makeAdmin(props.spaceId, successor.value, true);
    }
    await store.leaveSpace(props.spaceId);
    confirmLeaveOpen.value = false;
    router.push({ name: 'spaces' });
  } catch (e) {
    leaveError.value = String(e);
  } finally {
    leaving.value = false;
  }
}


async function joinChannel(channelId: string) {
  try {
    await store.joinCallRoom(props.spaceId, channelId);
  } catch (e) {
    console.error('failed to join call room', e);
  }
}
</script>

<template>
  <div v-bind="frameAttrs('segment')" :style="frameStyle('segment')" class="px-frame flex h-full w-60 min-w-40 flex-col">
    <div class="flex h-12 shrink-0 items-center justify-between px-line-b px-4">
      <span class="flex min-w-0 items-center gap-1.5">
        <PxIcon v-if="encrypted" name="lock" class="shrink-0 text-muted-foreground" title="Encrypted space" />
        <span class="truncate font-semibold text-title-space">{{ space?.name ?? 'Space' }}</span>
      </span>
      <div class="flex items-center gap-1">
        <PxButton
          v-if="isAdmin"
          frame="ghostbutton"
          class="relative text-title-admin hover:brightness-125"
          :title="requestCount > 0 ? `Admin, ${requestCount} join request(s)` : 'Admin'"
          @click="adminOpen = true"
        >
          <PxIcon name="crown" />
          <span
            v-if="requestCount > 0"
            class="pointer-events-none absolute -top-1.5 -right-2 min-w-3.5 bg-primary px-0.5 text-center text-[10px] leading-3.5 font-bold text-primary-foreground"
          >{{ requestCount }}</span>
        </PxButton>
        <PxButton
          v-if="hasArchives"
          frame="ghostbutton"
          class="relative text-muted-foreground hover:text-foreground"
          :class="{ 'text-primary': unlockCount > 0 }"
          :title="unlockCount > 0 ? `${unlockCount} unlock request(s)` : 'Unlock requests'"
          @click="unlockRequestsOpen = true"
        >
          <PxIcon name="key" />
          <span v-if="unlockCount > 0" class="text-xs">{{ unlockCount }}</span>
        </PxButton>
        <PxButton
          frame="ghostbutton"
          class="text-muted-foreground hover:text-foreground"
          title="Get invite"
          @click="handleShare"
        >
          <PxIcon name="check" v-if="copied" class="text-primary" />
          <PxIcon name="share-2" v-else />
        </PxButton>
        <PxButton
          v-if="!encrypted"
          frame="ghostbutton"
          class="text-muted-foreground hover:text-foreground"
          title="Get root node invite, it never has the space key"
          @click="handleShareRelay"
        >
          <PxIcon name="check" v-if="relayCopied" class="text-primary" />
          <PxIcon name="server" v-else />
        </PxButton>
        <PxButton
          frame="ghostbutton"
          class="text-muted-foreground hover:text-destructive"
          title="Leave space"
          @click="confirmLeaveOpen = true"
        >
          <PxIcon name="log-out" />
        </PxButton>
      </div>
    </div>

    <ScrollArea class="flex-1 px-2 py-3">
      <div class="flex items-center justify-between px-2 pb-2">
        <span class="text-xs font-semibold tracking-wide uppercase text-title-rooms">Rooms</span>
        <PxButton
          v-if="canCreate"
          frame="ghostbutton"
          class="text-muted-foreground hover:text-foreground"
          title="Create room"
          @click="createRoomOpen = true"
        >
          <PxIcon name="plus" />
        </PxButton>
      </div>

      <div class="flex flex-col gap-0.5">
        <PxButton
          v-for="room in rooms"
          :key="room.id"
          frame="ghostrow"
          class="w-full justify-start font-normal text-muted-foreground hover:text-foreground"
          :class="{ 'text-foreground': room.id === activeRoomId }"
          :selected="room.id === activeRoomId"
          :title="store.archiveFor(room.id) ? 'Private room' : undefined"
          @click="openRoom(room.id)"
        >
          <PxIcon :name="store.archiveFor(room.id) ? 'lock' : 'hash'" />
          <span class="truncate">{{ room.name }}</span>
          <span
            v-if="store.isRoomUnread(room.id)"
            class="ml-auto h-2 w-2 shrink-0 rounded-full bg-green-500"
          />
        </PxButton>

        <p v-if="rooms.length === 0" class="px-2 py-1.5 text-sm text-muted-foreground">
          No rooms yet.
        </p>
      </div>

      <div class="flex items-center justify-between px-2 pb-2">
        <span class="text-xs font-semibold tracking-wide uppercase text-title-channels">Channels</span>
        <PxButton
          v-if="canCreate"
          frame="ghostbutton"
          class="text-muted-foreground hover:text-foreground"
          title="Create channel"
          @click="createChannelOpen = true"
        >
          <PxIcon name="plus" />
        </PxButton>
      </div>

      <div class="flex flex-col gap-0.5">
        <div v-for="channel in channels" :key="channel.id">
          <PxButton
            frame="ghostrow"
            class="w-full justify-start font-normal text-muted-foreground hover:text-foreground"
            @click="joinChannel(channel.id)"
          >
            <PxIcon name="volume-2" />
            <span class="truncate">{{ channel.name }}</span>
          </PxButton>

          <div
            v-if="store.participantsFor(channel.id).length > 0"
            class="ml-6 flex items-center gap-1.5 py-1"
          >
            <div class="flex -space-x-2">
              <Avatar
                v-for="endpointId in store.participantsFor(channel.id).slice(0, MAX_VISIBLE_PARTICIPANTS)"
                :key="endpointId"
                class="h-5 w-5"
                :title="store.displayNameForEndpoint(spaceId, endpointId)"
              >
                <AvatarFallback class="text-[9px]">
                  {{ initials(store.displayNameForEndpoint(spaceId, endpointId)) }}
                </AvatarFallback>
              </Avatar>
            </div>
            <span
              v-if="store.participantsFor(channel.id).length > MAX_VISIBLE_PARTICIPANTS"
              class="text-xs text-muted-foreground"
            >
              +{{ store.participantsFor(channel.id).length - MAX_VISIBLE_PARTICIPANTS }}
            </span>
          </div>
        </div>

        <p v-if="channels.length === 0" class="px-2 py-1.5 text-sm text-muted-foreground">
          No channels yet.
        </p>
      </div>

    </ScrollArea>

    <UserProfileBar />

    <CreateRoomDialog v-model:open="createRoomOpen" :space-id="spaceId" />
    <CreateChannelDialog v-model:open="createChannelOpen" :space-id="spaceId" />
    <JoinRequestsDialog v-if="isAdmin" v-model:open="joinRequestsOpen" :space-id="spaceId" />
    <AddRelayDialog v-if="isAdmin" v-model:open="addRelayOpen" :space-id="spaceId" />
    <UnlockRequestsDialog v-if="hasArchives" v-model:open="unlockRequestsOpen" :space-id="spaceId" />
    <PrivateRoomsDialog v-if="canRemovePrivate" v-model:open="privateRoomsOpen" :space-id="spaceId" />
    <AdminPanelDialog v-if="isAdmin" v-model:open="adminOpen" :space-id="spaceId" @pick="pickAdmin" />

    <AlertDialog v-model:open="confirmLeaveOpen">
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Leave "{{ space?.name ?? 'this space' }}"?</AlertDialogTitle>
          <AlertDialogDescription>
            You will lose access to all rooms and channels unless you are invited back.
          </AlertDialogDescription>
        </AlertDialogHeader>
        <div v-if="successors.length > 0" class="flex flex-col gap-2">
          <p class="text-sm text-muted-foreground">
            You are the admin. Pick who takes over, their device has to be online to confirm.
          </p>
          <PxButton
            v-for="member in successors"
            :key="member.author_id"
            frame="ghostrow"
            :selected="successor === member.author_id"
            class="justify-start text-left"
            @click="successor = member.author_id"
          >
            <span class="truncate">{{ member.display_name }}</span>
            <span class="ml-2 truncate font-mono text-xs text-muted-foreground">{{ member.author_id.slice(0, 8) }}</span>
          </PxButton>
        </div>
        <p v-if="leaveError" class="text-sm text-destructive">{{ leaveError }}</p>
        <AlertDialogFooter>
          <AlertDialogCancel :disabled="leaving">Cancel</AlertDialogCancel>
          <PxButton
            class="text-destructive"
            :disabled="leaving"
            @click="handleLeave"
          >
            {{ leaving ? 'Leaving...' : 'Leave Space' }}
          </PxButton>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  </div>
</template>
