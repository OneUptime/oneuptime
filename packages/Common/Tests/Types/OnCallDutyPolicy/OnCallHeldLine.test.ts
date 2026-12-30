import {
  getOnCallHeldLine,
  OnCallHeldLine,
  OnCallHeldOutcome,
  readOnCallHeldLine,
} from "../../../Types/OnCallDutyPolicy/OnCallHeldLine";
import {
  OnCallLogLineCode,
  readOnCallLogLine,
} from "../../../Types/OnCallDutyPolicy/OnCallLogLine";
import { OnCallPageChannel } from "../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The line of a page whose SMS or call was held in an alert storm (#14381),
 * read back from what the server writes: rust/crates/ou-domain-incidents/
 * tests/fixtures/on_call_log_lines.json, which that crate's own test holds
 * to its lines.
 */
const STEPS: Array<string> = JSON.parse(
  fs.readFileSync(
    path.resolve(
      __dirname,
      "../../../../..",
      "rust/crates/ou-domain-incidents/tests/fixtures/on_call_log_lines.json",
    ),
    "utf8",
  ),
).steps;

const HELD_LINE: RegExp = /^(SMS|Call) held, /;

const HELD_LINES: Array<string> = STEPS.filter((line: string): boolean => {
  return HELD_LINE.test(line);
});

const REASON: string =
  "SMS held, as this person had reached the project's limit (10 in 5 min).";

const DUE: Date = new Date("2026-12-29T14:05:00Z");

const IN_FIVE_MINUTES: Pick<OnCallHeldLine, "channel" | "limit" | "minutes"> = {
  channel: OnCallPageChannel.SMS,
  limit: 10,
  minutes: 5,
};

describe("the line of a page whose SMS or call was held", () => {
  test("the server writes one for every outcome of both channels", () => {
    const read: Array<string> = HELD_LINES.map((line: string): string => {
      const held: OnCallHeldLine | null = readOnCallHeldLine(line);

      return `${held?.channel} ${held?.outcome}`;
    });

    expect(read.sort()).toEqual(
      [OnCallPageChannel.SMS, OnCallPageChannel.Call]
        .flatMap((channel: OnCallPageChannel): Array<string> => {
          return Object.values(OnCallHeldOutcome).map(
            (outcome: OnCallHeldOutcome): string => {
              return `${channel} ${outcome}`;
            },
          );
        })
        .sort(),
    );
  });

  test.each(HELD_LINES)("is read as what it says: %s", (line: string) => {
    const held: OnCallHeldLine | null = readOnCallHeldLine(line);

    expect(held).not.toBeNull();
    expect(getOnCallHeldLine(held!)).toBe(line);
    expect(readOnCallLogLine(line)).toEqual({
      code: OnCallLogLineCode.MessageHeld,
      held: held,
    });
  });

  test.each<[string, OnCallHeldLine]>([
    [
      `${REASON} It goes out in one summary soon after 2026-12-29 14:05 UTC.`,
      {
        ...IN_FIVE_MINUTES,
        outcome: OnCallHeldOutcome.Waiting,
        at: DUE,
      },
    ],
    [
      `${REASON} Its summary was not sent yet. OneUptime tries again soon after 2026-12-29 14:05 UTC. Last try: Error sending SMS.`,
      {
        ...IN_FIVE_MINUTES,
        outcome: OnCallHeldOutcome.NotSentYet,
        at: DUE,
        words: "Error sending SMS.",
      },
    ],
    [
      `${REASON} It went out at 2026-12-29 14:05 UTC, in one summary of 12 pages.`,
      {
        ...IN_FIVE_MINUTES,
        outcome: OnCallHeldOutcome.SentInSummary,
        at: DUE,
        pages: 12,
      },
    ],
    [
      "Call held, as this person had reached the project's limit (1 in 1 min). It went out at 2026-12-29 14:05 UTC, in one summary of 1 page.",
      {
        channel: OnCallPageChannel.Call,
        limit: 1,
        minutes: 1,
        outcome: OnCallHeldOutcome.SentInSummary,
        at: DUE,
        pages: 1,
      },
    ],
    [
      `${REASON} Its summary was not delivered. The number is not a mobile number.`,
      {
        ...IN_FIVE_MINUTES,
        outcome: OnCallHeldOutcome.NotDelivered,
        words: "The number is not a mobile number.",
      },
    ],
    [
      `${REASON} Nobody needed it any more once its summary was due, so it was not sent.`,
      { ...IN_FIVE_MINUTES, outcome: OnCallHeldOutcome.NotNeeded },
    ],
  ])("%s", (line: string, held: OnCallHeldLine) => {
    expect(readOnCallHeldLine(line)).toEqual(held);
    expect(getOnCallHeldLine(held)).toBe(line);
  });

  // Not the server's own words, or not all of them: drawn as written.
  test.each([
    "",
    "SMS sent to +49 ** 12.",
    REASON,
    `${REASON} It goes out later.`,
    `${REASON} It goes out in one summary soon after 2026-12-29 14:05.`,
    `${REASON} It goes out in one summary soon after 2026-13-45 14:05 UTC.`,
    `${REASON} Its summary was not sent yet. OneUptime tries again soon after 2026-12-29 14:05 UTC.`,
    `${REASON} It went out at 2026-12-29 14:05 UTC, in one summary of 12 page.`,
    `${REASON} It went out at 2026-12-29 14:05 UTC, in one summary of 1 pages.`,
    `${REASON} It went out by email at 2026-12-29 14:05 UTC, in one summary of 12 pages, as OneUptime had no ph`,
    "Email held, as this person had reached the project's limit (10 in 5 min). Nobody needed it any more once its summary was due, so it was not sent.",
    "SMS held, as this person had reached the project's limit (010 in 5 min). Nobody needed it any more once its summary was due, so it was not sent.",
  ])("another line is not read: %s", (line: string) => {
    expect(readOnCallHeldLine(line)).toBeNull();
    expect(readOnCallLogLine(line)?.code).not.toBe(
      OnCallLogLineCode.MessageHeld,
    );
  });
});
