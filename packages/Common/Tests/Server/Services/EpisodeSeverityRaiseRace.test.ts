import AlertEpisodeFeedService from "../../../Server/Services/AlertEpisodeFeedService";
import AlertEpisodeService from "../../../Server/Services/AlertEpisodeService";
import AlertSeverityService from "../../../Server/Services/AlertSeverityService";
import IncidentEpisodeFeedService from "../../../Server/Services/IncidentEpisodeFeedService";
import IncidentEpisodeService from "../../../Server/Services/IncidentEpisodeService";
import IncidentSeverityService from "../../../Server/Services/IncidentSeverityService";
import logger from "../../../Server/Utils/Logger";
import WaitingRunsOnRecordChange from "../../../Server/Utils/OnCall/WaitingRunsOnRecordChange";
import AlertEpisode from "../../../Models/DatabaseModels/AlertEpisode";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentEpisode from "../../../Models/DatabaseModels/IncidentEpisode";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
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
 * TWO ALERTS OR INCIDENTS JOINING AN EPISODE AT THE SAME MOMENT LEAVE ITS
 * SEVERITY AT THE MORE SEVERE OF THEM (#13647).
 *
 * An episode's severity rises to that of a more severe record that joins it
 * (updateEpisodeSeverity, onlyIfHigher). The raise read the episode's
 * severity, compared it with the new one, and wrote the new one over
 * whatever the episode held by then. Two raises at the same moment - a
 * Critical alert a grouping rule adds while a workflow adds a Major one -
 * could both read Minor: Critical was written, then Major over it, and the
 * episode ended at Major holding a Critical alert. Its on-call rules for
 * Critical never saw it, the waiting runs started twice, and an incident
 * episode's feed said its severity changed to Critical, then to Major.
 *
 * Now a raise is written only on the episode as it read it (held to the
 * version it read: EpisodeSeverityRaise), and a raise whose write finds the
 * episode written since reads it again and decides again:
 *
 *   - the less severe written last, whichever read first: the episode ends
 *     at the more severe, written once, its runs waiting for working hours
 *     started once and, on an incident episode, one entry saying so;
 *   - three at once, the most severe written first: the same;
 *   - the more severe written last raises over the less severe, as two
 *     raises in a row do: both written, each once, in that order.
 *
 * The episode services' raise and their update hook run as written. The
 * episode's row is a stand-in that the database's rules hold to: a write by
 * id writes it, and a write whose query names a version writes it only at
 * that version - moving the version on, as every write through the service
 * does - and either runs the service's own onUpdateSuccess with the rows it
 * wrote, as DatabaseService does. Each raise's first write waits for its
 * turn, once every raise has read the episode.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0193c0de-1364-4aaa-8bbb-000000000001",
);
const EPISODE_ID: ObjectID = new ObjectID(
  "0193c0de-1364-4aaa-8bbb-0000000000e1",
);

const CRITICAL_ID: string = "0193c0de-1364-4aaa-8bbb-0000000000c1";
const MAJOR_ID: string = "0193c0de-1364-4aaa-8bbb-0000000000c2";
const MINOR_ID: string = "0193c0de-1364-4aaa-8bbb-0000000000c3";
const WARNING_ID: string = "0193c0de-1364-4aaa-8bbb-0000000000c4";

// The project's severities: the lower the order, the more severe.
const SEVERITIES: Record<string, { order: number; name: string }> = {
  [CRITICAL_ID]: { order: 1, name: "Critical" },
  [MAJOR_ID]: { order: 2, name: "Major" },
  [MINOR_ID]: { order: 3, name: "Minor" },
  [WARNING_ID]: { order: 4, name: "Warning" },
};

type AnyFunction = (...args: Array<any>) => any;
type AnyService = Record<string, AnyFunction>;
type HookFunction = (...args: Array<unknown>) => Promise<unknown>;

interface Kind {
  name: "alert" | "incident";
  episodeService: AnyService;
  feedService: AnyService;
  feedMethod: "createAlertEpisodeFeedItem" | "createIncidentEpisodeFeedItem";
  severityService: AnyService;
  severityModel: new () => DatabaseBaseModel;
  severityIdColumn: "alertSeverityId" | "incidentSeverityId";
  startWaitingRuns: "startForAlertEpisode" | "startForIncidentEpisode";
  // The episode as its service reads it now.
  episode: () => DatabaseBaseModel;
  // A raise of the episode to a severity, only if higher, as every join asks it.
  raise: (severityId: string) => Promise<void>;
  // An unconditional severity update (onlyIfHigher=false).
  updateUnconditional: (severityId: string) => Promise<void>;
}

