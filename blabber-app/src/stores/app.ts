import { defineStore } from 'pinia';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { invoke } from '@tauri-apps/api/core';

// unlisten for the current session's 'app-event' listener. A handle, not UI
// state, so it lives outside the store state that $reset() wipes.
let unlistenAppEvents: UnlistenFn | null = null;
let session = 0;
let queuedEvents: AppEvent[] | null = null;
const joinRequestLoads = new Map<string, 'running' | 'again'>();

export interface SpaceInfo {
  id: string;
  name: string;
  admin: string | null;
  device: string | null;
}

export interface JoinRequest {
  device: string;
  display_name: string;
  endpoint_id: string;
  known_identity: boolean;
}

export interface BrokenSpace {
  id: string;
  name: string;
  error: string;
  admin: boolean;
}

export interface Member {
  author_id: string;
  endpoint_id: string;
  display_name: string;
  joined_at: number;
  /** True for a blabber-root blind relay's own presence entry, never a real human member. */
  is_relay: boolean;
  is_me: boolean;
  online: boolean;
  connection: ConnectionKind;
}

export type ConnectionKind = 'direct' | 'relayed' | 'unknown';

export interface RoomInfo {
  id: string;
  name: string;
}

export type MessageContent =
  | { Text: { text: string } }
  | { Image: { filename: string; mime: string; thumbnail_base64: string; media_key: string } }
  | { File: { filename: string; mime: string; size: number; media_key: string } };

export interface Message {
  id: string;
  author: string;
  content: MessageContent;
  sent_at: number;
}

export type AppEvent =
  | { type: 'NewMessage'; space_id: string; room_id: string; message: Message }
  | { type: 'RoomUnreadChanged'; space_id: string; room_id: string; unread: boolean }
  | { type: 'OnlineChanged'; online: boolean }
  | { type: 'MemberChanged'; space_id: string; member: Member }
  | { type: 'MemberLeft'; space_id: string; author_id: string }
  | { type: 'NewRoom'; space_id: string; room_id: string; room_name: string }
  | { type: 'NewCallRoom'; space_id: string; room_id: string; room_name: string }
  | { type: 'NewCallParticipant'; space_id: string; room_id: string; endpoint_id: string }
  | { type: 'CallParticipantLeft'; space_id: string; room_id: string; endpoint_id: string }
  | { type: 'SpaceAdded'; space_id: string; space_name: string; admin: string | null; device: string | null }
  | { type: 'JoinRequestsChanged'; space_id: string }
  | { type: 'SpaceRemoved'; space_id: string }
  | { type: 'CallStateChanged'; call: CallState | null };

export interface CallState {
  space_id: string;
  room_id: string;
  muted: boolean;
}

export interface SpaceSnapshot {
  id: string;
  name: string;
  rooms: RoomInfo[];
  call_rooms: RoomInfo[];
  members: Member[];
  participants: Record<string, string[]>;
  admin: string | null;
  device: string | null;
}

export interface Snapshot {
  spaces: SpaceSnapshot[];
  call: CallState | null;
  unread: string[];
  online: boolean;
  broken: BrokenSpace[];
}

function nameOf(member: Member | undefined, id: string) {
  return member?.display_name ?? id.slice(0, 8);
}

