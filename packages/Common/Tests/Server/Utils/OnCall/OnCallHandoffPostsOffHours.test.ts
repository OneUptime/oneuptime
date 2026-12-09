import OnCallDutyPolicyFeed, {
  OnCallDutyPolicyFeedEventType,
} from "../../../../Models/DatabaseModels/OnCallDutyPolicyFeed";
import WorkspaceProjectAuthToken from "../../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import OnCallDutyPolicyEscalationRuleScheduleService from "../../../../Server/Services/OnCallDutyPolicyEscalationRuleScheduleService";
import OnCallDutyPolicyFeedService from "../../../../Server/Services/OnCallDutyPolicyFeedService";
import OnCallDutyPolicyService from "../../../../Server/Services/OnCallDutyPolicyService";
import UserService from "../../../../Server/Services/UserService";
import WorkspaceNotificationRuleService from "../../../../Server/Services/WorkspaceNotificationRuleService";
import WorkspaceProjectAuthTokenService from "../../../../Server/Services/WorkspaceProjectAuthTokenService";
import OnCallChatText, {
  OnCallNotPagedBecause,
} from "../../../../Server/Utils/OnCall/OnCallChatText";
import OnCallHandoffPosts, {
  OnCallChatLine,
  OnCallHandoff,
  OnCallHandoffChange,
} from "../../../../Server/Utils/OnCall/OnCallHandoffPosts";
import WorkspaceUtil from "../../../../Server/Utils/Workspace/Workspace";
import URL from "../../../../Types/API/URL";
import { Gray500, Red500, Yellow500 } from "../../../../Types/BrandColors";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import Timezone from "../../../../Types/Timezone";
import { NotificationRuleUpdateKind } from "../../../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../../Utils/Markdown/FeedMarkdown";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../Server/Utils/Logger");

