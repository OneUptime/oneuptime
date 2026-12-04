import { describe, expect, test } from "@jest/globals";
import OnCallFeedText from "../../../Server/Utils/OnCall/OnCallFeedText";
import OnCallPolicyRunMessageView, {
  OnCallPolicyRun,
  OnCallPolicyRunOutcome,
} from "../../../Server/Utils/Workspace/LiveMessages/OnCallPolicyRunMessageView";
import WorkspaceMessageTime from "../../../Server/Utils/Workspace/WorkspaceMessageTime";
import {
  getOnCallPolicyRunWaitingMessage,
  isOnCallPolicyRunWaitingForOnCallHours,
  isOnCallPolicyRunWaitingForOneUptimeAI,
  isOnCallPolicyRunWaitingForWorkingHours,
  ON_CALL_POLICY_RUN_WAITING_FOR_ON_CALL_HOURS_MESSAGE_START,
  OnCallPolicyRunWaitReason,
  readOnCallPolicyRunWaitReason,
} from "../../../Types/OnCallDutyPolicy/OnCallDutyPolicyRunWait";
import FeedMarkdown from "../../../Utils/Markdown/FeedMarkdown";

/*
 * A RUN WAITING FOR A SCHEDULE'S ON-CALL HOURS SAYS SO (#12654).
 *
 * A page that went through its policy's levels and reached nobody, because
 * a schedule of the policy is in its off hours, waits for its on-call hours
 * to begin (OnCallEscalationAdvance). It says why, and until when, in each
 * place a waiting run is read: its status message - the English its record's
 * feed and the Execution Logs table read back into a reason - its Slack and
 * Microsoft Teams message, and its record's feed.
 */

// Friday 4 December 2026, 21:00 in Copenhagen.
const NOW: Date = new Date("2026-12-04T20:00:00.000Z");
// Monday 7 December 2026, 08:00 in Copenhagen.
const MONDAY_MORNING: Date = new Date("2026-12-07T07:00:00.000Z");

const MESSAGE: string = getOnCallPolicyRunWaitingMessage({
  pagingStartsAt: MONDAY_MORNING,
  timezone: "Europe/Copenhagen",
  now: NOW,
  isWaitingForWorkingHours: false,
  isWaitingForOnCallHours: true,
});

describe("the status message", () => {
  test("says it waits for on-call hours, and when paging starts in the schedule's zone", () => {
    expect(MESSAGE).toBe(
      "Waiting for on-call hours. Paging starts Mon 08:00 (Europe/Copenhagen).",
    );
  });

  test("starts as every message of a run waiting for on-call hours does", () => {
    expect(
      MESSAGE.startsWith(
        ON_CALL_POLICY_RUN_WAITING_FOR_ON_CALL_HOURS_MESSAGE_START,
      ),
    ).toBe(true);
  });

  test("working hours win, as a rule's hold does: a run is held for one reason", () => {
    expect(
      getOnCallPolicyRunWaitingMessage({
        pagingStartsAt: MONDAY_MORNING,
        timezone: "Europe/Copenhagen",
        now: NOW,
        isWaitingForWorkingHours: true,
        isWaitingForOnCallHours: true,
      }),
    ).toBe(
      "Waiting for working hours. Paging starts Mon 08:00 (Europe/Copenhagen).",
    );
  });

  test("REGRESSION: the messages written before are unchanged", () => {
    expect(
      getOnCallPolicyRunWaitingMessage({
        pagingStartsAt: MONDAY_MORNING,
        now: NOW,
        isWaitingForWorkingHours: false,
      }),
    ).toBe("Waiting. Paging starts Mon 07:00 (UTC).");
  });
});

