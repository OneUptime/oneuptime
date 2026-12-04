import AllModelTypes from "../../../Models/DatabaseModels/Index";
import AIRun from "../../../Models/DatabaseModels/AIRun";
import AIRunEvent from "../../../Models/DatabaseModels/AIRunEvent";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import EmailLog from "../../../Models/DatabaseModels/EmailLog";
import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorFeed from "../../../Models/DatabaseModels/MonitorFeed";
import MonitorStatusTimeline from "../../../Models/DatabaseModels/MonitorStatusTimeline";
import OwnerNotificationDelivery from "../../../Models/DatabaseModels/OwnerNotificationDelivery";
import TimeOrderedIds from "../../../Types/Database/TimeOrderedIds";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { SpyInstance } from "jest-mock";
import { getMetadataArgsStorage } from "typeorm";

/*
 * WHICH TABLES' NEW ROWS TAKE TIME-ORDERED IDS, AND HOW THEY TAKE THEM
 * (#12216).
 *
 * A feed, a state or status timeline and a log gain a row per event and
 * rarely change one. Their new rows take time-ordered ids (UUIDv7), so each
 * insert lands next to the last one in the primary key's index instead of
 * on a random leaf. Here:
 *   - every such table is marked, and no other;
 *   - AIRun is not, since its branches are named after the first 8
 *     characters of its id;
 *   - a marked table's row takes its id as TypeORM inserts it, unless it
 *     was given one;
 *   - any other table's row is left to the column's random default.
 * TimeOrderedIdsPostgres runs the same paths on real tables.
 */

type ModelType = new () => BaseModel;

// RFC 9562: the version in the 13th hex digit, the variant in the 17th.
const TIME_ORDERED_ID: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const RANDOM_ID: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

const MODELS: Array<BaseModel> = (AllModelTypes as Array<ModelType>).map(
  (Model: ModelType): BaseModel => {
    return new Model();
  },
);

function namesOf(models: Array<BaseModel>): Array<string> {
  return models
    .map((model: BaseModel): string => {
      return model.tableName || "";
    })
    .sort();
}

const MARKED: Array<string> = namesOf(
  MODELS.filter((model: BaseModel): boolean => {
    return Boolean(model.hasTimeOrderedIds);
  }),
);

// A feed is a table whose entries are written as markdown.
const FEEDS: Array<string> = namesOf(
  MODELS.filter((model: BaseModel): boolean => {
    return model.hasColumn("feedInfoInMarkdown");
  }),
);

const TIMELINES: Array<string> = namesOf(
  MODELS.filter((model: BaseModel): boolean => {
    return Boolean(model.tableName?.endsWith("Timeline"));
  }),
);

const LOGS: Array<string> = namesOf(
  MODELS.filter((model: BaseModel): boolean => {
    return Boolean(model.tableName?.endsWith("Log"));
  }),
);

// The hex digits of a time-ordered id's first 48 bits: its millisecond.
function millisecondOf(id: string): number {
  return parseInt(id.replace(/-/g, "").slice(0, 12), 16);
}

afterEach(() => {
  jest.restoreAllMocks();
});

/*
 * A feed, timeline or log added later is held to the same rule: it is
 * marked, or these name it. The counts are those of #12216's time, at
 * least, so a filter that found nothing would fail.
 */