/*
 * A SCHEDULE GOING INTO ITS OFF HOURS IS NOT A COVERAGE GAP (#12654).
 *
 * A team on call Monday to Friday, 08:00 to 16:00 in Copenhagen: every
 * evening at 16:00 the policy's feed said "Coverage gap started", in red, and
 * its channels "⚠️ Nobody is on call for Payments until Mon 08:00, when Ana
 * takes over." A schedule that covers only its layers' active hours says
 * instead, calmly, that it is off hours until when, who takes over then, and
 * that a page reaching nobody meanwhile waits - in gray, as a hand-off. A
 * schedule that covers around the clock, or one whose hours were not read,
 * warns of the gap exactly as before.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12654000-0000-4000-8000-000000000001",
);
const POLICY_ID: ObjectID = new ObjectID(
  "12654000-0000-4000-8000-000000000002",
);
const SCHEDULE_ID: ObjectID = new ObjectID(
  "12654000-0000-4000-8000-000000000003",
);
const ANA: ObjectID = new ObjectID("12654000-0000-4000-8000-0000000000a1");
const BOB: ObjectID = new ObjectID("12654000-0000-4000-8000-0000000000b1");

const NAMES: Record<string, string> = {
  [ANA.toString()]: "Ana",
  [BOB.toString()]: "Bob",
};

const POLICY_LINK: string =
  "https://oneuptime.test/dashboard/p/on-call-duty/policies/12654";

// Friday 4 December 2026, 16:00 in Copenhagen (15:00 UTC): the day ends.
const NOW: Date = new Date("2026-12-04T15:00:30.000Z");
// Monday 7 December 2026, 08:00 in Copenhagen (07:00 UTC): hours begin.
const HOURS_BEGIN_AT: Date = new Date("2026-12-07T07:00:00.000Z");
// Ana's turn starts a second after the hours do (LayerUtil's seam).
const NEXT_STARTS_AT: Date = new Date("2026-12-07T07:00:01.000Z");

// Bob's day ended at 16:00; nobody is meant to be on call until Monday.
function handoff(overrides: Partial<OnCallHandoff> = {}): OnCallHandoff {
  return {
    projectId: PROJECT_ID,
    onCallDutyPolicyId: POLICY_ID,
    onCallDutyPolicyName: "Payments",
    scheduleId: SCHEDULE_ID,
    scheduleName: "Office hours",
    scheduleTimezone: Timezone.EuropeCopenhagen,
    previousUserId: BOB,
    previousNextUserId: ANA,
    currentUserId: null,
    handoffAt: null,
    nextUserId: ANA,
    nextStartsAt: NEXT_STARTS_AT,
    offHoursUntil: HOURS_BEGIN_AT,
    ...overrides,
  };
}

function at(date: Date): MarkdownText {
  return mdText`${date.toISOString().slice(0, 16)} UTC`;
}

const POLICY: MarkdownText = OnCallChatText.policy({
  name: "Payments",
  link: POLICY_LINK,
});

beforeEach(() => {
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("what a roster change into off hours says", () => {
  test("REGRESSION (#12654): somebody on call, then nobody in the schedule's off hours, is off hours - not nobody on call", () => {
    expect(OnCallHandoffPosts.getChange(handoff())).toBe(
      OnCallHandoffChange.OffHours,
    );
  });

  test("a schedule that covers around the clock, or whose hours were not read, still warns of the gap", () => {
    expect(OnCallHandoffPosts.getChange(handoff({ offHoursUntil: null }))).toBe(
      OnCallHandoffChange.NobodyOnCall,
    );
    expect(
      OnCallHandoffPosts.getChange(handoff({ offHoursUntil: undefined })),
    ).toBe(OnCallHandoffChange.NobodyOnCall);
  });

  test("off hours that already ended, or a moment that is no moment, are a gap", () => {
    expect(
      OnCallHandoffPosts.getChange(
        handoff({ offHoursUntil: new Date("2026-12-04T15:00:00.000Z") }),
      ),
    ).toBe(OnCallHandoffChange.NobodyOnCall);
    expect(
      OnCallHandoffPosts.getChange(
        handoff({ offHoursUntil: new Date("not a date") }),
      ),
    ).toBe(OnCallHandoffChange.NobodyOnCall);
  });

  test("nobody on call before and after says nothing, off hours or not", () => {
    expect(
      OnCallHandoffPosts.getChange(
        handoff({ previousUserId: null, previousNextUserId: ANA }),
      ),
    ).toBeNull();
  });

  test("somebody coming on call when the hours begin is a hand-off, as ever", () => {
    expect(
      OnCallHandoffPosts.getChange(
        handoff({
          previousUserId: null,
          currentUserId: ANA,
          handoffAt: new Date("2026-12-07T15:00:00.000Z"),
          nextUserId: BOB,
          offHoursUntil: null,
        }),
      ),
    ).toBe(OnCallHandoffChange.NowOnCall);
  });

  test("off hours go to the channels that hear when nobody is on call - one line", () => {
    expect(OnCallHandoffPosts.getChatPosts(handoff())).toEqual([
      {
        line: OnCallChatLine.OffHours,
        updateKinds: [NotificationRuleUpdateKind.NobodyOnCall],
      },
    ]);
  });
});

describe("the off hours line", () => {
  test("until when, and who takes over then - and that a page reaching nobody waits", () => {
    expect(
      OnCallChatText.offHours({
        policy: POLICY,
        until: HOURS_BEGIN_AT,
        next: mdText`@ana`,
        moment: at,
      }).toString(),
    ).toBe(
      `🌙 Off hours for [Payments](${POLICY_LINK}) until 2026-12-07T07:00 UTC, when @ana takes over. Pages that reach nobody wait until then.`,
    );
  });

  test("nobody next: until when", () => {
    expect(
      OnCallChatText.offHours({
        policy: POLICY,
        until: HOURS_BEGIN_AT,
        moment: at,
      }).toString(),
    ).toBe(
      `🌙 Off hours for [Payments](${POLICY_LINK}) until 2026-12-07T07:00 UTC. Pages that reach nobody wait until then.`,
    );
    expect(
      OnCallChatText.offHours({
        policy: POLICY,
        until: HOURS_BEGIN_AT,
        next: FeedMarkdown.empty(),
        moment: at,
      }).toString(),
    ).toBe(
      `🌙 Off hours for [Payments](${POLICY_LINK}) until 2026-12-07T07:00 UTC. Pages that reach nobody wait until then.`,
    );
  });

  test("who is next, when nothing will page them, is the gap ahead - said with why", () => {
    expect(
      OnCallChatText.offHours({
        policy: POLICY,
        until: HOURS_BEGIN_AT,
        nextNotPaged: {
          name: mdText`Ivy`,
          because: OnCallNotPagedBecause.NotJoinedYet,
        },
        moment: at,
      }).toString(),
    ).toBe(
      `🌙 Off hours for [Payments](${POLICY_LINK}) until 2026-12-07T07:00 UTC. ⚠️ Nobody will be paged then either: Ivy is next but hasn't joined the project yet.`,
    );
  });

  test("no moment: off hours, still a sentence", () => {
    expect(
      OnCallChatText.offHours({
        policy: POLICY,
        until: null,
        next: mdText`@ana`,
        moment: at,
      }).toString(),
    ).toBe(
      `🌙 Off hours for [Payments](${POLICY_LINK}). Pages that reach nobody wait for the on-call hours.`,
    );
  });

  test("a policy that pages other schedules names this one", () => {
    expect(
      OnCallChatText.offHours({
        policy: OnCallChatText.policy({
          name: "Payments",
          link: POLICY_LINK,
          scheduleName: "Office hours",
        }),
        until: HOURS_BEGIN_AT,
        moment: at,
      }).toString(),
    ).toContain(`🌙 Off hours for [Payments](${POLICY_LINK}) (Office hours)`);
  });
});

describe("posting a schedule's off hours", () => {
  let rows: Array<OnCallDutyPolicyFeed>;
  let sends: Array<
    Parameters<
      typeof WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification
    >[0]
  >;

  beforeEach(() => {
    rows = [];
    sends = [];

    jest
      .spyOn(OnCallDutyPolicyService, "getOnCallDutyPolicyLinkInDashboard")
      .mockResolvedValue(URL.fromString(POLICY_LINK));
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findOneBy")
      .mockResolvedValue(null);
    jest
      .spyOn(UserService, "getUserMarkdownString")
      .mockImplementation((async (data: { userId: ObjectID }) => {
        return mdText`[${NAMES[data.userId.toString()] || "?"}](https://oneuptime.test/users/${data.userId.toString()})`;
      }) as never);
    jest
      .spyOn(WorkspaceUtil, "getUserStringForWorkspace")
      .mockImplementation((async (data: { userId: ObjectID }) => {
        return `@${(NAMES[data.userId.toString()] || "?").toLowerCase()} `;
      }) as never);
    jest
      .spyOn(OnCallDutyPolicyFeedService, "create")
      .mockImplementation((async (data: { data: OnCallDutyPolicyFeed }) => {
        rows.push(data.data);
        return data.data;
      }) as never);
    jest
      .spyOn(
        WorkspaceNotificationRuleService,
        "sendWorkspaceMarkdownNotification",
      )
      .mockImplementation((async (
        data: Parameters<
          typeof WorkspaceNotificationRuleService.sendWorkspaceMarkdownNotification
        >[0],
      ) => {
        sends.push(data);
      }) as never);
    jest
      .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuths")
      .mockImplementation((async () => {
        const auth: WorkspaceProjectAuthToken = new WorkspaceProjectAuthToken();
        auth.workspaceType = WorkspaceType.Slack;
        auth.authToken = "token";
        return [auth];
      }) as never);
  });

  test("REGRESSION (#12654): a hand-off, in gray - not a coverage gap in red", async () => {
    await OnCallHandoffPosts.post(handoff());

    expect(rows).toHaveLength(1);
    expect(rows[0]!.onCallDutyPolicyFeedEventType).toBe(
      OnCallDutyPolicyFeedEventType.RosterHandoff,
    );
    expect(rows[0]!.displayColor?.toString()).toBe(Gray500.toString());
    expect(rows[0]!.userId).toBeUndefined();
    expect(rows[0]!.feedInfoInMarkdown).toContain(
      `🌙 Off hours for [Payments](${POLICY_LINK}) until `,
    );
    expect(rows[0]!.feedInfoInMarkdown).toContain(
      `, when **[Ana](https://oneuptime.test/users/${ANA.toString()})** takes over. Pages that reach nobody wait until then.`,
    );
    expect(rows[0]!.feedInfoInMarkdown).not.toContain("⚠️");
  });

  test("the feed reads the moment in the schedule's zone: Monday 08:00 in Copenhagen", async () => {
    await OnCallHandoffPosts.post(handoff());

    expect(rows[0]!.feedInfoInMarkdown).toContain(
      OneUptimeDate.getDateAsFormattedStringInMultipleTimezones({
        date: HOURS_BEGIN_AT,
        timezones: [Timezone.EuropeCopenhagen],
      }),
    );
  });

  test("its channels: one line, each reader's own moment, the next person as the workspace knows them", async () => {
    await OnCallHandoffPosts.post(handoff());

    expect(sends).toHaveLength(1);
    expect(sends[0]!.workspaceNotification.updateKinds).toEqual([
      NotificationRuleUpdateKind.NobodyOnCall,
    ]);
    expect(sends[0]!.markdownByWorkspaceType?.[WorkspaceType.Slack]).toBe(
      `🌙 Off hours for [Payments](${POLICY_LINK}) until {{DATE(2026-12-07T07:00:00Z, SHORT)}} at {{TIME(2026-12-07T07:00:00Z)}}, when @ana takes over. Pages that reach nobody wait until then.`,
    );
  });

  test("a schedule that covers around the clock: the coverage gap, in red, exactly as before", async () => {
    await OnCallHandoffPosts.post(handoff({ offHoursUntil: null }));

    expect(rows).toHaveLength(1);
    expect(rows[0]!.onCallDutyPolicyFeedEventType).toBe(
      OnCallDutyPolicyFeedEventType.CoverageGapStarted,
    );
    expect(rows[0]!.displayColor?.toString()).toBe(Red500.toString());
    expect(sends[0]!.markdownByWorkspaceType?.[WorkspaceType.Slack]).toContain(
      `⚠️ Nobody is on call for [Payments](${POLICY_LINK}) until `,
    );
  });

  test("off hours with a next person nothing will page: the warning ahead, in yellow", async () => {
    await OnCallHandoffPosts.post(handoff({ nextUserIsMember: false }));

    expect(rows).toHaveLength(1);
    expect(rows[0]!.onCallDutyPolicyFeedEventType).toBe(
      OnCallDutyPolicyFeedEventType.RosterHandoff,
    );
    expect(rows[0]!.displayColor?.toString()).toBe(Yellow500.toString());
    expect(rows[0]!.feedInfoInMarkdown).toContain(
      "⚠️ Nobody will be paged then either: ",
    );
  });
});
