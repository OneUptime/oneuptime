import SecurityBlock from "../../../../Models/DatabaseModels/SecurityBlock";
import SecurityBlockEnforcement from "../../../../Models/DatabaseModels/SecurityBlockEnforcement";
import SecurityBlockEnforcementService from "../../../../Server/Services/SecurityBlockEnforcementService";
import SecurityBlockService from "../../../../Server/Services/SecurityBlockService";
import SecurityCaseFeedService from "../../../../Server/Services/SecurityCaseFeedService";
import SecurityBlockDestinations from "../../../../Server/Utils/SecurityBlocklist/SecurityBlockDestinations";
import SecurityBlocklistFeedProtection, {
  SecurityBlocklistFeedProtectionCheck,
} from "../../../../Server/Utils/SecurityBlocklist/SecurityBlocklistFeedProtection";
import SecurityBlocklistJobs from "../../../../Server/Utils/SecurityBlocklist/SecurityBlocklistJobs";
import SecurityBlocklistReconciler, {
  SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS,
} from "../../../../Server/Utils/SecurityBlocklist/SecurityBlocklistReconciler";
import TestSecurityBlockDestination from "../../../../Server/Utils/SecurityBlocklist/TestSecurityBlockDestination";
import SecurityCaseStepChecks from "../../../../Server/Utils/SecurityCase/StepChecks/SecurityCaseStepChecks";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  SecurityBlockAction,
  SecurityBlockIndicatorValue,
  SecurityBlockSource,
  SecurityBlockState,
  getSecurityBlockReach,
  readSecurityBlockIndicator,
} from "../../../../Types/SecurityBlocklist/SecurityBlock";
import {
  SECURITY_BLOCK_CONFIRMATION_MAX_AGE_IN_MS,
  SecurityBlockDestinationProvider,
  SecurityBlockEnforcementState,
  SecurityBlockEnforcementView,
  getSecurityBlockEnforcementView,
} from "../../../../Types/SecurityBlocklist/SecurityBlockEnforcement";
import { SecurityBlocklistFeedEntry } from "../../../../Types/SecurityBlocklist/SecurityBlocklistFeed";
import InMemoryLocks from "../../TestingUtils/InMemoryLocks";
import {
  SecurityBlockConfirmationsInMemory,
  SecurityBlockDestinationConfirmationWrite,
  confirmSecurityBlockRowsInMemory,
} from "../../TestingUtils/SecurityBlockConfirmationsInMemory";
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
 * A READ-BACK THAT CHANGES NOTHING WRITES NO BLOCK'S ROW, AND A BLOCK STILL
 * GOES UNCONFIRMED TEN MINUTES AFTER THE LAST READ-BACK THAT SAW IT
 * (#12499).
 *
 * The reconciler reads each destination back every five minutes (#12162).
 * A read-back that found every block where it should be gave every Applied
 * enforcement row a new version - some 4.3M a day for 5,000 blocks at
 * three destinations. It writes when the destination was confirmed now,
 * once (SecurityBlockDestinationConfirmation), and each Applied row is read
 * with it. So a row its destination's read-backs stop seeing must stop
 * being read as confirmed by them: one the destination stops answering
 * for, and one a read-back does not reach.
 *
 * Driven against the test destination with the real reconciler, the
 * project's blocks, their enforcement rows and the destinations'
 * confirmations held in memory behind the services that read and write
 * them, each pass at a moment the test names. A row is read as the
 * Blocklist page reads it (SecurityBlockEnforcementService gives it its
 * destination's confirmation).
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

const NOW: Date = new Date("2026-12-03T10:00:00.000Z");
const MINUTE: number = 60 * 1000;
const DAY_IN_MINUTES: number = 24 * 60;

function at(minutes: number): Date {
  return new Date(NOW.getTime() + minutes * MINUTE);
}

function blockId(index: number): ObjectID {
  return new ObjectID(
    `bbbbbbbb-bbbb-4bbb-8bbb-${String(index).padStart(12, "0")}`,
  );
}

function sameId(left: unknown, right: unknown): boolean {
  return String(left || "").toLowerCase() === String(right || "").toLowerCase();
}

let blocks: Map<string, SecurityBlock>;
let rows: Map<string, SecurityBlockEnforcement>;
let rowsCreated: number;
// The rows written one at a time: a change of a block's row.
let rowWrites: Array<{ id: string; data: JSONObject }>;
let confirmations: SecurityBlockConfirmationsInMemory;
let locks: InMemoryLocks;

function copyOf<T extends SecurityBlock | SecurityBlockEnforcement>(
  model: T,
): T {
  const made: T = Object.create(Object.getPrototypeOf(model)) as T;
  Object.assign(made, model);
  return made;
}

// A block as the blocklist's service left it: Active for a day.
function addBlock(index: number): void {
  const read: SecurityBlockIndicatorValue = readSecurityBlockIndicator(
    `35.205.${Math.floor(index / 250)}.${(index % 250) + 1}`,
  )!;
  const block: SecurityBlock = new SecurityBlock();

  block._id = blockId(index).toString();
  block.projectId = PROJECT_ID;
  block.value = read.value;
  block.indicatorType = read.indicatorType;
  block.reach = getSecurityBlockReach({ indicatorType: read.indicatorType });
  block.action = SecurityBlockAction.Block;
  block.state = SecurityBlockState.Active;
  block.source = SecurityBlockSource.Person;
  block.createdAt = at(-1);
  block.expiresAt = at(2 * DAY_IN_MINUTES);

  blocks.set(block.id!.toString(), block);
}

function rowOf(
  index: number,
  destination: TestSecurityBlockDestination,
): SecurityBlockEnforcement {
  return Array.from(rows.values()).find(
    (row: SecurityBlockEnforcement): boolean => {
      return (
        sameId(row.securityBlockId, blockId(index)) &&
        row.destinationKey === destination.key
      );
    },
  )!;
}

// What the Blocklist page says of a block at a destination, at a moment.
function viewOf(
  index: number,
  destination: TestSecurityBlockDestination,
  minutes: number,
): SecurityBlockEnforcementView {
  return getSecurityBlockEnforcementView(
    confirmations.asRead(rowOf(index, destination)),
    at(minutes),
  );
}

function enforceAt(...destinations: Array<TestSecurityBlockDestination>): void {
  SecurityBlockDestinations.setSourcesForTests([
    {
      provider: SecurityBlockDestinationProvider.Test,
      findForProject: async (): Promise<
        Array<TestSecurityBlockDestination>
      > => {
        return destinations;
      },
    },
  ]);
}

// A whole pass, as a change asks for.
async function pass(minutes: number): Promise<void> {
  await SecurityBlocklistReconciler.reconcileProject({
    projectId: PROJECT_ID,
    now: at(minutes),
  });
}

// A pass of what is due, as the every-minute pass asks for (#12162).
async function duePass(minutes: number): Promise<void> {
  await SecurityBlocklistReconciler.reconcileProject({
    projectId: PROJECT_ID,
    now: at(minutes),
    onlyDue: true,
  });
}

// Every write of a block's enforcement row: made, changed, or confirmed on its own.
function enforcementRowWrites(): number {
  return (
    rowsCreated +
    rowWrites.length +
    confirmations.rowWrites.reduce(
      (count: number, write: { ids: Array<string> }): number => {
        return count + write.ids.length;
      },
      0,
    )
  );
}

beforeEach(() => {
  blocks = new Map();
  rows = new Map();
  rowsCreated = 0;
  rowWrites = [];

  locks = new InMemoryLocks();
  locks.install();

  confirmations = confirmSecurityBlockRowsInMemory(rows);

  jest.spyOn(SecurityBlockService, "findBy").mockImplementation((async (
    args: unknown,
  ): Promise<Array<SecurityBlock>> => {
    const findBy: { query: JSONObject; limit: number } = args as {
      query: JSONObject;
      limit: number;
    };

    return Array.from(blocks.values())
      .filter((block: SecurityBlock): boolean => {
        return (
          findBy.query["state"] === undefined ||
          block.state === findBy.query["state"]
        );
      })
      .slice(0, findBy.limit)
      .map(copyOf);
  }) as never);

  jest.spyOn(SecurityBlockService, "findByIds").mockImplementation((async (
    args: unknown,
  ): Promise<Array<SecurityBlock>> => {
    return (args as { ids: Array<ObjectID> }).ids
      .map((id: ObjectID): SecurityBlock | undefined => {
        return blocks.get(id.toString());
      })
      .filter((block: SecurityBlock | undefined): block is SecurityBlock => {
        return Boolean(block);
      })
      .map(copyOf);
  }) as never);

  jest
    .spyOn(SecurityBlockEnforcementService, "findForReconcile")
    .mockImplementation((async (): Promise<Array<SecurityBlockEnforcement>> => {
      return Array.from(rows.values())
        .filter((row: SecurityBlockEnforcement): boolean => {
          return row.state !== SecurityBlockEnforcementState.Removed;
        })
        .map(copyOf);
    }) as never);

  jest
    .spyOn(SecurityBlockEnforcementService, "create")
    .mockImplementation((async (
      args: unknown,
    ): Promise<SecurityBlockEnforcement> => {
      rowsCreated++;
      const row: SecurityBlockEnforcement = copyOf(
        (args as { data: SecurityBlockEnforcement }).data,
      );
      row._id = `eeeeeeee-eeee-4eee-8eee-${String(rowsCreated).padStart(12, "0")}`;
      rows.set(row._id, row);
      return copyOf(row);
    }) as never);

  jest
    .spyOn(SecurityBlockEnforcementService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (args: unknown): Promise<void> => {
      const data: { id: ObjectID; data: JSONObject } = args as {
        id: ObjectID;
        data: JSONObject;
      };

      rowWrites.push({ id: data.id.toString(), data: data.data });
      Object.assign(rows.get(data.id.toString())!, data.data);
    }) as never);

  // Nothing the project protects meets its blocks.
  jest
    .spyOn(SecurityBlocklistFeedProtection, "check")
    .mockImplementation((async (data: {
      entries: ReadonlyArray<SecurityBlocklistFeedEntry>;
    }): Promise<SecurityBlocklistFeedProtectionCheck> => {
      return { isReadable: true, served: [...data.entries], withheld: [] };
    }) as never);

  jest
    .spyOn(SecurityBlocklistJobs, "queueReconcile")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(SecurityCaseFeedService, "createSecurityCaseFeedItem")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(SecurityCaseStepChecks, "requestCheck")
    .mockResolvedValue(undefined as never);
});

afterEach(() => {
  SecurityBlockDestinations.resetSourcesForTests();
  jest.restoreAllMocks();
});

describe("a read-back that changes nothing", () => {
  /*
   * Before: every read-back wrote each Applied row again - 150 rows at
   * every one of 288 read-backs a day here, 43,200 row versions; 4.3M for
   * 5,000 blocks at three destinations. Now: none, and one confirmation a
   * destination at each read-back.
   */
  test("writes no enforcement row: a day of passes every minute writes one confirmation a destination a read-back, and every block reads Enforced throughout", async () => {
    const destinations: Array<TestSecurityBlockDestination> = [1, 2, 3].map(
      (number: number): TestSecurityBlockDestination => {
        return new TestSecurityBlockDestination({
          key: `Test:destination-${number}`,
          name: `Destination ${number}`,
        });
      },
    );
    enforceAt(...destinations);

    for (let index: number = 1; index <= 50; index++) {
      addBlock(index);
    }

    await pass(0);
    expect(rows.size).toBe(150);

    const writesAfterApply: number = enforcementRowWrites();
    confirmations.destinationWrites.splice(0);

    for (let minute: number = 1; minute <= DAY_IN_MINUTES; minute++) {
      await duePass(minute);

      if (minute % 60 === 0) {
        for (const destination of destinations) {
          for (const index of [1, 25, 50]) {
            expect(viewOf(index, destination, minute + 4.9)).toBe(
              SecurityBlockEnforcementView.Enforced,
            );
          }
        }
      }
    }

    // No block's row was written: made, changed, or confirmed.
    expect(enforcementRowWrites()).toBe(writesAfterApply);

    // A read-back every five minutes, each confirming its destination in one row.
    const readBacks: number =
      (DAY_IN_MINUTES * MINUTE) / SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS;
    expect(readBacks).toBe(288);
    expect(confirmations.destinationWrites).toHaveLength(3 * readBacks);

    for (const destination of destinations) {
      const ofDestination: Array<SecurityBlockDestinationConfirmationWrite> =
        confirmations.destinationWrites.filter(
          (write: SecurityBlockDestinationConfirmationWrite): boolean => {
            return write.destinationKey === destination.key;
          },
        );

      expect(ofDestination).toHaveLength(readBacks);
      expect(
        ofDestination.every(
          (write: SecurityBlockDestinationConfirmationWrite): boolean => {
            return (
              write.moved &&
              write.clearedIds.length === 0 &&
              write.confirmedIds.length === 50
            );
          },
        ),
      ).toBe(true);
      // Its blocks applied once, at the first pass: none had to be put back since.
      expect(destination.countCalls("apply")).toBe(1);
    }

    // Each row still says when it was applied: its own, never written since.
    expect(
      Array.from(rows.values()).every(
        (row: SecurityBlockEnforcement): boolean => {
          return new Date(row.lastConfirmedAt!).getTime() === at(0).getTime();
        },
      ),
    ).toBe(true);
  });
});

describe("a block its destination's read-backs no longer see", () => {
  test("reads unconfirmed there ten minutes after the last read-back that saw it, while another destination keeps confirming it", async () => {
    const stopsAnswering: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({
        key: "Test:stops-answering",
        name: "Stops answering",
      });
    const keepsAnswering: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({
        key: "Test:keeps-answering",
        name: "Keeps answering",
      });
    enforceAt(stopsAnswering, keepsAnswering);
    addBlock(1);

    await pass(0);

    // Read back and confirmed at 5 and at 10: its row was written at 0, its destination's confirmation since.
    for (let minute: number = 1; minute <= 11; minute++) {
      await duePass(minute);
    }

    expect(rowOf(1, stopsAnswering).lastConfirmedAt).toEqual(at(0));
    expect(confirmations.confirmedAtOf(rowOf(1, stopsAnswering))).toEqual(
      at(10),
    );

    // From here on, every read of it fails.
    stopsAnswering.failNextCalls("readBack", 1000, "Stops answering is down.");

    for (let minute: number = 12; minute <= 40; minute++) {
      await duePass(minute);

      expect(viewOf(1, keepsAnswering, minute)).toBe(
        SecurityBlockEnforcementView.Enforced,
      );
    }

    expect(stopsAnswering.countCalls("readBack")).toBeGreaterThan(3);
    expect(rowOf(1, stopsAnswering).state).toBe(
      SecurityBlockEnforcementState.Applied,
    );
    expect(confirmations.confirmedAtOf(rowOf(1, stopsAnswering))).toEqual(
      at(10),
    );

    const tenMinutesAfter: number =
      10 + SECURITY_BLOCK_CONFIRMATION_MAX_AGE_IN_MS / MINUTE;
    expect(tenMinutesAfter).toBe(20);
    expect(viewOf(1, stopsAnswering, tenMinutesAfter)).toBe(
      SecurityBlockEnforcementView.Enforced,
    );
    expect(viewOf(1, stopsAnswering, tenMinutesAfter + 0.01)).toBe(
      SecurityBlockEnforcementView.Unconfirmed,
    );
    expect(viewOf(1, stopsAnswering, 40)).toBe(
      SecurityBlockEnforcementView.Unconfirmed,
    );
  });

  test("reads unconfirmed from the first read-back that does not reach it - before ten minutes after the last that saw it - while its destination's other blocks stay confirmed", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock(1);
    addBlock(2);

    await pass(0);
    await duePass(5);
    expect(confirmations.confirmedAtOf(rowOf(2, destination))).toEqual(at(5));

    // Its block is gone from what the pass reads: the next read-back does not reach its row.
    blocks.delete(blockId(2).toString());

    for (let minute: number = 6; minute <= 40; minute++) {
      await duePass(minute);

      expect(viewOf(1, destination, minute)).toBe(
        SecurityBlockEnforcementView.Enforced,
      );

      if (minute >= 10) {
        expect(viewOf(2, destination, minute)).toBe(
          SecurityBlockEnforcementView.Unconfirmed,
        );
      }
    }

    // Still Applied, but no longer confirmed by its destination's read-backs, which went on.
    expect(rowOf(2, destination).state).toBe(
      SecurityBlockEnforcementState.Applied,
    );
    expect(confirmations.confirmedAtOf(rowOf(2, destination))).toBeNull();
    expect(confirmations.confirmedAtOf(rowOf(1, destination))).toEqual(at(40));
    expect(
      confirmations.destinationWrites
        .map((write: SecurityBlockDestinationConfirmationWrite): number => {
          return write.clearedIds.length;
        })
        .filter((cleared: number): boolean => {
          return cleared > 0;
        }),
    ).toEqual([1]);
  });
});
