<script setup lang="ts">
import { ref, computed, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import SpaceSidebar from '@/components/layout/SpaceSidebar.vue';
import RoomSidebar from '@/components/layout/RoomSidebar.vue';
import MemberList from '@/components/layout/MemberList.vue';
import UserProfileBar from '@/components/layout/UserProfileBar.vue';
import ChatHeader from '@/components/chat/ChatHeader.vue';
import MessageList from '@/components/chat/MessageList.vue';
import MessageInput from '@/components/chat/MessageInput.vue';
import { frameAttrs, frameStyle } from '@/lib/pixel-ui';
import { useAppStore } from '@/stores/app';
import { artPxSize, useResizableWidth } from '@/lib/resizable';
import { SPACE_SIDEBAR_WIDTH } from '@/lib/pixel-ui';
import PxIcon from '@/components/pixel/PxIcon.vue';
import { api } from '@/lib/tauri';

const route = useRoute();
const router = useRouter();
const store = useAppStore();
const spaceId = computed(() => route.params.spaceId as string | undefined);
const roomId = computed(() => route.params.roomId as string | undefined);

const membersOpen = ref(true);
const removedNotice = ref(false);

watch(
  () => store.removedRoom,
  (removed) => {
    if (!removed || removed.roomId !== roomId.value) return;
    router.replace({ name: 'space', params: { spaceId: removed.spaceId } });
    removedNotice.value = removed.notice;
  },
);
watch([spaceId, roomId], ([space, room], [oldSpace]) => {
  if (room || space !== oldSpace) removedNotice.value = false;
});
const pending = computed(() => !!spaceId.value && store.isPending(spaceId.value));
const endpointId = ref<string | null>(null);

watch(
  pending,
  async (isPending) => {
    if (isPending && !endpointId.value) {
      endpointId.value = await api.myEndpointId().catch(() => null);
    }
  },
  { immediate: true }
);

const spaceListMin = SPACE_SIDEBAR_WIDTH * artPxSize();
const spaceList = useResizableWidth('space-list', spaceListMin, spaceListMin, 320, 1);
const sidebar = useResizableWidth('room-sidebar', 240, 160, 420, 1);

watch(
  [spaceId, roomId],
  ([space, room]) => store.setActiveRoom(room ? space ?? null : null, room ?? null),
  { immediate: true }
);
</script>

<template>
  <div class="flex h-full w-full overflow-hidden bg-chat p-[calc(var(--px)*2)] text-foreground">
    <SpaceSidebar :width="spaceList.width.value" :min-width="spaceListMin" />
    <div
      class="w-[calc(var(--px)*2)] shrink-0 cursor-col-resize touch-none"
      title="Drag to resize, double-click to reset"
      @pointerdown="spaceList.startResize"
      @dblclick="spaceList.resetWidth"
    />
    <RoomSidebar v-if="spaceId" :space-id="spaceId" :active-room-id="roomId" :style="{ width: `${sidebar.width.value}px` }" />
    <div
      v-else
      v-bind="frameAttrs('segment')"
      :style="[frameStyle('segment'), { width: `${sidebar.width.value}px` }]"
      class="px-frame flex h-full min-w-40 flex-col"
    >
      <div class="flex-1" />
      <UserProfileBar />
    </div>

    <div
      class="w-[calc(var(--px)*2)] shrink-0 cursor-col-resize touch-none"
      title="Drag to resize, double-click to reset"
      @pointerdown="sidebar.startResize"
      @dblclick="sidebar.resetWidth"
    />

    <main
      v-bind="frameAttrs(roomId ? 'segment' : 'chatsegment')"
      :style="frameStyle(roomId ? 'segment' : 'chatsegment')"
      class="px-frame flex min-h-0 min-w-60 flex-1 flex-col"
    >
      <template v-if="pending">
        <div class="flex flex-1 flex-col items-center justify-center gap-3 px-6 text-center">
          <div v-bind="frameAttrs('avatar')" :style="frameStyle('avatar')" class="px-frame flex h-16 w-16 items-center justify-center">
            <PxIcon name="lock" :scale="2" class="text-muted-foreground" />
          </div>
          <p class="text-sm text-title">Waiting for the admin to admit this device.</p>
          <p class="max-w-md text-xs text-muted-foreground">
            This space is end-to-end encrypted. Its admin has to admit every device. Ask them to admit you and compare
            the endpoint id they see with this one.
          </p>
          <p v-if="endpointId" class="max-w-md break-all font-mono text-xs text-title-name">{{ endpointId }}</p>
          <p class="max-w-md text-xs text-muted-foreground">
            If you were removed from this space, you can leave it and ask for a new invite.
          </p>
        </div>
      </template>

      <template v-else-if="spaceId && roomId">
        <ChatHeader :key="roomId" :space-id="spaceId" :room-id="roomId" @toggle-members="membersOpen = !membersOpen" />
        <MessageList :space-id="spaceId" :room-id="roomId" />
        <MessageInput :space-id="spaceId" :room-id="roomId" />
      </template>

      <template v-else-if="spaceId">
        <div class="flex flex-1 flex-col items-center justify-center gap-3">
          <div v-bind="frameAttrs('avatar')" :style="frameStyle('avatar')" class="px-frame flex h-16 w-16 items-center justify-center">
            <PxIcon :name="removedNotice ? 'lock' : 'message-square'" :scale="2" class="text-muted-foreground" />
          </div>
          <p v-if="removedNotice" class="text-sm text-muted-foreground">This private room was removed by the admin.</p>
          <p v-else class="text-sm text-muted-foreground">Select a room to start chatting.</p>
        </div>
      </template>

      <template v-else>
        <div class="flex flex-1 flex-col items-center justify-center gap-3">
          <div v-bind="frameAttrs('avatar')" :style="frameStyle('avatar')" class="px-frame flex h-16 w-16 items-center justify-center">
            <PxIcon name="message-square" :scale="2" class="text-muted-foreground" />
          </div>
          <p class="text-sm text-muted-foreground">Select a space to get started, or create one.</p>
        </div>
      </template>
    </main>

    <template v-if="spaceId && membersOpen">
      <div class="w-[calc(var(--px)*2)] shrink-0" />
      <MemberList :space-id="spaceId" />
    </template>
  </div>
</template>