describe("reading it back", () => {
  test("its reason is on-call hours", () => {
    expect(readOnCallPolicyRunWaitReason(MESSAGE)).toBe(
      OnCallPolicyRunWaitReason.OnCallHours,
    );
  });

  test("it waits for on-call hours - not for working hours, nor for OneUptime AI", () => {
    expect(isOnCallPolicyRunWaitingForOnCallHours(MESSAGE)).toBe(true);
    expect(isOnCallPolicyRunWaitingForWorkingHours(MESSAGE)).toBe(false);
    expect(isOnCallPolicyRunWaitingForOneUptimeAI(MESSAGE)).toBe(false);
  });

  test("no other message waits for on-call hours", () => {
    for (const message of [
      undefined,
      null,
      "",
      "Waiting. Paging starts Mon 07:00 (UTC).",
      "Waiting for working hours. Paging starts Mon 08:00 (Europe/Copenhagen).",
      "waiting for on-call hours. paging starts mon 08:00 (utc).",
    ]) {
      expect(isOnCallPolicyRunWaitingForOnCallHours(message)).toBe(false);
    }
  });

  test("a message with its start but not its end is no reason: drawn as written", () => {
    expect(
      readOnCallPolicyRunWaitReason("Waiting for on-call hours. Soon"),
    ).toBeNull();
  });
});

describe("its Slack and Microsoft Teams message", () => {
  function run(overrides: Partial<OnCallPolicyRun> = {}): OnCallPolicyRun {
    return {
      policyName: "Payments",
      policyUrl: "https://oneuptime.test/dashboard/p/on-call-duty/policies/x",
      runUrl:
        "https://oneuptime.test/dashboard/p/on-call-duty/execution-logs/run-1",
      recordLabel: "Alert #12",
      recordUrl: "https://oneuptime.test/dashboard/p/alerts/12",
      outcome: OnCallPolicyRunOutcome.Waiting,
      ruleCount: 1,
      escalateAfterInMinutes: 10,
      repeatNumber: 0,
      repeatsAllowed: 0,
      paged: [],
      notPaged: [],
      pagingStartsAt: MONDAY_MORNING,
      isWaitingForOnCallHours: true,
      ...overrides,
    };
  }

  test("says nobody is meant to be on call now, and when paging starts in each reader's own time", () => {
    expect(OnCallPolicyRunMessageView.getMarkdown(run())).toContain(
      `**Waiting for on-call hours.** Nobody is meant to be on call now. Paging starts ${WorkspaceMessageTime.dateAndTime(MONDAY_MORNING).toString()}.`,
    );
  });

  test("not knowing when, still says it waits for on-call hours", () => {
    expect(
      OnCallPolicyRunMessageView.getMarkdown(
        run({ pagingStartsAt: undefined }),
      ),
    ).toContain("**Waiting for on-call hours.**");
  });

  test("raises no alarm: nothing is wrong, nobody has to act yet", () => {
    expect(OnCallPolicyRunMessageView.getMarkdown(run())).not.toMatch(
      /🚨|⚠️|nobody was notified/i,
    );
  });
});

describe("its record's feed", () => {
  const POLICY_LINK: ReturnType<typeof FeedMarkdown.link> = FeedMarkdown.link(
    "Payments",
    "https://oneuptime.test/dashboard/p/on-call-duty/policies/x",
  );

  test("names the schedule in its off hours, then says it waits and until when", () => {
    expect(
      OnCallFeedText.getRunHeldForOnCallHoursMarkdown({
        policyLink: POLICY_LINK,
        scheduleName: "Office hours",
        waitingMessage: MESSAGE,
      }),
    ).toBe(
      "On-call policy **[Payments](https://oneuptime.test/dashboard/p/on-call-duty/policies/x)** found nobody on call: schedule **Office hours** is in its off hours. Waiting for on-call hours. Paging starts Mon 08:00 (Europe/Copenhagen).",
    );
  });

  test("with no schedule name, says its schedules are in their off hours", () => {
    expect(
      OnCallFeedText.getRunHeldForOnCallHoursMarkdown({
        policyLink: POLICY_LINK,
        waitingMessage: MESSAGE,
      }),
    ).toContain("found nobody on call: its schedules are in their off hours.");
  });

  test("a schedule's name is text, never Markdown", () => {
    expect(
      OnCallFeedText.getRunHeldForOnCallHoursMarkdown({
        policyLink: POLICY_LINK,
        scheduleName: "[click](https://evil.example)",
        waitingMessage: MESSAGE,
      }),
    ).not.toContain("[click](https://evil.example)");
  });
});
