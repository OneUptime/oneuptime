import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatusTimeline from "../../../Models/DatabaseModels/MonitorStatusTimeline";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import WorkspaceNotificationLog from "../../../Models/DatabaseModels/WorkspaceNotificationLog";
import IncidentService from "../../../Server/Services/IncidentService";
import MonitorService, {
  MONITOR_STATUS_CHANGES_AT_ONCE,
} from "../../../Server/Services/MonitorService";
import MonitorStatusTimelineService, {
  MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE,
} from "../../../Server/Services/MonitorStatusTimelineService";
import ScheduledMaintenanceStateTimelineService, {
  MONITORS_RELEASED_AT_ONCE,
} from "../../../Server/Services/ScheduledMaintenanceStateTimelineService";
import WorkspaceProjectAuthTokenService from "../../../Server/Services/WorkspaceProjectAuthTokenService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import MonitorIncidentPause from "../../../Server/Utils/Monitor/MonitorIncidentPause";
import MonitorStatusChangeMessage, {
  MonitorStatusChangeText,
} from "../../../Server/Utils/Monitor/MonitorStatusChangeMessage";
import WorkspaceUtil from "../../../Server/Utils/Workspace/Workspace";
import ServerException from "../../../Types/Exception/ServerException";
import ObjectID from "../../../Types/ObjectID";
import Sleep from "../../../Types/Sleep";
import {
  ConditionType,
  NotificationRuleConditionCheckOn,
} from "../../../Types/Workspace/NotificationRules/NotificationRuleCondition";
import { mdText } from "../../../Utils/Markdown/FeedMarkdown";
import MonitorStatusChangesWorld, {
  DEGRADED,
  FeedItemWritten,
  monitorIdOf,
  monitorLinkOf,
  OFFLINE,
  OPERATIONAL,
  PERSON_ID,
  PROJECT_ID,
  STATUS_NAMES,
  TEAM_A_LABEL,
  UNDER_MAINTENANCE,
} from "./MonitorStatusChangesWorld";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

/*
 * A BULK MONITOR STATUS CHANGE TELLS EACH CHANNEL ONCE (#12330).
 *
 * A maintenance event starting on 1,000 monitors put each in its status
 * one at a time (MonitorService.changeMonitorStatus), and each status
 * change was followed up as it was made: its network devices stamped and
 * their sites rolled up again, and a message posted to every Slack channel
 * its rules name - 1,000 "Changed Monitor X State to Under Maintenance" in
 * a channel that hears of every monitor, one a second at Slack's pace,
 * while the maintenance waited for each of them.
 *
 * Now the status changes a change makes together are followed up together
 * once all are made: every feed item, status timeline and owner
 * notification as before; the bridge once for each status; and each
 * channel told once of the monitors it would have heard of - a message
 * about them where it hears of several, and a monitor's own message,
 * reading as it always read, where it hears of one alone. A status change
 * of one monitor - a probe's - posts its own message, as always.
 *
 * Driven through the real status changes, feed items, rule matching,
 * posts and Notification Logs (MonitorStatusChangesWorld): only the
 * database is in memory, and Slack and the network-site bridge are fakes.
 */

const CAUSE: string = "Changed because of maintenance event: 12330";

let world: MonitorStatusChangesWorld;

