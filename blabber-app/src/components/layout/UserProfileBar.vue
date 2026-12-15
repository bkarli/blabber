<script setup lang="ts">
import { ref } from 'vue';
import { useAuthStore } from '@/stores/auth';
import { useAppStore } from '@/stores/app';
import PxButton from '@/components/pixel/PxButton.vue';
import { Avatar, AvatarFallback } from '@/components/ui/avatar';
import IdentitySettingsDrawer from '@/components/settings/IdentitySettingsDrawer.vue';
import PxIcon from '@/components/pixel/PxIcon.vue';

const auth = useAuthStore();
const store = useAppStore();
const settingsOpen = ref(false);
</script>

<template>
  <div class="flex h-16 shrink-0 items-center gap-3 px-line-t px-3">
    <Avatar class="h-10 w-10">
      <AvatarFallback own class="text-sm font-semibold">Me</AvatarFallback>
    </Avatar>
    <div class="flex-1 min-w-0">
      <p class="truncate text-sm font-medium">{{ auth.displayName ?? 'You' }}</p>
      <p class="truncate text-xs text-muted-foreground" title="Connected to a relay, peers can reach you">
        {{ store.online ? 'Online' : 'Offline' }}
      </p>
    </div>
    <PxButton frame="ghostbutton" class="text-muted-foreground hover:text-foreground" title="Settings" @click="settingsOpen = true">
      <PxIcon name="settings" />
    </PxButton>
  </div>

  <IdentitySettingsDrawer v-model:open="settingsOpen" />
</template>
