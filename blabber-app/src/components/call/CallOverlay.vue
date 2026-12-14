<script setup lang="ts">
import { useAppStore } from '@/stores/app';
import CallFullscreen from '@/components/call/CallFullscreen.vue';
import CallMinimizedPill from '@/components/call/CallMinimizedPill.vue';

const store = useAppStore();
</script>

<template>
  <template v-if="store.call">
    <CallFullscreen v-if="store.callViewMode === 'fullscreen'" :space-id="store.call.space_id" />
    <CallMinimizedPill v-else :space-id="store.call.space_id" />
  </template>
</template>
