import { defineStore } from 'pinia';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { invoke } from '@tauri-apps/api/core';
import { useSoundEffectsStore } from '@/stores/soundEffects';

// unlisten for the current session's 'app-event' listener. A handle, not UI
// state, so it lives outside the store state that $reset() wipes.
let unlistenAppEvents: UnlistenFn | null = null;

export interface SpaceInfo {
  id: string;
  name: string;
}

export interface Member {
  author_id: string;
  endpoint_id: string;
  display_name: string;
  joined_at: number;
  /** True for a blabber-root blind relay's own presence entry, never a real human member. */
  is_relay: boolean;
}

export interface RoomInfo {
  id: string;
  name: string;
}

export interface ChannelInfo {
  id: string;
  name: string;
}

export type MessageContent =
  | { Text: { text: string } }
  | { Image: { filename: string; mime: string; thumbnail_base64: string; media_key: string } }
  | { File: { filename: string; mime: string; size: number; media_key: string } };

export interface Message {
  author: string;
  content: MessageContent;
  sent_at: number;
}

export type AppEvent =
  | { type: 'NewMessage'; space_id: string; room_id: string; message: Message }
  | { type: 'NewMember'; space_id: string; member: Member }
  | { type: 'MemberLeft'; space_id: string; author_id: string }
  | { type: 'NewRoom'; space_id: string; room_id: string; room_name: string }
  | { type: 'NewCallRoom'; space_id: string; room_id: string; room_name: string }
  | { type: 'NewCallParticipant'; space_id: string; room_id: string; endpoint_id: string }
  | { type: 'CallParticipantLeft'; space_id: string; room_id: string; endpoint_id: string }
  | { type: 'MemberOnline'; space_id: string; endpoint_id: string }
  | { type: 'MemberOffline'; space_id: string; endpoint_id: string }
  | { type: 'SpaceAdded'; space_id: string; space_name: string }
  | { type: 'SpaceRemoved'; space_id: string };

