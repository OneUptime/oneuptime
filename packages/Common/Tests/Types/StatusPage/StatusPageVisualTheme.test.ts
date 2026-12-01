import { describe, expect, test } from "@jest/globals";
import StatusPageVisualTheme, {
  STATUS_PAGE_STYLE_ATTRIBUTE,
  STATUS_PAGE_VISUAL_THEMES,
  STATUS_PAGE_VISUAL_THEME_COLUMN,
  STATUS_PAGE_VISUAL_THEME_FALLBACK,
  STATUS_PAGE_VISUAL_THEME_PROBLEM,
  getStatusPageStyleHeadSetting,
  getStatusPageVisualThemeFromHeadSetting,
  getStatusPageVisualThemeProblem,
  isStatusPageVisualTheme,
  parseStatusPageVisualTheme,
} from "../../../Types/StatusPage/StatusPageVisualTheme";

describe("StatusPageVisualTheme", () => {
  test("exports the four curated visual themes and expected column/attribute constants", () => {
    expect(STATUS_PAGE_VISUAL_THEMES).toEqual([
      StatusPageVisualTheme.Modern,
      StatusPageVisualTheme.Bold,
      StatusPageVisualTheme.Minimal,
      StatusPageVisualTheme.Compact,
    ]);
    expect(STATUS_PAGE_VISUAL_THEME_COLUMN).toBe("visualTheme");
    expect(STATUS_PAGE_VISUAL_THEME_FALLBACK).toBe(
      StatusPageVisualTheme.Modern,
    );
    expect(STATUS_PAGE_STYLE_ATTRIBUTE).toBe("data-status-page-style");
  });

  test("validates and parses stored or external values safely", () => {
    for (const theme of STATUS_PAGE_VISUAL_THEMES) {
      expect(isStatusPageVisualTheme(theme)).toBe(true);
      expect(parseStatusPageVisualTheme(theme)).toBe(theme);
      expect(getStatusPageVisualThemeProblem(theme)).toBeNull();
    }

    expect(isStatusPageVisualTheme("Neon")).toBe(false);
    expect(isStatusPageVisualTheme(null)).toBe(false);
    expect(parseStatusPageVisualTheme("Neon")).toBe(
      StatusPageVisualTheme.Modern,
    );
    expect(parseStatusPageVisualTheme(undefined)).toBe(
      StatusPageVisualTheme.Modern,
    );

    expect(getStatusPageVisualThemeProblem(undefined)).toBeNull();
    expect(getStatusPageVisualThemeProblem(null)).toBeNull();
    expect(getStatusPageVisualThemeProblem("Neon")).toBe(
      STATUS_PAGE_VISUAL_THEME_PROBLEM,
    );
  });

  test("round-trips SSR head attribute settings cleanly", () => {
    expect(getStatusPageStyleHeadSetting(StatusPageVisualTheme.Modern)).toBe(
      "modern",
    );
    expect(getStatusPageStyleHeadSetting(StatusPageVisualTheme.Bold)).toBe(
      "bold",
    );
    expect(getStatusPageStyleHeadSetting(StatusPageVisualTheme.Minimal)).toBe(
      "minimal",
    );
    expect(getStatusPageStyleHeadSetting(StatusPageVisualTheme.Compact)).toBe(
      "compact",
    );
    expect(getStatusPageStyleHeadSetting("unknown")).toBe("modern");

    for (const theme of STATUS_PAGE_VISUAL_THEMES) {
      const head: string = getStatusPageStyleHeadSetting(theme);
      expect(getStatusPageVisualThemeFromHeadSetting(head)).toBe(theme);
    }

    expect(getStatusPageVisualThemeFromHeadSetting(null)).toBe(
      StatusPageVisualTheme.Modern,
    );
    expect(getStatusPageVisualThemeFromHeadSetting("unexpected")).toBe(
      StatusPageVisualTheme.Modern,
    );
  });
});
