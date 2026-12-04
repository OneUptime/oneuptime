import OnCallRulePagingHoldUtil, {
  ON_CALL_RULE_WHEN_TO_PAGE_SELECT,
  OnCallRuleHolidays,
  OnCallRulePagingHold,
  OnCallRulePagingHolds,
  OnCallRuleWhenToPageSettings,
} from "../../../../Server/Utils/OnCall/OnCallRulePagingHold";
import { HolidayDates } from "../../../../Types/OnCallDutyPolicy/HolidayCalendar";
import { ON_CALL_POLICY_RUN_WAITING_FOR_WORKING_HOURS_MESSAGE_START } from "../../../../Types/OnCallDutyPolicy/OnCallDutyPolicyRunWait";
import OnCallRuleWhenToPage from "../../../../Types/OnCallDutyPolicy/OnCallRuleWhenToPage";
import WorkingHours from "../../../../Types/OnCallDutyPolicy/WorkingHours";
import { describe, expect, test } from "@jest/globals";
import moment from "moment-timezone";

/*
 * A WORKING-HOURS RULE THAT LEAVES OUT A CALENDAR'S HOLIDAYS (#12639).
 *
 * The rule names its holiday calendar (workingHoursHolidayCalendarId); the
 * engine reads that calendar's holidays when it runs and hands them in by
 * the calendar's id. On a holiday the rule holds its policies for the first
 * working hours after it. A rule that names no calendar, or one the engine
 * found nothing for - deleted since, or empty - works every day.
 */

const COPENHAGEN: string = "Europe/Copenhagen";
const DENMARK: string = "6c000000-0000-4000-8000-00000000d001";
const SWEDEN: string = "6c000000-0000-4000-8000-00000000d002";

function at(wallClock: string): Date {
  return moment.tz(wallClock, "YYYY-MM-DD HH:mm", COPENHAGEN).toDate();
}

function onClock(date: Date | undefined): string | undefined {
  return date
    ? moment.tz(date, COPENHAGEN).format("ddd YYYY-MM-DD HH:mm")
    : undefined;
}

function officeHoursRule(calendarId?: string): OnCallRuleWhenToPageSettings {
  const rule: OnCallRuleWhenToPageSettings = {
    id: {
      toString: (): string => {
        return "rule-1";
      },
    },
    whenToPage: OnCallRuleWhenToPage.WorkingHours,
    workingHours: WorkingHours.fromSimpleHours({
      days: [0, 1, 2, 3, 4],
      from: "08:00",
      to: "16:00",
      timezone: COPENHAGEN,
    }),
    workingHoursTimezone: COPENHAGEN,
  };

  if (calendarId) {
    rule.workingHoursHolidayCalendarId = {
      toString: (): string => {
        return calendarId;
      },
    };
  }

  return rule;
}

const CHRISTMAS: Array<HolidayDates> = [
  { startsOn: "2026-12-25", endsOn: "2026-12-25" },
];

const HOLIDAYS: OnCallRuleHolidays = new Map<string, Array<HolidayDates>>([
  [DENMARK, CHRISTMAS],
]);

