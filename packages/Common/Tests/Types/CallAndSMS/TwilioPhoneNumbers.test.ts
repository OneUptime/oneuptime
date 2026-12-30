import TwilioPhoneNumbers, {
  PHONE_NUMBER_LIST_EXAMPLE,
} from "../../../Types/CallAndSMS/TwilioPhoneNumbers";
import { FastestRun, fastestRun } from "../../Helpers/FastestRun";
import { describe, expect, test } from "@jest/globals";

/*
 * THE LISTS OF PHONE NUMBERS OF A TWILIO CONFIG, as the pages read them, and
 * the example that a form shows of one.
 */

describe("a list of numbers, as a config keeps it", () => {
  test.each([
    [
      " +447700900123, +46701234567;+6581234567\n+14155550100 ",
      ["+447700900123", "+46701234567", "+6581234567", "+14155550100"],
    ],
    // What a trailing or a doubled comma leaves is no entry.
    ["+447700900123,, ,+46701234567,", ["+447700900123", "+46701234567"]],
    ["", []],
    ["  ,  ", []],
    [undefined, []],
    [null, []],
    [42 as unknown as string, []],
  ])(
    "%p has the entries %p",
    (text: string | null | undefined, entries: Array<string>) => {
      expect(TwilioPhoneNumbers.getListEntries(text)).toEqual(entries);
    },
  );

  test("is read in a time that grows with its length", () => {
    const list: string = Array.from({ length: 30000 }, (): string => {
      return "+447700900123";
    }).join(", ");
    // Separators alone, the worst case for the split.
    const separators: string = ",;\n".repeat(140000);
    const timed: FastestRun<void> = fastestRun({
      run: (): void => {
        expect(TwilioPhoneNumbers.getListEntries(list)).toHaveLength(30000);
        expect(TwilioPhoneNumbers.getListEntries(separators)).toEqual([]);
      },
      limitInMs: 2000,
    });

    expect(timed.inMs).toBeLessThan(2000);
  });
});

/*
 * OneUptime is used worldwide, so the example is two numbers in two countries,
 * each from a range kept for fiction: North America's 555-0100 to 555-0199 and
 * the UK's 07700 900000 to 900999. A copied example texts nobody.
 */
test("the example list is two numbers of two countries that nobody has", () => {
  const entries: Array<string> = TwilioPhoneNumbers.getListEntries(
    PHONE_NUMBER_LIST_EXAMPLE,
  );

  expect(entries).toHaveLength(2);
  expect(entries[0]).toMatch(/^\+1\d{3}55501\d{2}$/);
  expect(entries[1]).toMatch(/^\+447700900\d{3}$/);
});
