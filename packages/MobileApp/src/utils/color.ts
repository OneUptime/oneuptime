type ColorInput =
  | string
  | {
      r?: number;
      g?: number;
      b?: number;
      red?: number;
      green?: number;
      blue?: number;
      value?: string;
      color?: string;
    }
  | null
  | undefined;

function toChannel(value: number | undefined): number {
  if (typeof value !== "number" || Number.isNaN(value)) {
    return 0;
  }

  return Math.max(0, Math.min(255, Math.round(value)));
}

/**
 * Whether a channel field actually carries a number we can use.
 *
 * toChannel cannot answer this: it returns 0 both for a channel that is genuinely
 * zero and for one that is missing entirely, and telling those two apart is the
 * whole point here.
 */
function isChannel(value: number | undefined): boolean {
  return typeof value === "number" && !Number.isNaN(value);
}

function normalizeHex(color: string): string | null {
  const trimmed: string = color.trim();

  const hex6: RegExp = /^#?([0-9a-fA-F]{6})$/;
  const hex3: RegExp = /^#?([0-9a-fA-F]{3})$/;

  const sixMatch: RegExpExecArray | null = hex6.exec(trimmed);
  if (sixMatch) {
    return `#${sixMatch[1]}`.toLowerCase();
  }

  const threeMatch: RegExpExecArray | null = hex3.exec(trimmed);
  if (threeMatch) {
    const expanded: string = threeMatch[1]
      .split("")
      .map((ch: string) => {
        return ch + ch;
      })
      .join("");
    return `#${expanded}`.toLowerCase();
  }

  return null;
}

export function rgbToHex(color: ColorInput): string {
  if (!color) {
    return "#9ca3af";
  }

  if (typeof color === "string") {
    return normalizeHex(color) || "#9ca3af";
  }

  if (typeof color.value === "string") {
    return normalizeHex(color.value) || "#9ca3af";
  }

  if (typeof color.color === "string") {
    return normalizeHex(color.color) || "#9ca3af";
  }

  const rawR: number | undefined = color.r ?? color.red;
  const rawG: number | undefined = color.g ?? color.green;
  const rawB: number | undefined = color.b ?? color.blue;

  /*
   * An object that names no channel at all still reaches this point - an empty
   * object, one carrying only a name, or one whose `value` was a number rather
   * than a hex string. Without this guard each missing channel becomes 0 and
   * the function returns "#000000": a badge that renders black-on-dark, i.e.
   * invisible, instead of the neutral grey it falls back to for every other
   * input it cannot read.
   *
   * The test is "did the object mention a channel", not "did the arithmetic come
   * out as zero", because r:0,g:0,b:0 is a colour the server really did send and
   * black is the right answer for it.
   */
  if (!isChannel(rawR) && !isChannel(rawG) && !isChannel(rawB)) {
    return "#9ca3af";
  }

  const r: number = toChannel(rawR);
  const g: number = toChannel(rawG);
  const b: number = toChannel(rawB);

  return (
    "#" +
    r.toString(16).padStart(2, "0") +
    g.toString(16).padStart(2, "0") +
    b.toString(16).padStart(2, "0")
  );
}

/**
 * A colour at the given opacity, as `rgba()`.
 *
 * Screens used to tint by appending two hex digits (`color + "10"`), which
 * only works for six-digit hex and silently produces an invalid colour for the
 * three-digit, named or `rgb()` values a theme or the server can hand over.
 * Anything this cannot parse falls back to the same neutral grey `rgbToHex`
 * uses, at the requested opacity.
 */
export function withAlpha(color: ColorInput, alpha: number): string {
  const opacity: number = Number.isFinite(alpha)
    ? Math.max(0, Math.min(1, alpha))
    : 1;
  const hex: string = rgbToHex(color);
  const r: number = parseInt(hex.slice(1, 3), 16);
  const g: number = parseInt(hex.slice(3, 5), 16);
  const b: number = parseInt(hex.slice(5, 7), 16);
  return `rgba(${r}, ${g}, ${b}, ${Number(opacity.toFixed(3))})`;
}

function parseHexChannels(hex: string): [number, number, number] {
  const normalized: string = rgbToHex(hex);
  return [
    parseInt(normalized.slice(1, 3), 16),
    parseInt(normalized.slice(3, 5), 16),
    parseInt(normalized.slice(5, 7), 16),
  ];
}

function channelLuminance(channel: number): number {
  const srgb: number = channel / 255;
  return srgb <= 0.04045 ? srgb / 12.92 : ((srgb + 0.055) / 1.055) ** 2.4;
}

/** WCAG 2.1 relative luminance for a hex color (0 = black, 1 = white). */
export function getRelativeLuminance(color: ColorInput): number {
  const [r, g, b]: [number, number, number] = parseHexChannels(rgbToHex(color));
  return (
    0.2126 * channelLuminance(r) +
    0.7152 * channelLuminance(g) +
    0.0722 * channelLuminance(b)
  );
}

/** WCAG 2.1 contrast ratio between two colors (1..21). */
export function getContrastRatio(
  first: ColorInput,
  second: ColorInput,
): number {
  const lumA: number = getRelativeLuminance(first);
  const lumB: number = getRelativeLuminance(second);
  const lighter: number = Math.max(lumA, lumB);
  const darker: number = Math.min(lumA, lumB);
  return (lighter + 0.05) / (darker + 0.05);
}

function mixHex(
  hex: string,
  targetRgb: [number, number, number],
  amount: number,
): string {
  const [r, g, b]: [number, number, number] = parseHexChannels(hex);
  const mix: (c: number, t: number) => number = (
    c: number,
    t: number,
  ): number => {
    return Math.max(0, Math.min(255, Math.round(c + (t - c) * amount)));
  };
  return (
    "#" +
    mix(r, targetRgb[0]).toString(16).padStart(2, "0") +
    mix(g, targetRgb[1]).toString(16).padStart(2, "0") +
    mix(b, targetRgb[2]).toString(16).padStart(2, "0")
  );
}

/**
 * Ensures a server-configured status or severity indicator color stays visible
 * on the current card surface in both light and dark modes. Vivid colors that
 * already clear 3:1 contrast against the surface are returned untouched; dark
 * colors on dark cards or near-white colors on light cards are nudged toward
 * contrast so status dots never vanish.
 */
const EXACT_HEX_6: RegExp = /^#[0-9a-fA-F]{6}$/;

export function getReadableIndicatorColor(
  color: ColorInput,
  surfaceHex: string,
  dark: boolean,
  minContrast: number = 1.3,
): string {
  const baseHex: string = rgbToHex(color);
  if (getContrastRatio(baseHex, surfaceHex) >= minContrast) {
    return typeof color === "string" && EXACT_HEX_6.test(color.trim())
      ? color.trim()
      : baseHex;
  }

  const targetContrast: number = Math.max(minContrast, 2.5);
  const target: [number, number, number] = dark
    ? [242, 244, 247]
    : [16, 24, 40];

  for (let step: number = 1; step <= 10; step++) {
    const candidate: string = mixHex(baseHex, target, step * 0.08);
    if (getContrastRatio(candidate, surfaceHex) >= targetContrast) {
      return candidate;
    }
  }

  return mixHex(baseHex, target, 0.85);
}