describe("the hold of a working-hours rule with a holiday calendar", () => {
  test("Thursday 24 December at 17:00: it pages at 08:00 on Monday 28 December", () => {
    const hold: OnCallRulePagingHold | null = OnCallRulePagingHoldUtil.getHold(
      officeHoursRule(DENMARK),
      at("2026-12-24 17:00"),
      undefined,
      HOLIDAYS,
    );

    expect(onClock(hold?.pagingStartsAt)).toBe("Mon 2026-12-28 08:00");
    expect(
      hold?.waitingStatusMessage.startsWith(
        ON_CALL_POLICY_RUN_WAITING_FOR_WORKING_HOURS_MESSAGE_START,
      ),
    ).toBe(true);
  });

  test("the same rule without its calendar pages on Christmas Day", () => {
    expect(
      onClock(
        OnCallRulePagingHoldUtil.getHold(
          officeHoursRule(),
          at("2026-12-24 17:00"),
          undefined,
          HOLIDAYS,
        )?.pagingStartsAt,
      ),
    ).toBe("Fri 2026-12-25 08:00");
  });

  test("a calendar the engine found nothing for - deleted, or empty - leaves every day a working day", () => {
    expect(
      onClock(
        OnCallRulePagingHoldUtil.getHold(
          officeHoursRule(SWEDEN),
          at("2026-12-24 17:00"),
          undefined,
          HOLIDAYS,
        )?.pagingStartsAt,
      ),
    ).toBe("Fri 2026-12-25 08:00");

    expect(
      onClock(
        OnCallRulePagingHoldUtil.getHold(
          officeHoursRule(DENMARK),
          at("2026-12-24 17:00"),
        )?.pagingStartsAt,
      ),
    ).toBe("Fri 2026-12-25 08:00");
  });

  test("a rule that pages right away is never held by a holiday", () => {
    const rule: OnCallRuleWhenToPageSettings = {
      ...officeHoursRule(DENMARK),
      whenToPage: OnCallRuleWhenToPage.RightAway,
    };

    expect(
      OnCallRulePagingHoldUtil.getHold(
        rule,
        at("2026-12-25 10:00"),
        undefined,
        HOLIDAYS,
      ),
    ).toBeNull();
  });
});

describe("whether a rule pages now", () => {
  test("not at 10:00 on Christmas Day, with its calendar; yes without it", () => {
    expect(
      OnCallRulePagingHoldUtil.isPagingNow(
        officeHoursRule(DENMARK),
        at("2026-12-25 10:00"),
        HOLIDAYS,
      ),
    ).toBe(false);

    expect(
      OnCallRulePagingHoldUtil.isPagingNow(
        officeHoursRule(DENMARK),
        at("2026-12-25 10:00"),
      ),
    ).toBe(true);

    expect(
      OnCallRulePagingHoldUtil.isPagingNow(
        officeHoursRule(DENMARK),
        at("2026-12-28 10:00"),
        HOLIDAYS,
      ),
    ).toBe(true);
  });
});

describe("the holds of one record's rules", () => {
  test("the holidays handed to the holds count for every rule that names their calendar", () => {
    const holds: OnCallRulePagingHolds = new OnCallRulePagingHolds(
      at("2026-12-24 17:00"),
      HOLIDAYS,
    );

    holds.addRule(officeHoursRule(DENMARK), ["policy-a"]);
    holds.addRule(officeHoursRule(), ["policy-b"]);

    const byPolicy: Map<string, OnCallRulePagingHold> = holds.getHolds([
      "policy-a",
      "policy-b",
    ]);

    expect(onClock(byPolicy.get("policy-a")?.pagingStartsAt)).toBe(
      "Mon 2026-12-28 08:00",
    );
    expect(onClock(byPolicy.get("policy-b")?.pagingStartsAt)).toBe(
      "Fri 2026-12-25 08:00",
    );
  });

  test("of two rules that page one policy, the one whose hours begin first wins", () => {
    const holds: OnCallRulePagingHolds = new OnCallRulePagingHolds(
      at("2026-12-24 17:00"),
      HOLIDAYS,
    );

    holds.addRule(officeHoursRule(DENMARK), ["policy-a"]);
    holds.addRule(officeHoursRule(), ["policy-a"]);

    expect(
      onClock(holds.getHolds(["policy-a"]).get("policy-a")?.pagingStartsAt),
    ).toBe("Fri 2026-12-25 08:00");
  });
});

describe("what the engines read of a rule", () => {
  test("the calendar a rule names is read with when it pages", () => {
    expect(ON_CALL_RULE_WHEN_TO_PAGE_SELECT.workingHoursHolidayCalendarId).toBe(
      true,
    );
  });
});
