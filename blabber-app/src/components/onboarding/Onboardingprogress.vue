<script setup lang="ts">
defineProps<{
  current: number
  total: number
}>()
</script>

<template>
  <div class="flex items-center justify-center gap-1.5" role="presentation">
    <div
      v-for="i in total"
      :key="i"
      class="h-1.5 rounded-full transition-all duration-300"
      :class="i - 1 === current ? 'w-5 bg-primary' : 'w-1.5 bg-border'"
    />
  </div>
</template>