export const useAppStore = defineStore('app', {
  state: () => ({
    spaces: [] as SpaceInfo[],
    brokenSpaces: [] as BrokenSpace[],
    joinRequestsBySpace: {} as Record<string, JoinRequest[]>,
    roomsBySpace: {} as Record<string, RoomInfo[]>,
    channelsBySpace: {} as Record<string, RoomInfo[]>,
    membersBySpace: {} as Record<string, Member[]>,
    messagesByRoom: {} as Record<string, Message[]>,
    unreadRoomIds: {} as Record<string, boolean>,
    call: null as CallState | null,
    callViewMode: 'fullscreen' as 'fullscreen' | 'minimized',
    participantsByRoom: {} as Record<string, string[]>,
    online: false,
    initialized: false,
  }),

  getters: {
    roomsFor: (state) => (spaceId: string) => state.roomsBySpace[spaceId] ?? [],
    channelsFor: (state) => (spaceId: string) => state.channelsBySpace[spaceId] ?? [],
    membersFor: (state) => (spaceId: string) => state.membersBySpace[spaceId] ?? [],
    messagesFor: (state) => (roomId: string) => state.messagesByRoom[roomId] ?? [],
    isRoomUnread: (state) => (roomId: string) => state.unreadRoomIds[roomId],
    participantsFor: (state) => (roomId: string) => state.participantsByRoom[roomId] ?? [],
    callParticipants: (state) => (state.call ? state.participantsByRoom[state.call.room_id] ?? [] : []),
    isMuted: (state) => state.call?.muted ?? false,
    spaceById: (state) => (spaceId: string) => state.spaces.find((s) => s.id === spaceId),
    joinRequestsFor: (state) => (spaceId: string) => state.joinRequestsBySpace[spaceId] ?? [],

    isEncrypted(): (spaceId: string) => boolean {
      return (spaceId) => !!this.spaceById(spaceId)?.admin;
    },

    isAdmin(): (spaceId: string) => boolean {
      return (spaceId) => {
        const space = this.spaceById(spaceId);
        return !!space?.admin && space.admin === space.device;
      };
    },

    isPending(): (spaceId: string) => boolean {
      return (spaceId) => {
        const space = this.spaceById(spaceId);
        if (!space?.admin || space.admin === space.device) return false;
        return !(this.membersBySpace[spaceId] ?? []).some((m) => m.author_id === space.device);
      };
    },

    isSpaceAdmin(): (spaceId: string, authorId: string) => boolean {
      return (spaceId, authorId) => this.spaceById(spaceId)?.admin === authorId;
    },

    canCreateRooms(): (spaceId: string) => boolean {
      return (spaceId) => !this.isEncrypted(spaceId) || this.isAdmin(spaceId);
    },

    memberByAuthor: (state) => (spaceId: string, authorId: string) =>
      (state.membersBySpace[spaceId] ?? []).find((m) => m.author_id === authorId),

    memberByEndpoint: (state) => (spaceId: string, endpointId: string) =>
      (state.membersBySpace[spaceId] ?? []).find((m) => m.endpoint_id === endpointId),

    isMine(): (spaceId: string, authorId: string) => boolean {
      return (spaceId, authorId) => this.memberByAuthor(spaceId, authorId)?.is_me ?? false;
    },

    memberNameFor(): (spaceId: string, authorId: string) => string {
      return (spaceId, authorId) => nameOf(this.memberByAuthor(spaceId, authorId), authorId);
    },

    displayNameFor(): (spaceId: string, authorId: string) => string {
      return (spaceId, authorId) => (this.isMine(spaceId, authorId) ? 'You' : this.memberNameFor(spaceId, authorId));
    },

    displayNameForEndpoint(): (spaceId: string, endpointId: string) => string {
      return (spaceId, endpointId) => nameOf(this.memberByEndpoint(spaceId, endpointId), endpointId);
    },
  },

  actions: {
    async init() {
      if (this.initialized) return;
      this.initialized = true;

      const current = ++session;
      queuedEvents = [];
      const unlisten = await listen<AppEvent>('app-event', (event) => {
        if (queuedEvents) {
          queuedEvents.push(event.payload);
        } else {
          this.dispatch(event.payload);
        }
      });
      if (current !== session) {
        unlisten();
        return;
      }
      unlistenAppEvents = unlisten;

      let snapshot: Snapshot | null = null;
      try {
        snapshot = await invoke<Snapshot>('snapshot');
      } catch (e) {
        console.error('failed to load snapshot', e);
      }
      if (current !== session) return;
      if (snapshot) this.applySnapshot(snapshot);

      const pending = queuedEvents ?? [];
      queuedEvents = null;
      for (const payload of pending) {
        this.dispatch(payload);
      }
    },

    applySnapshot(snapshot: Snapshot) {
      this.spaces = snapshot.spaces.map(({ id, name, admin, device }) => ({ id, name, admin, device }));
      this.brokenSpaces = snapshot.broken;
      this.roomsBySpace = Object.fromEntries(snapshot.spaces.map((s) => [s.id, s.rooms]));
      this.channelsBySpace = Object.fromEntries(snapshot.spaces.map((s) => [s.id, s.call_rooms]));
      this.membersBySpace = Object.fromEntries(snapshot.spaces.map((s) => [s.id, s.members]));
      this.participantsByRoom = Object.fromEntries(snapshot.spaces.flatMap((s) => Object.entries(s.participants)));
      this.call = snapshot.call;
      this.unreadRoomIds = Object.fromEntries(snapshot.unread.map((id) => [id, true]));
      this.online = snapshot.online;
      for (const space of this.spaces) {
        if (this.isAdmin(space.id)) void this.loadJoinRequests(space.id);
      }
    },

    dispatch(payload: AppEvent) {
      console.debug('[app-event]', payload);
      if (payload.type === 'NewMessage') {
        this.handleNewMessage(payload);
      } else if (payload.type === 'RoomUnreadChanged') {
        this.handleRoomUnreadChanged(payload);
      } else if (payload.type === 'MemberChanged') {
        this.handleMemberChanged(payload);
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
      } else if (payload.type === 'SpaceAdded') {
        this.replaceOrAddSpace({
          id: payload.space_id,
          name: payload.space_name,
          admin: payload.admin,
          device: payload.device,
        });
      } else if (payload.type === 'JoinRequestsChanged') {
        void this.loadJoinRequests(payload.space_id);
      } else if (payload.type === 'SpaceRemoved') {
        this.removeSpace(payload.space_id);
      } else if (payload.type === 'CallStateChanged') {
        this.call = payload.call;
      } else if (payload.type === 'OnlineChanged') {
        this.online = payload.online;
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
      const roomParticipants = (this.participantsByRoom[room_id] ??= []);
      if (!roomParticipants.includes(endpoint_id)) {
        roomParticipants.push(endpoint_id);
      }
    },

    handleCallParticipantLeft({ room_id, endpoint_id }: { space_id: string; room_id: string; endpoint_id: string }) {
      if (this.participantsByRoom[room_id]) {
        this.participantsByRoom[room_id] = this.participantsByRoom[room_id].filter((id) => id !== endpoint_id);
      }
    },

    handleNewMessage({ room_id, message }: { space_id: string; room_id: string; message: Message }) {
      const list = (this.messagesByRoom[room_id] ??= []);
      if (!list.some((m) => m.id === message.id)) {
        list.push(message);
        list.sort((a, b) => a.sent_at - b.sent_at);
      }
    },

    handleRoomUnreadChanged({ room_id, unread }: { space_id: string; room_id: string; unread: boolean }) {
      if (!unread) {
        delete this.unreadRoomIds[room_id];
      } else {
        this.unreadRoomIds[room_id] = true;
      }
    },

    async setActiveRoom(spaceId: string | null, roomId: string | null) {
      try {
        await invoke<void>('set_active_room', { spaceId, roomId });
      } catch (e) {
        console.error('failed to set active room', e);
      }
    },

    handleMemberChanged({ space_id, member }: { space_id: string; member: Member }) {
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
      if (this.isAdmin(info.id)) void this.loadJoinRequests(info.id);
    },

    removeSpace(spaceId: string) {
      this.spaces = this.spaces.filter((s) => s.id !== spaceId);
      delete this.joinRequestsBySpace[spaceId];
      for (const room of this.roomsBySpace[spaceId] ?? []) {
        delete this.messagesByRoom[room.id];
        delete this.unreadRoomIds[room.id];
      }
      for (const channel of this.channelsBySpace[spaceId] ?? []) {
        delete this.participantsByRoom[channel.id];
      }
      delete this.roomsBySpace[spaceId];
      delete this.channelsBySpace[spaceId];
      delete this.membersBySpace[spaceId];
    },

    async createSpace(name: string, encrypted: boolean) {
      const info = await invoke<SpaceInfo>('create_server', { name, encrypted });
      this.replaceOrAddSpace(info);
      return info;
    },

    async loadJoinRequests(spaceId: string) {
      if (!this.isAdmin(spaceId)) return;
      if (joinRequestLoads.has(spaceId)) {
        joinRequestLoads.set(spaceId, 'again');
        return;
      }
      const current = session;
      joinRequestLoads.set(spaceId, 'running');
      try {
        do {
          joinRequestLoads.set(spaceId, 'running');
          try {
            const requests = await invoke<JoinRequest[]>('join_requests', { spaceId });
            if (current !== session || !this.spaceById(spaceId)) return;
            this.joinRequestsBySpace[spaceId] = requests;
          } catch (e) {
            console.error('failed to load join requests', e);
          }
        } while (current === session && joinRequestLoads.get(spaceId) === 'again');
      } finally {
        if (current === session) joinRequestLoads.delete(spaceId);
      }
    },

    async admit(spaceId: string, request: JoinRequest) {
      await invoke<void>('admit', { spaceId, device: request.device, identity: request.endpoint_id });
      await this.loadJoinRequests(spaceId);
    },

    async removeDevice(spaceId: string, device: string) {
      await invoke<void>('remove_device', { spaceId, device });
    },

    async removeMember(spaceId: string, identity: string) {
      return invoke<number>('remove_member', { spaceId, identity });
    },

    async makeAdmin(spaceId: string, device: string, wait: boolean) {
      await invoke<void>('make_admin', { spaceId, device, wait });
    },

    async approveRelay(spaceId: string, endpoint: string, name: string) {
      await invoke<void>('approve_relay', { spaceId, endpoint, name });
    },

    async removeRelay(spaceId: string, endpoint: string) {
      await invoke<void>('remove_relay', { spaceId, endpoint });
    },

    async removeBrokenSpace(spaceId: string) {
      await invoke<void>('remove_broken_space', { spaceId });
      this.brokenSpaces = this.brokenSpaces.filter((s) => s.id !== spaceId);
    },

    async rejoinBrokenSpace(spaceId: string) {
      let info: SpaceInfo;
      try {
        info = await invoke<SpaceInfo>('rejoin_broken_space', { spaceId });
      } catch (e) {
        if (this.spaceById(spaceId)) this.brokenSpaces = this.brokenSpaces.filter((s) => s.id !== spaceId);
        throw e;
      }
      this.brokenSpaces = this.brokenSpaces.filter((s) => s.id !== spaceId);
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
      this.removeSpace(spaceId);
    },

    async createRoom(spaceId: string, name: string) {
      const room = await invoke<RoomInfo>('create_room', { spaceId, name });
      this.handleNewRoom({ space_id: spaceId, room_id: room.id, room_name: room.name });
      return room;
    },

    async createChannel(spaceId: string, name: string) {
      const channel = await invoke<RoomInfo>('create_call_room', { spaceId, name });
      this.handleNewCallRoom({ space_id: spaceId, room_id: channel.id, room_name: channel.name });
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
      const merged = new Map((this.messagesByRoom[roomId] ?? []).map((m) => [m.id, m]));
      for (const message of messages) {
        merged.set(message.id, message);
      }
      this.messagesByRoom[roomId] = Array.from(merged.values()).sort((a, b) => a.sent_at - b.sent_at);
    },

    async sendMessage(spaceId: string, roomId: string, content: string) {
      await invoke<void>('send_message', { spaceId, roomId, content });
    },

    async sendImage(spaceId: string, roomId: string) {
      await invoke<boolean>('send_image', { spaceId, roomId });
    },

    async sendFile(spaceId: string, roomId: string) {
      await invoke<boolean>('send_file', { spaceId, roomId });
    },

    async getMedia(spaceId: string, roomId: string, mediaKey: string) {
      return invoke<string | null>('get_media', { spaceId, roomId, mediaKey });
    },

    async saveMedia(spaceId: string, roomId: string, mediaKey: string, filename: string) {
      await invoke<void>('save_media', { spaceId, roomId, mediaKey, filename });
    },

    async joinCallRoom(spaceId: string, roomId: string) {
      if (this.call?.room_id === roomId) {
        this.expandCall();
        return;
      }
      this.call = await invoke<CallState>('join_call_room', { spaceId, roomId });
      this.callViewMode = 'fullscreen';
    },

    async leaveCallRoom() {
      await invoke<void>('leave_call_room');
      this.call = null;
    },

    /** Drops all session state (call state included) on logout, so the next identity's init() starts fresh. */
    reset() {
      session++;
      joinRequestLoads.clear();
      queuedEvents = null;
      unlistenAppEvents?.();
      unlistenAppEvents = null;
      this.$reset();
    },

    minimizeCall() {
      this.callViewMode = 'minimized';
    },

    expandCall() {
      this.callViewMode = 'fullscreen';
    },

    async setMuted(muted: boolean) {
      this.call = await invoke<CallState | null>('set_muted', { muted });
    },
  },
});