// What the stand-ins hold.
interface FeedEntry {
  markdown: string;
  postedAt: Date;
  insertedSeq: number;
}

interface World {
  // The episode's severity, its version, and its monotonic DB clock.
  severityId: string | null;
  version: number;
  updatedAtMs: number;
  /*
   * Simulated wall clock used when a feed entry is filed without an explicit
   * `postedAt` (matching IncidentEpisodeFeedService's fallback to now), kept
   * strictly later than the DB writes so out-of-order hook completion flips
   * the feed if an entry omits `postedAt`.
   */
  wallClockMs: number;
  // How many times the episode was read.
  reads: number;
  /*
   * What happened to the episode, in order: each severity written to it
   * ("severity: Critical"), each start of its runs waiting for working
   * hours ("waiting runs"), and each entry in its feed ("entry: ...").
   */
  events: Array<string>;
  // Incident episode feed entries as written, with their `postedAt` and order.
  feedEntries: Array<FeedEntry>;
}

let world: World;

function idOf(value: unknown): string {
  return String(value).toLowerCase();
}

function nameOf(severityId: string): string {
  return SEVERITIES[severityId]!.name;
}

function severityRow(kind: Kind, id: string): DatabaseBaseModel | null {
  const known: { order: number; name: string } | undefined = SEVERITIES[id];

  if (!known) {
    return null;
  }

  const severity: DatabaseBaseModel = new kind.severityModel();
  const values: Record<string, unknown> = severity as unknown as Record<
    string,
    unknown
  >;
  values["_id"] = id;
  values["order"] = known.order;
  values["name"] = known.name;
  values["color"] = undefined;
  return severity;
}

const KINDS: Array<Kind> = [
  {
    name: "alert",
    episodeService: AlertEpisodeService as unknown as AnyService,
    feedService: AlertEpisodeFeedService as unknown as AnyService,
    feedMethod: "createAlertEpisodeFeedItem",
    severityService: AlertSeverityService as unknown as AnyService,
    severityModel: AlertSeverity,
    severityIdColumn: "alertSeverityId",
    startWaitingRuns: "startForAlertEpisode",
    episode: (): DatabaseBaseModel => {
      const episode: AlertEpisode = new AlertEpisode();
      episode._id = EPISODE_ID.toString();
      episode.projectId = PROJECT_ID;
      episode.version = world.version;

      if (world.severityId) {
        episode.alertSeverityId = new ObjectID(world.severityId);
        episode.alertSeverity = severityRow(
          KINDS[0]!,
          world.severityId,
        ) as AlertSeverity;
      }

      return episode;
    },
    raise: async (severityId: string): Promise<void> => {
      await AlertEpisodeService.updateEpisodeSeverity({
        episodeId: EPISODE_ID,
        severityId: new ObjectID(severityId),
        onlyIfHigher: true,
      });
    },
    updateUnconditional: async (severityId: string): Promise<void> => {
      await AlertEpisodeService.updateEpisodeSeverity({
        episodeId: EPISODE_ID,
        severityId: new ObjectID(severityId),
        onlyIfHigher: false,
      });
    },
  },
  {
    name: "incident",
    episodeService: IncidentEpisodeService as unknown as AnyService,
    feedService: IncidentEpisodeFeedService as unknown as AnyService,
    feedMethod: "createIncidentEpisodeFeedItem",
    severityService: IncidentSeverityService as unknown as AnyService,
    severityModel: IncidentSeverity,
    severityIdColumn: "incidentSeverityId",
    startWaitingRuns: "startForIncidentEpisode",
    episode: (): DatabaseBaseModel => {
      const episode: IncidentEpisode = new IncidentEpisode();
      episode._id = EPISODE_ID.toString();
      episode.projectId = PROJECT_ID;
      episode.version = world.version;

      if (world.severityId) {
        episode.incidentSeverityId = new ObjectID(world.severityId);
        episode.incidentSeverity = severityRow(
          KINDS[1]!,
          world.severityId,
        ) as IncidentSeverity;
      }

      return episode;
    },
    raise: async (severityId: string): Promise<void> => {
      await IncidentEpisodeService.updateEpisodeSeverity(
        EPISODE_ID,
        new ObjectID(severityId),
        true,
      );
    },
    updateUnconditional: async (severityId: string): Promise<void> => {
      await IncidentEpisodeService.updateEpisodeSeverity(
        EPISODE_ID,
        new ObjectID(severityId),
        false,
      );
    },
  },
];

