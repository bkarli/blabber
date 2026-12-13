<script setup lang="ts">
import CallOverlay from '@/components/call/CallOverlay.vue';
import TitleBar from '@/components/layout/TitleBar.vue';
</script>

<template>
  <div class="flex h-screen w-screen flex-col overflow-hidden">
    <TitleBar />
    <div class="min-h-0 flex-1 overflow-auto">
      <router-view />
    </div>
  </div>
  <CallOverlay />
</template>
