/*
 * Deterministic colored project monograms for the header Project Switcher:
 * turns each project name into 1–2 crisp initials and a consistent subtle tint
 * (all palettes mapped in Theme.css for both light and dark modes).
 */

const MONOGRAM_TONE_CLASSES: ReadonlyArray<string> = [
  "bg-indigo-50 text-indigo-700",
  "bg-emerald-50 text-emerald-700",
  "bg-blue-50 text-blue-700",
  "bg-violet-50 text-violet-700",
  "bg-amber-50 text-amber-700",
  "bg-rose-50 text-rose-700",
  "bg-cyan-50 text-cyan-700",
  "bg-teal-50 text-teal-700",
];

const LETTER_OR_NUMBER: RegExp = /[\p{L}\p{N}]/u;

const firstReadableChar: (token: string) => string = (
  token: string,
): string => {
  for (const char of Array.from(token)) {
    if (LETTER_OR_NUMBER.test(char)) {
      return char;
    }
  }
  return "";
};

export const getProjectMonogramLetters: (name: string) => string = (
  name: string,
): string => {
  const trimmed: string = (name || "").trim();

  if (!trimmed) {
    return "P";
  }

  const tokens: Array<string> = trimmed
    .split(/[\s\-_:/\\]+/)
    .filter((token: string): boolean => {
      return LETTER_OR_NUMBER.test(token);
    });

  if (tokens.length >= 2) {
    const first: string = firstReadableChar(tokens[0]!);
    const second: string = firstReadableChar(tokens[1]!);
    const combined: string = `${first}${second}`.trim();

    if (combined) {
      return combined.toUpperCase();
    }
  }

  if (tokens.length === 1) {
    const chars: Array<string> = Array.from(tokens[0]!).filter(
      (char: string): boolean => {
        return LETTER_OR_NUMBER.test(char);
      },
    );
    const slice: string = chars.slice(0, 2).join("");

    if (slice) {
      return slice.toUpperCase();
    }
  }

  const fallback: string = Array.from(trimmed)[0] || "P";
  return fallback.toUpperCase();
};

export const getProjectMonogramToneClassName: (key: string) => string = (
  key: string,
): string => {
  const source: string = key || "project";
  let hash: number = 2166136261;

  for (let index: number = 0; index < source.length; index++) {
    hash ^= source.charCodeAt(index);
    hash = Math.imul(hash, 16777619);
  }

  const paletteIndex: number = (hash >>> 0) % MONOGRAM_TONE_CLASSES.length;
  return MONOGRAM_TONE_CLASSES[paletteIndex]!;
};
