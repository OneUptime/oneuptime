import { AutoRefreshInterval } from "Common/Types/Dashboard/DashboardViewConfig";
import { formatAutoRefreshInterval } from "Common/Types/Dashboard/DashboardAutoRefresh";
import { DashboardRowHeight } from "Common/Types/Dashboard/DashboardRowHeight";
import {
  ComposedValue,
  Translator,
  composedValue,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * The words and test ids of a dashboard's defaults in its toolbar (issue
 * #5080): the time range and auto-refresh everyone who opens the dashboard
 * starts on, and the row height it is drawn with (issue #22008).
 *
 *   - While editing, a row under the toolbar's buttons sets them on purpose:
 *     Default time range, Default auto-refresh and Row height, saved with
 *     Save Changes (DashboardDefaultsBar.tsx). The first two used to be
 *     saved as a side effect - whatever interval the editor had last picked
 *     while viewing - so an unrelated save could turn a wall screen's
 *     refresh off.
 *   - While viewing, each picker starts with "Default (...)", which names
 *     the dashboard's default and goes back to it from the viewer's own
 *     pick, which their browser remembers for the dashboard.
 *
 * Kept free of React so the toolbar and App/Tests (the docs facts among
 * them) read these exact strings. Every sentence is wrapped in
 * translationKey() so npm run i18n:extract finds it, and is translated in
 * all seventeen Dashboard locale files.
 */

// The row of defaults while editing, and its three pickers' buttons.
export const DASHBOARD_DEFAULTS_BAR_TEST_ID: string = "dashboard-defaults-bar";

export const DEFAULT_TIME_RANGE_PICKER_TEST_ID: string =
  "dashboard-default-time-range";

export const DEFAULT_AUTO_REFRESH_PICKER_TEST_ID: string =
  "dashboard-default-auto-refresh";

export const ROW_HEIGHT_PICKER_TEST_ID: string = "dashboard-row-height";

// A picker's list of choices is `${pickerTestId}-menu`, a choice `${pickerTestId}-${value}`.
export const getDefaultsPickerMenuTestId: (pickerTestId: string) => string = (
  pickerTestId: string,
): string => {
  return `${pickerTestId}-menu`;
};

export const getDefaultsPickerChoiceTestId: (
  pickerTestId: string,
  value: string,
) => string = (pickerTestId: string, value: string): string => {
  // "Past 1 Day" -> past-1-day, so a test id has no spaces.
  return `${pickerTestId}-${value.toLowerCase().split(" ").join("-")}`;
};

export const DashboardDefaultsCopy: {
  timeRangeLabel: string;
  autoRefreshLabel: string;
  rowHeightLabel: string;
  hint: string;
} = {
  timeRangeLabel: translationKey("Default time range"),
  autoRefreshLabel: translationKey("Default auto-refresh"),
  rowHeightLabel: translationKey("Row height"),
  hint: translationKey(
    "For everyone. Viewers can still pick their own time range and auto-refresh.",
  ),
};

/*
 * The row heights as their picker offers them: the name, and in the list
 * what it does, since only a wide screen shows a difference. Keys of their
 * own (MeaningKeys): the bare "Standard" is a push notification's level and
 * the bare "Compact" a status page's look, worded for those.
 */
export const DashboardRowHeightCopy: Record<
  DashboardRowHeight,
  { label: string; description: string }
> = {
  [DashboardRowHeight.Standard]: {
    label: translationKey("Standard (row height)"),
    description: translationKey("Taller on a wider screen"),
  },
  [DashboardRowHeight.Compact]: {
    label: translationKey("Compact (row height)"),
    description: translationKey("Short on every screen, so more fits"),
  },
};

/*
 * The view-mode auto-refresh menu's first choice, "Default (1m)", and the
 * line between it and the intervals.
 */
export const AUTO_REFRESH_DEFAULT_CHOICE_TEST_ID: string =
  "dashboard-auto-refresh-default";

/*
 * An interval as the defaults' picker and the "Default (...)" choice name
 * it: Off - a key, for the caller to translate - or its short form in
 * `language` (5s, 1m in English; "5 Sek." in German, "۵ ثانیه" in Persian),
 * as the auto-refresh button shows it. Without a language, English.
 */
export const getAutoRefreshChoiceLabel: (
  interval: AutoRefreshInterval,
  language?: string | undefined,
) => string = (
  interval: AutoRefreshInterval,
  language?: string | undefined,
): string => {
  if (interval === AutoRefreshInterval.OFF) {
    return translationKey("Off");
  }

  return formatAutoRefreshInterval(interval, language || "en") || "";
};

/*
 * The value "Default ({{value}})" names for an auto-refresh: Off, a word
 * the sentence translates with itself, or an interval as its short duration
 * in that sentence's language ("Default (1m)", "پیش‌فرض (۱ دقیقه)").
 */
export const getAutoRefreshDefaultChoiceValue: (
  interval: AutoRefreshInterval,
) => string | ComposedValue = (
  interval: AutoRefreshInterval,
): string | ComposedValue => {
  if (interval === AutoRefreshInterval.OFF) {
    return getAutoRefreshChoiceLabel(interval);
  }

  return composedValue((sentence: Translator): string => {
    return getAutoRefreshChoiceLabel(interval, sentence.language);
  });
};
