import { reactive } from 'vue';

// pixel-art icons: every src/assets/icons/<name>.png is an icon called <name> (named after the lucide icon it
// replaces). Drawn white-on-transparent; only the alpha counts, the colour comes from currentColor, so the usual
// text-* classes, hover colours and both themes keep working. A new icon only needs its png in that folder.

const files = import.meta.glob('../assets/icons/*.png', {
  eager: true,
  query: '?inline',
  import: 'default',
}) as Record<string, string>;

export interface PixelIcon {
  /** size in art px, read from the png header */
  width: number;
  height: number;
  dataUrl: string;
}

/** png width/height live at bytes 16..24 (IHDR), so the size is known synchronously and layout never jumps */
function pngSize(dataUrl: string): [number, number] {
  const bytes = atob(dataUrl.slice(dataUrl.indexOf(',') + 1, dataUrl.indexOf(',') + 1 + 44));
  const u32 = (o: number) =>
    ((bytes.charCodeAt(o) << 24) | (bytes.charCodeAt(o + 1) << 16) | (bytes.charCodeAt(o + 2) << 8) | bytes.charCodeAt(o + 3)) >>> 0;
  return [u32(16), u32(20)];
}

export const ICONS: Record<string, PixelIcon> = {};
for (const [path, dataUrl] of Object.entries(files)) {
  const name = path.slice(path.lastIndexOf('/') + 1, -'.png'.length);
  const [width, height] = pngSize(dataUrl);
  ICONS[name] = { width, height, dataUrl };
}

/** name -> svg path of the opaque pixels, one rect per horizontal run; filled in once the png is decoded */
const paths = reactive<Record<string, string>>({});
const pending = new Set<string>();

async function trace(name: string, icon: PixelIcon) {
  const img = new Image();
  img.src = icon.dataUrl;
  await img.decode();
  const canvas = document.createElement('canvas');
  canvas.width = icon.width;
  canvas.height = icon.height;
  const ctx = canvas.getContext('2d', { willReadFrequently: true })!;
  ctx.drawImage(img, 0, 0);
  const { data } = ctx.getImageData(0, 0, icon.width, icon.height);
  let d = '';
  for (let y = 0; y < icon.height; y++) {
    let x = 0;
    while (x < icon.width) {
      if (data[(y * icon.width + x) * 4 + 3] < 128) { x++; continue; }
      const start = x;
      while (x < icon.width && data[(y * icon.width + x) * 4 + 3] >= 128) x++;
      d += `M${start} ${y}h${x - start}v1h${start - x}z`;
    }
  }
  paths[name] = d;
}

/** svg path for an icon; empty until it's decoded (a few ms, once per icon for the app's lifetime) */
export function iconPath(name: string): string {
  const icon = ICONS[name];
  if (!icon) return '';
  if (paths[name] === undefined && !pending.has(name)) {
    pending.add(name);
    trace(name, icon).catch((e) => console.warn(`pixel-icons: failed to decode ${name}.png`, e));
  }
  return paths[name] ?? '';
}
