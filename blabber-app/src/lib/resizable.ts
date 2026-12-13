import { ref } from 'vue';

const STORAGE_PREFIX = 'blabber:width:';

export function artPxSize(): number {
  return parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--px')) || 1;
}

export function useResizableWidth(key: string, initial: number, min: number, max: number, direction: 1 | -1) {
  const clamp = (w: number) => {
    const step = artPxSize();
    return Math.round(Math.min(max, Math.max(min, w)) / step) * step;
  };
  const stored = Number(localStorage.getItem(STORAGE_PREFIX + key));
  const width = ref(clamp(stored || initial));
  const dragging = ref(false);

  function startResize(e: PointerEvent) {
    const handle = e.currentTarget as HTMLElement;
    const startX = e.clientX;
    const startWidth = width.value;
    dragging.value = true;
    handle.setPointerCapture(e.pointerId);
    document.body.style.cursor = 'col-resize';
    document.body.style.userSelect = 'none';

    const move = (ev: PointerEvent) => {
      width.value = clamp(startWidth + (ev.clientX - startX) * direction);
    };
    const end = () => {
      dragging.value = false;
      handle.removeEventListener('pointermove', move);
      handle.removeEventListener('pointerup', end);
      handle.removeEventListener('pointercancel', end);
      document.body.style.cursor = '';
      document.body.style.userSelect = '';
      localStorage.setItem(STORAGE_PREFIX + key, String(width.value));
    };
    handle.addEventListener('pointermove', move);
    handle.addEventListener('pointerup', end);
    handle.addEventListener('pointercancel', end);
  }

  function resetWidth() {
    width.value = clamp(initial);
    localStorage.removeItem(STORAGE_PREFIX + key);
  }

  return { width, dragging, startResize, resetWidth };
}