describe("@TimeOrderedIds: the tables whose new rows take time-ordered ids", () => {
  test("every feed is marked: the tables written as markdown entries", () => {
    expect(FEEDS.length).toBeGreaterThanOrEqual(27);
    expect(FEEDS).toContain("MonitorFeed");
    expect(FEEDS).toContain("IncidentFeed");

    for (const feed of FEEDS) {
      expect({ feed, marked: MARKED.includes(feed) }).toEqual({
        feed,
        marked: true,
      });
    }
  });

  test("every state and status timeline is marked", () => {
    expect(TIMELINES).toEqual(
      expect.arrayContaining([
        "AlertEpisodeStateTimeline",
        "AlertStateTimeline",
        "IncidentEpisodeStateTimeline",
        "IncidentStateTimeline",
        "MonitorStatusTimeline",
        "NetworkSiteStatusTimeline",
        "OnCallDutyPolicyExecutionLogTimeline",
        "ScheduledMaintenanceStateTimeline",
        "UserOnCallLogTimeline",
      ]),
    );

    for (const timeline of TIMELINES) {
      expect({ timeline, marked: MARKED.includes(timeline) }).toEqual({
        timeline,
        marked: true,
      });
    }
  });

  test("every log is marked: deliveries, SCIM requests, workflow runs, LLM calls, health checks", () => {
    expect(LOGS.length).toBeGreaterThanOrEqual(19);
    expect(LOGS).toEqual(
      expect.arrayContaining([
        "CallLog",
        "EmailLog",
        "SmsLog",
        "WebhookLog",
        "WorkflowLog",
        "LlmLog",
      ]),
    );

    for (const log of LOGS) {
      expect({ log, marked: MARKED.includes(log) }).toEqual({
        log,
        marked: true,
      });
    }
  });

  test("an AI run's events are marked too, a row per step of the run", () => {
    expect(new AIRunEvent().hasTimeOrderedIds).toBe(true);
  });

  test("no other table is marked: its rows keep random ids", () => {
    /*
     * OneUptime Health's checks are a log by another name: a row per check,
     * every 5 minutes, never changed (#12786). So are the changes to the
     * server it shows beside them (#12800), and the capacity samples its
     * Capacity page draws each limit's last 30 days from: a row per limit,
     * and per ClickHouse disk, every hour (#12799).
     */
    const expected: Array<string> = Array.from(
      new Set<string>([
        ...FEEDS,
        ...TIMELINES,
        ...LOGS,
        "AIRunEvent",
        "InstanceHealthCheckRun",
        "InstanceChangeEvent",
        "InstanceCapacitySample",
      ]),
    ).sort();

    expect(expected.length).toBeGreaterThanOrEqual(56);
    expect(MARKED).toEqual(expected);
    expect(new Monitor().hasTimeOrderedIds).toBeFalsy();
    expect(new Label().hasTimeOrderedIds).toBeFalsy();

    /*
     * Its rows are inserted by SQL of its own, which names no id: the mark
     * would change nothing.
     */
    expect(new OwnerNotificationDelivery().hasTimeOrderedIds).toBeFalsy();
  });

  test("AIRun keeps random ids: two runs made within 65.5 seconds would share the 8 characters its branches are named by", () => {
    expect(new AIRun().hasTimeOrderedIds).toBeFalsy();

    /*
     * CodeFixPullRequestOpener.isBranchOfRun lets a run open a pull request
     * only from a branch ending in the first 8 characters of its own id.
     * Those are the first 32 bits of a time-ordered id's millisecond, the
     * same for 65,536 milliseconds.
     */
    const span: number = 65_536;
    const spanStart: number =
      Math.floor(Date.UTC(2026, 11, 4, 9, 0, 0) / span) * span;
    const nowSpy: SpyInstance<typeof Date.now> = jest.spyOn(Date, "now");
    nowSpy.mockReturnValue(spanStart);
    const first: string = ObjectID.generateTimeOrdered().toString();
    nowSpy.mockReturnValue(spanStart + span - 1);
    const second: string = ObjectID.generateTimeOrdered().toString();
    nowSpy.mockReturnValue(spanStart + span);
    const third: string = ObjectID.generateTimeOrdered().toString();

    expect(first).not.toBe(second);
    expect(second.slice(0, 8)).toBe(first.slice(0, 8));
    expect(third.slice(0, 8)).not.toBe(first.slice(0, 8));

    // Random ids share them about once in 4 billion pairs.
    expect(ObjectID.generate().toString().slice(0, 8)).not.toBe(
      ObjectID.generate().toString().slice(0, 8),
    );
  });

  test("the decorator marks the class it decorates and nothing else", () => {
    class Marked extends BaseModel {}
    class Unmarked extends BaseModel {}

    TimeOrderedIds()(Marked);

    expect(new Marked().hasTimeOrderedIds).toBe(true);
    expect(new Unmarked().hasTimeOrderedIds).toBeFalsy();
    expect(new BaseModel().hasTimeOrderedIds).toBeFalsy();
  });
});

