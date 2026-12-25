
export const PX_STATES = ['normal', 'hovered', 'clicked', 'disabled', 'selected', 'focused'] as const;
export type PxState = (typeof PX_STATES)[number];

const STATE_ALIASES: Record<string, PxState> = { pressed: 'clicked' };

type Sides = [top: number, right: number, bottom: number, left: number];

export interface FrameDef {

  sprite?: string;

  states?: Partial<Record<PxState, PxState>>;

  slice?: Sides;

  padding?: Sides;

  minHeight?: number;

  size?: [number, number];

  height?: number;

  shift?: Partial<Record<PxState, number>>;
}

export const FRAMES = {

  button: {
    slice: [10, 9, 10, 6],
    padding: [1, 5, 5, 5],
    height: 20,
    shift: { hovered: 1, clicked: 3 },
  },

  ghostbutton: { states: { clicked: 'hovered' }, padding: [0, 0, 0, 0], size: [12, 12] },

  dotdirect: { size: [4, 4] },
  dotrelayed: { size: [4, 4] },
  dotoffline: { size: [4, 4] },
  dotunread: { sprite: 'dotdirect', size: [4, 4] },

  bubble: { slice: [1, 1, 1, 1], padding: [4, 6, 4, 6] },
  ownbubble: { slice: [1, 1, 1, 1], padding: [4, 6, 4, 6] },

  media: { sprite: 'bubble', slice: [1, 1, 1, 1], padding: [1, 1, 1, 1] },
  ownmedia: { sprite: 'ownbubble', slice: [1, 1, 1, 1], padding: [1, 1, 1, 1] },

  avatar: { sprite: 'bubble', slice: [1, 1, 1, 1], padding: [0, 0, 0, 0] },
  ownavatar: { sprite: 'ownbubble', slice: [1, 1, 1, 1], padding: [0, 0, 0, 0] },

  select: { slice: [3, 3, 3, 3], padding: [3, 5, 3, 5], minHeight: 20 },
  selectlist: { slice: [3, 3, 3, 3], padding: [2, 2, 2, 2] },

  panel: { slice: [3, 4, 4, 3] },

  segment: { slice: [3, 3, 3, 3], padding: [1, 1, 1, 1] },
  chatsegment: { slice: [3, 3, 3, 3], padding: [1, 1, 1, 1] },

  tab: {
    sprite: 'button',
    states: { selected: 'clicked' },
    slice: [10, 9, 10, 6],
    padding: [1, 5, 5, 5],
    height: 20,
    shift: { hovered: 1, clicked: 3 },
  },

  text: { slice: [3, 3, 3, 3], padding: [3, 5, 3, 5], minHeight: 20 },
  checkbox: { sprite: 'text', slice: [3, 3, 3, 3], size: [9, 9] },

  sendbutton: {
    states: { disabled: 'clicked' },
    padding: [3, 0, 6, 0],
    size: [16, 20],
    shift: { hovered: 1, clicked: 3 },
  },

  ghostrow: { sprite: 'ghostbutton', states: { clicked: 'hovered' }, slice: [3, 3, 3, 3], padding: [0, 4, 0, 4], minHeight: 16 },
  spacebutton: {
    sprite: 'button',
    states: { selected: 'clicked' },
    slice: [10, 9, 10, 6],
    padding: [1, 0, 5, 0],
    size: [20, 20],
    shift: { hovered: 1, clicked: 3 },
  },
  spacebuttonwide: {
    sprite: 'button',
    states: { selected: 'clicked' },
    slice: [10, 9, 10, 6],
    padding: [1, 5, 5, 5],
    height: 20,
    shift: { hovered: 1, clicked: 3 },
  },
} satisfies Record<string, FrameDef>;

export type FrameName = keyof typeof FRAMES;

const files = import.meta.glob('../assets/ui/*.png', {
  eager: true,
  query: '?url',
  import: 'default',
}) as Record<string, string>;

const toState = (s: string): PxState | undefined =>
  (PX_STATES as readonly string[]).includes(s) ? (s as PxState) : STATE_ALIASES[s];

