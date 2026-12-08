<script setup lang="ts">
import { computed } from 'vue'
import { useRouter } from 'vue-router'
import { useOnboardingStore } from '@/stores/onboarding'
import { useAuthStore } from '@/stores/auth'
import WelcomeStep from '@/components/onboarding/WelcomeStep.vue'

const onboarding = useOnboardingStore()
const auth = useAuthStore()
const router = useRouter()

const showProgress = computed(() => onboarding.step !== 'creating')

function handleDisplayName(name: string) {
  onboarding.displayName = name
  onboarding.next()
}

function handleSecure(passphrase: string) {
  onboarding.passphrase = passphrase
  onboarding.next() // -> 'creating'
}

async function handleReadyToCreate() {
  // Swap this for the real Tauri call, e.g.
  // await invoke('create_identity', { displayName, passphrase })
  await auth.createIdentity({
    displayName: onboarding.displayName,
    passphrase: onboarding.passphrase,
  })

  onboarding.reset()
  router.replace({ name: 'spaces' })
}
</script>

<template>
  <div class="min-h-screen w-full flex flex-col items-center justify-center bg-background px-6 py-10">
    <div class="flex-1 flex items-center justify-center w-full">
      <Transition name="fade-slide" mode="out-in">
        <WelcomeStep
          v-if="onboarding.step === 'welcome'"
          key="welcome"
          @next="onboarding.next"
        />
      </Transition>
    </div>

    <OnboardingProgress
      v-if="showProgress"
      :current="onboarding.stepIndex"
      :total="onboarding.totalSteps"
      class="mb-2"
    />
  </div>
</template>

<style scoped>
.fade-slide-enter-active,
.fade-slide-leave-active {
  transition: all 0.25s ease;
}
.fade-slide-enter-from {
  opacity: 0;
  transform: translateX(16px);
}
.fade-slide-leave-to {
  opacity: 0;
  transform: translateX(-16px);
}
</style>