beforeEach(() => {
  world = new MonitorStatusChangesWorld();
  world.install();
  world.addRule({ channelName: "ops" });
  world.addRule({
    channelName: "team-a",
    filters: [
      {
        checkOn: NotificationRuleConditionCheckOn.MonitorLabels,
        conditionType: ConditionType.ContainsAny,
        value: [TEAM_A_LABEL.toString()],
      },
    ],
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

// What a monitor's status change says: its name, its page, the status.
function textOf(n: number, statusId: ObjectID): MonitorStatusChangeText {
  return {
    monitorName: `Monitor ${n}`,
    monitorLink: monitorLinkOf(n),
    stateName: STATUS_NAMES[statusId.toString()]!,
    stateEmoji: MonitorStatusChangeMessage.getStateEmoji({
      isOperationalState: statusId.toString() === OPERATIONAL.toString(),
      isOfflineState: statusId.toString() === OFFLINE.toString(),
    }),
  };
}

// The feed item and message of one status change, written as they were before #12330.
function asBefore(n: number, statusId: ObjectID): string {
  const text: MonitorStatusChangeText = textOf(n, statusId);

  return mdText`${text.stateEmoji} Changed Monitor **[${text.monitorName}](${text.monitorLink}) State** to **${text.stateName}**`.toString();
}

function numbersOf(ids: Array<string>): Array<number> {
  return ids.map((id: string): number => {
    return Number(id.split("-").pop());
  });
}

function range(from: number, to: number, step: number = 1): Array<number> {
  const numbers: Array<number> = [];

  for (let n: number = from; n <= to; n += step) {
    numbers.push(n);
  }

  return numbers;
}

// Every monitor in the world, operational to start with.
function addOperationalMonitors(
  count: number,
  options?: { teamAEvery?: number; ownChannelEvery?: number },
): Array<ObjectID> {
  const ids: Array<ObjectID> = world.addMonitors(count, options);

  for (const id of ids) {
    world.putInStatus(id, OPERATIONAL);
  }

  return ids;
}

async function changeStatus(
  ids: Array<ObjectID>,
  statusId: ObjectID,
  props: { isRoot: true; userId?: ObjectID } = { isRoot: true },
): Promise<void> {
  await MonitorService.changeMonitorStatus(
    PROJECT_ID,
    ids,
    statusId,
    true,
    CAUSE,
    undefined,
    props,
  );
}

describe("A maintenance event starting on 1,000 monitors", () => {
  let ids: Array<ObjectID>;

  beforeEach(async () => {
    // Half carry the Team A label; every hundredth has a channel of its own.
    ids = addOperationalMonitors(1000, { teamAEvery: 2, ownChannelEvery: 100 });

    await changeStatus(ids, UNDER_MAINTENANCE);
  });

  test("posts at most one message in each channel", () => {
    const counts: Record<string, number> = world.postsByChannel();

    expect(counts).toEqual({
      ops: 1,
      "team-a": 1,
      ...Object.fromEntries(
        range(100, 1000, 100).map((n: number): [string, number] => {
          return [`C-MONITOR-${n}`, 1];
        }),
      ),
    });
  });

  test("the channel that hears of every monitor is told of all 1,000 in one message: twenty named, the rest counted", () => {
    const [post] = world.postsTo("ops");

    expect(post!.text).toBe(
      MonitorStatusChangeMessage.ofMany(
        range(1, 1000).map((n: number): MonitorStatusChangeText => {
          return textOf(n, UNDER_MAINTENANCE);
        }),
      ),
    );
    expect(
      post!.text.startsWith(
        "➡️ Changed the State of **1000 Monitors** to **Under Maintenance**:",
      ),
    ).toBe(true);
    expect(post!.text).toContain(`- [Monitor 1](${monitorLinkOf(1)})`);
    expect(post!.text).toContain(`- [Monitor 20](${monitorLinkOf(20)})`);
    expect(post!.text).not.toContain("[Monitor 21]");
    expect(post!.text.endsWith("_And 980 more._")).toBe(true);
    // What the phone shows: the start of the message.
    expect(post!.payload.text).toContain("Changed the State of");
  });

  test("a channel whose rule matches some of them is told of those, in the order they changed", () => {
    const [post] = world.postsTo("team-a");

    expect(post!.text).toBe(
      MonitorStatusChangeMessage.ofMany(
        range(2, 1000, 2).map((n: number): MonitorStatusChangeText => {
          return textOf(n, UNDER_MAINTENANCE);
        }),
      ),
    );
    expect(post!.text).toContain("**500 Monitors**");
    expect(post!.text).toContain(`- [Monitor 2](${monitorLinkOf(2)})`);
    expect(post!.text).toContain(`- [Monitor 40](${monitorLinkOf(40)})`);
    expect(post!.text.endsWith("_And 480 more._")).toBe(true);
  });

  test("a monitor's own channel reads what it always read: that monitor's message", () => {
    for (const n of range(100, 1000, 100)) {
      const posts: Array<{ text: string }> = world.postsTo(`C-MONITOR-${n}`);

      expect(posts).toHaveLength(1);
      expect(posts[0]!.text).toBe(asBefore(n, UNDER_MAINTENANCE));
    }
  });

  test("the network devices are moved once, all 1,000 monitors in one call, after every status change", () => {
    expect(world.bridgeCalls).toHaveLength(1);
    expect(world.bridgeCalls[0]!.monitorStatusId).toBe(
      UNDER_MAINTENANCE.toString(),
    );
    expect(numbersOf(world.bridgeCalls[0]!.monitorIds)).toEqual(range(1, 1000));

    expect(world.events.lastIndexOf("create:1000")).toBeLessThan(
      world.events.indexOf("bridge"),
    );
  });

  test("the bridge goes before the messages: a device stamp does not wait on Slack", () => {
    expect(world.events.indexOf("bridge")).toBeLessThan(
      world.events.findIndex((event: string): boolean => {
        return event.startsWith("slack:");
      }),
    );
  });

  test("each monitor's status timeline is written as before: the status, the cause, and its owners to be told", () => {
    const written: Array<MonitorStatusTimeline> = world.timelines.filter(
      (row: MonitorStatusTimeline): boolean => {
        return row.monitorStatusId?.toString() === UNDER_MAINTENANCE.toString();
      },
    );

    expect(written).toHaveLength(1000);

    for (const row of written) {
      expect(row.rootCause).toBe(CAUSE);
      // notifyOwners: the owner notification job tells each monitor's owners.
      expect(row.isOwnerNotified).toBe(false);
      expect(row.endsAt).toBeFalsy();
    }

    for (const id of ids) {
      expect(world.currentStatusOf(id)).toBe(UNDER_MAINTENANCE.toString());
    }
  });

  test("each monitor's feed item is filed as it always was, as its status changes", () => {
    expect(world.feedItems).toHaveLength(1000);

    world.feedItems.forEach((item: FeedItemWritten, index: number) => {
      expect(item.monitorId).toBe(monitorIdOf(index + 1).toString());
      expect(item.markdown).toBe(asBefore(index + 1, UNDER_MAINTENANCE));
      expect(item.moreInformation).toContain(CAUSE);
    });

    /*
     * Each filed as its status changed, not once they all had: the first
     * monitor's before more than MONITOR_STATUS_CHANGES_AT_ONCE status
     * changes were started (#12189).
     */
    for (const n of range(1, 1000)) {
      expect(world.events.indexOf(`feed:${n}`)).toBeGreaterThan(
        world.events.indexOf(`create:${n}`),
      );
    }

    expect(world.events.indexOf("feed:1")).toBeLessThan(
      world.events.indexOf(`create:${MONITOR_STATUS_CHANGES_AT_ONCE + 1}`),
    );
  });

  test("the monitors' statuses are read once for all of them, not once a monitor (#12189)", () => {
    expect(world.currentStatusReads).toEqual([1000]);
  });

  test("each monitor's Notification Logs list the message that told each of its channels", () => {
    // 1,000 in #ops, 500 in #team-a, 10 in the monitors' own channels.
    expect(world.logRows).toHaveLength(1510);

    const channelsLogged: (n: number) => Array<string> = (
      n: number,
    ): Array<string> => {
      return world
        .logRowsOf(monitorIdOf(n))
        .map((row: WorkspaceNotificationLog): string => {
          return row.channelId || "";
        })
        .sort();
    };

    expect(channelsLogged(1)).toEqual(["ops"]);
    expect(channelsLogged(2)).toEqual(["ops", "team-a"]);
    expect(channelsLogged(100)).toEqual(["C-MONITOR-100", "ops", "team-a"]);

    const opsRow: WorkspaceNotificationLog = world
      .logRowsOf(monitorIdOf(7))
      .find((row: WorkspaceNotificationLog): boolean => {
        return row.channelId === "ops";
      })!;

    // The message the channel was sent, as a record's own message is logged.
    expect(opsRow.message).toContain(
      "Changed the State of **1000 Monitors** to **Under Maintenance**",
    );
    expect(opsRow.message).toContain("_And 980 more._");
    expect(opsRow.projectId?.toString()).toBe(PROJECT_ID.toString());

    const ownRow: WorkspaceNotificationLog = world
      .logRowsOf(monitorIdOf(300))
      .find((row: WorkspaceNotificationLog): boolean => {
        return row.channelId === "C-MONITOR-300";
      })!;

    expect(ownRow.message).toContain("Monitor 300");
  });
});

describe("What the change made, said together", () => {
  test("monitors already in the status are left as they are, and out of the message", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(5);
    world.putInStatus(ids[1]!, UNDER_MAINTENANCE);
    world.putInStatus(ids[3]!, UNDER_MAINTENANCE);
    world.events.length = 0;

    await changeStatus(ids, UNDER_MAINTENANCE);

    expect(world.feedItems).toHaveLength(3);
    expect(world.postsByChannel()).toEqual({ ops: 1 });
    expect(world.postsTo("ops")[0]!.text).toBe(
      MonitorStatusChangeMessage.ofMany([
        textOf(1, UNDER_MAINTENANCE),
        textOf(3, UNDER_MAINTENANCE),
        textOf(5, UNDER_MAINTENANCE),
      ]),
    );
    expect(numbersOf(world.bridgeCalls[0]!.monitorIds)).toEqual([1, 3, 5]);
  });

  test("a change that put only one of them in the status reads as that monitor's own message", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(3);
    world.putInStatus(ids[0]!, UNDER_MAINTENANCE);
    world.putInStatus(ids[2]!, UNDER_MAINTENANCE);

    await changeStatus(ids, UNDER_MAINTENANCE);

    expect(world.postsByChannel()).toEqual({ ops: 1 });
    expect(world.postsTo("ops")[0]!.text).toBe(asBefore(2, UNDER_MAINTENANCE));
  });

  test("the person who made the change leads the message, and is named on each feed item and log row", async () => {
    jest
      .spyOn(WorkspaceUtil, "getUserStringForWorkspace")
      .mockResolvedValue("@ana ");

    const ids: Array<ObjectID> = addOperationalMonitors(3, {
      ownChannelEvery: 3,
    });

    await changeStatus(ids, DEGRADED, { isRoot: true, userId: PERSON_ID });

    expect(world.postsTo("ops")[0]!.text.split("\n")[0]).toBe(
      "➡️ @ana changed the State of **3 Monitors** to **Degraded**:",
    );
    expect(world.postsTo("C-MONITOR-3")[0]!.text).toBe(
      `➡️ @ana changed Monitor **[Monitor 3](${monitorLinkOf(3)}) State** to **Degraded**`,
    );

    for (const item of world.feedItems) {
      expect(item.userId).toBe(PERSON_ID.toString());
    }

    for (const row of world.logRows) {
      expect(row.userId?.toString()).toBe(PERSON_ID.toString());
    }
  });

  test("monitors put in different statuses are told one message for each status, in the order they changed", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(4);
    world.putInStatus(ids[0]!, UNDER_MAINTENANCE);
    world.putInStatus(ids[1]!, UNDER_MAINTENANCE);
    world.putInStatus(ids[2]!, UNDER_MAINTENANCE);
    world.putInStatus(ids[3]!, UNDER_MAINTENANCE);

    await MonitorService.followUpStatusChangesTogether(
      async (): Promise<void> => {
        await changeStatus([ids[0]!], OPERATIONAL);
        await changeStatus([ids[1]!], DEGRADED);
        await changeStatus([ids[2]!], OPERATIONAL);
        await changeStatus([ids[3]!], OPERATIONAL);
      },
    );

    expect(
      world.postsTo("ops").map((post: { text: string }) => {
        return post.text;
      }),
    ).toEqual([
      MonitorStatusChangeMessage.ofMany([
        textOf(1, OPERATIONAL),
        textOf(3, OPERATIONAL),
        textOf(4, OPERATIONAL),
      ]),
      asBefore(2, DEGRADED),
    ]);
    expect(world.postsTo("ops")[0]!.text.split("\n")[0]).toBe(
      "🟢 Changed the State of **3 Monitors** to **Operational**:",
    );

    // The bridge once for each status.
    expect(
      world.bridgeCalls.map((call: { monitorIds: Array<string> }) => {
        return numbersOf(call.monitorIds);
      }),
    ).toEqual([[1, 3, 4], [2]]);
  });

  test("a status change waiting in its monitor's line is followed up there, in its turn, as before", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(4);
    world.queuedMonitors.add(ids[2]!.toString());

    await changeStatus(ids, UNDER_MAINTENANCE);

    // Its feed item, bridge and message are the monitor's follow-up job's.
    expect(
      world.feedItems.map((item: FeedItemWritten): string => {
        return item.monitorId;
      }),
    ).toEqual([ids[0]!, ids[1]!, ids[3]!].map(String));
    expect(numbersOf(world.bridgeCalls[0]!.monitorIds)).toEqual([1, 2, 4]);
    expect(world.postsTo("ops")[0]!.text).toContain("**3 Monitors**");
    expect(world.postsTo("ops")[0]!.text).not.toContain("[Monitor 3]");
  });

  test("a monitor whose messages wait for its Created message is posted alone, in its turn", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(3);
    world.heldMonitors.add(ids[1]!.toString());

    await changeStatus(ids, UNDER_MAINTENANCE);

    expect(world.postsTo("ops")).toHaveLength(1);
    expect(world.postsTo("ops")[0]!.text).toBe(
      MonitorStatusChangeMessage.ofMany([
        textOf(1, UNDER_MAINTENANCE),
        textOf(3, UNDER_MAINTENANCE),
      ]),
    );
    expect(world.keptPosts).toHaveLength(1);

    // Its Created message is out: its own message follows.
    await world.keptPosts[0]!();

    expect(world.postsTo("ops")).toHaveLength(2);
    expect(world.postsTo("ops")[1]!.text).toBe(asBefore(2, UNDER_MAINTENANCE));
  });

  test("a status change closed by a later one before the follow-up is still told, but its devices are left to the later one", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(3);

    await MonitorService.followUpStatusChangesTogether(
      async (): Promise<void> => {
        await changeStatus(ids, UNDER_MAINTENANCE);
        // A probe's result moves monitor 2 on, followed up in its own line.
        world.putInStatus(ids[1]!, OFFLINE);
      },
    );

    expect(numbersOf(world.bridgeCalls[0]!.monitorIds)).toEqual([1, 3]);
    expect(world.postsTo("ops")[0]!.text).toContain("**3 Monitors**");
  });

  test("when a monitor cannot be changed, the ones changed are still followed up, then the error is passed on", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(4);

    const createTimeline: (
      createBy: CreateBy<MonitorStatusTimeline>,
    ) => MonitorStatusTimeline = world.createTimeline.bind(world);

    // The third monitor's status change cannot be written.
    jest
      .spyOn(world, "createTimeline")
      .mockImplementation(
        (createBy: CreateBy<MonitorStatusTimeline>): MonitorStatusTimeline => {
          if (createBy.data.monitorId?.toString() === ids[2]!.toString()) {
            throw new Error("the database went away");
          }

          return createTimeline(createBy);
        },
      );

    await expect(changeStatus(ids, UNDER_MAINTENANCE)).rejects.toThrow(
      "the database went away",
    );

    /*
     * The four were started together (MONITOR_STATUS_CHANGES_AT_ONCE,
     * #12189): the fourth was changed too, and is followed up with the
     * first two, in the order given.
     */
    expect(world.currentStatusOf(ids[2]!)).toBe(OPERATIONAL.toString());
    expect(world.currentStatusOf(ids[3]!)).toBe(UNDER_MAINTENANCE.toString());
    expect(world.postsTo("ops")[0]!.text).toBe(
      MonitorStatusChangeMessage.ofMany([
        textOf(1, UNDER_MAINTENANCE),
        textOf(2, UNDER_MAINTENANCE),
        textOf(4, UNDER_MAINTENANCE),
      ]),
    );
    expect(numbersOf(world.bridgeCalls[0]!.monitorIds)).toEqual([1, 2, 4]);
  });

  test("when a monitor cannot be changed, the monitors not yet started are left as they are (#12189)", async () => {
    const count: number = MONITOR_STATUS_CHANGES_AT_ONCE * 3;
    const ids: Array<ObjectID> = addOperationalMonitors(count);

    const createTimeline: (
      createBy: CreateBy<MonitorStatusTimeline>,
    ) => MonitorStatusTimeline = world.createTimeline.bind(world);

    // The first monitor's status change cannot be written.
    jest
      .spyOn(world, "createTimeline")
      .mockImplementation(
        (createBy: CreateBy<MonitorStatusTimeline>): MonitorStatusTimeline => {
          if (createBy.data.monitorId?.toString() === ids[0]!.toString()) {
            throw new Error("the database went away");
          }

          return createTimeline(createBy);
        },
      );

    await expect(changeStatus(ids, UNDER_MAINTENANCE)).rejects.toThrow(
      "the database went away",
    );

    // Those started with it were changed; no other was started after it failed.
    const changed: Array<number> = range(1, count).filter(
      (n: number): boolean => {
        return (
          world.currentStatusOf(ids[n - 1]!) === UNDER_MAINTENANCE.toString()
        );
      },
    );

    expect(changed).toEqual(range(2, MONITOR_STATUS_CHANGES_AT_ONCE));
    expect(numbersOf(world.bridgeCalls[0]!.monitorIds)).toEqual(changed);
  });

  test("a monitor whose feed item cannot be filed still has its devices moved with the others, and nothing is posted about it", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(3);

    const getMonitorName: typeof MonitorService.getMonitorName =
      MonitorService.getMonitorName.bind(MonitorService);

    jest
      .spyOn(MonitorService, "getMonitorName")
      .mockImplementation(async (data: { monitorId: ObjectID }) => {
        if (data.monitorId.toString() === ids[1]!.toString()) {
          throw new Error("could not read the monitor's name");
        }

        return await getMonitorName(data);
      });

    // As before: the status change stands, and its error is passed on.
    await expect(changeStatus(ids, UNDER_MAINTENANCE)).rejects.toThrow(
      "could not read the monitor's name",
    );

    /*
     * Its status changed, and its devices are moved with the others' - the
     * third was started with it (MONITOR_STATUS_CHANGES_AT_ONCE, #12189).
     */
    expect(world.currentStatusOf(ids[1]!)).toBe(UNDER_MAINTENANCE.toString());
    expect(numbersOf(world.bridgeCalls[0]!.monitorIds)).toEqual([1, 2, 3]);

    // Nothing is said of it: the channel is told of the other two.
    expect(
      world.postsTo("ops").map((post: { text: string }) => {
        return post.text;
      }),
    ).toEqual([
      MonitorStatusChangeMessage.ofMany([
        textOf(1, UNDER_MAINTENANCE),
        textOf(3, UNDER_MAINTENANCE),
      ]),
    ]);
  });

  test("a project with no workspace connected files every feed item and moves every device, and posts nothing", async () => {
    jest
      .spyOn(WorkspaceProjectAuthTokenService, "getProjectAuths")
      .mockResolvedValue([]);

    const ids: Array<ObjectID> = addOperationalMonitors(5);

    await changeStatus(ids, UNDER_MAINTENANCE);

    expect(world.feedItems).toHaveLength(5);
    expect(world.bridgeCalls).toHaveLength(1);
    expect(world.slackPosts).toHaveLength(0);
    expect(world.logRows).toHaveLength(0);
  });

  test("more monitors than one bridge call takes are bridged in calls of a thousand", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(2500);

    await changeStatus(ids, UNDER_MAINTENANCE);

    expect(
      world.bridgeCalls.map((call: { monitorIds: Array<string> }) => {
        return call.monitorIds.length;
      }),
    ).toEqual([1000, 1000, 500]);
    expect(world.postsByChannel()).toEqual({ ops: 1 });
    expect(world.postsTo("ops")[0]!.text).toContain("**2500 Monitors**");

    // Their statuses read a thousand monitors at a time (#12189).
    expect(world.currentStatusReads).toEqual([1000, 1000, 500]);
  });
});

