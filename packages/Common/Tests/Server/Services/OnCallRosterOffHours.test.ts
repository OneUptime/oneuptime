import moment from "moment-timezone";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyEscalationRuleSchedule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicySchedule from "../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import User from "../../../Models/DatabaseModels/User";
import Semaphore from "../../../Server/Infrastructure/Semaphore";
import OnCallDutyPolicyEscalationRuleScheduleService from "../../../Server/Services/OnCallDutyPolicyEscalationRuleScheduleService";
import OnCallDutyPolicyScheduleService, {
  Service as OnCallDutyPolicyScheduleServiceClass,
  ScheduleLayerProps,
  ScheduleRosterInformation,
} from "../../../Server/Services/OnCallDutyPolicyScheduleService";
import OnCallDutyPolicyService from "../../../Server/Services/OnCallDutyPolicyService";
import OnCallDutyPolicyTimeLogService from "../../../Server/Services/OnCallDutyPolicyTimeLogService";
import UserNotificationSettingService from "../../../Server/Services/UserNotificationSettingService";
import UserService from "../../../Server/Services/UserService";
import logger from "../../../Server/Utils/Logger";
import EscalationRuleReach, {
  PolicyReachOfPerson,
} from "../../../Server/Utils/OnCall/EscalationRuleReach";
import OnCallHandoffPosts, {
  OnCallHandoff,
  OnCallHandoffChange,
} from "../../../Server/Utils/OnCall/OnCallHandoffPosts";
import ProjectMembership from "../../../Server/Utils/TeamMember/ProjectMembership";
import WorkspaceUserGroupSync from "../../../Server/Utils/Workspace/UserGroups/WorkspaceUserGroupSync";
import URL from "../../../Types/API/URL";
import EventInterval from "../../../Types/Events/EventInterval";
import ObjectID from "../../../Types/ObjectID";
import { LayerProps } from "../../../Types/OnCallDutyPolicy/Layer";
import { UserOverrideRecord } from "../../../Types/OnCallDutyPolicy/UserOverrideUtil";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import Timezone from "../../../Types/Timezone";
import {
  rotation,
  tzInstant,
} from "../../Types/OnCallDutyPolicy/CalendarFeedTestFixtures";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * THE ROSTER KNOWS OFF HOURS FROM A GAP (#12654).
 *
 * A schedule that covers only its layers' active hours, with nobody on call
 * outside them, stores until when it is off hours (rosterOffHoursUntil) with
 * the rest of its roster: the Dashboard, the policy's feed and its channels
 * read it to say "Off hours until Mon 08:00" rather than warn of a gap. It
 * is worked out with who is on call, from the same read of the layers, and
 * is null when somebody is on call, when the schedule covers around the
 * clock, and when nobody is on call inside its hours - a gap, warned of as
 * ever. Turning the setting on or off works the roster out again at once.
 */

const COPENHAGEN: string = "Europe/Copenhagen";

const PROJECT_ID: ObjectID = new ObjectID(
  "12654000-0000-4000-8000-000000000101",
);
const SCHEDULE_ID: ObjectID = new ObjectID(
  "12654000-0000-4000-8000-000000000102",
);
const POLICY_ID: ObjectID = new ObjectID(
  "12654000-0000-4000-8000-000000000103",
);
const ALICE: ObjectID = new ObjectID("12654000-0000-4000-8000-0000000000a1");
const BOB: ObjectID = new ObjectID("12654000-0000-4000-8000-0000000000b1");

function person(id: ObjectID): User {
  const user: User = new User();
  user.id = id;
  return user;
}

function wallClock(date: Date | null | undefined): string | null {
  return date ? moment.tz(date, COPENHAGEN).format("ddd, MMM D, HH:mm") : null;
}

// Monday to Friday, 08:00 to 16:00 in Copenhagen; Alice this week, Bob next.
function officeHoursLayer(users: Array<ObjectID> = [ALICE, BOB]): LayerProps {
  return {
    users: users.map(person),
    startDateTimeOfLayer: tzInstant("2026-11-30 08:00", COPENHAGEN),
    handOffTime: tzInstant("2026-12-07 08:00", COPENHAGEN),
    rotation: rotation(EventInterval.Week, 1),
    restrictionTimes: WorkingHours.fromSimpleHours({
      days: [0, 1, 2, 3, 4],
      from: "08:00",
      to: "16:00",
      timezone: COPENHAGEN,
    }),
    timezone: COPENHAGEN,
    layerId: "12654000-0000-4000-8000-0000000000c1",
    layerName: "Office hours",
  };
}

function attachment(): OnCallDutyPolicyEscalationRuleSchedule {
  const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
  policy.id = POLICY_ID;
  policy.name = "Payments";

  const rule: OnCallDutyPolicyEscalationRule =
    new OnCallDutyPolicyEscalationRule();
  rule.id = ObjectID.generate();
  rule.name = "First";
  rule.order = 1;

  const schedule: OnCallDutyPolicySchedule = new OnCallDutyPolicySchedule();
  schedule.id = SCHEDULE_ID;
  schedule.name = "Office hours";
  schedule.timezone = Timezone.EuropeCopenhagen;

  const row: OnCallDutyPolicyEscalationRuleSchedule =
    new OnCallDutyPolicyEscalationRuleSchedule();
  row.id = ObjectID.generate();
  row.projectId = PROJECT_ID;
  row.pageNextInRotation = false;
  row.onCallDutyPolicy = policy;
  row.onCallDutyPolicyEscalationRule = rule;
  row.onCallDutyPolicySchedule = schedule;
  return row;
}

let layers: Array<LayerProps>;
let coversOnlyActiveHours: boolean;
let stored: OnCallDutyPolicySchedule;
let posts: Array<OnCallHandoff>;
let writes: number;

beforeEach(() => {
  layers = [officeHoursLayer()];
  coversOnlyActiveHours = true;
  stored = new OnCallDutyPolicySchedule();
  stored.id = SCHEDULE_ID;
  posts = [];
  writes = 0;

  jest.spyOn(logger, "debug").mockImplementation((() => {}) as never);
  jest.spyOn(logger, "error").mockImplementation((() => {}) as never);

  jest.useFakeTimers({
    doNotFake: [
      "nextTick",
      "setImmediate",
      "setTimeout",
      "setInterval",
      "clearTimeout",
      "clearInterval",
      "queueMicrotask",
    ],
  });

  jest
    .spyOn(OnCallDutyPolicyScheduleService, "getScheduleLayerProps")
    .mockImplementation(async (): Promise<ScheduleLayerProps> => {
      return {
        layerProps: layers,
        projectId: PROJECT_ID,
        scheduleUserIds: [ALICE, BOB],
        coversOnlyActiveHours: coversOnlyActiveHours,
      };
    });
  jest
    .spyOn(
      OnCallDutyPolicyScheduleService as unknown as {
        fetchOverridesForSchedule: () => Promise<Array<UserOverrideRecord>>;
      },
      "fetchOverridesForSchedule",
    )
    .mockResolvedValue([]);

  jest.spyOn(Semaphore, "lock").mockRejectedValue(new Error("no Redis here"));
  jest
    .spyOn(OnCallDutyPolicyScheduleService, "findOneById")
    .mockImplementation((async () => {
      const copy: OnCallDutyPolicySchedule = new OnCallDutyPolicySchedule();
      copy.id = SCHEDULE_ID;
      copy.currentUserIdOnRoster = stored.currentUserIdOnRoster!;
      copy.rosterStartAt = stored.rosterStartAt!;
      copy.rosterHandoffAt = stored.rosterHandoffAt!;
      copy.nextUserIdOnRoster = stored.nextUserIdOnRoster!;
      copy.rosterNextStartAt = stored.rosterNextStartAt!;
      copy.rosterNextHandoffAt = stored.rosterNextHandoffAt!;
      copy.rosterTurnKey = stored.rosterTurnKey!;
      copy.rosterOffHoursUntil = stored.rosterOffHoursUntil!;
      return copy;
    }) as never);
  jest
    .spyOn(OnCallDutyPolicyScheduleService, "updateOneById")
    .mockImplementation((async (data: { data: Record<string, unknown> }) => {
      writes++;
      Object.assign(stored, data.data);
    }) as never);
  jest
    .spyOn(WorkspaceUserGroupSync, "requestSyncForSchedules")
    .mockResolvedValue(undefined as never);

  jest
    .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
    .mockResolvedValue([attachment()] as never);
  jest
    .spyOn(ProjectMembership, "getMemberUserIds")
    .mockImplementation((async (data: { userIds: Array<ObjectID> }) => {
      return new Set<string>(
        data.userIds.map((userId: ObjectID): string => {
          return userId.toString().toLowerCase();
        }),
      );
    }) as never);
  jest
    .spyOn(EscalationRuleReach, "readPolicyPathsOfPerson")
    .mockResolvedValue(new Map() as PolicyReachOfPerson);
  jest
    .spyOn(UserService, "getTimezoneForUser")
    .mockResolvedValue(Timezone.EuropeCopenhagen);
  jest.spyOn(UserService, "getTimeReaderForUser").mockResolvedValue({
    timezone: Timezone.EuropeCopenhagen,
    clockFormat: null,
  });
  jest
    .spyOn(OnCallDutyPolicyService, "getOnCallDutyPolicyLinkInDashboard")
    .mockResolvedValue(
      URL.fromString(
        "https://oneuptime.test/dashboard/on-call-duty/policies/x",
      ),
    );
  jest
    .spyOn(UserNotificationSettingService, "sendUserNotification")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(OnCallDutyPolicyTimeLogService, "startTimeLogForUser")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(OnCallDutyPolicyTimeLogService, "endTimeLogForUser")
    .mockResolvedValue(undefined as never);
  jest.spyOn(OnCallHandoffPosts, "post").mockImplementation((async (
    handoff: OnCallHandoff,
  ) => {
    posts.push(handoff);
  }) as never);
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

async function rosterAt(now: Date): Promise<ScheduleRosterInformation> {
  jest.setSystemTime(now);
  return await OnCallDutyPolicyScheduleService.getCurrrentUserIdAndHandoffTimeInSchedule(
    SCHEDULE_ID,
  );
}

async function refreshAt(now: Date): Promise<void> {
  jest.setSystemTime(now);
  await OnCallDutyPolicyScheduleService.refreshCurrentUserIdAndHandoffTimeInSchedule(
    SCHEDULE_ID,
  );
}

describe("the roster, worked out", () => {
  test("REGRESSION (#12654): Friday 20:00, nobody on call - off hours until Monday 08:00, when Bob takes over", async () => {
    const roster: ScheduleRosterInformation = await rosterAt(
      tzInstant("2026-12-04 20:00", COPENHAGEN),
    );

    expect(roster.currentUserId).toBeNull();
    expect(wallClock(roster.offHoursUntil)).toBe("Mon, Dec 7, 08:00");
    expect(roster.nextUserId?.toString()).toBe(BOB.toString());
  });

  test("a weekday night: off hours until 08:00 the next morning", async () => {
    const roster: ScheduleRosterInformation = await rosterAt(
      tzInstant("2026-12-01 23:30", COPENHAGEN),
    );

    expect(wallClock(roster.offHoursUntil)).toBe("Wed, Dec 2, 08:00");
  });

  test("inside the hours, somebody on call: no off hours", async () => {
    const roster: ScheduleRosterInformation = await rosterAt(
      tzInstant("2026-12-02 10:00", COPENHAGEN),
    );

    expect(roster.currentUserId?.toString()).toBe(ALICE.toString());
    expect(roster.offHoursUntil).toBeNull();
  });

  test("a schedule that covers around the clock: nobody on call is a gap, never off hours", async () => {
    coversOnlyActiveHours = false;

    const roster: ScheduleRosterInformation = await rosterAt(
      tzInstant("2026-12-04 20:00", COPENHAGEN),
    );

    expect(roster.currentUserId).toBeNull();
    expect(roster.offHoursUntil).toBeNull();
  });

  test("a layer emptied by mistake: nobody on call inside the hours is a gap, not off hours", async () => {
    layers = [officeHoursLayer([])];

    const roster: ScheduleRosterInformation = await rosterAt(
      tzInstant("2026-12-02 10:00", COPENHAGEN),
    );

    expect(roster.currentUserId).toBeNull();
    expect(roster.offHoursUntil).toBeNull();
  });
});

describe("the stored roster, refreshed as the cron refreshes it", () => {
  test("stores off hours as the day ends, and clears them as the hours begin", async () => {
    await refreshAt(tzInstant("2026-12-04 10:00", COPENHAGEN));
    expect(stored.currentUserIdOnRoster?.toString()).toBe(ALICE.toString());
    expect(stored.rosterOffHoursUntil).toBeNull();

    await refreshAt(tzInstant("2026-12-04 16:01", COPENHAGEN));
    expect(stored.currentUserIdOnRoster).toBeNull();
    expect(wallClock(stored.rosterOffHoursUntil)).toBe("Mon, Dec 7, 08:00");

    await refreshAt(tzInstant("2026-12-07 08:01", COPENHAGEN));
    expect(stored.currentUserIdOnRoster?.toString()).toBe(BOB.toString());
    expect(stored.rosterOffHoursUntil).toBeNull();
  });

  test("the policy hears the day end as off hours, not as a coverage gap", async () => {
    await refreshAt(tzInstant("2026-12-04 10:00", COPENHAGEN));
    posts = [];

    await refreshAt(tzInstant("2026-12-04 16:01", COPENHAGEN));

    expect(posts).toHaveLength(1);
    expect(wallClock(posts[0]!.offHoursUntil)).toBe("Mon, Dec 7, 08:00");
    expect(OnCallHandoffPosts.getChange(posts[0]!)).toBe(
      OnCallHandoffChange.OffHours,
    );
  });

  test("a schedule that covers around the clock: the day ending is the gap it always was", async () => {
    coversOnlyActiveHours = false;
    await refreshAt(tzInstant("2026-12-04 10:00", COPENHAGEN));
    posts = [];

    await refreshAt(tzInstant("2026-12-04 16:01", COPENHAGEN));

    expect(posts).toHaveLength(1);
    expect(posts[0]!.offHoursUntil).toBeNull();
    expect(OnCallHandoffPosts.getChange(posts[0]!)).toBe(
      OnCallHandoffChange.NobodyOnCall,
    );
  });

  test("REGRESSION: a refresh that finds the same off hours writes nothing", async () => {
    await refreshAt(tzInstant("2026-12-04 20:00", COPENHAGEN));
    const written: number = writes;

    await refreshAt(tzInstant("2026-12-04 20:01", COPENHAGEN));
    await refreshAt(tzInstant("2026-12-05 12:00", COPENHAGEN));

    expect(writes).toBe(written);
  });

  test("turning the setting on during off hours stores them at once, and tells nobody", async () => {
    coversOnlyActiveHours = false;
    await refreshAt(tzInstant("2026-12-04 20:00", COPENHAGEN));
    expect(stored.rosterOffHoursUntil).toBeNull();
    posts = [];

    coversOnlyActiveHours = true;
    await (
      OnCallDutyPolicyScheduleService as unknown as {
        onUpdateSuccess: (
          onUpdate: unknown,
          updatedItemIds: Array<ObjectID>,
        ) => Promise<unknown>;
      }
    ).onUpdateSuccess(
      {
        updateBy: {
          query: { _id: SCHEDULE_ID },
          data: { coversOnlyActiveHours: true },
          props: { isRoot: true },
        },
        carryForward: null,
      },
      [SCHEDULE_ID],
    );

    expect(wallClock(stored.rosterOffHoursUntil)).toBe("Mon, Dec 7, 08:00");
    // Nobody's turn changed: no hand-off to post.
    expect(
      posts.filter((handoff: OnCallHandoff) => {
        return OnCallHandoffPosts.getChange(handoff) !== null;
      }),
    ).toEqual([]);
  });

  test("an update that leaves the setting alone does not refresh the roster", async () => {
    const refresh: ReturnType<typeof jest.spyOn> = jest.spyOn(
      OnCallDutyPolicyScheduleService,
      "refreshCurrentUserIdAndHandoffTimeInSchedule",
    );

    await (
      OnCallDutyPolicyScheduleService as unknown as {
        onUpdateSuccess: (
          onUpdate: unknown,
          updatedItemIds: Array<ObjectID>,
        ) => Promise<unknown>;
      }
    ).onUpdateSuccess(
      {
        updateBy: {
          query: { _id: SCHEDULE_ID },
          data: { description: "The office team" },
          props: { isRoot: true },
        },
        carryForward: null,
      },
      [SCHEDULE_ID],
    );

    expect(refresh).not.toHaveBeenCalled();
  });
});

describe("whether two rosters are the same", () => {
  const base: Parameters<
    typeof OnCallDutyPolicyScheduleServiceClass.isSameRoster
  >[0] = {
    currentUserIdOnRoster: null,
    rosterHandoffAt: null,
    nextUserIdOnRoster: BOB,
    nextHandOffTimeAt: new Date("2026-12-07T15:00:00.000Z"),
    rosterStartAt: null,
    nextRosterStartAt: new Date("2026-12-07T07:00:01.000Z"),
    rosterTurnKey: null,
    rosterOffHoursUntil: new Date("2026-12-07T07:00:00.000Z"),
  };

  test("off hours until another moment, or none, is another roster", () => {
    expect(
      OnCallDutyPolicyScheduleServiceClass.isSameRoster(base, { ...base }),
    ).toBe(true);
    expect(
      OnCallDutyPolicyScheduleServiceClass.isSameRoster(base, {
        ...base,
        rosterOffHoursUntil: null,
      }),
    ).toBe(false);
    expect(
      OnCallDutyPolicyScheduleServiceClass.isSameRoster(base, {
        ...base,
        rosterOffHoursUntil: new Date("2026-12-08T07:00:00.000Z"),
      }),
    ).toBe(false);
  });

  test("REGRESSION: rosters compared without off hours compare as before", () => {
    const withoutOffHours: typeof base = { ...base };
    delete withoutOffHours.rosterOffHoursUntil;

    expect(
      OnCallDutyPolicyScheduleServiceClass.isSameRoster(withoutOffHours, {
        ...withoutOffHours,
      }),
    ).toBe(true);
  });
});
