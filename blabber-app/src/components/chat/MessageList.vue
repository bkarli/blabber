<script setup lang="ts">
import { initials } from '@/lib/utils';
import { computed, watch, onMounted, nextTick, ref } from 'vue';
import { ScrollArea } from '@/components/ui/scroll-area';
import { Avatar, AvatarFallback } from '@/components/ui/avatar';
import { Bubble, BubbleContent, BubbleGroup } from '@/components/ui/bubble';
import { Message, MessageAvatar, MessageContent } from '@/components/ui/message';
import { Dialog, DialogContent } from '@/components/ui/dialog';
import { useAppStore, type MessageContent as MsgContent } from '@/stores/app';
import { frameAttrs, frameStyle } from '@/lib/pixel-ui';
import PxIcon from '@/components/pixel/PxIcon.vue';
import { LOCKED_TEXT, hidesHistory } from '@/lib/archive';

const props = defineProps<{ spaceId: string; roomId: string }>();
const store = useAppStore();

const locked = computed(() => {
  const archive = store.archiveFor(props.roomId);
  return !!archive && hidesHistory(archive.status);
});
const messages = computed(() => (locked.value ? [] : store.messagesFor(props.roomId)));

interface ContentWithTime {
  id: string;
  content: MsgContent;
  sentAt: number;
}

interface MessageGroup {
  id: string;
  author: string;
  sentAt: number;
  contents: ContentWithTime[];
  isOwn: boolean;
}

const grouped = computed(() => {
  const groups: MessageGroup[] = [];
  for (const msg of messages.value) {
    const isOwn = store.isMine(props.spaceId, msg.author);
    const last = groups[groups.length - 1];
    if (last && last.author === msg.author) {
      last.contents.push({ id: msg.id, content: msg.content, sentAt: msg.sent_at });
    } else {
      groups.push({
        id: msg.id,
        author: msg.author,
        sentAt: msg.sent_at,
        contents: [{ id: msg.id, content: msg.content, sentAt: msg.sent_at }],
        isOwn,
      });
    }
  }
  return groups;
});

const lightboxOpen = ref(false);
const lightboxSrc = ref<string | null>(null);

async function openFullImage(mediaKey: string, mime: string) {
  const base64 = await store.getMedia(props.spaceId, props.roomId, mediaKey);
  if (base64) {
    lightboxSrc.value = `data:${mime};base64,${base64}`;
    lightboxOpen.value = true;
  }
}

async function downloadFile(mediaKey: string, filename: string) {
  try {
    await store.saveMedia(props.spaceId, props.roomId, mediaKey, filename);
  } catch (e) {
    console.error('failed to save file', e);
  }
}

function displayName(authorId: string) {
  return store.displayNameFor(props.spaceId, authorId);
}

function scrollToBottom() {
  nextTick(() => {
    const viewport = document.querySelector('[data-message-scroll] [data-reka-scroll-area-viewport]');
    viewport?.scrollTo({ top: viewport.scrollHeight, behavior: 'smooth' });
  });
}

async function load() {
  await store.loadMessages(props.spaceId, props.roomId);
  scrollToBottom();
}

onMounted(load);
watch(() => props.roomId, load);
watch(messages, scrollToBottom, { deep: true });

function formatTime(ms: number) {
  return new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
}

</script>

<template>
  <ScrollArea data-message-scroll class="min-h-0 flex-1 bg-chat px-4">
    <div class="flex flex-col gap-4 py-4">
      <Message
        v-for="group in grouped"
        :key="group.id"
        :align="group.isOwn ? 'end' : 'start'"
        class="max-w-full"
      >
        <MessageAvatar>
          <Avatar>
            <AvatarFallback :own="group.isOwn">
              {{ initials(store.memberNameFor(spaceId, group.author)) }}
            </AvatarFallback>
          </Avatar>
        </MessageAvatar>
        <MessageContent class="flex-1 min-w-0">
          <div class="mb-1 flex items-baseline gap-2" :class="{ 'self-end': group.isOwn }">
            <span class="text-sm font-semibold" :class="group.isOwn ? 'text-title-you' : 'text-title-name'">{{ displayName(group.author) }}</span>
            <span class="text-xs text-muted-foreground">{{ formatTime(group.sentAt) }}</span>
          </div>

          <BubbleGroup>
            <template v-for="item in group.contents" :key="item.id">
              <!-- ghost variant: no shadcn fill or rounding; its max-w-full needs the data-variant override -->
              <Bubble
                v-if="'Text' in item.content"
                variant="ghost"
                class="max-w-[320px] data-[variant=ghost]:max-w-[320px] w-fit break-words whitespace-pre-wrap"
              >
                <BubbleContent
                  v-bind="frameAttrs(group.isOwn ? 'ownbubble' : 'bubble')"
                  :style="frameStyle(group.isOwn ? 'ownbubble' : 'bubble')"
                  class="px-frame rounded-none border-0"
                  :class="group.isOwn ? 'text-primary-foreground' : 'text-foreground'"
                >{{ item.content.Text.text }}</BubbleContent>
              </Bubble>

              <div
                v-else-if="'Image' in item.content"
                v-bind="frameAttrs(group.isOwn ? 'ownmedia' : 'media')"
                :style="frameStyle(group.isOwn ? 'ownmedia' : 'media')"
                class="px-frame max-w-[240px] w-fit cursor-pointer"
                @click="openFullImage(item.content.Image.media_key, item.content.Image.mime)"
              >
                <img
                  :src="`data:${item.content.Image.mime};base64,${item.content.Image.thumbnail_base64}`"
                  :alt="item.content.Image.filename"
                  class="block max-h-[240px] max-w-[240px] w-auto h-auto object-contain"
                  loading="lazy"
                />
              </div>

              <div
                v-else-if="'File' in item.content"
                v-bind="frameAttrs(group.isOwn ? 'ownbubble' : 'bubble')"
                :style="frameStyle(group.isOwn ? 'ownbubble' : 'bubble')"
                class="px-frame flex w-fit cursor-pointer items-center gap-2"
                :class="group.isOwn ? 'text-primary-foreground' : 'text-foreground'"
                @click="downloadFile(item.content.File.media_key, item.content.File.filename)"
              >
                <PxIcon name="file" class="opacity-70" />
                <div class="min-w-0">
                  <p class="truncate text-sm font-medium">{{ item.content.File.filename }}</p>
                  <p class="text-xs opacity-70">{{ (item.content.File.size / 1024).toFixed(1) }} KB</p>
                </div>
                <PxIcon name="download" class="shrink-0 opacity-70" />
              </div>
            </template>
          </BubbleGroup>
        </MessageContent>
      </Message>

      <div v-if="locked" class="flex flex-col items-center gap-2 py-8 text-center text-sm text-muted-foreground">
        <PxIcon name="eye-off" :scale="2" />
        <p>{{ LOCKED_TEXT }}</p>
      </div>
      <p v-else-if="messages.length === 0" class="py-8 text-center text-sm text-muted-foreground">
        No messages yet. Say hello!
      </p>
    </div>
  </ScrollArea>

  <Dialog v-model:open="lightboxOpen">
    <DialogContent class="max-w-3xl">
      <div v-if="lightboxSrc" v-bind="frameAttrs('media')" :style="frameStyle('media')" class="px-frame">
        <img :src="lightboxSrc" class="w-full" />
      </div>
    </DialogContent>
  </Dialog>
</template>
