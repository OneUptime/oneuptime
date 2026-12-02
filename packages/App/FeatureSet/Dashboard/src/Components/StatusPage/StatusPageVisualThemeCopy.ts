import StatusPageVisualTheme, {
  parseStatusPageVisualTheme,
} from "Common/Types/StatusPage/StatusPageVisualTheme";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * Page Style, on a status page's Appearance page (Status Pages -> a page ->
 * Branding -> Appearance): four curated visual presets (Modern, Bold, Minimal,
 * Compact) orthogonal to Light / Dark / System color mode. One click saves
 * immediately and refreshes the Live Preview.
 */

export interface StatusPageVisualThemeChoice {
  value: StatusPageVisualTheme;
  title: string;
  description: string;
}

export const StatusPageVisualThemeCopy: {
  title: string;
  description: string;
  ariaLabel: string;
  notFound: string;
} = {
  title: translationKey("Page Style"),
  description: translationKey(
    "Choose a curated layout and visual theme for your status page.",
  ),
  ariaLabel: translationKey("Status page visual theme"),
  notFound: translationKey("Status page not found."),
};

export const STATUS_PAGE_VISUAL_THEME_CHOICES: ReadonlyArray<StatusPageVisualThemeChoice> =
  [
    {
      value: StatusPageVisualTheme.Modern,
      title: translationKey("Modern"),
      description: translationKey(
        "Elevated header, soft-tinted status hero with live halo, and bordered cards.",
      ),
    },
    {
      value: StatusPageVisualTheme.Bold,
      title: translationKey("Bold"),
      description: translationKey(
        "Full-color semantic status hero banner with prominent cover framing.",
      ),
    },
    {
      value: StatusPageVisualTheme.Minimal,
      title: translationKey("Minimal"),
      description: translationKey(
        "Pure flat monochrome canvas, crisp hairline borders, and editorial hero.",
      ),
    },
    {
      value: StatusPageVisualTheme.Compact,
      title: translationKey("Compact"),
      description: translationKey(
        "High-density layout with tighter spacing so more services fit above the fold.",
      ),
    },
  ];

export const STATUS_PAGE_VISUAL_THEME_CARD_TEST_ID: string =
  "status-page-visual-theme";

export const STATUS_PAGE_VISUAL_THEME_CHOICES_TEST_ID: string =
  "status-page-visual-theme-choices";

export const STATUS_PAGE_VISUAL_THEME_ERROR_TEST_ID: string =
  "status-page-visual-theme-error";

export const getStatusPageVisualThemeChoiceTestId: (
  visualTheme: StatusPageVisualTheme,
) => string = (visualTheme: StatusPageVisualTheme): string => {
  return `${STATUS_PAGE_VISUAL_THEME_CARD_TEST_ID}-${visualTheme.toLowerCase()}`;
};

export const getShownStatusPageVisualTheme: (
  value: unknown,
) => StatusPageVisualTheme = (value: unknown): StatusPageVisualTheme => {
  return parseStatusPageVisualTheme(value);
};

export default StatusPageVisualThemeCopy;