/*
 * A CHANGE OF MANY MONITORS MAKES THEIR STATUS CHANGES A FEW AT A TIME
 * (#12189).
 *
 * Each monitor's status change is written under its own monitor's lock, so
 * a change of many no longer waits for each before it starts the next: at
 * most MONITOR_STATUS_CHANGES_AT_ONCE are made at once. What follows them -
 * the bridge, each channel's message - reads as it did one at a time.
 */
describe("Many monitors' status changes made a few at a time", () => {
  // Counts the status changes being made at once, while `work` runs.
  async function countingAtOnce(work: () => Promise<void>): Promise<{
    mostAtOnce: number;
    made: number;
  }> {
    const create: typeof MonitorStatusTimelineService.create =
      MonitorStatusTimelineService.create.bind(MonitorStatusTimelineService);
    const counts: { running: number; mostAtOnce: number; made: number } = {
      running: 0,
      mostAtOnce: 0,
      made: 0,
    };

    jest
      .spyOn(MonitorStatusTimelineService, "create")
      .mockImplementation(
        async (
          createBy: CreateBy<MonitorStatusTimeline>,
        ): Promise<MonitorStatusTimeline> => {
          counts.running++;
          counts.made++;
          counts.mostAtOnce = Math.max(counts.mostAtOnce, counts.running);

          try {
            return await create(createBy);
          } finally {
            counts.running--;
          }
        },
      );

    await work();

    expect(counts.running).toBe(0);

    return { mostAtOnce: counts.mostAtOnce, made: counts.made };
  }

  test("never more than MONITOR_STATUS_CHANGES_AT_ONCE at once, and every monitor's is made", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(1000);

    const counted: { mostAtOnce: number; made: number } = await countingAtOnce(
      async (): Promise<void> => {
        await changeStatus(ids, UNDER_MAINTENANCE);
      },
    );

    expect(MONITOR_STATUS_CHANGES_AT_ONCE).toBeGreaterThan(1);
    expect(counted.mostAtOnce).toBe(MONITOR_STATUS_CHANGES_AT_ONCE);
    expect(counted.made).toBe(1000);

    for (const id of ids) {
      expect(world.currentStatusOf(id)).toBe(UNDER_MAINTENANCE.toString());
    }
  });

  test("a monitor already in the status is neither locked nor written: its status change is not started", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(6);

    for (const n of [1, 2, 5]) {
      world.putInStatus(ids[n - 1]!, UNDER_MAINTENANCE);
    }

    const counted: { mostAtOnce: number; made: number } = await countingAtOnce(
      async (): Promise<void> => {
        await changeStatus(ids, UNDER_MAINTENANCE);
      },
    );

    expect(counted.made).toBe(3);
    expect(world.currentStatusReads).toEqual([6]);
    expect(numbersOf(world.bridgeCalls[0]!.monitorIds)).toEqual([3, 4, 6]);
  });

  test("a monitor listed twice is changed once", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(3);

    await changeStatus(
      [ids[0]!, ids[1]!, ids[0]!, ids[2]!, ids[1]!],
      UNDER_MAINTENANCE,
    );

    for (const id of ids) {
      const rows: Array<MonitorStatusTimeline> = world.timelines.filter(
        (row: MonitorStatusTimeline): boolean => {
          return (
            row.monitorId?.toString() === id.toString() &&
            row.monitorStatusId?.toString() === UNDER_MAINTENANCE.toString()
          );
        },
      );

      expect(rows).toHaveLength(1);
    }

    expect(world.currentStatusReads).toEqual([3]);
    expect(world.feedItems).toHaveLength(3);
    expect(world.postsTo("ops")[0]!.text).toBe(
      MonitorStatusChangeMessage.ofMany([
        textOf(1, UNDER_MAINTENANCE),
        textOf(2, UNDER_MAINTENANCE),
        textOf(3, UNDER_MAINTENANCE),
      ]),
    );
  });

  test("what follows them reads in the order given, whichever monitor's status change is made first", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(5);

    // The first monitor's status change waits on a slow lock: made last.
    const create: typeof MonitorStatusTimelineService.create =
      MonitorStatusTimelineService.create.bind(MonitorStatusTimelineService);

    jest
      .spyOn(MonitorStatusTimelineService, "create")
      .mockImplementation(
        async (
          createBy: CreateBy<MonitorStatusTimeline>,
        ): Promise<MonitorStatusTimeline> => {
          if (createBy.data.monitorId?.toString() === ids[0]!.toString()) {
            await new Promise((resolve: (value: unknown) => void) => {
              setTimeout(resolve, 20);
            });
          }

          return await create(createBy);
        },
      );

    await changeStatus(ids, UNDER_MAINTENANCE);

    // Made in another order: the first monitor's last.
    expect(
      world.events
        .filter((event: string): boolean => {
          return event.startsWith("create:");
        })
        .pop(),
    ).toBe("create:1");

    // Followed up in the order given.
    expect(numbersOf(world.bridgeCalls[0]!.monitorIds)).toEqual([
      1, 2, 3, 4, 5,
    ]);
    expect(world.postsTo("ops")[0]!.text).toBe(
      MonitorStatusChangeMessage.ofMany(
        range(1, 5).map((n: number): MonitorStatusChangeText => {
          return textOf(n, UNDER_MAINTENANCE);
        }),
      ),
    );
  });

  test("a monitor whose lock is busy is retried without holding up the others", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(4);

    const create: typeof MonitorStatusTimelineService.create =
      MonitorStatusTimelineService.create.bind(MonitorStatusTimelineService);
    let refused: boolean = false;

    // The second monitor's lock is busy the first time.
    jest
      .spyOn(MonitorStatusTimelineService, "create")
      .mockImplementation(
        async (
          createBy: CreateBy<MonitorStatusTimeline>,
        ): Promise<MonitorStatusTimeline> => {
          if (
            !refused &&
            createBy.data.monitorId?.toString() === ids[1]!.toString()
          ) {
            refused = true;
            throw new ServerException(
              MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE,
            );
          }

          return await create(createBy);
        },
      );

    const sleeps: Array<number> = [];
    // The others' statuses once the busy one had waited a while.
    const othersWhileWaiting: Array<string | null> = [];

    jest
      .spyOn(Sleep, "sleep")
      .mockImplementation(async (ms: number): Promise<void> => {
        sleeps.push(ms);

        await new Promise((resolve: (value: unknown) => void) => {
          setTimeout(resolve, 20);
        });

        for (const n of [1, 3, 4]) {
          othersWhileWaiting.push(world.currentStatusOf(ids[n - 1]!));
        }
      });

    await changeStatus(ids, UNDER_MAINTENANCE);

    expect(sleeps).toEqual([2000]);
    expect(othersWhileWaiting).toEqual([
      UNDER_MAINTENANCE.toString(),
      UNDER_MAINTENANCE.toString(),
      UNDER_MAINTENANCE.toString(),
    ]);

    for (const id of ids) {
      expect(world.currentStatusOf(id)).toBe(UNDER_MAINTENANCE.toString());
    }

    expect(numbersOf(world.bridgeCalls[0]!.monitorIds)).toEqual([1, 2, 3, 4]);
  });
});

