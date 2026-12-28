import type { TextStyle, ViewStyle } from "react-native";

/*
 * Geometry and type shared by every screen.
 *
 * Screens used to carry their own font sizes, radii and gaps, and no two
 * agreed: a card was 14, 16 or 18 points round depending on who wrote it, and
 * a secondary line was 13, 14 or 15 points. These scales are the only values
 * components should reach for, so the app reads as one product.
 */

export const spacing: Readonly<{
  xxs: number;
  xs: number;
  sm: number;
  md: number;
  lg: number;
  xl: number;
  xxl: number;
  xxxl: number;
}> = {
  xxs: 2,
  xs: 4,
  sm: 8,
  md: 12,
  lg: 16,
  xl: 20,
  xxl: 24,
  xxxl: 32,
} as const;

export const radius: Readonly<{
  sm: number;
  md: number;
  lg: number;
  xl: number;
  pill: number;
}> = {
  sm: 8,
  md: 12,
  lg: 16,
  xl: 22,
  pill: 999,
} as const;

export type TypographyVariant =
  | "largeTitle"
  | "title"
  | "title2"
  | "title3"
  | "headline"
  | "body"
  | "callout"
  | "subhead"
  | "footnote"
  | "overline"
  | "caption";

/*
 * Sizes follow the platform text styles people already read all day. Every
 * variant sets a line height, because scaled text without one clips
 * descenders on Android. Weights stop at 700: heavier faces read as shouting
 * on a phone, and the hierarchy comes from size and colour instead.
 */
export const typography: Readonly<Record<TypographyVariant, TextStyle>> = {
  largeTitle: {
    fontSize: 30,
    lineHeight: 36,
    fontWeight: "700",
    letterSpacing: -0.6,
  },
  title: {
    fontSize: 24,
    lineHeight: 30,
    fontWeight: "700",
    letterSpacing: -0.45,
  },
  title2: {
    fontSize: 20,
    lineHeight: 26,
    fontWeight: "600",
    letterSpacing: -0.3,
  },
  title3: {
    fontSize: 17,
    lineHeight: 23,
    fontWeight: "600",
    letterSpacing: -0.2,
  },
  headline: {
    fontSize: 16,
    lineHeight: 22,
    fontWeight: "600",
    letterSpacing: -0.15,
  },
  body: {
    fontSize: 16,
    lineHeight: 23,
    fontWeight: "400",
    letterSpacing: -0.1,
  },
  callout: {
    fontSize: 15,
    lineHeight: 21,
    fontWeight: "400",
    letterSpacing: -0.05,
  },
  subhead: {
    fontSize: 14,
    lineHeight: 20,
    fontWeight: "400",
  },
  footnote: {
    fontSize: 13,
    lineHeight: 18,
    fontWeight: "400",
  },
  /*
   * The small label over a group of rows or a value: a semibold footnote,
   * in sentence case like every other label. Upper-casing it made each
   * group shout its name, and a screen reader spelled some of them out.
   */
  overline: {
    fontSize: 13,
    lineHeight: 18,
    fontWeight: "600",
  },
  caption: {
    fontSize: 12,
    lineHeight: 16,
    fontWeight: "500",
  },
} as const;

export type ElevationLevel = "none" | "card" | "raised" | "overlay";

/*
 * One definition per level for each platform. New-architecture React Native
 * accepts `boxShadow` on iOS, Android and web alike, so cards cast the same
 * shadow everywhere instead of an Android elevation that looks nothing like
 * the iOS one.
 *
 * Depth is kept for what floats. A card on the canvas is told apart by its
 * hairline border, and its shadow only softens that edge; sheets, toasts and
 * menus, which do sit above the page, cast a real one.
 */
export function elevation(level: ElevationLevel, dark: boolean): ViewStyle {
  if (level === "none") {
    return {};
  }
  const shadowRgb: string = dark ? "0, 0, 0" : "14, 14, 18";
  const shadows: Record<Exclude<ElevationLevel, "none">, string> = dark
    ? {
        card: `0px 1px 2px rgba(${shadowRgb}, 0.02)`,
        raised: `0px 6px 16px rgba(${shadowRgb}, 0.05), 0px 1px 3px rgba(${shadowRgb}, 0.03)`,
        overlay: `0px 18px 44px rgba(${shadowRgb}, 0.18), 0px 4px 12px rgba(${shadowRgb}, 0.06)`,
      }
    : {
        card: `0px 1px 2px rgba(${shadowRgb}, 0.04)`,
        raised: `0px 6px 16px rgba(${shadowRgb}, 0.07), 0px 1px 3px rgba(${shadowRgb}, 0.05)`,
        overlay: `0px 18px 44px rgba(${shadowRgb}, 0.2), 0px 4px 12px rgba(${shadowRgb}, 0.08)`,
      };
  return { boxShadow: shadows[level] };
}

/** Minimum comfortable touch target for any control. */
export const touchTarget: number = 48;