// A hook of a service, called as DatabaseService calls it.
function hookOf(service: AnyService, name: string): HookFunction {
  return (service as unknown as Record<string, HookFunction>)[name]!.bind(
    service,
  ) as HookFunction;
}

/*
 * The first write of each raise in the order a test sets ("Critical",
 * "Major"): each waits until every raise has read the episode, and until
 * the raise before it in the order has written. Its later writes, and any
 * raise the order does not name, go as they come.
 */
class FirstWrites {
  private readonly order: Array<string>;
  private readonly raisesAtOnce: number;
  private readonly written: Set<string> = new Set<string>();

  public constructor(order: Array<string>, raisesAtOnce: number) {
    this.order = order;
    this.raisesAtOnce = raisesAtOnce;
  }

  public async take(severityName: string): Promise<() => void> {
    const index: number = this.order.indexOf(severityName);

    if (index === -1 || this.written.has(severityName)) {
      return (): void => {};
    }

    while (
      world.reads < this.raisesAtOnce ||
      !this.order.slice(0, index).every((name: string): boolean => {
        return this.written.has(name);
      })
    ) {
      await new Promise<void>((resolve: () => void): void => {
        setTimeout(resolve, 0);
      });
    }

    return (): void => {
      this.written.add(severityName);
    };
  }
}

let firstWrites: FirstWrites;

/*
 * The episode's write, as the database makes it: the severity written and
 * the version moved on, then the service's own onUpdateSuccess with the
 * row written - or with none, for a write that wrote nothing.
 */
async function writeEpisode(
  kind: Kind,
  update: {
    query: JSONObject;
    data: JSONObject;
    onUpdatedAt?: ((updatedAt: Date) => void) | undefined;
    props: DatabaseCommonInteractionProps;
  },
): Promise<number> {
  const severityId: string = idOf(update.data[kind.severityIdColumn]);
  const done: () => void = await firstWrites.take(nameOf(severityId));

  const expectedVersion: unknown = update.query["version"];
  const isWritten: boolean =
    typeof expectedVersion !== "number" || expectedVersion === world.version;

  if (isWritten) {
    world.severityId = severityId;
    world.version++;
    world.updatedAtMs++;
    const writtenAt: Date = new Date(world.updatedAtMs);
    world.events.push(`severity: ${nameOf(severityId)}`);
    update.onUpdatedAt?.(writtenAt);
  }

  done();

  await hookOf(kind.episodeService, "onUpdateSuccess")(
    {
      updateBy: {
        query: update.query,
        data: update.data,
        props: update.props,
      },
      carryForward: null,
    },
    isWritten ? [EPISODE_ID] : [],
  );

  return isWritten ? 1 : 0;
}

function stubWorld(kind: Kind): void {
  // The episode, as its service reads it now.
  jest
    .spyOn(kind.episodeService, "findOneById")
    .mockImplementation((async () => {
      world.reads++;
      return kind.episode();
    }) as never);

  // The project's severities.
  jest
    .spyOn(kind.severityService, "findOneById")
    .mockImplementation((async (read: { id: ObjectID | string }) => {
      return severityRow(kind, idOf(read.id));
    }) as never);

  // A write by id: written whatever the episode holds.
  jest
    .spyOn(kind.episodeService, "updateOneById")
    .mockImplementation((async (update: {
      id: ObjectID;
      data: JSONObject;
      onUpdatedAt?: ((updatedAt: Date) => void) | undefined;
      props: DatabaseCommonInteractionProps;
    }) => {
      return await writeEpisode(kind, {
        query: { _id: update.id.toString() },
        data: update.data,
        onUpdatedAt: update.onUpdatedAt,
        props: update.props,
      });
    }) as never);

  // A write by query: held to the version it names, if it names one.
  jest
    .spyOn(kind.episodeService, "updateOneBy")
    .mockImplementation((async (update: {
      query: JSONObject;
      data: JSONObject;
      onUpdatedAt?: ((updatedAt: Date) => void) | undefined;
      props: DatabaseCommonInteractionProps;
    }) => {
      return await writeEpisode(kind, update);
    }) as never);

  // Its runs waiting for working hours, as a write of its severity starts them.
  jest
    .spyOn(WaitingRunsOnRecordChange, kind.startWaitingRuns)
    .mockImplementation((async () => {
      world.events.push("waiting runs");
      return 0;
    }) as never);

  // The episode's feed, recording both insertion order and postedAt.
  jest
    .spyOn(kind.feedService, kind.feedMethod)
    .mockImplementation((async (entry: {
      feedInfoInMarkdown: string;
      postedAt?: Date | undefined;
    }) => {
      world.wallClockMs++;
      world.events.push(`entry: ${entry.feedInfoInMarkdown}`);
      world.feedEntries.push({
        markdown: entry.feedInfoInMarkdown,
        postedAt: entry.postedAt ?? new Date(world.wallClockMs),
        insertedSeq: world.feedEntries.length + 1,
      });
    }) as never);
}