describe("One monitor's status change", () => {
  test("a probe's result posts its own message and moves its devices as it is made", async () => {
    const [id] = addOperationalMonitors(1, { ownChannelEvery: 1 });

    const statusTimeline: MonitorStatusTimeline = new MonitorStatusTimeline();
    statusTimeline.monitorId = id!;
    statusTimeline.projectId = PROJECT_ID;
    statusTimeline.monitorStatusId = OFFLINE;

    await MonitorStatusTimelineService.create({
      data: statusTimeline,
      props: { isRoot: true },
    });

    expect(world.postsByChannel()).toEqual({ ops: 1, "C-MONITOR-1": 1 });
    expect(world.postsTo("ops")[0]!.text).toBe(asBefore(1, OFFLINE));
    expect(world.postsTo("ops")[0]!.text.startsWith("🔴 Changed Monitor")).toBe(
      true,
    );
    expect(world.bridgeCalls).toEqual([
      { monitorIds: [id!.toString()], monitorStatusId: OFFLINE.toString() },
    ]);

    // Followed up as it was made: the bridge, the feed item, its message.
    expect(world.events).toEqual([
      "create:1",
      "bridge",
      "feed:1",
      "slack:C-MONITOR-1",
      "slack:ops",
    ]);
  });

  test("a person's change of one monitor's status posts its own message", async () => {
    const [id] = addOperationalMonitors(1);

    await changeStatus([id!], DEGRADED);

    expect(
      world.postsTo("ops").map((post: { text: string }) => {
        return post.text;
      }),
    ).toEqual([asBefore(1, DEGRADED)]);

    // Followed up as it was made, as always: no batch to wait for.
    expect(world.events).toEqual(["create:1", "bridge", "feed:1", "slack:ops"]);
  });
});