/** frame name -> state -> asset url, parsed from `<state>_<frame>.png` or `<frame>_<state>.png`. */
const sprites: Record<string, Partial<Record<PxState, string>>> = {};
for (const [path, url] of Object.entries(files)) {
  const base = path.slice(path.lastIndexOf('/') + 1, -'.png'.length);
  const first = base.slice(0, base.indexOf('_'));
  const last = base.slice(base.lastIndexOf('_') + 1);
  let state: PxState | undefined, frame: string;
  if ((state = toState(first))) frame = base.slice(first.length + 1);
  else if ((state = toState(last))) frame = base.slice(0, -(last.length + 1));
  else {
    console.warn(`pixel-ui: ignoring ${base}.png (expected <state>_<frame>.png or <frame>_<state>.png, state = ${PX_STATES.join('|')})`);
    continue;
  }
  (sprites[frame] ??= {})[state] = url;
}

const px = (n: number) => `calc(var(--px) * ${n})`;


export function frameStyle(name: FrameName): Record<string, string> {
  const def: FrameDef = FRAMES[name];
  if (!spriteFor(name, 'normal')) console.warn(`pixel-ui: frame "${name}" has no normal sprite (${def.sprite ?? name})`);
  const set = sprites[def.sprite ?? name] ?? {};
  const url = (s: PxState) => `url("${set[drawnState(name, s)] ?? ''}")`;
  const dy = (s: PxState) => String(def.shift?.[drawnState(name, s)] ?? 0);
  const [t, r, b, l] = def.slice ?? [0, 0, 0, 0];
  const style: Record<string, string> = {
    '--px-t': String(t),
    '--px-r': String(r),
    '--px-b': String(b),
    '--px-l': String(l),
    '--px-img': url('normal'),
    '--px-img-hovered': url('hovered'),
    '--px-img-clicked': url('clicked'),
    '--px-img-disabled': url('disabled'),
    '--px-img-selected': url('selected'),
    '--px-img-focused': url('focused'),
    ...Object.fromEntries(PX_STATES.map((s) => [`--px-dy-${s}`, dy(s)])),
  };
  if (def.padding) {
    const [pt, pr, pb, pl] = def.padding;
    style.padding = `calc(var(--px) * (${pt} + var(--px-dy))) ${px(pr)} calc(var(--px) * (${pb} - var(--px-dy))) ${px(pl)}`;
  }
  if (def.minHeight) style.minHeight = px(def.minHeight);
  if (def.height) style.height = px(def.height);
  if (def.size) {
    style.width = px(def.size[0]);
    style.height = px(def.size[1]);
  }
  return style;
}

function drawnState(name: FrameName, state: PxState): PxState {
  const def: FrameDef = FRAMES[name];
  const want = def.states?.[state] ?? state;
  if (sprites[def.sprite ?? name]?.[want]) return want;
  if (state === 'selected') return drawnState(name, 'hovered');
  return def.states?.normal ?? 'normal';
}

function spriteFor(name: FrameName, state: PxState): string | undefined {
  const def: FrameDef = FRAMES[name];
  return sprites[def.sprite ?? name]?.[def.states?.[state] ?? state];
}

export function isPressable(name: FrameName): boolean {
  return ((FRAMES[name] as FrameDef).shift?.clicked ?? 0) > 0;
}

export function frameAttrs(name: FrameName): Record<string, string | undefined> {
  return {
    'data-px-fit': (FRAMES[name] as FrameDef).slice === undefined ? '' : undefined,
    'data-px-focus': spriteFor(name, 'focused') ? '' : undefined,
  };
}

export const SPACE_SIDEBAR_WIDTH = FRAMES.spacebutton.size[0] + 12;

export const artPx = px;


export interface LineDef {
  thickness: number;
  cap: number;
}

export const LINES = {
  // 1x16, plain #596F7D (= outline of spacebutton_normal)
  divider_v: { thickness: 1, cap: 0 },
  // 16x1, plain #596F7D (= outline of spacebutton_normal)
  divider_h: { thickness: 1, cap: 0 },
} satisfies Record<string, LineDef>;


export function installPixelLines(): void {
  const root = document.documentElement.style;
  for (const [name, def] of Object.entries(LINES) as [string, LineDef][]) {
    const url = sprites[name]?.normal;
    if (!url) console.warn(`pixel-ui: line "${name}" has no normal sprite (normal_${name}.png)`);
    root.setProperty(`--px-${name}-img`, url ? `url("${url}")` : 'none');
    root.setProperty(`--px-${name}-w`, String(def.thickness));
    root.setProperty(`--px-${name}-cap`, String(def.cap));
  }
}
