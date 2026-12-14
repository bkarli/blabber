<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue';
import { getCurrentWindow } from '@tauri-apps/api/window';
import PxButton from '@/components/pixel/PxButton.vue';
import PxIcon from '@/components/pixel/PxIcon.vue';


const appWindow = getCurrentWindow();
const maximized = ref(false);
let unlistenResize: (() => void) | undefined;

async function syncMaximized() {
  maximized.value = await appWindow.isMaximized();
}

onMounted(async () => {
  await syncMaximized();
  unlistenResize = await appWindow.onResized(syncMaximized);
});

onUnmounted(() => unlistenResize?.());
</script>

<template>
  <header
    data-tauri-drag-region
    class="flex shrink-0 select-none items-center justify-between bg-chat pl-3 pr-1"
    style="height: var(--titlebar-h)"
  >
    <span data-tauri-drag-region class="text-sm font-semibold text-title-name">Blabber</span>
    <div class="flex items-center gap-1">
      <PxButton frame="ghostbutton" class="text-muted-foreground hover:text-foreground" title="Minimize" @click="appWindow.minimize()">
        <PxIcon name="minus" />
      </PxButton>
      <PxButton
        frame="ghostbutton"
        class="text-muted-foreground hover:text-foreground"
        :title="maximized ? 'Restore' : 'Maximize'"
        @click="appWindow.toggleMaximize()"
      >
        <PxIcon name="copy" v-if="maximized" />
        <PxIcon name="square" v-else />
      </PxButton>
      <PxButton frame="ghostbutton" class="text-muted-foreground hover:text-destructive" title="Close" @click="appWindow.close()">
        <PxIcon name="x" />
      </PxButton>
    </div>
  </header>
</template>
