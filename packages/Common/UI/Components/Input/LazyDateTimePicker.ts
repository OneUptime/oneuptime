/*
 * Type-only on purpose: the one place DateTimePickerPopover, DateTimePickerUtil
 * and DateTimePicker.css are loaded is the import() below, so the calendar
 * popover and paste parser stay out of the first load of every public page
 * whose forms have no date or date-time inputs (sign-in, sign-up, status pages).
 */
import type DateTimePickerPopover from "./DateTimePickerPopover";
import type {
  formatWallClockForInput,
  parsePastedDateInput,
  parseWallClockFromDisplayValue,
  wallClockToIsoString,
} from "./DateTimePickerUtil";
import { LazyLibrary } from "../../Utils/LazyLibrary";

export interface DateTimePickerModule {
  DateTimePickerPopover: typeof DateTimePickerPopover;
  formatWallClockForInput: typeof formatWallClockForInput;
  parsePastedDateInput: typeof parsePastedDateInput;
  parseWallClockFromDisplayValue: typeof parseWallClockFromDisplayValue;
  wallClockToIsoString: typeof wallClockToIsoString;
}

export const dateTimePickerModule: LazyLibrary<DateTimePickerModule> =
  new LazyLibrary<DateTimePickerModule>(
    async (): Promise<DateTimePickerModule> => {
      const mod: typeof import("./DateTimePickerPopover") = await import(
        "./DateTimePickerPopover"
      );

      return {
        DateTimePickerPopover: mod.default,
        formatWallClockForInput: mod.formatWallClockForInput,
        parsePastedDateInput: mod.parsePastedDateInput,
        parseWallClockFromDisplayValue: mod.parseWallClockFromDisplayValue,
        wallClockToIsoString: mod.wallClockToIsoString,
      };
    },
  );

// Loads the date/time picker chunk once, retrying if a previous load failed.
export const loadDateTimePickerModule: () => Promise<DateTimePickerModule> =
  (): Promise<DateTimePickerModule> => {
    return dateTimePickerModule.load();
  };