describe("a new row's id, as TypeORM inserts it", () => {
  test("TypeORM calls the base model's listener before every insert of every table", () => {
    const listeners: Array<{ target: unknown; type: string }> =
      getMetadataArgsStorage().entityListeners.filter(
        (listener: { target: unknown; propertyName: string }): boolean => {
          return listener.propertyName === "stampTimeOrderedIdOnInsert";
        },
      );

    expect(listeners).toHaveLength(1);
    expect(listeners[0]!.target).toBe(BaseModel);
    expect(listeners[0]!.type).toBe("before-insert");
  });

  test("a marked table's row takes a time-ordered id of the moment it is inserted", () => {
    const at: number = Date.UTC(2026, 11, 4, 9, 17, 23, 456);
    jest.spyOn(Date, "now").mockReturnValue(at);

    for (const row of [
      new MonitorFeed(),
      new MonitorStatusTimeline(),
      new EmailLog(),
      new AIRunEvent(),
    ]) {
      expect(row._id).toBeUndefined();

      row.stampTimeOrderedIdOnInsert();

      expect(row._id).toMatch(TIME_ORDERED_ID);
      expect(millisecondOf(row._id!)).toBe(at);
      expect(row.id?.toString()).toBe(row._id);
    }
  });

  test("a row given an id keeps it, random or not", () => {
    const given: string = ObjectID.generate().toString();
    const feed: MonitorFeed = new MonitorFeed(new ObjectID(given));

    feed.stampTimeOrderedIdOnInsert();

    expect(given).toMatch(RANDOM_ID);
    expect(feed._id).toBe(given);
  });

  test("any other table's row is left to the column's random default", () => {
    for (const row of [new Monitor(), new Label(), new AIRun()]) {
      row.stampTimeOrderedIdOnInsert();

      expect(row._id).toBeUndefined();
    }
  });

  test("rows inserted later sort after rows inserted earlier, one millisecond apart", () => {
    const start: number = Date.UTC(2026, 11, 4, 9, 0, 0);
    let now: number = start;
    jest.spyOn(Date, "now").mockImplementation((): number => {
      return now;
    });

    const ids: Array<string> = [];

    for (let index: number = 0; index < 500; index++) {
      now = start + index;
      const feed: MonitorFeed = new MonitorFeed();
      feed.stampTimeOrderedIdOnInsert();
      ids.push(feed._id!);
    }

    expect([...ids].sort()).toEqual(ids);
    expect(new Set<string>(ids).size).toBe(500);
  });

  test("rows inserted in the same millisecond still take different ids", () => {
    jest.spyOn(Date, "now").mockReturnValue(Date.UTC(2026, 11, 4, 9, 0, 0));

    const ids: Set<string> = new Set<string>();

    for (let index: number = 0; index < 10_000; index++) {
      const log: EmailLog = new EmailLog();
      log.stampTimeOrderedIdOnInsert();
      ids.add(log._id!);
    }

    expect(ids.size).toBe(10_000);
  });
});

describe("generateIdForNewRow: the id createMany gives a row given none", () => {
  test("time-ordered for a marked table", () => {
    const at: number = Date.UTC(2026, 11, 4, 10, 0, 0, 1);
    jest.spyOn(Date, "now").mockReturnValue(at);

    const id: string = new MonitorFeed().generateIdForNewRow().toString();

    expect(id).toMatch(TIME_ORDERED_ID);
    expect(millisecondOf(id)).toBe(at);
  });

  test("random for any other table, as before", () => {
    expect(new Monitor().generateIdForNewRow().toString()).toMatch(RANDOM_ID);
    expect(new AIRun().generateIdForNewRow().toString()).toMatch(RANDOM_ID);
  });
});