/*
 * Raises of the episode to each of `severityIds`, started in that order -
 * so read in that order - at once; their first writes in `writeOrder`.
 */
async function raiseAtOnce(
  kind: Kind,
  severityIds: Array<string>,
  writeOrder: Array<string>,
): Promise<void> {
  firstWrites = new FirstWrites(writeOrder, severityIds.length);

  await Promise.all(
    severityIds.map((severityId: string): Promise<void> => {
      return kind.raise(severityId);
    }),
  );
}

function severityWrites(): Array<string> {
  return world.events.filter((event: string): boolean => {
    return event.startsWith("severity: ");
  });
}

function waitingRunStarts(): number {
  return world.events.filter((event: string): boolean => {
    return event === "waiting runs";
  }).length;
}

function entries(): Array<string> {
  return world.events.filter((event: string): boolean => {
    return event.startsWith("entry: ");
  });
}

// What an episode's feed says of each severity written (#13648).
function severityChanged(_kind: Kind, names: Array<string>): Array<string> {
  return names.map((name: string): string => {
    return `entry: Episode severity changed to **${name}**`;
  });
}

// The feed as Dashboard / Postgres reads it: ordered by postedAt, then createdAt.
function feedOrderedByPostedAt(): Array<string> {
  return [...world.feedEntries]
    .sort((a: FeedEntry, b: FeedEntry): number => {
      const diff: number = a.postedAt.getTime() - b.postedAt.getTime();
      return diff !== 0 ? diff : a.insertedSeq - b.insertedSeq;
    })
    .map((entry: FeedEntry): string => {
      return entry.markdown;
    });
}