export const useAppStore = defineStore('app', {
  state: () => ({
    spaces: [] as SpaceInfo[],
    myAuthorIdBySpace: {} as Record<string, string>,
    myEndpointId: null as string | null,
    roomsBySpace: {} as Record<string, RoomInfo[]>,
    channelsBySpace: {} as Record<string, ChannelInfo[]>,
    membersBySpace: {} as Record<string, Member[]>,
    messagesByRoom: {} as Record<string, Message[]>,
    activeRoomId: null as string | null,
    unreadRoomIds: {} as Record<string, boolean>,
    activeCallRoomId: null as string | null,
    activeCallSpaceId: null as string | null,
    callViewMode: 'fullscreen' as 'fullscreen' | 'minimized',
    callParticipants: [] as string[],
    participantsByRoom: {} as Record<string, string[]>,
    onlineEndpointsBySpace: {} as Record<string, string[]>,
    connectionTypesBySpace: {} as Record<string, Record<string, 'direct' | 'relayed' | 'unknown'>>,
    isMuted: false,
    initialized: false,
  }),

  getters: {
    roomsFor: (state) => (spaceId: string) => state.roomsBySpace[spaceId] ?? [],
    channelsFor: (state) => (spaceId: string) => state.channelsBySpace[spaceId] ?? [],
    membersFor: (state) => (spaceId: string) => state.membersBySpace[spaceId] ?? [],
    messagesFor: (state) => (roomId: string) => state.messagesByRoom[roomId] ?? [],
    isRoomUnread: (state) => (roomId: string) => state.unreadRoomIds[roomId],
    participantsFor: (state) => (roomId: string) => state.participantsByRoom[roomId] ?? [],
    isOnline: (state) => (spaceId: string, endpointId: string) =>
      (state.onlineEndpointsBySpace[spaceId] ?? []).includes(endpointId),
    connectionTypeFor: (state) => (spaceId: string, endpointId: string) =>
      state.connectionTypesBySpace[spaceId]?.[endpointId] ?? 'unknown',

    myAuthorIdFor: (state) => (spaceId: string) => state.myAuthorIdBySpace[spaceId] ?? null,

    memberNameFor: (state) => (spaceId: string, authorId: string) => {
      const member = (state.membersBySpace[spaceId] ?? []).find((m) => m.author_id === authorId);
      return member?.display_name ?? authorId.slice(0, 8);
    },

    displayNameFor(): (spaceId: string, authorId: string) => string {
      return (spaceId, authorId) =>
        authorId === this.myAuthorIdBySpace[spaceId] ? 'You' : this.memberNameFor(spaceId, authorId);
    },

    displayNameForEndpoint: (state) => (spaceId: string, endpointId: string) => {
      const member = (state.membersBySpace[spaceId] ?? []).find((m) => m.endpoint_id === endpointId);
      return member?.display_name ?? endpointId.slice(0, 8);
    },
  },

  actions: {
    async init() {
      if (this.initialized) return;
      this.initialized = true;

      try {
        this.myEndpointId = await invoke<string>('my_endpoint_id');
      } catch (e) {
        console.error('failed to load own endpoint id', e);
      }

      try {
        this.spaces = await invoke<SpaceInfo[]>('list_servers');
      } catch (e) {
        console.error('failed to load initial spaces', e);
      }

      unlistenAppEvents = await listen<AppEvent>('app-event', (event) => {
        const payload = event.payload;
        console.debug('[app-event]', payload);

        if (payload.type === 'NewMessage') {
          this.handleNewMessage(payload);
        } else if (payload.type === 'NewMember') {
          this.handleNewMember(payload);
        } else if (payload.type === 'MemberLeft') {
          this.handleMemberLeft(payload);
        } else if (payload.type === 'NewRoom') {
          this.handleNewRoom(payload);
        } else if (payload.type === 'NewCallRoom') {
          this.handleNewCallRoom(payload);
        } else if (payload.type === 'NewCallParticipant') {
          this.handleNewCallParticipant(payload);
        } else if (payload.type === 'CallParticipantLeft') {
          this.handleCallParticipantLeft(payload);
        } else if (payload.type === 'MemberOnline') {
          this.handleMemberOnline(payload);
        } else if (payload.type === 'MemberOffline') {
          this.handleMemberOffline(payload);
        } else if (payload.type === 'SpaceAdded') {
          this.replaceOrAddSpace({ id: payload.space_id, name: payload.space_name });
        } else if (payload.type === 'SpaceRemoved') {
          this.removeSpace(payload.space_id);
        }
      });
    },

    handleMemberOnline({ space_id, endpoint_id }: { space_id: string; endpoint_id: string }) {
      const online = (this.onlineEndpointsBySpace[space_id] ??= []);
      if (!online.includes(endpoint_id)) {
        online.push(endpoint_id);
      }
    },

    handleMemberOffline({ space_id, endpoint_id }: { space_id: string; endpoint_id: string }) {
      if (this.onlineEndpointsBySpace[space_id]) {
        this.onlineEndpointsBySpace[space_id] = this.onlineEndpointsBySpace[space_id].filter((id) => id !== endpoint_id);
      }
    },

    handleNewCallRoom({ space_id, room_id, room_name }: { space_id: string; room_id: string; room_name: string }) {
      const list = (this.channelsBySpace[space_id] ??= []);
      const alreadyExists = list.some((c) => c.id === room_id);
      if (!alreadyExists) {
        list.push({ id: room_id, name: room_name });
      }
    },

    handleNewCallParticipant({ room_id, endpoint_id }: { space_id: string; room_id: string; endpoint_id: string }) {
      if (room_id === this.activeCallRoomId) {
        if (!this.callParticipants.includes(endpoint_id)) {
          this.callParticipants.push(endpoint_id);
        }
      }
      // tracked per-room regardless of which call (if any) is currently open,
      // so the sidebar can show live participants for every channel at once
      const roomParticipants = (this.participantsByRoom[room_id] ??= []);
      if (!roomParticipants.includes(endpoint_id)) {
        roomParticipants.push(endpoint_id);
      }
    },

    handleCallParticipantLeft({ room_id, endpoint_id }: { space_id: string; room_id: string; endpoint_id: string }) {
      if (room_id === this.activeCallRoomId) {
        this.callParticipants = this.callParticipants.filter((id) => id !== endpoint_id);
        // our own leave already plays the sound from leaveCallRoom() directly
        if (endpoint_id !== this.myEndpointId) {
          useSoundEffectsStore().play('call-leave');
        }
      }
      if (this.participantsByRoom[room_id]) {
        this.participantsByRoom[room_id] = this.participantsByRoom[room_id].filter((id) => id !== endpoint_id);
      }
    },

    handleNewMessage({ space_id, room_id, message }: { space_id: string; room_id: string; message: Message }) {
      const list = (this.messagesByRoom[room_id] ??= []);
      const alreadyExists = list.some(
        (m) => m.author === message.author && m.sent_at === message.sent_at
      );
      if (!alreadyExists) {
        list.push(message);
        list.sort((a, b) => a.sent_at - b.sent_at);
        // our own message already played 'message-send' from sendMessage() directly
        if (message.author !== this.myAuthorIdBySpace[space_id]) {
          useSoundEffectsStore().play('message-receive');
          if (room_id !== this.activeRoomId) {
            this.unreadRoomIds[room_id] = true;
          }
        }
      }
    },

    /** Call when the user opens (or navigates away from) a room, so the unread dot tracks what's actually been seen. */
    setActiveRoom(roomId: string | null) {
      this.activeRoomId = roomId;
      if (roomId) {
        delete this.unreadRoomIds[roomId];
      }
    },

    handleNewMember({ space_id, member }: { space_id: string; member: Member }) {
      const list = (this.membersBySpace[space_id] ??= []);
      const existingIndex = list.findIndex((m) => m.author_id === member.author_id);
      if (existingIndex >= 0) {
        list[existingIndex] = member;
      } else {
        list.push(member);
      }
    },

    handleMemberLeft({ space_id, author_id }: { space_id: string; author_id: string }) {
      const list = this.membersBySpace[space_id];
      if (list) {
        this.membersBySpace[space_id] = list.filter((m) => m.author_id !== author_id);
      }
    },

    handleNewRoom({ space_id, room_id, room_name }: { space_id: string; room_id: string; room_name: string }) {
      const list = (this.roomsBySpace[space_id] ??= []);
      const alreadyExists = list.some((r) => r.id === room_id);
      if (!alreadyExists) {
        list.push({ id: room_id, name: room_name });
      }
    },

    // The space list is the same as the node registry. SpaceAdded/SpaceRemoved
    // events and the command results both make the same update.
    replaceOrAddSpace(info: SpaceInfo) {
      const index = this.spaces.findIndex((s) => s.id === info.id);
      if (index >= 0) {
        this.spaces[index] = info;
      } else {
        this.spaces.push(info);
      }
    },

    removeSpace(spaceId: string) {
      this.spaces = this.spaces.filter((s) => s.id !== spaceId);
      delete this.roomsBySpace[spaceId];
      delete this.channelsBySpace[spaceId];
      delete this.membersBySpace[spaceId];
    },

    async createSpace(name: string) {
      const info = await invoke<SpaceInfo>('create_server', { name });
      this.replaceOrAddSpace(info);
      return info;
    },

    async joinSpace(ticket: string) {
      const info = await invoke<SpaceInfo>('join_space', { ticket });
      this.replaceOrAddSpace(info);
      return info;
    },

    async leaveSpace(spaceId: string) {
      await invoke<void>('leave_space', { spaceId });
      // the backend hangs up a call in this space before leaving it
      if (this.activeCallSpaceId === spaceId) {
        this.resetCallState();
      }
      this.removeSpace(spaceId);
    },

    async loadRooms(spaceId: string) {
      const rooms = await invoke<RoomInfo[]>('list_rooms', { spaceId });
      // merge rather than replace: a NewRoom event from the live watcher can
      // land while this fetch is still in flight, and a stale/incomplete
      // snapshot resolving afterwards must not erase a room that was just
      // correctly added - same race as loadMembers below.
      const merged = new Map((this.roomsBySpace[spaceId] ?? []).map((r) => [r.id, r]));
      for (const room of rooms) {
        merged.set(room.id, room);
      }
      this.roomsBySpace[spaceId] = Array.from(merged.values());
    },

    async loadChannels(spaceId: string) {
      try {
        const channels = await invoke<ChannelInfo[]>('list_call_rooms', { spaceId });
        const merged = new Map((this.channelsBySpace[spaceId] ?? []).map((c) => [c.id, c]));
        for (const channel of channels) {
          merged.set(channel.id, channel);
        }
        this.channelsBySpace[spaceId] = Array.from(merged.values());

        // seed live participant rosters for the sidebar. merge rather than
        // replace: a NewCallParticipant event can land while these fetches
        // are in flight, and a stale snapshot resolving afterwards must not
        // erase it. same race as loadRooms/loadMembers/joinCallRoom.
        // Removal stays exclusively handled by handleCallParticipantLeft.
        await Promise.all(
          channels.map(async (channel) => {
            try {
              const participants = await invoke<string[]>('list_call_participants', { spaceId, roomId: channel.id });
              const existing = this.participantsByRoom[channel.id] ?? [];
              this.participantsByRoom[channel.id] = Array.from(new Set([...existing, ...participants]));
            } catch (e) {
              console.log('failed to load participants for channel', channel.id, e);
            }
          })
        );
      } catch (e) {
        console.log('failed to load channels', e);
      }
    },

    async createRoom(spaceId: string, name: string) {
      const room = await invoke<RoomInfo>('create_room', { spaceId, name });
      const list = (this.roomsBySpace[spaceId] ??= []);
      if (!list.some((r) => r.id === room.id)) {
        list.push(room);
      }
      return room;
    },

    async createChannel(spaceId: string, name: string) {
      const channel = await invoke<RoomInfo>('create_call_room', { spaceId, name });
      const list = (this.channelsBySpace[spaceId] ??= []);
      if (!list.some((r) => r.id === channel.id)) {
        list.push(channel);
      }
      return channel;
    },

    async getInvite(spaceId: string) {
      return invoke<string>('get_invite', { spaceId });
    },

    /** creates an invite for a relay without encryption key */
    async getRelayInvite(spaceId: string) {
      return invoke<string>('get_relay_invite', { spaceId });
    },

    async loadMessages(spaceId: string, roomId: string) {
      const messages = await invoke<Message[]>('list_messages', { spaceId, roomId });
      // merge rather than replace: list_messages can skip a message whose
      // content blob hasn't finished syncing locally yet (blabber-core's
      // Room::list_messages), and a NewMessage event can also land while
      // this fetch is still in flight - same race as loadMembers/loadRooms.
      // Keyed the same way handleNewMessage's own dedup check is.
      const key = (m: Message) => `${m.author}:${m.sent_at}`;
      const merged = new Map((this.messagesByRoom[roomId] ?? []).map((m) => [key(m), m]));
      for (const message of messages) {
        merged.set(key(message), message);
      }
      this.messagesByRoom[roomId] = Array.from(merged.values()).sort((a, b) => a.sent_at - b.sent_at);
    },

    async sendMessage(spaceId: string, roomId: string, content: string) {
      await invoke<void>('send_message', { spaceId, roomId, content });
      useSoundEffectsStore().play('message-send');
    },

    async sendImage(spaceId: string, roomId: string, path: string) {
      await invoke<void>('send_image', { spaceId, roomId, path });
      useSoundEffectsStore().play('message-send');
    },

    async sendFile(spaceId: string, roomId: string, path: string) {
      await invoke<void>('send_file', { spaceId, roomId, path });
    },

    async getMedia(spaceId: string, roomId: string, mediaKey: string) {
      return invoke<string | null>('get_media', { spaceId, roomId, mediaKey });
    },

    async joinCallRoom(spaceId: string, roomId: string) {
      // already in this call, bring it back up
      if (roomId === this.activeCallRoomId) {
        this.expandCall();
        return;
      }
      // the backend leaves the current call (if any) before joining, so a
      // failed switch leaves us in no call at all
      const switching = this.activeCallRoomId !== null;
      try {
        await invoke<void>('join_call_room', { spaceId, roomId });
      } catch (e) {
        if (switching) this.resetCallState();
        throw e;
      }
      // reset first (clears any stale participants from a previous room),
      // then set activeCallRoomId so NewCallParticipant events for this
      // room start accumulating into a clean array before the fetch below
      // resolves. Mute is reset by the backend on leave, so mirror that.
      this.callParticipants = [];
      this.isMuted = false;
      this.activeCallRoomId = roomId;
      this.activeCallSpaceId = spaceId;
      this.callViewMode = 'fullscreen';
      const participants = await invoke<string[]>('list_call_participants', { spaceId, roomId });
      // merge rather than replace: someone else's NewCallParticipant event
      // can land while this fetch is in flight, and a stale snapshot
      // resolving afterwards must not erase them - same race as
      // loadMembers/loadRooms/loadMessages. Removal stays exclusively
      // handled by handleCallParticipantLeft.
      this.callParticipants = Array.from(new Set([...this.callParticipants, ...participants]));
      useSoundEffectsStore().play('call-join');
    },

    async leaveCallRoom() {
      await invoke<void>('leave_call_room');
      this.resetCallState();
      useSoundEffectsStore().play('call-leave');
    },

    /** Drops all session state (call state included) on logout, so the next identity's init() starts fresh. */
    reset() {
      unlistenAppEvents?.();
      unlistenAppEvents = null;
      this.$reset();
    },

    /** Clears local call UI state after the backend has ended the call (leave, leaving its space, logout). */
    resetCallState() {
      this.activeCallRoomId = null;
      this.activeCallSpaceId = null;
      this.callViewMode = 'fullscreen';
      this.callParticipants = [];
      this.isMuted = false;
    },

    minimizeCall() {
      this.callViewMode = 'minimized';
    },

    expandCall() {
      this.callViewMode = 'fullscreen';
    },

    async setMuted(muted: boolean) {
      await invoke<void>('set_muted', { muted });
      this.isMuted = muted;
      useSoundEffectsStore().play(muted ? 'mute' : 'unmute');
    },

    async loadMyAuthorId(spaceId: string) {
      try {
        this.myAuthorIdBySpace[spaceId] = await invoke<string>('get_my_author_id', { spaceId });
      } catch (e) {
        console.error('failed to load own author id for space', spaceId, e);
      }
    },

    async loadMembers(spaceId: string) {
      await this.loadMyAuthorId(spaceId);
      const members = await invoke<Member[]>('list_members', { spaceId });
      const merged = new Map(
        (this.membersBySpace[spaceId] ?? []).map((m) => [m.author_id, m])
      );
      for (const member of members) {
        merged.set(member.author_id, member);
      }
      this.membersBySpace[spaceId] = Array.from(merged.values());
    },

    async loadConnectionTypes(spaceId: string) {
      try {
        this.connectionTypesBySpace[spaceId] = await invoke<Record<string, 'direct' | 'relayed' | 'unknown'>>(
          'list_connection_types',
          { spaceId }
        );
      } catch (e) {
        console.error('failed to load connection types', e);
      }
    },
  },
});
