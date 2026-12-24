<script setup lang="ts">
import { computed, ref } from 'vue';
import PxTextField from '@/components/pixel/PxTextField.vue';
import PxButton from '@/components/pixel/PxButton.vue';
import { useAppStore } from '@/stores/app';
import PxIcon from '@/components/pixel/PxIcon.vue';
import { inputBlockedText } from '@/lib/archive';

const props = defineProps<{ spaceId: string; roomId: string }>();
const store = useAppStore();

const content = ref('');
const sending = ref(false);
const blocked = computed(() => {
  const archive = store.archiveFor(props.roomId);
  return archive ? inputBlockedText(archive.status) : null;
});
const disabled = computed(() => sending.value || !!blocked.value);

async function send() {
  if (!content.value.trim() || disabled.value) return;
  sending.value = true;
  const toSend = content.value.trim();
  content.value = '';
  try {
    await store.sendMessage(props.spaceId, props.roomId, toSend);
  } catch (e) {
    console.error('failed to send message', e);
    content.value = toSend;
  } finally {
    sending.value = false;
  }
}

async function upload(send: (spaceId: string, roomId: string) => Promise<void>) {
  if (disabled.value) return;
  sending.value = true;
  try {
    await send(props.spaceId, props.roomId);
  } catch (e) {
    console.error('failed to upload', e);
  } finally {
    sending.value = false;
  }
}
</script>

<template>
  <div class="flex h-16 gap-2 px-line-t p-3" :title="blocked ?? undefined">
    <PxButton frame="ghostbutton" class="self-center" :disabled="disabled" @click="upload(store.sendImage)">
      <PxIcon name="image" />
    </PxButton>
    <PxButton frame="ghostbutton" class="self-center" :disabled="disabled" @click="upload(store.sendFile)">
      <PxIcon name="paperclip" />
    </PxButton>
    <PxTextField
      v-model="content"
      :placeholder="blocked ?? 'Message...'"
      :disabled="disabled"
      @keyup.enter="send"
    />
    <PxButton frame="sendbutton" :sound="false" class="text-chat disabled:text-chat" :disabled="disabled || !content.trim()" @click="send">
      <PxIcon name="send" />
    </PxButton>
  </div>
</template>
