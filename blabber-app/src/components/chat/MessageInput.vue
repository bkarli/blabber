<script setup lang="ts">
import { ref } from 'vue';
import PxTextField from '@/components/pixel/PxTextField.vue';
import PxButton from '@/components/pixel/PxButton.vue';
import { open } from '@tauri-apps/plugin-dialog';
import { useAppStore } from '@/stores/app';
import PxIcon from '@/components/pixel/PxIcon.vue';

const props = defineProps<{ spaceId: string; roomId: string }>();
const store = useAppStore();

const content = ref('');
const sending = ref(false);

async function send() {
  if (!content.value.trim() || sending.value) return;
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

async function pickImage() {
  const selected = await open({
    multiple: false,
    filters: [{ name: 'Images', extensions: ['png', 'jpg', 'jpeg', 'gif', 'webp'] }],
  });
  if (!selected) return;

  try {
    await store.sendImage(props.spaceId, props.roomId, selected as string);
  } catch (e) {
    console.error('failed to send image', e);
  }
}

async function pickFile() {
  const selected = await open({ multiple: false });
  if (!selected) return;

  try {
    await store.sendFile(props.spaceId, props.roomId, selected as string);
  } catch (e) {
    console.error('failed to send file', e);
  }
}
</script>

<template>
  <div class="flex h-16 gap-2 px-line-t p-3">
    <PxButton frame="ghostbutton" class="self-center" :disabled="sending" @click="pickImage">
      <PxIcon name="image" />
    </PxButton>
    <PxButton frame="ghostbutton" class="self-center" :disabled="sending" @click="pickFile">
      <PxIcon name="paperclip" />
    </PxButton>
    <PxTextField
      v-model="content"
      placeholder="Message..."
      :disabled="sending"
      @keyup.enter="send"
    />
    <PxButton frame="sendbutton" :sound="false" class="text-chat disabled:text-chat" :disabled="sending || !content.trim()" @click="send">
      <PxIcon name="send" />
    </PxButton>
  </div>
</template>
