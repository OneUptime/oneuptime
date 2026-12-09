import {
  WhoIsToldBreak,
  WhoIsToldBreakKind,
  WhoIsToldEvent,
  WhoIsToldOwnersSource,
  WhoIsToldPolicy,
  getWhoIsToldBreaks,
  isReachingNobodyOnlyInOffHours,
} from "../../../Types/Monitor/WhoIsTold";
import {
  OnCallTestPageNotPaged,
  OnCallTestPageNotPagedCode,
  OnCallTestPageRecordKind,
} from "../../../Types/OnCallDutyPolicy/OnCallTestPage";
import { describe, expect, test } from "@jest/globals";

/*
 * A POLICY WHOSE SCHEDULES ARE IN THEIR OFF HOURS DOES NOT "REACH NOBODY"
 * (#12654).
 *
 * Setup health and a monitor's "When this goes down" card said a policy
 * reached nobody whenever its first level found nobody on call - every
 * evening and weekend for a team on call only in office hours. A schedule
 * that covers only its layers' active hours is meant to have nobody on call
 * then, and a page that reaches nobody waits for its hours to begin: that is
 * no break. A level that reaches nobody for any other reason as well - an
 * empty team beside it, a gap inside the hours - still is.
 */

const POLICY_ID: string = "12654aaa-0000-4000-8000-000000000001";
const RULE_ID: string = "12654bbb-0000-4000-8000-000000000001";

const OFF_HOURS: OnCallTestPageNotPaged = {
  code: OnCallTestPageNotPagedCode.OffHours,
  scheduleName: "Office hours",
  onCallHoursBeginAt: "2026-12-07T07:00:00.000Z",
  message:
    "Schedule Office hours is off hours until Dec 7, 2026: nobody is meant to be on call in it now.",
};

const NOBODY_ON_CALL: OnCallTestPageNotPaged = {
  code: OnCallTestPageNotPagedCode.NobodyOnCall,
  scheduleName: "Primary",
  message: "Nobody is on call in schedule Primary now.",
};

const EMPTY_TEAM: OnCallTestPageNotPaged = {
  code: OnCallTestPageNotPagedCode.TeamHasNoMembers,
  teamName: "Platform",
  message: "Team Platform has no members.",
};

function policy(overrides: Partial<WhoIsToldPolicy> = {}): WhoIsToldPolicy {
  return {
    id: POLICY_ID,
    name: "Payments",
    isHidden: false,
    isNamedByCriteria: false,
    ruleIds: [RULE_ID],
    levelCount: 1,
    people: [],
    notPaged: [],
    ...overrides,
  };
}

function breaksOf(policies: Array<WhoIsToldPolicy>): Array<WhoIsToldBreakKind> {
  const event: WhoIsToldEvent = {
    kind: OnCallTestPageRecordKind.Incident,
    title: "Checkout API is offline",
    severityName: "Critical",
    owners: {
      source: WhoIsToldOwnersSource.ProjectOwners,
      userNames: ["Ana Lopez"],
      teamNames: [],
    },
    ownerRules: [],
    rules: [{ id: RULE_ID, name: "Every incident" }],
    policies: policies,
    statusPages: [],
  };

  return getWhoIsToldBreaks({
    criteria: [
      {
        id: "offline",
        name: "Offline",
        statusName: "Offline",
        events: [event],
      },
    ],
    channels: {
      isBillingEnabled: false,
      isSmsOn: true,
      isCallOn: true,
      isWhatsAppOn: true,
      isTelegramOn: true,
      hasOwnTwilioForSms: false,
      hasOwnTwilioForCalls: false,
      serverCanSendEmail: true,
      serverCanSendSms: true,
      serverCanCall: true,
    },
    projectHasIncidentOnCallRules: true,
    projectHasAlertOnCallRules: true,
    projectHasOnCallPolicies: true,
  }).map((brk: WhoIsToldBreak): WhoIsToldBreakKind => {
    return brk.kind;
  });
}

describe("isReachingNobodyOnlyInOffHours", () => {
  test("every target that reaches nobody is a schedule in its off hours: yes", () => {
    expect(isReachingNobodyOnlyInOffHours([OFF_HOURS])).toBe(true);
    expect(isReachingNobodyOnlyInOffHours([OFF_HOURS, OFF_HOURS])).toBe(true);
  });

  test("anything else that reaches nobody beside it: no", () => {
    expect(isReachingNobodyOnlyInOffHours([OFF_HOURS, EMPTY_TEAM])).toBe(false);
    expect(isReachingNobodyOnlyInOffHours([OFF_HOURS, NOBODY_ON_CALL])).toBe(
      false,
    );
    expect(isReachingNobodyOnlyInOffHours([NOBODY_ON_CALL])).toBe(false);
  });

  test("nothing said, or an older server that sends no codes: no", () => {
    expect(isReachingNobodyOnlyInOffHours([])).toBe(false);
    expect(isReachingNobodyOnlyInOffHours(undefined)).toBe(false);
    expect(isReachingNobodyOnlyInOffHours(null)).toBe(false);
  });
});

describe("the breaks of a policy whose schedule is in its off hours", () => {
  test("REGRESSION (#12654): its first level reaching nobody in off hours is no break", () => {
    expect(
      breaksOf([
        policy({ notPaged: [OFF_HOURS.message], notPagedCodes: [OFF_HOURS] }),
      ]),
    ).not.toContain(WhoIsToldBreakKind.PolicyReachesNobody);
  });

  test("a schedule with nobody on call inside its hours - or around the clock - is the break it always was", () => {
    expect(
      breaksOf([
        policy({
          notPaged: [NOBODY_ON_CALL.message],
          notPagedCodes: [NOBODY_ON_CALL],
        }),
      ]),
    ).toContain(WhoIsToldBreakKind.PolicyReachesNobody);
  });

  test("off hours beside an empty team: still a break - the team is", () => {
    expect(
      breaksOf([
        policy({
          notPaged: [OFF_HOURS.message, EMPTY_TEAM.message],
          notPagedCodes: [OFF_HOURS, EMPTY_TEAM],
        }),
      ]),
    ).toContain(WhoIsToldBreakKind.PolicyReachesNobody);
  });

  test("a later level in its off hours is no break; a later level with a gap is", () => {
    expect(
      breaksOf([
        policy({
          levelCount: 2,
          notPagedCodes: [OFF_HOURS],
          laterLevels: [
            {
              order: 2,
              people: [],
              notPaged: [OFF_HOURS.message],
              notPagedCodes: [OFF_HOURS],
            },
          ],
        }),
      ]),
    ).not.toContain(WhoIsToldBreakKind.PolicyLaterLevelReachesNobody);

    expect(
      breaksOf([
        policy({
          levelCount: 2,
          notPagedCodes: [OFF_HOURS],
          laterLevels: [
            {
              order: 2,
              people: [],
              notPaged: [NOBODY_ON_CALL.message],
              notPagedCodes: [NOBODY_ON_CALL],
            },
          ],
        }),
      ]),
    ).toContain(WhoIsToldBreakKind.PolicyLaterLevelReachesNobody);
  });
});
