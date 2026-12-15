import { computed, toValue, type MaybeRefOrGetter } from 'vue';
import { isPressable, type FrameName } from '@/lib/pixel-ui';
import { api, type SoundEffect } from '@/lib/tauri';

export type PressSound = SoundEffect | false | 'auto';


export function usePressSound(frame: MaybeRefOrGetter<FrameName>, sound: MaybeRefOrGetter<PressSound> = 'auto') {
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
    api.playSoundEffect(id).catch(() => {});
  };
}