describe("The ends that give many monitors back", () => {
  test("a maintenance event ending tells each channel once of the monitors it gives back", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(30, {
      ownChannelEvery: 10,
    });

    for (const id of ids) {
      world.putInStatus(id, UNDER_MAINTENANCE);
    }

    jest
      .spyOn(
        ScheduledMaintenanceStateTimelineService,
        "isMonitorHeldInMaintenanceByAnyEvent",
      )
      .mockResolvedValue(false);
    jest
      .spyOn(MonitorService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest.spyOn(MonitorIncidentPause, "syncPause").mockResolvedValue(null);

    const event: ScheduledMaintenance = new ScheduledMaintenance();
    event._id = "12330000-0000-4000-8000-0000000000e1";
    event.projectId = PROJECT_ID;
    event.monitors = ids.map((id: ObjectID): Monitor => {
      const monitor: Monitor = new Monitor();
      monitor._id = id.toString();
      return monitor;
    });

    await ScheduledMaintenanceStateTimelineService.enableActiveMonitoringForMonitors(
      event,
    );

    expect(world.postsByChannel()).toEqual({
      ops: 1,
      "C-MONITOR-10": 1,
      "C-MONITOR-20": 1,
      "C-MONITOR-30": 1,
    });
    expect(world.postsTo("ops")[0]!.text.split("\n")[0]).toBe(
      "🟢 Changed the State of **30 Monitors** to **Operational**:",
    );
    expect(world.postsTo("C-MONITOR-20")[0]!.text).toBe(
      asBefore(20, OPERATIONAL),
    );
    expect(world.bridgeCalls).toHaveLength(1);
    expect(world.feedItems).toHaveLength(30);
  });

  test("an incident letting go of its monitors tells each channel once of the monitors it gives back", async () => {
    const ids: Array<ObjectID> = addOperationalMonitors(12);

    for (const id of ids) {
      world.putInStatus(id, DEGRADED);
    }

    jest
      .spyOn(MonitorIncidentPause, "syncPause")
      .mockResolvedValue({} as never);
    jest.spyOn(MonitorIncidentPause, "putInHeldStatus").mockResolvedValue(null);
    jest
      .spyOn(MonitorIncidentPause, "markUptime")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(IncidentService, "doesMonitorHaveActiveIncidents")
      .mockResolvedValue(false);

    await IncidentService.markMonitorsActiveForMonitoring(
      PROJECT_ID,
      ids.map((id: ObjectID): Monitor => {
        const monitor: Monitor = new Monitor();
        monitor._id = id.toString();
        return monitor;
      }),
    );

    expect(world.postsByChannel()).toEqual({ ops: 1 });
    expect(world.postsTo("ops")[0]!.text).toBe(
      MonitorStatusChangeMessage.ofMany(
        range(1, 12).map((n: number): MonitorStatusChangeText => {
          return textOf(n, OPERATIONAL);
        }),
      ),
    );
    expect(world.bridgeCalls).toHaveLength(1);
    expect(world.feedItems).toHaveLength(12);
  });

  test("monitors put back in the status of what still holds them tell each channel once", async () => {
    // An incident edited to a lesser status: its monitors go to the status of what holds them.
    const ids: Array<ObjectID> = addOperationalMonitors(8);

    for (const id of ids) {
      world.putInStatus(id, OFFLINE);
    }

    jest
      .spyOn(MonitorIncidentPause, "syncPause")
      .mockImplementation((async (data: {
        monitorId: ObjectID;
      }): Promise<unknown> => {
        return { monitorId: data.monitorId };
      }) as never);
    jest
      .spyOn(MonitorIncidentPause, "putInHeldStatus")
      .mockImplementation((async (data: {
        state: { monitorId: ObjectID };
      }): Promise<null> => {
        await MonitorService.changeMonitorStatus(
          PROJECT_ID,
          [data.state.monitorId],
          DEGRADED,
          true,
          "Held in the status of the incident that still holds it.",
          undefined,
          { isRoot: true },
        );
        return null;
      }) as never);
    jest
      .spyOn(MonitorIncidentPause, "markUptime")
      .mockResolvedValue(undefined as never);

    await MonitorIncidentPause.syncMonitors({
      projectId: PROJECT_ID,
      monitorIds: ids,
      putInHeldStatus: true,
    });

    expect(world.postsByChannel()).toEqual({ ops: 1 });
    expect(world.postsTo("ops")[0]!.text.split("\n")[0]).toBe(
      "➡️ Changed the State of **8 Monitors** to **Degraded**:",
    );
    expect(world.bridgeCalls).toHaveLength(1);
    expect(numbersOf(world.bridgeCalls[0]!.monitorIds)).toEqual(range(1, 8));
    expect(world.feedItems).toHaveLength(8);
  });

  describe("a maintenance event ending gives its monitors back a few at a time (#12190)", () => {
    // The event that ends, over the monitors, nothing else holding them.
    function endingEvent(ids: Array<ObjectID>): ScheduledMaintenance {
      jest
        .spyOn(
          ScheduledMaintenanceStateTimelineService,
          "isMonitorHeldInMaintenanceByAnyEvent",
        )
        .mockResolvedValue(false);
      jest
        .spyOn(MonitorService, "updateOneById")
        .mockResolvedValue(undefined as never);
      jest.spyOn(MonitorIncidentPause, "syncPause").mockResolvedValue(null);

      const event: ScheduledMaintenance = new ScheduledMaintenance();
      event._id = "12190000-0000-4000-8000-0000000000e1";
      event.projectId = PROJECT_ID;
      event.monitors = ids.map((id: ObjectID): Monitor => {
        const monitor: Monitor = new Monitor();
        monitor._id = id.toString();
        return monitor;
      });
      return event;
    }

    test("never more than MONITORS_RELEASED_AT_ONCE at once; every monitor back in operational, each channel told once", async () => {
      const ids: Array<ObjectID> = addOperationalMonitors(40);

      for (const id of ids) {
        world.putInStatus(id, UNDER_MAINTENANCE);
      }

      const event: ScheduledMaintenance = endingEvent(ids);

      const create: typeof MonitorStatusTimelineService.create =
        MonitorStatusTimelineService.create.bind(MonitorStatusTimelineService);
      const counts: { running: number; mostAtOnce: number; made: number } = {
        running: 0,
        mostAtOnce: 0,
        made: 0,
      };

      jest
        .spyOn(MonitorStatusTimelineService, "create")
        .mockImplementation(
          async (
            createBy: CreateBy<MonitorStatusTimeline>,
          ): Promise<MonitorStatusTimeline> => {
            counts.running++;
            counts.made++;
            counts.mostAtOnce = Math.max(counts.mostAtOnce, counts.running);

            try {
              await Sleep.sleep(2);
              return await create(createBy);
            } finally {
              counts.running--;
            }
          },
        );

      await ScheduledMaintenanceStateTimelineService.enableActiveMonitoringForMonitors(
        event,
      );

      expect(MONITORS_RELEASED_AT_ONCE).toBeGreaterThan(1);
      expect(counts.mostAtOnce).toBe(MONITORS_RELEASED_AT_ONCE);
      expect(counts.made).toBe(40);
      expect(counts.running).toBe(0);

      for (const id of ids) {
        expect(world.currentStatusOf(id)).toBe(OPERATIONAL.toString());
      }

      expect(world.postsByChannel()).toEqual({ ops: 1 });
      expect(world.bridgeCalls).toHaveLength(1);
      expect(numbersOf(world.bridgeCalls[0]!.monitorIds)).toEqual(range(1, 40));
      expect(world.feedItems).toHaveLength(40);
    });

    test("each channel reads them in the event's order, whichever is given back first", async () => {
      const ids: Array<ObjectID> = addOperationalMonitors(5);

      for (const id of ids) {
        world.putInStatus(id, UNDER_MAINTENANCE);
      }

      const event: ScheduledMaintenance = endingEvent(ids);

      // The first monitor's status change waits on a slow lock: made last.
      const create: typeof MonitorStatusTimelineService.create =
        MonitorStatusTimelineService.create.bind(MonitorStatusTimelineService);

      jest
        .spyOn(MonitorStatusTimelineService, "create")
        .mockImplementation(
          async (
            createBy: CreateBy<MonitorStatusTimeline>,
          ): Promise<MonitorStatusTimeline> => {
            if (createBy.data.monitorId?.toString() === ids[0]!.toString()) {
              await Sleep.sleep(20);
            }

            return await create(createBy);
          },
        );

      await ScheduledMaintenanceStateTimelineService.enableActiveMonitoringForMonitors(
        event,
      );

      // Made in another order: the first monitor's last.
      expect(
        world.events
          .filter((worldEvent: string): boolean => {
            return worldEvent.startsWith("create:");
          })
          .pop(),
      ).toBe("create:1");

      // Followed up in the event's order.
      expect(numbersOf(world.bridgeCalls[0]!.monitorIds)).toEqual([
        1, 2, 3, 4, 5,
      ]);
      expect(world.postsTo("ops")[0]!.text).toBe(
        MonitorStatusChangeMessage.ofMany(
          range(1, 5).map((n: number): MonitorStatusChangeText => {
            return textOf(n, OPERATIONAL);
          }),
        ),
      );
    });
  });
});
