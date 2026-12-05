import AlertFeed, {
  AlertFeedEventType,
} from "../../../Models/DatabaseModels/AlertFeed";
import NetworkDeviceDiscoveryScan from "../../../Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import AlertFeedService from "../../../Server/Services/AlertFeedService";
import NetworkDeviceDiscoveryScanService from "../../../Server/Services/NetworkDeviceDiscoveryScanService";
import { Blue500 } from "../../../Types/BrandColors";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * A BULK INSERT GIVES A MARKED TABLE'S ROWS TIME-ORDERED IDS (#12216).
 *
 * createMany stamps each row's generated values itself, its id among them,
 * and inserts the rows with one statement per chunk. For a table marked
 * @TimeOrderedIds (a feed, a timeline, a log) the id is now time-ordered;
 * for any other it is random, as before. A row given an id keeps it. The
 * alerts moved into a new state together are written this way
 * (AlertFeedService.createStateChangeFeedItems), so their feed entries are
 * the bulk writer of a marked table that runs most.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000001",
);

const TIME_ORDERED_ID: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const RANDOM_ID: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

// The rows each INSERT was handed, chunk by chunk.
function captureInserts(
  service: typeof AlertFeedService | typeof NetworkDeviceDiscoveryScanService,
): Array<Array<{ _id?: string }>> {
  const chunks: Array<Array<{ _id?: string }>> = [];
  const queryBuilder: Record<string, jest.Mock> = {};

  queryBuilder["insert"] = jest.fn().mockReturnValue(queryBuilder);
  queryBuilder["into"] = jest.fn().mockReturnValue(queryBuilder);
  queryBuilder["values"] = jest
    .fn()
    .mockImplementation((rows: unknown): unknown => {
      chunks.push([...(rows as Array<{ _id?: string }>)]);
      return queryBuilder;
    });
  queryBuilder["execute"] = jest.fn().mockResolvedValue({} as never);

  getJestSpyOn(service, "getRepository").mockReturnValue({
    createQueryBuilder: jest.fn().mockReturnValue(queryBuilder),
  } as never);

  return chunks;
}

function alertFeed(index: number): AlertFeed {
  const feed: AlertFeed = new AlertFeed();
  feed.projectId = PROJECT_ID;
  feed.alertId = new ObjectID(
    `b1000000-0000-4000-8000-${String(index).padStart(12, "0")}`,
  );
  feed.alertFeedEventType = AlertFeedEventType.AlertStateChanged;
  feed.feedInfoInMarkdown = `Alert ${index} moved`;
  feed.displayColor = Blue500;
  feed.postedAt = new Date(Date.UTC(2026, 11, 4, 9, 0, index));
  return feed;
}

// A clock that moves one millisecond each time it is read.
function tickingClock(): void {
  let now: number = Date.UTC(2026, 11, 4, 9, 0, 0);

  getJestSpyOn(Date, "now").mockImplementation((): number => {
    now += 1;
    return now;
  });
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("createMany gives a marked table's rows time-ordered ids", () => {
  test("every row of every chunk of a feed takes one, in the order the rows came", async () => {
    const inserts: Array<Array<{ _id?: string }>> =
      captureInserts(AlertFeedService);
    tickingClock();

    const created: Array<AlertFeed> = await AlertFeedService.createMany({
      items: [1, 2, 3, 4, 5].map(alertFeed),
      props: { isRoot: true },
      chunkSize: 2,
    });

    expect(
      inserts.map((chunk: Array<{ _id?: string }>): number => {
        return chunk.length;
      }),
    ).toEqual([2, 2, 1]);

    const ids: Array<string> = inserts
      .flat()
      .map((row: { _id?: string }): string => {
        return row._id!;
      });

    expect(ids).toHaveLength(5);

    for (const id of ids) {
      expect(id).toMatch(TIME_ORDERED_ID);
    }

    expect([...ids].sort()).toEqual(ids);
    expect(
      created.map((row: AlertFeed): string => {
        return row.id!.toString();
      }),
    ).toEqual(ids);
  });

  test("a row given an id keeps it, beside rows that take new ones", async () => {
    const inserts: Array<Array<{ _id?: string }>> =
      captureInserts(AlertFeedService);
    const given: string = ObjectID.generate().toString();
    const withId: AlertFeed = alertFeed(1);
    withId._id = given;

    await AlertFeedService.createMany({
      items: [withId, alertFeed(2)],
      props: { isRoot: true },
    });

    expect(inserts).toHaveLength(1);
    expect(inserts[0]![0]!._id).toBe(given);
    expect(inserts[0]![0]!._id).toMatch(RANDOM_ID);
    expect(inserts[0]![1]!._id).toMatch(TIME_ORDERED_ID);
  });

  test("the feed entries of alerts that moved together are written with time-ordered ids", async () => {
    const inserts: Array<Array<{ _id?: string }>> =
      captureInserts(AlertFeedService);
    // No workflow listens: each row's On Create event is asked of nothing.
    getJestSpyOn(AlertFeedService, "getWorkflowEventsOfRows").mockResolvedValue(
      new Map(),
    );
    const triggered: jest.SpyInstance = getJestSpyOn(
      AlertFeedService,
      "triggerWorkflowAfterWrite",
    ).mockResolvedValue(undefined);
    tickingClock();

    await AlertFeedService.createStateChangeFeedItems(
      [1, 2, 3].map((index: number) => {
        return {
          alertId: alertFeed(index).alertId!,
          projectId: PROJECT_ID,
          feedInfoInMarkdown: `Alert ${index} moved to Resolved`,
          postedAt: new Date(Date.UTC(2026, 11, 4, 9, 0, index)),
        };
      }),
    );

    expect(inserts).toHaveLength(1);
    expect(inserts[0]).toHaveLength(3);

    for (const row of inserts[0]!) {
      expect(row._id).toMatch(TIME_ORDERED_ID);
    }

    // Each written row's event names the id it was written with.
    expect(
      triggered.mock.calls.map((call: Array<unknown>): string => {
        return (call[0] as { id: ObjectID }).id.toString();
      }),
    ).toEqual(
      inserts[0]!.map((row: { _id?: string }): string => {
        return row._id!;
      }),
    );
  });
});

describe("createMany gives any other table's rows random ids, as before", () => {
  test("a discovery scan's rows take random ids", async () => {
    const inserts: Array<Array<{ _id?: string }>> = captureInserts(
      NetworkDeviceDiscoveryScanService,
    );
    getJestSpyOn(
      NetworkDeviceDiscoveryScanService,
      "checkRequiredFields",
    ).mockImplementation((item: NetworkDeviceDiscoveryScan) => {
      return item;
    });

    await NetworkDeviceDiscoveryScanService.createMany({
      items: [1, 2, 3].map((index: number): NetworkDeviceDiscoveryScan => {
        const scan: NetworkDeviceDiscoveryScan =
          new NetworkDeviceDiscoveryScan();
        scan.status = `Queued-${index}`;
        return scan;
      }),
      props: { isRoot: true, tenantId: PROJECT_ID },
    });

    expect(inserts).toHaveLength(1);

    for (const row of inserts[0]!) {
      expect(row._id).toMatch(RANDOM_ID);
    }
  });
});