beforeEach(() => {
  jest.mocked(logger.error).mockClear();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe.each(KINDS)(
  "two $name raises of one episode at the same moment (#13647)",
  (kind: Kind) => {
    beforeEach(() => {
      world = {
        severityId: MINOR_ID,
        version: 1,
        updatedAtMs: Date.parse("2026-12-10T10:00:00.000Z"),
        wallClockMs: Date.parse("2026-12-10T10:00:10.000Z"),
        reads: 0,
        events: [],
        feedEntries: [],
      };
      stubWorld(kind);
    });

    test.each([
      {
        readFirst: "Critical",
        severityIds: [CRITICAL_ID, MAJOR_ID],
      },
      {
        readFirst: "Major",
        severityIds: [MAJOR_ID, CRITICAL_ID],
      },
    ])(
      `REGRESSION: $readFirst reads the Minor episode first, the other reads it before Critical is written, and Major is written last: the episode ends at Critical, written once`,
      async (data: { readFirst: string; severityIds: Array<string> }) => {
        await raiseAtOnce(kind, data.severityIds, ["Critical", "Major"]);

        expect(world.severityId).toBe(CRITICAL_ID);
        expect(severityWrites()).toEqual(["severity: Critical"]);

        // What a raise starts, started once: for the raise that was written.
        expect(waitingRunStarts()).toBe(1);
        expect(entries()).toEqual(severityChanged(kind, ["Critical"]));
      },
    );

    test("REGRESSION: three at once, the most severe written first: the episode ends at it, written once", async () => {
      world.severityId = WARNING_ID;

      await raiseAtOnce(
        kind,
        [MINOR_ID, CRITICAL_ID, MAJOR_ID],
        ["Critical", "Major", "Minor"],
      );

      expect(world.severityId).toBe(CRITICAL_ID);
      expect(severityWrites()).toEqual(["severity: Critical"]);
      expect(waitingRunStarts()).toBe(1);
      expect(entries()).toEqual(severityChanged(kind, ["Critical"]));
    });

    test.each([
      {
        readFirst: "Critical",
        severityIds: [CRITICAL_ID, MAJOR_ID],
      },
      {
        readFirst: "Major",
        severityIds: [MAJOR_ID, CRITICAL_ID],
      },
    ])(
      "$readFirst reads first, and Critical is written after Major: it raises the episode over Major, as two raises in a row do - each written once",
      async (data: { readFirst: string; severityIds: Array<string> }) => {
        await raiseAtOnce(kind, data.severityIds, ["Major", "Critical"]);

        expect(world.severityId).toBe(CRITICAL_ID);
        expect(severityWrites()).toEqual([
          "severity: Major",
          "severity: Critical",
        ]);
        expect(waitingRunStarts()).toBe(2);
        expect(entries()).toEqual(severityChanged(kind, ["Major", "Critical"]));
      },
    );

    test("one less severe than the episode, at the same moment as a more severe one, never writes", async () => {
      world.severityId = MAJOR_ID;

      await raiseAtOnce(kind, [MINOR_ID, CRITICAL_ID], ["Critical", "Minor"]);

      expect(world.severityId).toBe(CRITICAL_ID);
      expect(severityWrites()).toEqual(["severity: Critical"]);
      expect(waitingRunStarts()).toBe(1);
      expect(entries()).toEqual(severityChanged(kind, ["Critical"]));
    });
  },
);

describe.each(KINDS)(
  "$name episode severity feed order when post-update hooks finish out of order (#13666, #13648)",
  (kind: Kind) => {
    beforeEach(() => {
      world = {
        severityId: MINOR_ID,
        version: 1,
        updatedAtMs: Date.parse("2026-12-10T10:00:00.000Z"),
        wallClockMs: Date.parse("2026-12-10T10:00:10.000Z"),
        reads: 0,
        events: [],
        feedEntries: [],
      };
      stubWorld(kind);
    });

    test("REGRESSION: first raise's hooks are held until the second raise writes its entry — feed still reads Major, then Critical", async () => {
      let releaseMajorHooks!: () => void;
      const majorHooksHold: Promise<void> = new Promise<void>(
        (resolve: () => void): void => {
          releaseMajorHooks = resolve;
        },
      );

      let waitingRunCalls: number = 0;
      jest
        .spyOn(WaitingRunsOnRecordChange, kind.startWaitingRuns)
        .mockImplementation((async () => {
          waitingRunCalls++;
          world.events.push("waiting runs");
          // First write is Major: hold its post-update hook until Critical writes its entry.
          if (waitingRunCalls === 1) {
            await majorHooksHold;
          }
          return 0;
        }) as never);

      jest
        .spyOn(kind.feedService, kind.feedMethod)
        .mockImplementation((async (entry: {
          feedInfoInMarkdown: string;
          postedAt?: Date | undefined;
        }) => {
          world.wallClockMs++;
          world.events.push(`entry: ${entry.feedInfoInMarkdown}`);
          world.feedEntries.push({
            markdown: entry.feedInfoInMarkdown,
            postedAt: entry.postedAt ?? new Date(world.wallClockMs),
            insertedSeq: world.feedEntries.length + 1,
          });
          if (entry.feedInfoInMarkdown.includes("**Critical**")) {
            releaseMajorHooks();
          }
        }) as never);

      await raiseAtOnce(kind, [MAJOR_ID, CRITICAL_ID], ["Major", "Critical"]);

      expect(world.severityId).toBe(CRITICAL_ID);
      expect(severityWrites()).toEqual([
        "severity: Major",
        "severity: Critical",
      ]);

      // Major's entry really was inserted AFTER Critical's entry.
      expect(entries()).toEqual([
        "entry: Episode severity changed to **Critical**",
        "entry: Episode severity changed to **Major**",
      ]);

      // Ordered by postedAt (then createdAt), the feed reads Major, then Critical.
      expect(feedOrderedByPostedAt()).toEqual([
        "Episode severity changed to **Major**",
        "Episode severity changed to **Critical**",
      ]);
      const majorEntry: FeedEntry = world.feedEntries.find(
        (entry: FeedEntry): boolean => {
          return entry.markdown.includes("**Major**");
        },
      )!;
      const criticalEntry: FeedEntry = world.feedEntries.find(
        (entry: FeedEntry): boolean => {
          return entry.markdown.includes("**Critical**");
        },
      )!;
      expect(majorEntry.postedAt.getTime()).toBeLessThan(
        criticalEntry.postedAt.getTime(),
      );
    });

    test("REGRESSION: three raises whose post-update hooks finish in reverse order still read Minor, Major, Critical", async () => {
      world.severityId = WARNING_ID;

      let releaseMinorHooks!: () => void;
      let releaseMajorHooks!: () => void;
      const minorHooksHold: Promise<void> = new Promise<void>(
        (resolve: () => void): void => {
          releaseMinorHooks = resolve;
        },
      );
      const majorHooksHold: Promise<void> = new Promise<void>(
        (resolve: () => void): void => {
          releaseMajorHooks = resolve;
        },
      );

      let waitingRunCalls: number = 0;
      jest
        .spyOn(WaitingRunsOnRecordChange, kind.startWaitingRuns)
        .mockImplementation((async () => {
          waitingRunCalls++;
          const callNumber: number = waitingRunCalls;
          world.events.push("waiting runs");
          if (callNumber === 1) {
            await minorHooksHold;
          } else if (callNumber === 2) {
            await majorHooksHold;
          }
          return 0;
        }) as never);

      jest
        .spyOn(kind.feedService, kind.feedMethod)
        .mockImplementation((async (entry: {
          feedInfoInMarkdown: string;
          postedAt?: Date | undefined;
        }) => {
          world.wallClockMs++;
          world.events.push(`entry: ${entry.feedInfoInMarkdown}`);
          world.feedEntries.push({
            markdown: entry.feedInfoInMarkdown,
            postedAt: entry.postedAt ?? new Date(world.wallClockMs),
            insertedSeq: world.feedEntries.length + 1,
          });
          if (entry.feedInfoInMarkdown.includes("**Critical**")) {
            releaseMajorHooks();
          } else if (entry.feedInfoInMarkdown.includes("**Major**")) {
            releaseMinorHooks();
          }
        }) as never);

      await raiseAtOnce(
        kind,
        [MINOR_ID, MAJOR_ID, CRITICAL_ID],
        ["Minor", "Major", "Critical"],
      );

      // Written in reverse order: Critical, Major, Minor.
      expect(entries()).toEqual([
        "entry: Episode severity changed to **Critical**",
        "entry: Episode severity changed to **Major**",
        "entry: Episode severity changed to **Minor**",
      ]);

      // Ordered by postedAt, the feed reads Minor, Major, Critical.
      expect(feedOrderedByPostedAt()).toEqual([
        "Episode severity changed to **Minor**",
        "Episode severity changed to **Major**",
        "Episode severity changed to **Critical**",
      ]);
    });

    test("unconditional update (onlyIfHigher=false) stalled behind a conditional raise still orders its entry first", async () => {
      let releaseMajorHooks!: () => void;
      const majorHooksHold: Promise<void> = new Promise<void>(
        (resolve: () => void): void => {
          releaseMajorHooks = resolve;
        },
      );

      let waitingRunCalls: number = 0;
      jest
        .spyOn(WaitingRunsOnRecordChange, kind.startWaitingRuns)
        .mockImplementation((async () => {
          waitingRunCalls++;
          world.events.push("waiting runs");
          if (waitingRunCalls === 1) {
            await majorHooksHold;
          }
          return 0;
        }) as never);

      jest
        .spyOn(kind.feedService, kind.feedMethod)
        .mockImplementation((async (entry: {
          feedInfoInMarkdown: string;
          postedAt?: Date | undefined;
        }) => {
          world.wallClockMs++;
          world.events.push(`entry: ${entry.feedInfoInMarkdown}`);
          world.feedEntries.push({
            markdown: entry.feedInfoInMarkdown,
            postedAt: entry.postedAt ?? new Date(world.wallClockMs),
            insertedSeq: world.feedEntries.length + 1,
          });
          if (entry.feedInfoInMarkdown.includes("**Critical**")) {
            releaseMajorHooks();
          }
        }) as never);

      firstWrites = new FirstWrites(["Major", "Critical"], 2);

      await Promise.all([
        kind.updateUnconditional(MAJOR_ID),
        kind.raise(CRITICAL_ID),
      ]);

      expect(entries()).toEqual([
        "entry: Episode severity changed to **Critical**",
        "entry: Episode severity changed to **Major**",
      ]);
      expect(feedOrderedByPostedAt()).toEqual([
        "Episode severity changed to **Major**",
        "Episode severity changed to **Critical**",
      ]);
    });
  },
);
