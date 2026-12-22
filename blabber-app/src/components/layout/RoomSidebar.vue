<script setup lang="ts">
import { initials } from '@/lib/utils';
import { frameAttrs, frameStyle } from '@/lib/pixel-ui';
import { ref, computed } from 'vue';
import { useRouter } from 'vue-router';
import { ScrollArea } from '@/components/ui/scroll-area';
import PxButton from '@/components/pixel/PxButton.vue';
import {
  AlertDialog, AlertDialogContent, AlertDialogHeader, AlertDialogTitle, AlertDialogDescription,
  AlertDialogFooter, AlertDialogCancel, AlertDialogAction,
} from '@/components/ui/alert-dialog';
import { Avatar, AvatarFallback } from '@/components/ui/avatar';
import { useAppStore } from '@/stores/app';
import CreateRoomDialog from '@/components/room/CreateRoomDialog.vue';
import CreateChannelDialog from '@/components/room/CreateChannelDialog.vue';
import UserProfileBar from '@/components/layout/UserProfileBar.vue';
import PxIcon from '@/components/pixel/PxIcon.vue';
import JoinRequestsDialog from '@/components/space/JoinRequestsDialog.vue';
import AddRelayDialog from '@/components/space/AddRelayDialog.vue';

const MAX_VISIBLE_PARTICIPANTS = 5;


const props = defineProps<{ spaceId: string; activeRoomId?: string }>();

const router = useRouter();
const store = useAppStore();

const createRoomOpen = ref(false);
const createChannelOpen = ref(false);
const confirmLeaveOpen = ref(false);
const joinRequestsOpen = ref(false);
const addRelayOpen = ref(false);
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
    leaveError.value = 'Pick the member who becomes the admin first.';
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
        <PxIcon v-if="encrypted" name="lock" class="shrink-0 text-muted-foreground" title="End-to-end encrypted space" />
        <span class="truncate font-semibold text-title-space">{{ space?.name ?? 'Space' }}</span>
      </span>
      <div class="flex items-center gap-1">
        <PxButton
          v-if="isAdmin"
          frame="ghostbutton"
          class="relative text-muted-foreground hover:text-foreground"
          :class="{ 'text-primary': requestCount > 0 }"
          :title="requestCount > 0 ? `${requestCount} join request(s)` : 'Join requests'"
          @click="joinRequestsOpen = true"
        >
          <PxIcon name="user-plus" />
          <span v-if="requestCount > 0" class="text-xs">{{ requestCount }}</span>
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
          v-if="encrypted && isAdmin"
          frame="ghostbutton"
          class="text-muted-foreground hover:text-foreground"
          title="Add a relay (blabber-root server)"
          @click="addRelayOpen = true"
        >
          <PxIcon name="server" />
        </PxButton>
        <PxButton
          v-if="!encrypted"
          frame="ghostbutton"
          class="text-muted-foreground hover:text-foreground"
          title="Get relay invite (for a blabber-root server - never carries this space's decryption key)"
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
          @click="openRoom(room.id)"
        >
          <PxIcon name="hash" />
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
    <AddRelayDialog v-if="isAdmin && encrypted" v-model:open="addRelayOpen" :space-id="spaceId" />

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
            You are the admin. Pick the member who takes over; their device has to be online to confirm.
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
          <AlertDialogAction
            class="text-destructive"
            :disabled="leaving"
            @click.prevent="handleLeave"
          >
            {{ leaving ? 'Leaving...' : 'Leave Space' }}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  </div>
</template>
