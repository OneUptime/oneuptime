/*
 * A status page's visual theme (layout & design style): orthogonal to its
 * Light / Dark / System color scheme (Types/StatusPage/StatusPageTheme.ts), so
 * every visual theme renders cleanly in light, dark, and system modes.
 *
 *   - Modern: full-width brand masthead, ambient tinted status hero with live
 *     halo emblem and metric tile, and elevated bordered cards (default).
 *   - Bold: vibrant full-color semantic status hero banner with high-contrast
 *     ink, prominent cover banner framing, and generous card geometry.
 *   - Minimal: pure monochrome canvas with crisp hairline borders, zero heavy
 *     shadows, pill navigation, and an editorial borderless hero header.
 *   - Compact: high-density operations layout with a slimmer header, single-row
 *     hero bar, tighter card padding, and slimmer uptime bars so large service
 *     inventories fit above the fold.
 *
 * React-free so models, APIs, HTML renderers, Dashboard settings, and the
 * public Status Page app all share one source of truth.
 */

enum StatusPageVisualTheme {
  Modern = "Modern",
  Bold = "Bold",
  Minimal = "Minimal",
  Compact = "Compact",
}

export default StatusPageVisualTheme;

export const STATUS_PAGE_VISUAL_THEMES: ReadonlyArray<StatusPageVisualTheme> = [
  StatusPageVisualTheme.Modern,
  StatusPageVisualTheme.Bold,
  StatusPageVisualTheme.Minimal,
  StatusPageVisualTheme.Compact,
];

export const STATUS_PAGE_VISUAL_THEME_COLUMN: string = "visualTheme";

export const STATUS_PAGE_VISUAL_THEME_FALLBACK: StatusPageVisualTheme =
  StatusPageVisualTheme.Modern;

export const STATUS_PAGE_STYLE_ATTRIBUTE: string = "data-status-page-style";

export const STATUS_PAGE_STYLE_VIEW_VARIABLE: string = "statusPageStyle";

export type StatusPageStyleHeadSetting =
  | "modern"
  | "bold"
  | "minimal"
  | "compact";

export const STATUS_PAGE_VISUAL_THEME_HEAD_SETTINGS: Record<
  StatusPageVisualTheme,
  StatusPageStyleHeadSetting
> = {
  [StatusPageVisualTheme.Modern]: "modern",
  [StatusPageVisualTheme.Bold]: "bold",
  [StatusPageVisualTheme.Minimal]: "minimal",
  [StatusPageVisualTheme.Compact]: "compact",
};

export const STATUS_PAGE_VISUAL_THEME_PROBLEM: string =
  "Visual theme must be Modern, Bold, Minimal, or Compact.";

export function isStatusPageVisualTheme(
  value: unknown,
): value is StatusPageVisualTheme {
  return (
    typeof value === "string" &&
    STATUS_PAGE_VISUAL_THEMES.includes(value as StatusPageVisualTheme)
  );
}

export function parseStatusPageVisualTheme(
  value: unknown,
): StatusPageVisualTheme {
  return isStatusPageVisualTheme(value)
    ? value
    : STATUS_PAGE_VISUAL_THEME_FALLBACK;
}

export function getStatusPageVisualThemeProblem(value: unknown): string | null {
  if (value === undefined || value === null) {
    return null;
  }

  return isStatusPageVisualTheme(value)
    ? null
    : STATUS_PAGE_VISUAL_THEME_PROBLEM;
}

export function getStatusPageStyleHeadSetting(
  visualTheme: unknown,
): StatusPageStyleHeadSetting {
  return STATUS_PAGE_VISUAL_THEME_HEAD_SETTINGS[
    parseStatusPageVisualTheme(visualTheme)
  ];
}

export function getStatusPageVisualThemeFromHeadSetting(
  setting: string | null | undefined,
): StatusPageVisualTheme {
  switch ((setting || "").trim().toLowerCase()) {
    case "bold":
      return StatusPageVisualTheme.Bold;
    case "minimal":
      return StatusPageVisualTheme.Minimal;
    case "compact":
      return StatusPageVisualTheme.Compact;
    case "modern":
    default:
      return STATUS_PAGE_VISUAL_THEME_FALLBACK;
  }
}
