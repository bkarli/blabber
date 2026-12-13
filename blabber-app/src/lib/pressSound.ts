import { computed, toValue, type MaybeRefOrGetter } from 'vue';
import { isPressable, type FrameName } from '@/lib/pixel-ui';
import type { SoundEffectId } from '@/lib/soundEffects';
import { useSoundEffectsStore } from '@/stores/soundEffects';

export type PressSound = SoundEffectId | false | 'auto';


export function usePressSound(frame: MaybeRefOrGetter<FrameName>, sound: MaybeRefOrGetter<PressSound> = 'auto') {
  const soundEffects = useSoundEffectsStore();
  const resolved = computed(() => {
    const s = toValue(sound);
    return s === 'auto' ? (isPressable(toValue(frame)) ? 'click' : false) : s;
  });

  return function onPress(event: PointerEvent | KeyboardEvent) {
    const id = resolved.value;
    if (!id) return;
    if (event instanceof PointerEvent && event.button !== 0) return;
    if (event instanceof KeyboardEvent && event.repeat) return;
    const el = event.currentTarget as HTMLElement | null;
    if (el && (el.matches(':disabled') || el.getAttribute('aria-disabled') === 'true')) return;
    if (el?.getAttribute('data-state') === 'active') return;
    soundEffects.play(id);
  };
}
