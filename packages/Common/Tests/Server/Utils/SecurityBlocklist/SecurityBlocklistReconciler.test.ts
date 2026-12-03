import SecurityBlock from "../../../../Models/DatabaseModels/SecurityBlock";
import SecurityBlockEnforcement from "../../../../Models/DatabaseModels/SecurityBlockEnforcement";
import SecurityCase from "../../../../Models/DatabaseModels/SecurityCase";
import { SecurityCaseFeedEventType } from "../../../../Models/DatabaseModels/SecurityCaseFeed";
import GlobalCache, {
  CacheStringEntry,
} from "../../../../Server/Infrastructure/GlobalCache";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../../../Server/Infrastructure/Queue";
import SecurityBlockEnforcementService from "../../../../Server/Services/SecurityBlockEnforcementService";
import SecurityBlockService from "../../../../Server/Services/SecurityBlockService";
import SecurityCaseFeedService from "../../../../Server/Services/SecurityCaseFeedService";
import SecurityBlockDestination, {
  SecurityBlockCapacity,
  SecurityBlockEntry,
  SecurityBlockHeldItem,
  SecurityBlockSupport,
  SecurityBlockEndMove,
  SecurityBlockWriteResult,
} from "../../../../Server/Utils/SecurityBlocklist/SecurityBlockDestination";
import SecurityBlockDestinations, {
  SecurityBlockDestinationSource,
} from "../../../../Server/Utils/SecurityBlocklist/SecurityBlockDestinations";
import SecurityBlocklistJobs, {
  SECURITY_BLOCKLIST_RECONCILE_JOB,
  SECURITY_BLOCKLIST_WHOLE_PASS_NAMESPACE,
  SECURITY_BLOCKLIST_WHOLE_PASS_REQUEST_TTL_IN_SECONDS,
} from "../../../../Server/Utils/SecurityBlocklist/SecurityBlocklistJobs";
import SecurityBlocklistReconciler, {
  SECURITY_BLOCKLIST_CONFIRMATION_REFRESH_IN_MS,
  SECURITY_BLOCKLIST_FEED_CONFIRMATION_LAG_IN_MS,
  SECURITY_BLOCKLIST_FIRST_RETRY_IN_MS,
  SECURITY_BLOCKLIST_LOCKED_RETRY_IN_MS,
  SECURITY_BLOCKLIST_LONGEST_RETRY_IN_MS,
  SECURITY_BLOCKLIST_PENDING_WATCH_IN_MS,
  SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
  SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS,
  SECURITY_BLOCKLIST_SWEEP_MINUTES,
  SecurityBlockHeldBack,
  SecurityBlocklistDestinationPlan,
  SecurityBlocklistPassResult,
  SecurityBlocklistSweepRange,
  describeSecurityBlockHeldBack,
  findSecurityBlocksHeldBack,
  getSecurityBlockHeldBackReason,
  getHeldItemKey,
  getSecurityBlockEntryComment,
  getSecurityBlocklistRetryDelayInMs,
  getSecurityBlocklistSweepRange,
  planSecurityBlocklistDestination,
  toSecurityBlockProtectionEntries,
} from "../../../../Server/Utils/SecurityBlocklist/SecurityBlocklistReconciler";
import SecurityBlocklistFeedProtection, {
  SecurityBlocklistFeedProtectionCheck,
} from "../../../../Server/Utils/SecurityBlocklist/SecurityBlocklistFeedProtection";
import { SecurityBlocklistFeedEntry } from "../../../../Types/SecurityBlocklist/SecurityBlocklistFeed";
import {
  SECURITY_PROTECTED_OWN_ADDRESS,
  SecurityProtectedAddressSource,
} from "../../../../Types/SecurityBlocklist/SecurityProtectedAddress";
import {
  SECURITY_BLOCK_REASON_FRAMES,
  SecurityBlockReason,
  fillSecurityBlockReason,
  isSecurityBlockHeldBackReason,
  readSecurityBlockReason,
  wordSecurityBlockReason,
} from "../../../../Types/SecurityBlocklist/SecurityBlockReason";
import { Translator, createTranslator } from "../../../../Types/Translator";
import fs from "fs";
import path from "path";
import TestSecurityBlockDestination from "../../../../Server/Utils/SecurityBlocklist/TestSecurityBlockDestination";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  SecurityBlockAction,
  SecurityBlockIndicatorType,
  SecurityBlockIndicatorValue,
  SecurityBlockReach,
  SecurityBlockSource,
  SecurityBlockState,
  getSecurityBlockReach,
  readSecurityBlockIndicator,
} from "../../../../Types/SecurityBlocklist/SecurityBlock";
import SecurityCaseStepChecks from "../../../../Server/Utils/SecurityCase/StepChecks/SecurityCaseStepChecks";
import {
  SECURITY_BLOCK_CONFIRMATION_MAX_AGE_IN_MS,
  SecurityBlockDestinationProvider,
  SecurityBlockEnforcementState,
  isSecurityBlockEnforcementHolding,
} from "../../../../Types/SecurityBlocklist/SecurityBlockEnforcement";
import InMemoryLocks from "../../TestingUtils/InMemoryLocks";
import {
  SecurityBlockConfirmationsInMemory,
  confirmSecurityBlockRowsInMemory,
} from "../../TestingUtils/SecurityBlockConfirmationsInMemory";
import CrowdSecBlockDestination, {
  CROWDSEC_CANNOT_CHALLENGE,
  CROWDSEC_RENEW_WHEN_LEFT_IN_MS,
  CROWDSEC_UNTIL_LIFTED_IN_MS,
  getCrowdSecAllowlistReason,
} from "../../../../Server/Utils/SecurityBlocklist/Destinations/CrowdSecBlockDestination";
import CrowdSecLapiClient from "../../../../Server/Utils/SecurityEvent/Response/CrowdSecLapiClient";
import {
  CROWDSEC_META_CONNECTION,
  CROWDSEC_ONEUPTIME_SCENARIO,
} from "../../../../Types/SecurityEvent/CrowdSec/CrowdSecDecisions";
import CrowdSecNormalizer, {
  CROWDSEC_ALERT_TYPE_ATTRIBUTE,
  CrowdSecAlertType,
} from "../../../../Utils/SecurityEvent/Connectors/CrowdSecNormalizer";
import FakeCrowdSecLapi, {
  FakeLapiAlert,
  FakeLapiDecision,
  loopbackTransport,
} from "../SecurityEvent/Response/FakeCrowdSecLapi";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

// A destination that is down is logged as it is reported; the tests read the rows instead.
jest.mock("../../../../Server/Utils/Logger");

/*
 * THE RECONCILER KEEPS THE BLOCKLIST TRUE AT EVERY DESTINATION (#10338).
 *
 * Driven here against the test destination (TestSecurityBlockDestination),
 * which behaves as a provider does and misbehaves as providers do: it
 * refuses a value, goes down, fills up, cannot challenge, matches IPv4
 * only, has an item removed behind OneUptime's back, holds the customer's
 * own items. The project's blocks and their enforcement rows are held in
 * memory behind the services the reconciler reads and writes, and each
 * pass is made at a moment the test names, so "a minute later" is a
 * minute later and nothing waits on a clock.
 *
 * What is pinned: a block is Applied only once a read-back shows it, every
 * block a destination cannot hold says why on its row, a refused or failed
 * write is tried again later and later, nothing of the customer's is ever
 * touched, a pass that changes nothing writes no block's row - only its
 * destination's confirmation (#12499) - and a case's timeline hears each
 * thing once.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const CASE_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const CASE_NUMBER: string = "CASE-42";

const NOW: Date = new Date("2026-11-20T10:42:00.000Z");
const MINUTE: number = 60 * 1000;
const DAY: number = 24 * 60 * MINUTE;

const LOCK_NAMESPACE: string = "SecurityBlocklistReconciler";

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

// ---------- The project's blocks and their rows, as the database holds them ----------

let blocks: Map<string, SecurityBlock>;
let rows: Map<string, SecurityBlockEnforcement>;
let rowsCreated: number;
let rowWrites: Array<{ id: string; data: JSONObject }>;
// The confirmations a pass writes (#12366, #12499), and a row's as a reader is given it.
let confirmations: SecurityBlockConfirmationsInMemory;
let feedItems: Array<JSONObject>;
let checkRequests: Array<JSONObject>;
let locks: InMemoryLocks;
// The reconciles queued, as the worker queue was handed them.
let queuedJobs: Array<QueueBulkJobInput>;
// The projects whose next pass is asked to be whole, as Valkey holds them.
let wholePassRequests: Set<string>;

function copyOfBlock(block: SecurityBlock): SecurityBlock {
  const copy: SecurityBlock = new SecurityBlock();
  Object.assign(copy, block);
  return copy;
}

function copyOfRow(row: SecurityBlockEnforcement): SecurityBlockEnforcement {
  const copy: SecurityBlockEnforcement = new SecurityBlockEnforcement();
  Object.assign(copy, row);
  return copy;
}

interface BlockData {
  index: number;
  value: string;
  action?: SecurityBlockAction | undefined;
  // Where it is enforced (#10346): at the edge unless said.
  reach?: SecurityBlockReach | undefined;
  state?: SecurityBlockState | undefined;
  createdAt?: Date | undefined;
  expiresAt?: Date | null | undefined;
  hasCase?: boolean | undefined;
  projectId?: ObjectID | undefined;
}

// A block as the blocklist's service left it: Active for a day unless the test says.
function addBlock(data: BlockData): SecurityBlock {
  const read: SecurityBlockIndicatorValue = readSecurityBlockIndicator(
    data.value,
  )!;
  const block: SecurityBlock = new SecurityBlock();

  block._id = blockId(data.index).toString();
  block.projectId = data.projectId || PROJECT_ID;
  block.value = read.value;
  block.indicatorType = read.indicatorType;
  block.reach = getSecurityBlockReach({
    indicatorType: read.indicatorType,
    reach: data.reach,
  });
  block.action = data.action || SecurityBlockAction.Block;
  block.state = data.state || SecurityBlockState.Active;
  block.source = SecurityBlockSource.Person;
  block.createdAt = data.createdAt || at(data.index);
  block.expiresAt = (
    data.expiresAt === undefined
      ? new Date((data.createdAt || at(data.index)).getTime() + DAY)
      : data.expiresAt
  ) as Date;

  if (data.hasCase) {
    const securityCase: SecurityCase = new SecurityCase();
    securityCase._id = CASE_ID.toString();
    securityCase.caseNumberWithPrefix = CASE_NUMBER;
    block.securityCaseId = CASE_ID;
    block.securityCase = securityCase;
  }

  blocks.set(block.id!.toString(), block);

  return block;
}

function setState(index: number, state: SecurityBlockState): void {
  blocks.get(blockId(index).toString())!.state = state;
}

// The row of a block at a destination, as the database holds it now.
function rowOf(
  index: number,
  destination: SecurityBlockDestination,
): SecurityBlockEnforcement | undefined {
  return Array.from(rows.values()).find(
    (row: SecurityBlockEnforcement): boolean => {
      return (
        sameId(row.securityBlockId, blockId(index)) &&
        row.destinationKey === destination.key
      );
    },
  );
}

function stateOf(
  index: number,
  destination: SecurityBlockDestination,
): SecurityBlockEnforcementState | undefined {
  return rowOf(index, destination)?.state as
    | SecurityBlockEnforcementState
    | undefined;
}

// What a row says went wrong, or null: a column never written reads as null, as the database reads it.
function errorOf(
  index: number,
  destination: SecurityBlockDestination,
): string | null {
  return rowOf(index, destination)?.error || null;
}

// When a row is to be tried again, or null when it waits for nothing.
function retryAtOf(
  index: number,
  destination: SecurityBlockDestination,
): Date | null {
  return rowOf(index, destination)?.retryAt || null;
}

function enforceAt(...destinations: Array<SecurityBlockDestination>): void {
  SecurityBlockDestinations.setSourcesForTests([
    {
      provider: SecurityBlockDestinationProvider.Test,
      findForProject: async (): Promise<Array<SecurityBlockDestination>> => {
        return destinations;
      },
    },
  ]);
}

// A whole pass, as a change asks for: every destination not waiting for its retry is read back.
async function pass(
  minutes: number,
  projectId: ObjectID = PROJECT_ID,
): Promise<SecurityBlocklistPassResult> {
  return await SecurityBlocklistReconciler.reconcileProject({
    projectId,
    now: at(minutes),
  });
}

// A pass of what is due, as the every-minute pass asks for (#12162).
async function duePass(
  minutes: number,
  projectId: ObjectID = PROJECT_ID,
): Promise<SecurityBlocklistPassResult> {
  return await SecurityBlocklistReconciler.reconcileProject({
    projectId,
    now: at(minutes),
    onlyDue: true,
  });
}

// What a destination was asked, by call: what a provider would be charged for.
function providerCalls(destination: TestSecurityBlockDestination): number {
  return destination.calls.length;
}

// The lines a case's timeline was given, by what they say.
function timelineLines(): Array<string> {
  return feedItems.map((item: JSONObject): string => {
    return String(item["feedInfoInMarkdown"] || "");
  });
}

function linesSaying(text: string): Array<string> {
  return timelineLines().filter((line: string): boolean => {
    return line.includes(text);
  });
}

beforeEach(() => {
  blocks = new Map();
  rows = new Map();
  rowsCreated = 0;
  rowWrites = [];
  feedItems = [];
  queuedJobs = [];
  wholePassRequests = new Set();

  locks = new InMemoryLocks();
  locks.install();

  // The worker queue and Valkey, as the reconciles queued and the whole passes asked for see them.
  jest.spyOn(Queue, "addJobs").mockImplementation((async (
    _queueName: QueueName,
    jobs: Array<QueueBulkJobInput>,
  ): Promise<Array<unknown>> => {
    queuedJobs.push(...jobs);
    return [];
  }) as never);

  jest.spyOn(GlobalCache, "setStrings").mockImplementation((async (
    _namespace: string,
    entries: Array<CacheStringEntry>,
  ): Promise<void> => {
    for (const entry of entries) {
      wholePassRequests.add(entry.key);
    }
  }) as never);

  jest.spyOn(GlobalCache, "getAndDeleteString").mockImplementation((async (
    _namespace: string,
    key: string,
  ): Promise<string | null> => {
    return wholePassRequests.delete(key) ? "1" : null;
  }) as never);

  // What a pass confirms: a destination's confirmation (#12499), and the rows with none of their own (#12366).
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
          sameId(block.projectId, findBy.query["projectId"]) &&
          (findBy.query["state"] === undefined ||
            block.state === findBy.query["state"])
        );
      })
      .sort((left: SecurityBlock, right: SecurityBlock): number => {
        return left.createdAt!.getTime() - right.createdAt!.getTime();
      })
      .slice(0, findBy.limit)
      .map(copyOfBlock);
  }) as never);

  jest.spyOn(SecurityBlockService, "findByIds").mockImplementation((async (
    args: unknown,
  ): Promise<Array<SecurityBlock>> => {
    const data: { projectId: ObjectID; ids: Array<ObjectID> } = args as {
      projectId: ObjectID;
      ids: Array<ObjectID>;
    };

    return data.ids
      .map((id: ObjectID): SecurityBlock | undefined => {
        return blocks.get(id.toString());
      })
      .filter((block: SecurityBlock | undefined): block is SecurityBlock => {
        return Boolean(block && sameId(block.projectId, data.projectId));
      })
      .map(copyOfBlock);
  }) as never);

  jest
    .spyOn(SecurityBlockEnforcementService, "findForReconcile")
    .mockImplementation((async (
      args: unknown,
    ): Promise<Array<SecurityBlockEnforcement>> => {
      const data: { projectId: ObjectID; activeBlockIds: Array<ObjectID> } =
        args as { projectId: ObjectID; activeBlockIds: Array<ObjectID> };

      return Array.from(rows.values())
        .filter((row: SecurityBlockEnforcement): boolean => {
          if (!sameId(row.projectId, data.projectId)) {
            return false;
          }

          return (
            row.state !== SecurityBlockEnforcementState.Removed ||
            data.activeBlockIds.some((id: ObjectID): boolean => {
              return sameId(id, row.securityBlockId);
            })
          );
        })
        .map(copyOfRow);
    }) as never);

  jest
    .spyOn(SecurityBlockEnforcementService, "create")
    .mockImplementation((async (
      args: unknown,
    ): Promise<SecurityBlockEnforcement> => {
      const data: SecurityBlockEnforcement = (
        args as { data: SecurityBlockEnforcement; props: JSONObject }
      ).data;

      // OneUptime's own bookkeeping: written as root.
      expect((args as { props: JSONObject }).props).toEqual({ isRoot: true });

      rowsCreated++;
      const row: SecurityBlockEnforcement = copyOfRow(data);
      row._id = `eeeeeeee-eeee-4eee-8eee-${String(rowsCreated).padStart(12, "0")}`;
      rows.set(row._id, row);

      return copyOfRow(row);
    }) as never);

  jest
    .spyOn(SecurityBlockEnforcementService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (args: unknown): Promise<void> => {
      const data: { id: ObjectID; data: JSONObject } = args as {
        id: ObjectID;
        data: JSONObject;
      };

      rowWrites.push({ id: data.id.toString(), data: data.data });

      const row: SecurityBlockEnforcement | undefined = rows.get(
        data.id.toString(),
      );

      if (row) {
        Object.assign(row, data.data);
      }
    }) as never);

  jest
    .spyOn(SecurityCaseFeedService, "createSecurityCaseFeedItem")
    .mockImplementation((async (args: unknown): Promise<void> => {
      feedItems.push(args as JSONObject);
    }) as never);

  // A case's steps are checked again at every line of its timeline (#10346).
  checkRequests = [];
  jest.spyOn(SecurityCaseStepChecks, "requestCheck").mockImplementation((async (
    args: unknown,
  ): Promise<void> => {
    checkRequests.push(args as JSONObject);
  }) as never);
});

afterEach(() => {
  SecurityBlockDestinations.resetSourcesForTests();
  jest.restoreAllMocks();
});

describe("a block made", () => {
  test("is applied, and its row is Applied once a read-back shows it, with when and the provider's reference", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131", hasCase: true });

    const result: SecurityBlocklistPassResult = await pass(2);

    expect(result).toEqual({ destinations: 1, skipped: 0, failed: 0 });
    expect(destination.getOneUptimeValues()).toEqual(["35.205.11.131"]);

    const row: SecurityBlockEnforcement = rowOf(1, destination)!;
    expect(row.state).toBe(SecurityBlockEnforcementState.Applied);
    expect(row.appliedAt).toEqual(at(2));
    expect(row.lastConfirmedAt).toEqual(at(2));
    expect(row.providerRef).toBe("test-item-1");
    expect(row.destinationKey).toBe(destination.key);
    expect(row.destinationName).toBe("Test destination");
    expect(row.provider).toBe(SecurityBlockDestinationProvider.Test);
    expect(row.projectId!.toString()).toBe(PROJECT_ID.toString());
    expect(row.failedAttempts).toBe(0);
    expect(errorOf(1, destination)).toBeNull();
    expect(retryAtOf(1, destination)).toBeNull();

    // Read, then written, then read back: what apply says is a request, the read-back the fact.
    expect(
      destination.calls.map((made: { call: string }): string => {
        return made.call;
      }),
    ).toEqual(["capacity", "readBack", "apply", "readBack"]);
  });

  test("goes to the destination with the case it was made for and when it ends, where the provider keeps a comment", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131", hasCase: true });
    addBlock({ index: 2, value: "35.205.11.0/24", expiresAt: null });

    const applied: Array<Array<SecurityBlockEntry>> = [];
    const original: typeof destination.apply =
      destination.apply.bind(destination);
    jest
      .spyOn(destination, "apply")
      .mockImplementation(async (entries: Array<SecurityBlockEntry>) => {
        applied.push(entries);
        return await original(entries);
      });

    await pass(3);

    expect(applied).toHaveLength(1);
    expect(
      applied[0]!.map((entry: SecurityBlockEntry): JSONObject => {
        return {
          value: entry.value,
          action: entry.action,
          indicatorType: entry.indicatorType,
          comment: entry.comment,
          expiresAt: entry.expiresAt ? entry.expiresAt.toISOString() : null,
        };
      }),
    ).toEqual([
      {
        value: "35.205.11.131",
        action: SecurityBlockAction.Block,
        indicatorType: "IpAddress",
        comment: "OneUptime case CASE-42 until 2026-11-21 10:43 UTC",
        expiresAt: "2026-11-21T10:43:00.000Z",
      },
      {
        value: "35.205.11.0/24",
        action: SecurityBlockAction.Block,
        indicatorType: "IpRange",
        comment: "OneUptime blocklist until lifted",
        expiresAt: null,
      },
    ]);
  });

  test("is told to its case's timeline once, when a destination first holds it", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131", hasCase: true });

    await pass(2);
    await pass(3);
    await pass(10);

    expect(feedItems).toHaveLength(1);
    expect(feedItems[0]!["securityCaseId"]).toEqual(CASE_ID);
    expect(feedItems[0]!["projectId"]).toEqual(PROJECT_ID);
    expect(feedItems[0]!["eventType"]).toBe(
      SecurityCaseFeedEventType.ResponseAction,
    );
    expect(String(feedItems[0]!["feedInfoInMarkdown"])).toBe(
      "🛡️ The block on `35.205.11.131` is enforced at Test destination.",
    );
  });

  test("with no case says nothing to any timeline", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });

    await pass(2);

    expect(rowOf(1, destination)!.state).toBe(
      SecurityBlockEnforcementState.Applied,
    );
    expect(feedItems).toEqual([]);
  });

  test("is applied at every destination, each with a row of its own", async () => {
    const first: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({
        key: "Test:first",
        name: "First edge",
      });
    const second: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({
        key: "Test:second",
        name: "Second edge",
      });
    enforceAt(first, second);
    addBlock({ index: 1, value: "35.205.11.131", hasCase: true });

    const result: SecurityBlocklistPassResult = await pass(2);

    expect(result.destinations).toBe(2);
    expect(first.getOneUptimeValues()).toEqual(["35.205.11.131"]);
    expect(second.getOneUptimeValues()).toEqual(["35.205.11.131"]);
    expect(rowOf(1, first)!.state).toBe(SecurityBlockEnforcementState.Applied);
    expect(rowOf(1, first)!.destinationName).toBe("First edge");
    expect(rowOf(1, second)!.state).toBe(SecurityBlockEnforcementState.Applied);
    expect(linesSaying("is enforced at")).toEqual([
      "🛡️ The block on `35.205.11.131` is enforced at First edge.",
      "🛡️ The block on `35.205.11.131` is enforced at Second edge.",
    ]);
  });

  test("of another project is left to that project's pass", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({
      index: 1,
      value: "35.205.11.131",
      projectId: OTHER_PROJECT_ID,
    });

    const result: SecurityBlocklistPassResult = await pass(2);

    // No block, no row: nothing for this project to keep at the destination.
    expect(result.skipped).toBe(1);
    expect(destination.calls).toEqual([]);
    expect(rows.size).toBe(0);
  });
});

describe("a block that ends", () => {
  test("lifted, it is removed from the destination and its row is Removed", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    addBlock({ index: 2, value: "35.205.11.132" });

    await pass(5);
    setState(1, SecurityBlockState.Lifted);
    await pass(6);

    expect(destination.getOneUptimeValues()).toEqual(["35.205.11.132"]);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Removed);
    expect(errorOf(1, destination)).toBeNull();
    expect(stateOf(2, destination)).toBe(SecurityBlockEnforcementState.Applied);

    expect(
      destination.calls
        .filter((made: { call: string }): boolean => {
          return made.call === "remove";
        })
        .map((made: { values: Array<string> }): Array<string> => {
          return made.values;
        }),
    ).toEqual([["35.205.11.131"]]);
  });

  test("past its expiry, it is removed even before the expiry worker marks it Expired", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131", expiresAt: at(60) });

    await pass(5);
    expect(destination.getOneUptimeValues()).toEqual(["35.205.11.131"]);

    // Still Active in the table: only its time is up.
    await pass(61);

    expect(blocks.get(blockId(1).toString())!.state).toBe(
      SecurityBlockState.Active,
    );
    expect(destination.getOneUptimeValues()).toEqual([]);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Removed);
  });

  test("once removed, it leaves the destination alone on every pass after", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });

    await pass(5);
    setState(1, SecurityBlockState.Lifted);
    await pass(6);

    const callsBefore: number = destination.calls.length;
    const result: SecurityBlocklistPassResult = await pass(7);

    expect(result.skipped).toBe(1);
    expect(destination.calls).toHaveLength(callsBefore);
  });

  test("whose value an active block now holds goes Removed, and the item stays for the active block", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });

    await pass(5);
    const providerRef: string | undefined = rowOf(1, destination)!.providerRef;

    // Lifted, then blocked again: a new block of the same value.
    setState(1, SecurityBlockState.Lifted);
    addBlock({ index: 2, value: "35.205.11.131", createdAt: at(6) });

    await pass(7);

    expect(destination.countCalls("remove")).toBe(0);
    expect(destination.countCalls("apply")).toBe(1);
    expect(destination.getOneUptimeValues()).toEqual(["35.205.11.131"]);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Removed);
    expect(stateOf(2, destination)).toBe(SecurityBlockEnforcementState.Applied);
    expect(rowOf(2, destination)!.providerRef).toBe(providerRef);
  });

  test("while the destination is down, its row says it is being removed, and it is removed once the destination answers", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });

    await pass(5);
    setState(1, SecurityBlockState.Lifted);
    destination.failNextCalls("readBack", 1, "The test destination is down.");

    await pass(6);

    // Held at the provider still, and wanted gone: Removing, never Applied.
    expect(stateOf(1, destination)).toBe(
      SecurityBlockEnforcementState.Removing,
    );
    expect(errorOf(1, destination)).toBe(
      "Could not read Test destination: The test destination is down.",
    );
    expect(destination.getOneUptimeValues()).toEqual(["35.205.11.131"]);

    await pass(7);

    expect(destination.getOneUptimeValues()).toEqual([]);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Removed);
  });
});

describe("drift", () => {
  test("an item removed at the provider is put back on the next pass, and stays Applied without a second timeline line", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131", hasCase: true });

    await pass(5);
    const appliedAt: Date | undefined = rowOf(1, destination)!.appliedAt;

    destination.removeAtProvider("35.205.11.131", SecurityBlockAction.Block);
    expect(destination.getOneUptimeValues()).toEqual([]);

    await pass(6);

    expect(destination.getOneUptimeValues()).toEqual(["35.205.11.131"]);
    expect(destination.countCalls("apply")).toBe(2);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Applied);
    // Held since it was first applied, under the provider's reference for the item put back.
    expect(rowOf(1, destination)!.appliedAt).toEqual(appliedAt);
    expect(rowOf(1, destination)!.providerRef).toBe("test-item-2");
    expect(linesSaying("is enforced at")).toHaveLength(1);
  });

  test("an item OneUptime added that no active block wants is taken away", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    destination.addOneUptimeItem({
      value: "198.51.100.9",
      action: SecurityBlockAction.Block,
    });
    addBlock({ index: 1, value: "35.205.11.131" });

    await pass(5);

    expect(destination.getOneUptimeValues()).toEqual(["35.205.11.131"]);
  });

  test("the customer's own items are never removed, never reported and never given a row", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    destination.addCustomerItem("198.51.100.0/24", SecurityBlockAction.Block);
    destination.addCustomerItem("203.0.113.9", SecurityBlockAction.Challenge);
    addBlock({ index: 1, value: "35.205.11.131" });

    await pass(5);
    setState(1, SecurityBlockState.Lifted);
    await pass(6);

    expect(destination.getCustomerValues()).toEqual([
      "198.51.100.0/24",
      "203.0.113.9",
    ]);
    expect(destination.getOneUptimeValues()).toEqual([]);
    expect(rows.size).toBe(1);

    const removed: Array<string> = destination.calls
      .filter((made: { call: string }): boolean => {
        return made.call === "remove";
      })
      .flatMap((made: { values: Array<string> }): Array<string> => {
        return made.values;
      });
    expect(removed).toEqual(["35.205.11.131"]);
  });
});

describe("a destination that cannot hold a block", () => {
  test("a Challenge where it cannot challenge, and an IPv6 block where it matches IPv4 only, say why and are never sent", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({ canChallenge: false, ipv4Only: true });
    enforceAt(destination);
    addBlock({
      index: 1,
      value: "35.205.11.131",
      action: SecurityBlockAction.Challenge,
      hasCase: true,
    });
    addBlock({ index: 2, value: "2001:db8::7", hasCase: true });
    addBlock({ index: 3, value: "35.205.11.132" });

    await pass(5);
    await pass(6);

    expect(
      destination.calls
        .filter((made: { call: string }): boolean => {
          return made.call === "apply";
        })
        .map((made: { values: Array<string> }): Array<string> => {
          return made.values;
        }),
    ).toEqual([["35.205.11.132"]]);

    expect(rowOf(1, destination)!.state).toBe(
      SecurityBlockEnforcementState.Failed,
    );
    expect(errorOf(1, destination)).toBe(
      "Not applied: Test destination cannot challenge",
    );
    expect(errorOf(2, destination)).toBe(
      "Not applied: Test destination matches IPv4 only",
    );

    // Nothing to retry: a destination that cannot hold it will not later.
    expect(rowOf(1, destination)!.failedAttempts).toBe(0);
    expect(retryAtOf(1, destination)).toBeNull();
    expect(stateOf(3, destination)).toBe(SecurityBlockEnforcementState.Applied);

    // Said to the case once, however many passes find it so.
    expect(linesSaying("is not enforced at")).toEqual([
      "⚠️ The block on `35.205.11.131` is not enforced at Test destination. Not applied: Test destination cannot challenge",
      "⚠️ The block on `2001:db8::7` is not enforced at Test destination. Not applied: Test destination matches IPv4 only",
    ]);
  });

  test("a held item for a block it can no longer hold is taken away", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({
      index: 1,
      value: "35.205.11.131",
      action: SecurityBlockAction.Challenge,
    });

    await pass(5);
    expect(
      destination.getOneUptimeValues(SecurityBlockAction.Challenge),
    ).toEqual(["35.205.11.131"]);

    destination.canChallenge = false;
    await pass(6);

    expect(destination.getOneUptimeValues()).toEqual([]);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Failed);
  });
});

describe("a full destination", () => {
  test("holds the oldest blocks, and the newest says it does not fit, in the destination's words", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({
        capacity: 2,
        fullReason: "the test list is full (2)",
      });
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    addBlock({ index: 2, value: "35.205.11.132" });
    addBlock({ index: 3, value: "35.205.11.133", hasCase: true });

    await pass(5);

    expect(destination.getOneUptimeValues()).toEqual([
      "35.205.11.131",
      "35.205.11.132",
    ]);
    expect(stateOf(3, destination)).toBe(SecurityBlockEnforcementState.Failed);
    expect(errorOf(3, destination)).toBe(
      "Not applied: the test list is full (2)",
    );
    expect(linesSaying("is not enforced at")).toEqual([
      "⚠️ The block on `35.205.11.133` is not enforced at Test destination. Not applied: the test list is full (2)",
    ]);
  });

  test("names itself full when it gives no words of its own", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({ capacity: 2 });
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    addBlock({ index: 2, value: "35.205.11.132" });
    addBlock({ index: 3, value: "35.205.11.133" });

    await pass(5);

    expect(errorOf(3, destination)).toBe(
      "Not applied: Test destination is full (2)",
    );
  });

  test("takes the waiting block once a held one ends", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({ capacity: 2 });
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    addBlock({ index: 2, value: "35.205.11.132" });
    addBlock({ index: 3, value: "35.205.11.133", hasCase: true });

    await pass(5);
    setState(1, SecurityBlockState.Lifted);
    await pass(6);

    expect(destination.getOneUptimeValues()).toEqual([
      "35.205.11.132",
      "35.205.11.133",
    ]);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Removed);
    expect(stateOf(3, destination)).toBe(SecurityBlockEnforcementState.Applied);
    expect(errorOf(3, destination)).toBeNull();
    expect(linesSaying("is enforced at")).toEqual([
      "🛡️ The block on `35.205.11.133` is enforced at Test destination.",
    ]);
  });

  test("never trades a block it holds for an older one", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({ capacity: 2 });
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    addBlock({ index: 2, value: "35.205.11.132" });
    addBlock({ index: 3, value: "35.205.11.133" });

    // The oldest is turned down at first, so the newest gets in while it waits.
    destination.refuseValue("35.205.11.131", "not now");

    await pass(5);
    expect(destination.getOneUptimeValues()).toEqual(["35.205.11.132"]);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Failed);
    expect(stateOf(3, destination)).toBe(SecurityBlockEnforcementState.Failed);

    // Before the oldest's retry: the room it left goes to the newest.
    await pass(5.5);
    expect(destination.getOneUptimeValues()).toEqual([
      "35.205.11.132",
      "35.205.11.133",
    ]);

    // The oldest's retry finds the destination full: the newest keeps its place.
    destination.stopRefusing("35.205.11.131");
    await pass(7);

    expect(destination.getOneUptimeValues()).toEqual([
      "35.205.11.132",
      "35.205.11.133",
    ]);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Failed);
    expect(errorOf(1, destination)).toBe(
      "Not applied: Test destination is full (2)",
    );
    expect(stateOf(3, destination)).toBe(SecurityBlockEnforcementState.Applied);
    expect(destination.countCalls("remove")).toBe(0);
  });
});

describe("a provider that refuses a block", () => {
  test("is Failed with the provider's words, tried again a minute later, then twice as long after, and Applied once it takes it", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131", hasCase: true });
    destination.refuseValue("35.205.11.131", "the provider said no");

    await pass(10);

    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Failed);
    expect(errorOf(1, destination)).toBe("Not applied: the provider said no");
    expect(rowOf(1, destination)!.failedAttempts).toBe(1);
    expect(retryAtOf(1, destination)).toEqual(at(11));

    // Before its retry, with nothing else to do: the destination is not read.
    const callsBefore: number = destination.calls.length;
    const waiting: SecurityBlocklistPassResult = await pass(10.5);
    expect(waiting.skipped).toBe(1);
    expect(destination.calls).toHaveLength(callsBefore);

    // Due: tried again, refused again, and the next wait is twice as long.
    await pass(11);
    expect(destination.countCalls("apply")).toBe(2);
    expect(rowOf(1, destination)!.failedAttempts).toBe(2);
    expect(retryAtOf(1, destination)).toEqual(at(13));

    destination.stopRefusing("35.205.11.131");
    await pass(13);

    const row: SecurityBlockEnforcement = rowOf(1, destination)!;
    expect(row.state).toBe(SecurityBlockEnforcementState.Applied);
    expect(row.failedAttempts).toBe(0);
    expect(retryAtOf(1, destination)).toBeNull();
    expect(errorOf(1, destination)).toBeNull();
    expect(row.appliedAt).toEqual(at(13));

    // The case heard it was not enforced once, and that it is once.
    expect(linesSaying("is not enforced at")).toEqual([
      "⚠️ The block on `35.205.11.131` is not enforced at Test destination. Not applied: the provider said no",
    ]);
    expect(linesSaying("is enforced at")).toEqual([
      "🛡️ The block on `35.205.11.131` is enforced at Test destination.",
    ]);
  });

  test("names the destination when the provider gives no words", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });

    jest.spyOn(destination, "apply").mockResolvedValue([
      {
        value: "35.205.11.131",
        action: SecurityBlockAction.Block,
        isDone: false,
      },
    ]);

    await pass(10);

    expect(errorOf(1, destination)).toBe(
      "Not applied: Test destination refused it",
    );
  });

  test("waits a minute, then two, four and eight, and never longer than half an hour", () => {
    expect(SECURITY_BLOCKLIST_FIRST_RETRY_IN_MS).toBe(MINUTE);
    expect(SECURITY_BLOCKLIST_LONGEST_RETRY_IN_MS).toBe(30 * MINUTE);
    expect(
      [0, 1, 2, 3, 4, 5, 6, 10, 50].map((attempts: number): number => {
        return getSecurityBlocklistRetryDelayInMs(attempts) / MINUTE;
      }),
    ).toEqual([1, 1, 2, 4, 8, 16, 30, 30, 30]);
  });
});

describe("a destination that is down", () => {
  test("has every row say it could not be read, waits its retry, and is left alone until then", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131", hasCase: true });
    addBlock({ index: 2, value: "35.205.11.132", hasCase: true });
    destination.failNextCalls("readBack", 1, "Test destination is down.");

    const failed: SecurityBlocklistPassResult = await pass(10);

    expect(failed).toEqual({ destinations: 1, skipped: 0, failed: 1 });

    // A row for each block, though none was ever applied: each says why it is not.
    for (const index of [1, 2]) {
      const row: SecurityBlockEnforcement = rowOf(index, destination)!;
      expect(row.state).toBe(SecurityBlockEnforcementState.Pending);
      expect(errorOf(index, destination)).toBe(
        "Could not read Test destination: Test destination is down.",
      );
      expect(row.failedAttempts).toBe(1);
      expect(retryAtOf(index, destination)).toEqual(at(11));
    }

    // An outage is no block turned down: the case hears nothing of it.
    expect(feedItems).toEqual([]);

    const callsBefore: number = destination.calls.length;
    const waiting: SecurityBlocklistPassResult = await pass(10.5);

    expect(waiting.skipped).toBe(1);
    expect(destination.calls).toHaveLength(callsBefore);
  });

  test("is tried at once for a block made while it waits", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    destination.failNextCalls("readBack", 1, "Test destination is down.");

    await pass(10);
    addBlock({ index: 2, value: "35.205.11.132", createdAt: at(10.2) });
    await pass(10.4);

    expect(destination.getOneUptimeValues()).toEqual([
      "35.205.11.131",
      "35.205.11.132",
    ]);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Applied);
    expect(errorOf(1, destination)).toBeNull();
    expect(rowOf(1, destination)!.failedAttempts).toBe(0);
    expect(stateOf(2, destination)).toBe(SecurityBlockEnforcementState.Applied);
  });

  test("recovers once its retry is due, and backs off longer each time it is still down", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    destination.failNextCalls("capacity", 2, "Test destination is down.");

    await pass(10);
    expect(retryAtOf(1, destination)).toEqual(at(11));

    await pass(11);
    expect(rowOf(1, destination)!.failedAttempts).toBe(2);
    expect(retryAtOf(1, destination)).toEqual(at(13));

    await pass(13);

    const row: SecurityBlockEnforcement = rowOf(1, destination)!;
    expect(row.state).toBe(SecurityBlockEnforcementState.Applied);
    expect(errorOf(1, destination)).toBeNull();
    expect(retryAtOf(1, destination)).toBeNull();
    expect(row.failedAttempts).toBe(0);
  });

  test("a block it held before stays Applied while it cannot be read, but is not confirmed again", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });

    await pass(10);
    destination.failNextCalls("readBack", 1, "Test destination is down.");
    await pass(20);

    const row: SecurityBlockEnforcement = rowOf(1, destination)!;
    expect(row.state).toBe(SecurityBlockEnforcementState.Applied);
    expect(confirmations.confirmedAtOf(row)).toEqual(at(10));
    expect(errorOf(1, destination)).toBe(
      "Could not read Test destination: Test destination is down.",
    );
  });

  test("a write that fails leaves the rows saying so, and nothing Applied that was not read back", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    destination.failNextCalls("apply", 1, "The write timed out.");

    const result: SecurityBlocklistPassResult = await pass(10);

    expect(result.failed).toBe(1);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Pending);
    expect(errorOf(1, destination)).toBe(
      "Could not write to Test destination: The write timed out.",
    );
  });

  test("a read-back that fails after a write leaves the block Pending, saying so, until a read shows it", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });

    // The first read works, the one after the write does not.
    const original: typeof destination.readBack =
      destination.readBack.bind(destination);
    let reads: number = 0;
    jest.spyOn(destination, "readBack").mockImplementation(async () => {
      reads++;

      if (reads === 2) {
        throw new Error("The read timed out.");
      }

      return await original();
    });

    await pass(10);

    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Pending);
    expect(errorOf(1, destination)).toBe(
      "Could not read Test destination back: The read timed out.",
    );
    expect(retryAtOf(1, destination)).toEqual(at(11));

    await pass(11);

    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Applied);
    expect(errorOf(1, destination)).toBeNull();
  });
});

describe("a destination the project no longer has", () => {
  test("has its rows Removed, saying it no longer enforces the blocklist", async () => {
    const kept: TestSecurityBlockDestination = new TestSecurityBlockDestination(
      { key: "Test:kept", name: "Kept edge" },
    );
    const gone: TestSecurityBlockDestination = new TestSecurityBlockDestination(
      { key: "Test:gone", name: "Gone edge" },
    );
    enforceAt(kept, gone);
    addBlock({ index: 1, value: "35.205.11.131" });

    await pass(5);
    expect(stateOf(1, gone)).toBe(SecurityBlockEnforcementState.Applied);

    enforceAt(kept);
    await pass(6);

    expect(stateOf(1, kept)).toBe(SecurityBlockEnforcementState.Applied);
    expect(stateOf(1, gone)).toBe(SecurityBlockEnforcementState.Removed);
    expect(errorOf(1, gone)).toBe(
      "Gone edge no longer enforces the blocklist.",
    );
  });

  test("but not while its kind could not be listed: it may be there still", async () => {
    const kept: TestSecurityBlockDestination = new TestSecurityBlockDestination(
      { key: "Test:kept", name: "Kept edge" },
    );
    const unlisted: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({
        key: "Test:unlisted",
        name: "Unlisted edge",
      });
    enforceAt(kept, unlisted);
    addBlock({ index: 1, value: "35.205.11.131" });

    await pass(5);

    const failingSource: SecurityBlockDestinationSource = {
      provider: SecurityBlockDestinationProvider.Test,
      findForProject: async (): Promise<Array<SecurityBlockDestination>> => {
        throw new Error("The connections could not be read.");
      },
    };

    SecurityBlockDestinations.setSourcesForTests([
      {
        provider: SecurityBlockDestinationProvider.Test,
        findForProject: async (): Promise<Array<SecurityBlockDestination>> => {
          return [kept];
        },
      },
      failingSource,
    ]);

    await pass(6);

    expect(stateOf(1, unlisted)).toBe(SecurityBlockEnforcementState.Applied);
    expect(errorOf(1, unlisted)).toBeNull();
  });

  test("that comes back has its blocks applied there again", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });

    await pass(5);
    enforceAt();
    await pass(6);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Removed);

    destination.removeAtProvider("35.205.11.131", SecurityBlockAction.Block);
    enforceAt(destination);
    await pass(7);

    expect(destination.getOneUptimeValues()).toEqual(["35.205.11.131"]);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Applied);
    expect(errorOf(1, destination)).toBeNull();
  });
});

describe("a destination another pass holds", () => {
  test("is left to that pass: nothing is read, written or recorded", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({ key: "Test:busy" });
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    locks.busy.add("Test:busy");

    const result: SecurityBlocklistPassResult = await pass(5);

    expect(result.skipped).toBe(1);
    expect(destination.calls).toEqual([]);
    expect(rows.size).toBe(0);
  });

  /*
   * #12162: nothing else may come for it - a block made while another
   * project's pass held a shared lock has no row the every-minute pass
   * would find - so the project's pass is queued again, a minute later, as
   * the same kind of pass.
   */
  test("is tried again a minute later, by a whole pass when the pass was whole", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({ key: "Test:busy" });
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    locks.busy.add("Test:busy");

    await pass(5);

    expect(queuedJobs).toHaveLength(1);
    expect(queuedJobs[0]!.data).toEqual({ projectId: PROJECT_ID.toString() });
    expect(queuedJobs[0]!.options?.delayInMs).toBe(
      SECURITY_BLOCKLIST_LOCKED_RETRY_IN_MS,
    );
    expect(SECURITY_BLOCKLIST_LOCKED_RETRY_IN_MS).toBe(MINUTE);
    expect(Array.from(wholePassRequests)).toEqual([PROJECT_ID.toString()]);

    // The lock given back, the pass queued runs whole and applies the block.
    locks.busy.delete("Test:busy");
    queuedJobs = [];
    await pass(6);

    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Applied);
    expect(queuedJobs).toEqual([]);
  });

  test("is tried again a minute later, by a pass of what is due when the pass was one", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({ key: "Test:busy" });
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    locks.busy.add("Test:busy");

    const result: SecurityBlocklistPassResult = await duePass(5);

    expect(result.skipped).toBe(1);
    expect(queuedJobs).toHaveLength(1);
    expect(queuedJobs[0]!.data).toEqual({
      projectId: PROJECT_ID.toString(),
      onlyDue: true,
    });
    expect(queuedJobs[0]!.options?.delayInMs).toBe(
      SECURITY_BLOCKLIST_LOCKED_RETRY_IN_MS,
    );
    expect(wholePassRequests.size).toBe(0);
  });

  test("a destination with nothing due is not a reason to come back", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({ key: "Test:busy" });
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    await pass(2);

    // Confirmed a minute ago: a pass of what is due does not ask for its lock.
    locks.busy.add("Test:busy");
    const result: SecurityBlocklistPassResult = await duePass(3);

    expect(result.skipped).toBe(1);
    expect(locks.eventsOf("lock")).toHaveLength(1);
    expect(queuedJobs).toEqual([]);
  });

  test("is locked by its lock key, shared by destinations of one account, and given back after the pass", async () => {
    const zoneA: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({
        key: "Test:account:zone-a",
        lockKey: "Test:account",
      });
    const zoneB: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({
        key: "Test:account:zone-b",
        lockKey: "Test:account",
      });
    enforceAt(zoneA, zoneB);
    addBlock({ index: 1, value: "35.205.11.131" });

    await pass(5);

    expect(locks.eventsOf("lock")).toEqual([
      `lock:${LOCK_NAMESPACE}/Test:account`,
      `lock:${LOCK_NAMESPACE}/Test:account`,
    ]);
    expect(locks.eventsOf("release")).toHaveLength(2);
    expect(locks.isHeld("Test:account", LOCK_NAMESPACE)).toBe(false);
    expect(stateOf(1, zoneA)).toBe(SecurityBlockEnforcementState.Applied);
    expect(stateOf(1, zoneB)).toBe(SecurityBlockEnforcementState.Applied);
  });

  test("given back even when the pass over it fails", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({ key: "Test:failing" });
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    destination.failNextCalls("readBack", 1);

    await pass(5);

    expect(locks.isHeld("Test:failing", LOCK_NAMESPACE)).toBe(false);
  });
});

describe("what a read-back says", () => {
  test("an item still on its way to every edge is Pending, and Applied once it is in force", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131", hasCase: true });
    destination.setPropagating("35.205.11.131", true);

    await pass(5);

    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Pending);
    expect(rowOf(1, destination)!.providerRef).toBe("test-item-1");
    expect(rowOf(1, destination)!.appliedAt).toBeUndefined();
    expect(feedItems).toEqual([]);

    destination.setPropagating("35.205.11.131", false);
    await pass(6);

    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Applied);
    expect(rowOf(1, destination)!.appliedAt).toEqual(at(6));
    expect(destination.countCalls("apply")).toBe(1);
    expect(linesSaying("is enforced at")).toHaveLength(1);
  });

  test("the moment the provider was seen holding an item is when it was confirmed", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    destination.addOneUptimeItem({
      value: "35.205.11.131",
      action: SecurityBlockAction.Block,
      confirmedAt: at(3),
    });
    addBlock({ index: 1, value: "35.205.11.131" });

    await pass(5);

    // Already held: nothing to write, only to record.
    expect(destination.countCalls("apply")).toBe(0);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Applied);
    expect(rowOf(1, destination)!.appliedAt).toEqual(at(3));
    expect(confirmations.confirmedAtOf(rowOf(1, destination))).toEqual(at(3));
  });

  test("a value written another way by the provider is the same block", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    destination.addOneUptimeItem({
      value: "2001:DB8:0:0:0:0:0:7/128",
      action: SecurityBlockAction.Block,
    });
    addBlock({ index: 1, value: "2001:db8::7" });

    await pass(5);

    expect(destination.countCalls("apply")).toBe(0);
    expect(destination.countCalls("remove")).toBe(0);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Applied);
  });
});

/*
 * #12499: a read-back that found every block where it should be gave each
 * Applied row a new version - in one statement a destination since
 * #12366, but some 4.3M row versions a day for 5,000 blocks at three
 * destinations. Now it writes its destination's confirmation, one row,
 * which every Applied row of the destination is read with.
 */
describe("a pass that changes nothing", () => {
  test("writes no block's row: only its destination's confirmation, once that moved, which both rows are read with", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    addBlock({ index: 2, value: "35.205.11.132" });

    await pass(10);
    const writesAfterFirst: number = rowWrites.length;
    const ids: Array<string> = [1, 2].map((index: number): string => {
      return rowOf(index, destination)!.id!.toString();
    });

    expect(confirmations.destinationWrites).toEqual([
      {
        projectId: PROJECT_ID.toString(),
        destinationKey: destination.key,
        confirmedIds: ids,
        confirmedAt: at(10),
        clearedIds: [],
        moved: true,
      },
    ]);

    // The same minute again: the destination's confirmation has not moved far enough to be written.
    await pass(10.5);

    expect(rowWrites).toHaveLength(writesAfterFirst);
    expect(confirmations.rowWrites).toEqual([]);
    expect(confirmations.destinationWrites[1]).toEqual(
      expect.objectContaining({
        confirmedAt: at(10.5),
        clearedIds: [],
        moved: false,
      }),
    );
    expect(confirmations.confirmedAtOf(rowOf(1, destination))).toEqual(at(10));

    const refreshAt: number =
      10 + SECURITY_BLOCKLIST_CONFIRMATION_REFRESH_IN_MS / MINUTE;
    await pass(refreshAt);

    // No row written, not even together (#12366): the destination's confirmation moved.
    expect(rowWrites).toHaveLength(writesAfterFirst);
    expect(confirmations.rowWrites).toEqual([]);
    expect(confirmations.destinationWrites[2]).toEqual({
      projectId: PROJECT_ID.toString(),
      destinationKey: destination.key,
      confirmedIds: ids,
      confirmedAt: at(refreshAt),
      clearedIds: [],
      moved: true,
    });

    // Each row keeps its own, from when it was Applied, and is read as confirmed when its destination was.
    for (const index of [1, 2]) {
      expect(rowOf(index, destination)!.lastConfirmedAt).toEqual(at(10));
      expect(confirmations.confirmedAtOf(rowOf(index, destination))).toEqual(
        at(refreshAt),
      );
    }
  });

  test("a row that changed is written on its own, with its confirmation; the others are confirmed by their destination's", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    addBlock({ index: 2, value: "35.205.11.132" });

    destination.setPropagating("35.205.11.132", true);
    await pass(10);
    expect(stateOf(2, destination)).toBe(SecurityBlockEnforcementState.Pending);

    destination.setPropagating("35.205.11.132", false);
    rowWrites = [];
    await pass(15);

    expect(rowWrites).toEqual([
      {
        id: rowOf(2, destination)!.id!.toString(),
        data: expect.objectContaining({
          state: SecurityBlockEnforcementState.Applied,
          lastConfirmedAt: at(15),
        }) as unknown as JSONObject,
      },
    ]);
    expect(confirmations.rowWrites).toEqual([]);
    expect(confirmations.lastDestinationWrite()).toEqual(
      expect.objectContaining({
        confirmedIds: [
          rowOf(1, destination)!.id!.toString(),
          rowOf(2, destination)!.id!.toString(),
        ],
        confirmedAt: at(15),
        clearedIds: [],
        moved: true,
      }),
    );
    expect(rowOf(1, destination)!.lastConfirmedAt).toEqual(at(10));
    expect(confirmations.confirmedAtOf(rowOf(1, destination))).toEqual(at(15));
  });

  test("a row with no confirmation of its own is confirmed with the destination's other such rows in one statement", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    addBlock({ index: 2, value: "35.205.11.132" });
    addBlock({ index: 3, value: "35.205.11.133" });
    await pass(10);

    // Two rows whose own confirmations a read-back that did not find them cleared.
    rowOf(1, destination)!.lastConfirmedAt = null as unknown as Date;
    rowOf(2, destination)!.lastConfirmedAt = null as unknown as Date;
    expect(confirmations.confirmedAtOf(rowOf(1, destination))).toBeNull();

    rowWrites = [];
    await pass(15);

    expect(rowWrites).toEqual([]);
    expect(confirmations.rowWrites).toEqual([
      {
        ids: [
          rowOf(1, destination)!.id!.toString(),
          rowOf(2, destination)!.id!.toString(),
        ],
        confirmedAt: at(15),
      },
    ]);

    for (const index of [1, 2, 3]) {
      expect(confirmations.confirmedAtOf(rowOf(index, destination))).toEqual(
        at(15),
      );
    }
  });

  test("an Applied row the read-back did not reach - its block gone - has its own confirmation cleared, so its destination's does not hold it", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    addBlock({ index: 2, value: "35.205.11.132" });
    await pass(10);

    const goneId: string = rowOf(2, destination)!.id!.toString();
    blocks.delete(blockId(2).toString());
    await pass(15);

    expect(stateOf(2, destination)).toBe(SecurityBlockEnforcementState.Applied);
    expect(confirmations.lastDestinationWrite()).toEqual(
      expect.objectContaining({
        confirmedIds: [rowOf(1, destination)!.id!.toString()],
        confirmedAt: at(15),
        clearedIds: [goneId],
        moved: true,
      }),
    );
    expect(confirmations.confirmedAtOf(rowOf(1, destination))).toEqual(at(15));
    expect(confirmations.confirmedAtOf(rowOf(2, destination))).toBeNull();
    expect(
      isSecurityBlockEnforcementHolding(
        confirmations.asRead(rowOf(2, destination)!),
        at(15),
      ),
    ).toBe(false);

    // Cleared once: the next read-back finds nothing more to clear.
    await pass(20);
    expect(confirmations.lastDestinationWrite()?.clearedIds).toEqual([]);
  });

  test("a read that fails writes no confirmation: its rows keep the one they had", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    await pass(10);
    const destinationWrites: number = confirmations.destinationWrites.length;

    destination.failNextCalls("readBack", 1, "Test destination is down.");
    await pass(15);

    expect(confirmations.destinationWrites).toHaveLength(destinationWrites);
    expect(confirmations.rowWrites).toEqual([]);
    expect(confirmations.confirmedAtOf(rowOf(1, destination))).toEqual(at(10));
  });

  test("with no destination at all, reads blocks and writes nothing", async () => {
    enforceAt();
    addBlock({ index: 1, value: "35.205.11.131" });

    const result: SecurityBlocklistPassResult = await pass(5);

    expect(result).toEqual({ destinations: 0, skipped: 0, failed: 0 });
    expect(rows.size).toBe(0);
    expect(feedItems).toEqual([]);
  });
});

/*
 * THE EVERY-MINUTE PASS (#12162, #12379): it reads, page after page to the
 * end, the projects the sweep reaches this minute, the projects with a row
 * due, and the projects whose destinations have work of their own, and
 * queues each once. The pages are served here in the order Postgres keeps
 * uuids, which is the order of their lowercase text.
 */
describe("the every-minute pass", () => {
  let projectsWithWork: Array<ObjectID>;
  let projectsDue: Array<ObjectID>;
  let projectsWithOwnWork: Array<ObjectID>;
  let sweepReads: Array<JSONObject>;
  let dueReads: Array<JSONObject>;
  let ownWorkReads: Array<JSONObject>;

  interface PageRead {
    after?: ObjectID | null | undefined;
    limit: number;
    from?: string | null | undefined;
    to?: string | null | undefined;
  }

  // A page of ids as Postgres reads it: in uuid order, within the range, the first `limit` after `after`.
  function pageOf(ids: Array<ObjectID>, read: PageRead): Array<ObjectID> {
    const after: string | null = read.after
      ? read.after.toString().toLowerCase()
      : null;

    return ids
      .map((id: ObjectID): string => {
        return id.toString().toLowerCase();
      })
      .filter((id: string): boolean => {
        return (
          (after === null || id > after) &&
          (!read.from || id >= read.from) &&
          (!read.to || id < read.to)
        );
      })
      .sort()
      .slice(0, read.limit)
      .map((id: string): ObjectID => {
        return new ObjectID(id);
      });
  }

  // As many project ids as asked, spread evenly over the uuid space, as random ids are.
  function manyProjectIds(count: number): Array<ObjectID> {
    const ids: Array<ObjectID> = [];

    for (let index: number = 0; index < count; index++) {
      const prefix: string = ((index * 2654435761) % 0x100000000)
        .toString(16)
        .padStart(8, "0");

      ids.push(
        new ObjectID(
          `${prefix}-0000-4000-8000-${String(index).padStart(12, "0")}`,
        ),
      );
    }

    return ids;
  }

  function sortedIds(ids: Array<ObjectID>): Array<string> {
    return ids
      .map((id: ObjectID): string => {
        return id.toString().toLowerCase();
      })
      .sort();
  }

  function isInRange(
    id: ObjectID,
    range: SecurityBlocklistSweepRange,
  ): boolean {
    const text: string = id.toString().toLowerCase();

    return (
      (!range.from || text >= range.from) && (!range.to || text < range.to)
    );
  }

  // The minute, from NOW, whose sweep reaches the project.
  function sweepMinuteOf(projectId: ObjectID): number {
    for (
      let minute: number = 0;
      minute < SECURITY_BLOCKLIST_SWEEP_MINUTES;
      minute++
    ) {
      if (isInRange(projectId, getSecurityBlocklistSweepRange(at(minute)))) {
        return minute;
      }
    }

    throw new Error(`No minute sweeps ${projectId.toString()}`);
  }

  // A minute, from NOW, whose sweep reaches none of the projects.
  function minuteSweepingNoneOf(projectIds: Array<ObjectID>): number {
    for (
      let minute: number = 0;
      minute < SECURITY_BLOCKLIST_SWEEP_MINUTES;
      minute++
    ) {
      const range: SecurityBlocklistSweepRange = getSecurityBlocklistSweepRange(
        at(minute),
      );

      if (
        projectIds.every((projectId: ObjectID): boolean => {
          return !isInRange(projectId, range);
        })
      ) {
        return minute;
      }
    }

    throw new Error("Every minute sweeps one of them");
  }

  function queuedProjectIds(): Array<string> {
    return queuedJobs.map((job: QueueBulkJobInput): string => {
      return String(job.data["projectId"]);
    });
  }

  // A kind of destination, with the projects whose destinations have work of their own.
  function withSources(): void {
    SecurityBlockDestinations.setSourcesForTests([
      {
        provider: SecurityBlockDestinationProvider.Test,
        findForProject: async (): Promise<Array<SecurityBlockDestination>> => {
          return [];
        },
        findProjectIdsWithWork: async (data: {
          after: ObjectID | null;
          limit: number;
          now: Date;
        }): Promise<Array<ObjectID>> => {
          ownWorkReads.push({
            after: data.after ? data.after.toString() : null,
            limit: data.limit,
            now: data.now.toISOString(),
          });

          return pageOf(projectsWithOwnWork, data);
        },
      },
    ]);
  }

  beforeEach(() => {
    projectsWithWork = [];
    projectsDue = [];
    projectsWithOwnWork = [];
    sweepReads = [];
    dueReads = [];
    ownWorkReads = [];

    jest
      .spyOn(SecurityBlockService, "findProjectIdsWithWork")
      .mockImplementation((async (args: unknown): Promise<Array<ObjectID>> => {
        const read: PageRead = args as PageRead;

        sweepReads.push({
          from: read.from ?? null,
          to: read.to ?? null,
          after: read.after ? read.after.toString() : null,
          limit: read.limit,
        });

        return pageOf(projectsWithWork, read);
      }) as never);

    jest
      .spyOn(SecurityBlockEnforcementService, "findProjectIdsDue")
      .mockImplementation((async (args: unknown): Promise<Array<ObjectID>> => {
        const read: PageRead & {
          now: Date;
          readBackBefore: Date;
          pendingSince: Date;
          feedConfirmationLagInMs: number;
        } = args as PageRead & {
          now: Date;
          readBackBefore: Date;
          pendingSince: Date;
          feedConfirmationLagInMs: number;
        };

        dueReads.push({
          now: read.now.toISOString(),
          readBackBefore: read.readBackBefore.toISOString(),
          pendingSince: read.pendingSince.toISOString(),
          feedConfirmationLagInMs: read.feedConfirmationLagInMs,
          after: read.after ? read.after.toString() : null,
          limit: read.limit,
        });

        return pageOf(projectsDue, read);
      }) as never);
  });

  test("queues nothing, and reads nothing, while no kind of destination exists", async () => {
    // Every server has AWS WAF and the feeds (#10344, #10345), so a server with no kind of destination is one a test makes.
    SecurityBlockDestinations.setSourcesForTests([]);
    projectsWithWork = [PROJECT_ID];
    projectsDue = [PROJECT_ID];

    expect(SecurityBlockDestinations.hasSources()).toBe(false);
    expect(await SecurityBlocklistReconciler.queueDueProjects(at(0))).toBe(0);
    expect(sweepReads).toEqual([]);
    expect(dueReads).toEqual([]);
    expect(queuedJobs).toEqual([]);

    // Nor does a change to a block: there is nothing to apply it at.
    await SecurityBlocklistJobs.queueReconcile(PROJECT_ID);
    expect(queuedJobs).toEqual([]);
    expect(wholePassRequests.size).toBe(0);
  });

  /*
   * #12379: the pass read the first thousand projects with something to
   * keep and stopped, so a project past them was never reconciled - its
   * retries never ran and its blocks went unconfirmed. Every page is read
   * now, each after the last id of the one before.
   */
  test("queues every project with a row due, however many: 2,500 of them, a page at a time (#12379)", async () => {
    withSources();
    projectsDue = manyProjectIds(2500);
    const sorted: Array<string> = sortedIds(projectsDue);

    expect(
      await SecurityBlocklistReconciler.queueDueProjects(
        at(minuteSweepingNoneOf([])),
      ),
    ).toBe(2500);

    expect(new Set(queuedProjectIds()).size).toBe(2500);
    expect(
      queuedJobs.every((job: QueueBulkJobInput): boolean => {
        return job.data["onlyDue"] === true;
      }),
    ).toBe(true);
    expect(
      dueReads.map((read: JSONObject) => {
        return read["after"];
      }),
    ).toEqual([
      null,
      sorted[SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE - 1],
      sorted[2 * SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE - 1],
    ]);

    // One round trip to the queue a page, not one a project.
    expect(Queue.addJobs).toHaveBeenCalledTimes(3);

    // A pass of what is due needs no request for a whole one.
    expect(wholePassRequests.size).toBe(0);
  });

  test("asks for the rows due as of now: confirmed five minutes ago, changed in the last fifteen, a feed fetched three minutes after", async () => {
    withSources();

    await SecurityBlocklistReconciler.queueDueProjects(at(0));

    expect(dueReads).toEqual([
      {
        now: at(0).toISOString(),
        readBackBefore: at(
          -SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS / MINUTE,
        ).toISOString(),
        pendingSince: at(
          -SECURITY_BLOCKLIST_PENDING_WATCH_IN_MS / MINUTE,
        ).toISOString(),
        feedConfirmationLagInMs: SECURITY_BLOCKLIST_FEED_CONFIRMATION_LAG_IN_MS,
        after: null,
        limit: SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
      },
    ]);

    // Half of how long a confirmation holds: a block stays confirmed through a failed read and its retry.
    expect(SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS).toBe(5 * MINUTE);
    expect(SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS * 2).toBe(
      SECURITY_BLOCK_CONFIRMATION_MAX_AGE_IN_MS,
    );
    expect(SECURITY_BLOCKLIST_FEED_CONFIRMATION_LAG_IN_MS).toBeLessThan(
      SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS,
    );
  });

  /*
   * #12379 again, for the sweep: each minute a tenth of the projects with
   * something to keep, by id, gets a whole pass - so every one of them is
   * reconciled whole once every ten minutes, however many there are, where
   * the first thousand were before and the rest never.
   */
  test("the sweep gives every project with something to keep a whole pass once in ten minutes: 2,000 of them, a tenth a minute (#12379)", async () => {
    withSources();
    projectsWithWork = manyProjectIds(2000);
    const sweeps: Map<string, number> = new Map();

    for (
      let minute: number = 0;
      minute < SECURITY_BLOCKLIST_SWEEP_MINUTES;
      minute++
    ) {
      queuedJobs = [];

      const queued: number = await SecurityBlocklistReconciler.queueDueProjects(
        at(minute),
      );

      // About a tenth: project ids are random, so each tenth of them holds about as many.
      expect(queued).toBeGreaterThan(180);
      expect(queued).toBeLessThan(220);

      for (const job of queuedJobs) {
        // A whole pass: what nothing else asks about is read too.
        expect(job.data["onlyDue"]).toBeUndefined();

        const projectId: string = String(job.data["projectId"]);
        sweeps.set(projectId, (sweeps.get(projectId) || 0) + 1);
      }
    }

    expect(sweeps.size).toBe(2000);
    expect(
      Array.from(sweeps.values()).every((times: number): boolean => {
        return times === 1;
      }),
    ).toBe(true);
    expect(wholePassRequests.size).toBe(2000);
  });

  test("the destinations' own work is read to its end too: 1,500 projects with blocking turned on and no block yet (#12379)", async () => {
    withSources();
    projectsWithOwnWork = manyProjectIds(1500);
    const sorted: Array<string> = sortedIds(projectsWithOwnWork);

    expect(await SecurityBlocklistReconciler.queueDueProjects(at(0))).toBe(
      1500,
    );
    expect(ownWorkReads).toEqual([
      {
        after: null,
        limit: SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
        now: at(0).toISOString(),
      },
      {
        after: sorted[SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE - 1],
        limit: SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
        now: at(0).toISOString(),
      },
    ]);
    expect(
      queuedJobs.every((job: QueueBulkJobInput): boolean => {
        return job.data["onlyDue"] === true;
      }),
    ).toBe(true);
  });

  test("a project several sources find is queued once: as a whole pass when the sweep reaches it", async () => {
    withSources();
    const minute: number = sweepMinuteOf(PROJECT_ID);
    expect(sweepMinuteOf(OTHER_PROJECT_ID)).not.toBe(minute);

    projectsWithWork = [PROJECT_ID, OTHER_PROJECT_ID];
    projectsDue = [PROJECT_ID, OTHER_PROJECT_ID];
    projectsWithOwnWork = [OTHER_PROJECT_ID];

    expect(await SecurityBlocklistReconciler.queueDueProjects(at(minute))).toBe(
      2,
    );
    expect(
      queuedJobs.map((job: QueueBulkJobInput): JSONObject => {
        return job.data;
      }),
    ).toEqual([
      { projectId: PROJECT_ID.toString() },
      { projectId: OTHER_PROJECT_ID.toString(), onlyDue: true },
    ]);
    expect(Array.from(wholePassRequests)).toEqual([PROJECT_ID.toString()]);
  });

  test("a project in none of them is not queued: its blocks hold where they were confirmed", async () => {
    withSources();
    projectsWithWork = [PROJECT_ID];

    await SecurityBlocklistReconciler.queueDueProjects(
      at(minuteSweepingNoneOf([PROJECT_ID])),
    );

    expect(queuedJobs).toEqual([]);
  });

  test("each reconcile is its project's own job, deduplicated per project: one runs and one waits", async () => {
    withSources();

    expect(
      await SecurityBlocklistJobs.queueReconciles(
        [PROJECT_ID, OTHER_PROJECT_ID],
        { onlyDue: true },
      ),
    ).toBe(2);

    expect(Queue.addJobs).toHaveBeenCalledWith(
      QueueName.Worker,
      expect.any(Array),
    );

    [PROJECT_ID, OTHER_PROJECT_ID].forEach(
      (projectId: ObjectID, index: number): void => {
        const job: QueueBulkJobInput = queuedJobs[index]!;

        expect(
          job.jobId.startsWith(
            `security-blocklist-reconcile-${projectId.toString()}-`,
          ),
        ).toBe(true);
        expect(job.jobName).toBe(SECURITY_BLOCKLIST_RECONCILE_JOB);
        expect(job.data).toEqual({
          projectId: projectId.toString(),
          onlyDue: true,
        });

        // One runs and one waits, whatever the number of changes: a burst of blocks is one pass.
        expect(job.options).toEqual({
          deduplication: {
            id: `security-blocklist-reconcile-${projectId.toString()}`,
            keepLastIfActive: true,
          },
          removeWhenDone: true,
        });
      },
    );

    // Each job its own id, so a finished one never stands in for the next.
    expect(queuedJobs[0]!.jobId).not.toBe(queuedJobs[1]!.jobId);
  });

  /*
   * #12162: a change asks for a whole pass - a block extended is moved at a
   * destination whose rows are fresh, a WAF put back has its blocks tried
   * again. The queue folds a change's job into one already waiting, which
   * may be a pass of what is due, so the request is kept in Valkey too, and
   * the project's next pass takes it, whichever job runs it.
   */
  test("a change asks for a whole pass, and the request outlives the queue folding its job into a pass of what is due", async () => {
    withSources();

    await SecurityBlocklistJobs.queueReconciles([PROJECT_ID], {
      onlyDue: true,
    });
    expect(wholePassRequests.size).toBe(0);

    await SecurityBlocklistJobs.queueReconcile(PROJECT_ID);

    expect(queuedJobs[1]!.data).toEqual({ projectId: PROJECT_ID.toString() });
    expect(GlobalCache.setStrings).toHaveBeenCalledWith(
      SECURITY_BLOCKLIST_WHOLE_PASS_NAMESPACE,
      [{ key: PROJECT_ID.toString(), value: "1" }],
      {
        expiresInSeconds: SECURITY_BLOCKLIST_WHOLE_PASS_REQUEST_TTL_IN_SECONDS,
      },
    );

    // The project's next pass takes it, and the one after is of what is due again.
    expect(await SecurityBlocklistJobs.takeWholePassRequest(PROJECT_ID)).toBe(
      true,
    );
    expect(await SecurityBlocklistJobs.takeWholePassRequest(PROJECT_ID)).toBe(
      false,
    );
    expect(GlobalCache.getAndDeleteString).toHaveBeenCalledWith(
      SECURITY_BLOCKLIST_WHOLE_PASS_NAMESPACE,
      PROJECT_ID.toString(),
    );
  });

  test("a whole pass when Valkey cannot say whether one was asked for: never wrong, only slower", async () => {
    jest
      .spyOn(GlobalCache, "getAndDeleteString")
      .mockRejectedValueOnce(new Error("Valkey is down") as never);

    expect(await SecurityBlocklistJobs.takeWholePassRequest(PROJECT_ID)).toBe(
      true,
    );
  });

  test("a request for a whole pass that cannot be kept is not thrown: the change's own job still asks for one", async () => {
    withSources();
    jest
      .spyOn(GlobalCache, "setStrings")
      .mockRejectedValueOnce(new Error("Valkey is down") as never);

    await expect(
      SecurityBlocklistJobs.queueReconcile(PROJECT_ID),
    ).resolves.toBeUndefined();
    expect(
      queuedJobs.map((job: QueueBulkJobInput) => {
        return job.data;
      }),
    ).toEqual([{ projectId: PROJECT_ID.toString() }]);
  });

  test("a page whose reconciles cannot be queued is left to the next minute, and the other sources are still queued", async () => {
    withSources();
    projectsDue = [PROJECT_ID];
    projectsWithOwnWork = [OTHER_PROJECT_ID];
    jest
      .spyOn(Queue, "addJobs")
      .mockRejectedValueOnce(
        new Error("Redis client is not connected") as never,
      );

    expect(
      await SecurityBlocklistReconciler.queueDueProjects(
        at(minuteSweepingNoneOf([])),
      ),
    ).toBe(1);
    expect(queuedProjectIds()).toEqual([OTHER_PROJECT_ID.toString()]);
  });

  test("a source that cannot be read is left to the next minute, and the other sources are still read", async () => {
    withSources();
    projectsDue = [PROJECT_ID];
    projectsWithOwnWork = [OTHER_PROJECT_ID];
    jest
      .spyOn(SecurityBlockEnforcementService, "findProjectIdsDue")
      .mockRejectedValueOnce(new Error("Postgres is down") as never);

    expect(await SecurityBlocklistReconciler.queueDueProjects(at(0))).toBe(1);
    expect(queuedProjectIds()).toEqual([OTHER_PROJECT_ID.toString()]);
  });

  test("a reconcile that cannot be queued is never thrown: the block stands, and the sweep reaches it", async () => {
    withSources();
    jest
      .spyOn(Queue, "addJobs")
      .mockRejectedValueOnce(
        new Error("Redis client is not connected") as never,
      );

    await expect(
      SecurityBlocklistJobs.queueReconcile(PROJECT_ID),
    ).resolves.toBeUndefined();
    expect(
      await SecurityBlocklistJobs.queueReconciles([PROJECT_ID], {
        onlyDue: true,
      }),
    ).toBe(1);
  });

  test("the sweep's ten ranges cover every project id once, in the order Postgres keeps uuids", () => {
    const ranges: Array<SecurityBlocklistSweepRange> = [];

    for (
      let minute: number = 0;
      minute < SECURITY_BLOCKLIST_SWEEP_MINUTES;
      minute++
    ) {
      ranges.push(getSecurityBlocklistSweepRange(at(minute)));
    }

    ranges.sort(
      (
        left: SecurityBlocklistSweepRange,
        right: SecurityBlocklistSweepRange,
      ): number => {
        return (left.from || "") < (right.from || "") ? -1 : 1;
      },
    );

    expect(ranges[0]!.from).toBeNull();
    expect(ranges[ranges.length - 1]!.to).toBeNull();

    for (let index: number = 0; index < ranges.length - 1; index++) {
      expect(ranges[index]!.to).toBe(ranges[index + 1]!.from);
      expect(ranges[index]!.to).not.toBeNull();
    }

    expect(ranges[1]!.from).toBe("19999999-0000-0000-0000-000000000000");
    expect(ranges[9]!.from).toBe("e6666666-0000-0000-0000-000000000000");

    // Ten minutes on, the same tenth again.
    expect(getSecurityBlocklistSweepRange(at(10))).toEqual(
      getSecurityBlocklistSweepRange(at(0)),
    );

    // The first and last ids there are, and one on a boundary, each in exactly one range.
    for (const id of [
      "00000000-0000-4000-8000-000000000000",
      "19999999-0000-0000-0000-000000000000",
      "ffffffff-ffff-4fff-bfff-ffffffffffff",
    ]) {
      expect(
        ranges.filter((range: SecurityBlocklistSweepRange): boolean => {
          return isInRange(new ObjectID(id), range);
        }),
      ).toHaveLength(1);
    }
  });
});

/*
 * A PASS OF WHAT IS DUE (#12162): what the every-minute pass and a feed's
 * fetch ask for. A destination is read only when something of it is due -
 * a block it has no row for, an ended block it may hold, a retry, a row
 * waiting on its provider, a block held back or no longer, a confirmation
 * five minutes old - so a provider is asked every five minutes while
 * nothing changes, not every minute, and its blocks stay confirmed.
 */
describe("a pass of what is due", () => {
  // A destination read from what OneUptime recorded, as a feed is: reading it costs no provider a call.
  class OneUptimeReadDestination extends TestSecurityBlockDestination {
    public readonly readsBackFromOneUptime: boolean = true;
  }

  function isHolding(
    index: number,
    destination: SecurityBlockDestination,
    minutes: number,
  ): boolean {
    // As a reader is given it: confirmed when its destination last was (#12499).
    return isSecurityBlockEnforcementHolding(
      confirmations.asRead(rowOf(index, destination)!),
      at(minutes),
    );
  }

  test("leaves alone a destination confirmed in the last five minutes: no call to the provider", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    await pass(2);
    const callsAfterApply: number = providerCalls(destination);

    for (let minute: number = 3; minute < 7; minute++) {
      expect(await duePass(minute)).toEqual({
        destinations: 1,
        skipped: 1,
        failed: 0,
      });
    }

    expect(providerCalls(destination)).toBe(callsAfterApply);

    // Five minutes after its confirmation: read back, and confirmed again.
    expect(await duePass(7)).toEqual({
      destinations: 1,
      skipped: 0,
      failed: 0,
    });
    expect(destination.countCalls("readBack")).toBeGreaterThan(0);
    expect(providerCalls(destination)).toBeGreaterThan(callsAfterApply);
    expect(confirmations.confirmedAtOf(rowOf(1, destination))).toEqual(at(7));
  });

  /*
   * #12162: a destination was read back every minute whether or not
   * anything changed - 1,440 reads a day of every provider for every
   * project. Reconciled every minute now, it is read every five, and its
   * blocks never go unconfirmed while it answers.
   */
  test("reconciled every minute for half an hour, a destination is read back every five minutes, not every minute, and stays confirmed (#12162)", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    await pass(2);
    const readsAfterApply: number = destination.countCalls("readBack");

    for (let minute: number = 3; minute <= 32; minute++) {
      await duePass(minute);
      expect(isHolding(1, destination, minute)).toBe(true);
    }

    // At 7, 12, 17, 22, 27 and 32: six reads in thirty minutes, where a read every minute made thirty.
    expect(destination.countCalls("readBack") - readsAfterApply).toBe(6);
    expect(destination.countCalls("apply")).toBe(1);
  });

  test("a destination that stops answering keeps its blocks confirmed through a failed read and its retries, and not past ten minutes from the last read that answered", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    await pass(2);
    const readsAfterApply: number = destination.countCalls("readBack");
    destination.failNextCalls("readBack", 100);

    for (let minute: number = 3; minute <= 12; minute++) {
      await duePass(minute);
      expect(isHolding(1, destination, minute)).toBe(true);
    }

    // Read at 7 and failed, tried again at 8 and at 10, and next at 14.
    expect(destination.countCalls("readBack") - readsAfterApply).toBe(3);
    expect(retryAtOf(1, destination)).toEqual(at(14));
    expect(errorOf(1, destination)).toContain("Could not read");

    await duePass(13);
    expect(isHolding(1, destination, 13)).toBe(false);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Applied);

    // It answers again: confirmed at its retry.
    destination.failNextCalls("readBack", 0);
    await duePass(14);
    expect(isHolding(1, destination, 14)).toBe(true);
    expect(errorOf(1, destination)).toBeNull();
    expect(retryAtOf(1, destination)).toBeNull();
  });

  test("a block made, or ended, is due at once, however recently its destination was confirmed", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    await pass(2);

    addBlock({ index: 3, value: "35.205.11.133", createdAt: at(2) });
    await duePass(3);
    expect(stateOf(3, destination)).toBe(SecurityBlockEnforcementState.Applied);

    setState(1, SecurityBlockState.Lifted);
    await duePass(4);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Removed);
    expect(destination.getOneUptimeValues()).toEqual(["35.205.11.133"]);
  });

  test("a row waiting on its provider is read every minute until it holds", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });
    destination.setPropagating("35.205.11.131", true);
    await pass(2);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Pending);

    const reads: number = destination.countCalls("readBack");
    await duePass(3);
    expect(destination.countCalls("readBack")).toBe(reads + 1);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Pending);

    destination.setPropagating("35.205.11.131", false);
    await duePass(4);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Applied);
  });

  test("a row failed for good is left to a change or the sweep: no pass of what is due reads its destination for it", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({ ipv4Only: true });
    enforceAt(destination);
    addBlock({ index: 1, value: "2001:db8::7" });
    await pass(2);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Failed);
    expect(retryAtOf(1, destination)).toBeNull();

    const calls: number = providerCalls(destination);

    for (let minute: number = 3; minute <= 20; minute++) {
      await duePass(minute);
    }

    expect(providerCalls(destination)).toBe(calls);

    // The sweep's whole pass reads it.
    await pass(21);
    expect(providerCalls(destination)).toBeGreaterThan(calls);
  });

  test("a destination read from what OneUptime recorded - a feed - is read at every pass of what is due", async () => {
    const feed: OneUptimeReadDestination = new OneUptimeReadDestination({
      key: "Test:feed",
      name: "Office firewall",
    });
    enforceAt(feed);
    addBlock({ index: 1, value: "35.205.11.131" });
    await pass(2);

    const reads: number = feed.countCalls("readBack");
    await duePass(3);
    await duePass(4);

    expect(feed.countCalls("readBack")).toBe(reads + 2);
  });

  /*
   * #12366: a pass that confirms blocks it did not change wrote each row on
   * its own - 15,000 statements for 5,000 blocks at three destinations,
   * every few minutes - then one statement a destination, which still gave
   * each of the 15,000 rows a new version (#12499). Now it writes one row a
   * destination, and no block's.
   */
  test("5,000 blocks at three destinations are confirmed again by one row a destination, and no block's row is written (#12366, #12499)", async () => {
    const destinations: Array<TestSecurityBlockDestination> = [1, 2, 3].map(
      (number: number): TestSecurityBlockDestination => {
        return new TestSecurityBlockDestination({
          key: `Test:destination-${number}`,
          name: `Destination ${number}`,
        });
      },
    );
    enforceAt(...destinations);

    for (let index: number = 1; index <= 5000; index++) {
      addBlock({
        index,
        value: `35.205.${Math.floor(index / 250)}.${(index % 250) + 1}`,
        createdAt: at(1),
      });
    }

    await pass(2);
    expect(rows.size).toBe(15000);

    rowWrites = [];
    // Emptied in place: the in-memory confirmations write to these arrays.
    confirmations.rowWrites.splice(0);
    confirmations.destinationWrites.splice(0);
    await duePass(7);

    expect(rowWrites).toEqual([]);
    expect(rowsCreated).toBe(15000);
    expect(confirmations.rowWrites).toEqual([]);
    expect(confirmations.destinationWrites).toHaveLength(3);

    for (const write of confirmations.destinationWrites) {
      expect(write.confirmedIds).toHaveLength(5000);
      expect(write.confirmedAt).toEqual(at(7));
      expect(write.clearedIds).toEqual([]);
      expect(write.moved).toBe(true);
    }

    expect(
      Array.from(rows.values()).every(
        (row: SecurityBlockEnforcement): boolean => {
          return (
            new Date(row.lastConfirmedAt!).getTime() === at(2).getTime() &&
            isSecurityBlockEnforcementHolding(
              confirmations.asRead(row),
              at(16.9),
            )
          );
        },
      ),
    ).toBe(true);
  });
});

// ---------- The rules, without a destination ----------

// A destination's supports(), as the plan asks it.
function supportsAll(): Pick<SecurityBlockDestination, "supports"> {
  return {
    supports: (): SecurityBlockSupport => {
      return { isSupported: true };
    },
  };
}

function planBlock(
  index: number,
  value: string,
  action: SecurityBlockAction = SecurityBlockAction.Block,
): SecurityBlock {
  const read: SecurityBlockIndicatorValue = readSecurityBlockIndicator(value)!;
  const block: SecurityBlock = new SecurityBlock();
  block._id = blockId(index).toString();
  block.value = read.value;
  block.indicatorType = read.indicatorType;
  block.action = action;
  block.state = SecurityBlockState.Active;
  block.createdAt = at(index);
  block.expiresAt = at(index + 60);
  return block;
}

function held(
  value: string,
  action: SecurityBlockAction = SecurityBlockAction.Block,
): SecurityBlockHeldItem {
  return { value, action };
}

function plan(data: {
  blocks: Array<SecurityBlock>;
  held?: Array<SecurityBlockHeldItem> | undefined;
  capacity?: SecurityBlockCapacity | undefined;
  rowsByBlock?: Map<string, SecurityBlockEnforcement> | undefined;
  destination?: Pick<SecurityBlockDestination, "supports"> | undefined;
  now?: Date | undefined;
}): SecurityBlocklistDestinationPlan {
  return planSecurityBlocklistDestination({
    destination: data.destination || supportsAll(),
    blocks: data.blocks,
    rowsByBlock: data.rowsByBlock || new Map(),
    held: data.held || [],
    capacity: data.capacity || { limit: null },
    now: data.now || NOW,
  });
}

function addedValues(result: SecurityBlocklistDestinationPlan): Array<string> {
  return result.toAdd.map((entry: SecurityBlockEntry): string => {
    return entry.value;
  });
}

describe("planSecurityBlocklistDestination", () => {
  test("adds what is not held, removes what no block wants, and leaves what is held alone", () => {
    const result: SecurityBlocklistDestinationPlan = plan({
      blocks: [planBlock(1, "35.205.11.131"), planBlock(2, "35.205.11.132")],
      held: [held("35.205.11.132"), held("198.51.100.9")],
    });

    expect(addedValues(result)).toEqual(["35.205.11.131"]);
    expect(result.toRemove).toEqual([held("198.51.100.9")]);
    expect(result.unsupported.size).toBe(0);
    expect(result.overflow.size).toBe(0);
    expect(result.waiting.size).toBe(0);
  });

  test("a held item of the other action is not the block: a Challenge does not stand for a Block", () => {
    const result: SecurityBlocklistDestinationPlan = plan({
      blocks: [planBlock(1, "35.205.11.131", SecurityBlockAction.Block)],
      held: [held("35.205.11.131", SecurityBlockAction.Challenge)],
    });

    expect(addedValues(result)).toEqual(["35.205.11.131"]);
    expect(result.toRemove).toEqual([
      held("35.205.11.131", SecurityBlockAction.Challenge),
    ]);
  });

  test("the room left is the limit less the blocks it holds; the rest, in the blocks' order, do not fit", () => {
    const result: SecurityBlocklistDestinationPlan = plan({
      blocks: [
        planBlock(1, "35.205.11.131"),
        planBlock(2, "35.205.11.132"),
        planBlock(3, "35.205.11.133"),
        planBlock(4, "35.205.11.134"),
      ],
      held: [held("35.205.11.133")],
      capacity: { limit: 3 },
    });

    expect(addedValues(result)).toEqual(["35.205.11.131", "35.205.11.132"]);
    expect(Array.from(result.overflow)).toEqual([blockId(4).toString()]);
  });

  test("a destination holding more than its limit adds nothing, and removes none of the blocks it holds", () => {
    const result: SecurityBlocklistDestinationPlan = plan({
      blocks: [
        planBlock(1, "35.205.11.131"),
        planBlock(2, "35.205.11.132"),
        planBlock(3, "35.205.11.133"),
      ],
      held: [held("35.205.11.131"), held("35.205.11.132")],
      capacity: { limit: 1 },
    });

    expect(result.toAdd).toEqual([]);
    expect(result.toRemove).toEqual([]);
    expect(Array.from(result.overflow)).toEqual([blockId(3).toString()]);
  });

  test("a block the destination cannot hold is named with why, never added, and its held item is removed", () => {
    const result: SecurityBlocklistDestinationPlan = plan({
      blocks: [
        planBlock(1, "35.205.11.131", SecurityBlockAction.Challenge),
        planBlock(2, "35.205.11.132"),
      ],
      held: [held("35.205.11.131", SecurityBlockAction.Challenge)],
      destination: {
        supports: (entry: {
          action: SecurityBlockAction;
        }): SecurityBlockSupport => {
          return entry.action === SecurityBlockAction.Challenge
            ? { isSupported: false, reason: "It cannot challenge" }
            : { isSupported: true };
        },
      },
    });

    expect(addedValues(result)).toEqual(["35.205.11.132"]);
    expect(result.unsupported.get(blockId(1).toString())).toBe(
      "It cannot challenge",
    );
    expect(result.toRemove).toEqual([
      held("35.205.11.131", SecurityBlockAction.Challenge),
    ]);
  });

  test("a block refused by the provider waits for its retry, and is a candidate again once it is due", () => {
    const row: SecurityBlockEnforcement = new SecurityBlockEnforcement();
    row.state = SecurityBlockEnforcementState.Failed;
    row.retryAt = at(1);

    const rowsByBlock: Map<string, SecurityBlockEnforcement> = new Map([
      [blockId(1).toString(), row],
    ]);
    const blocksToPlan: Array<SecurityBlock> = [planBlock(1, "35.205.11.131")];

    const before: SecurityBlocklistDestinationPlan = plan({
      blocks: blocksToPlan,
      rowsByBlock,
      now: at(0.5),
    });
    expect(before.toAdd).toEqual([]);
    expect(Array.from(before.waiting)).toEqual([blockId(1).toString()]);

    const due: SecurityBlocklistDestinationPlan = plan({
      blocks: blocksToPlan,
      rowsByBlock,
      now: at(1),
    });
    expect(addedValues(due)).toEqual(["35.205.11.131"]);
    expect(due.waiting.size).toBe(0);
  });

  test("a block Pending after an outage is not held back: only a refusal waits", () => {
    const row: SecurityBlockEnforcement = new SecurityBlockEnforcement();
    row.state = SecurityBlockEnforcementState.Pending;
    row.retryAt = at(5);

    const result: SecurityBlocklistDestinationPlan = plan({
      blocks: [planBlock(1, "35.205.11.131")],
      rowsByBlock: new Map([[blockId(1).toString(), row]]),
      now: at(1),
    });

    expect(addedValues(result)).toEqual(["35.205.11.131"]);
  });
});

describe("getHeldItemKey", () => {
  test("keys an item by its action and its value as blocks are written, however the provider wrote it", () => {
    expect(getHeldItemKey("35.205.11.131", SecurityBlockAction.Block)).toBe(
      "Block|35.205.11.131",
    );
    expect(getHeldItemKey("35.205.11.131/32", SecurityBlockAction.Block)).toBe(
      "Block|35.205.11.131",
    );
    expect(
      getHeldItemKey("2001:DB8:0:0:0:0:0:7/128", SecurityBlockAction.Challenge),
    ).toBe("Challenge|2001:db8::7");
    expect(
      getHeldItemKey("::ffff:35.205.11.131", SecurityBlockAction.Block),
    ).toBe("Block|35.205.11.131");
    expect(getHeldItemKey("35.205.11.77/24", SecurityBlockAction.Block)).toBe(
      "Block|35.205.11.0/24",
    );
  });

  test("keys a value that is no address as written, trimmed and lowercased, so it never matches a block", () => {
    expect(getHeldItemKey("  Evil.Example  ", SecurityBlockAction.Block)).toBe(
      "Block|evil.example",
    );
  });
});

describe("getSecurityBlockEntryComment", () => {
  test("names the case and when the block ends, in UTC to the minute", () => {
    const block: SecurityBlock = planBlock(1, "35.205.11.131");
    const securityCase: SecurityCase = new SecurityCase();
    securityCase.caseNumberWithPrefix = "CASE-123";
    block.securityCase = securityCase;
    block.expiresAt = new Date("2026-11-21T10:42:37.000Z");

    expect(getSecurityBlockEntryComment(block)).toBe(
      "OneUptime case CASE-123 until 2026-11-21 10:42 UTC",
    );
  });

  test("names the blocklist for a block made for no case, and says when a block has no end", () => {
    const block: SecurityBlock = planBlock(1, "35.205.11.131");
    block.expiresAt = new Date("2026-12-01T00:00:00.000Z");

    expect(getSecurityBlockEntryComment(block)).toBe(
      "OneUptime blocklist until 2026-12-01 00:00 UTC",
    );

    block.expiresAt = null as unknown as Date;
    expect(getSecurityBlockEntryComment(block)).toBe(
      "OneUptime blocklist until lifted",
    );
  });
});

// ---------- Every machine (#10346) ----------

/*
 * A destination as Microsoft Defender and CrowdStrike are: it enforces on
 * every machine, holds no range, ends what it holds at the end it was given
 * (and says so when read back), and can move that end.
 */
class EveryMachineDestination implements SecurityBlockDestination {
  public readonly key: string = "EveryMachine:1";
  public readonly lockKey: string | undefined = undefined;
  public readonly provider: SecurityBlockDestinationProvider =
    SecurityBlockDestinationProvider.MicrosoftDefender;
  public readonly name: string = "Microsoft Defender";
  public readonly connectionId: ObjectID | null = null;
  public readonly enforcesOnEveryMachine: boolean = true;
  public readonly quarantinesFiles: boolean = true;

  public readonly items: Map<
    string,
    { value: string; action: SecurityBlockAction; expiresAt: Date | null }
  > = new Map();
  public applied: Array<string> = [];
  public updates: Array<{ value: string; expiresAt: Date | null }> = [];
  public updateError: string | null = null;

  public supports(entry: {
    indicatorType: SecurityBlockIndicatorType;
    action: SecurityBlockAction;
    value: string;
  }): SecurityBlockSupport {
    return entry.indicatorType === SecurityBlockIndicatorType.IpRange
      ? { isSupported: false, reason: "it blocks one address at a time" }
      : { isSupported: true };
  }

  public async capacity(): Promise<SecurityBlockCapacity> {
    return { limit: null };
  }

  public async apply(
    entries: Array<SecurityBlockEntry>,
  ): Promise<Array<SecurityBlockWriteResult>> {
    return entries.map((entry: SecurityBlockEntry) => {
      this.applied.push(entry.value);
      this.items.set(`${entry.action}|${entry.value}`, {
        value: entry.value,
        action: entry.action,
        expiresAt: entry.expiresAt,
      });

      return { value: entry.value, action: entry.action, isDone: true };
    });
  }

  public async remove(
    items: Array<SecurityBlockHeldItem>,
  ): Promise<Array<SecurityBlockWriteResult>> {
    return items.map((item: SecurityBlockHeldItem) => {
      this.items.delete(`${item.action}|${item.value}`);
      return { value: item.value, action: item.action, isDone: true };
    });
  }

  public async readBack(): Promise<Array<SecurityBlockHeldItem>> {
    return Array.from(this.items.values()).map(
      (item: {
        value: string;
        action: SecurityBlockAction;
        expiresAt: Date | null;
      }): SecurityBlockHeldItem => {
        return {
          value: item.value,
          action: item.action,
          expiresAt: item.expiresAt,
        };
      },
    );
  }

  public async moveEnds(
    updates: Array<SecurityBlockEndMove>,
  ): Promise<Array<SecurityBlockWriteResult>> {
    return updates.map((update: SecurityBlockEndMove) => {
      if (this.updateError) {
        return {
          value: update.entry.value,
          action: update.entry.action,
          isDone: false,
          error: this.updateError,
        };
      }

      this.updates.push({
        value: update.entry.value,
        expiresAt: update.entry.expiresAt,
      });
      this.items.set(`${update.entry.action}|${update.entry.value}`, {
        value: update.entry.value,
        action: update.entry.action,
        expiresAt: update.entry.expiresAt,
      });

      return {
        value: update.entry.value,
        action: update.entry.action,
        isDone: true,
      };
    });
  }
}

describe("a destination on every machine (#10346)", () => {
  test("never holds an address blocked at the edge alone, and gives it no row", async () => {
    const edge: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    const machines: EveryMachineDestination = new EveryMachineDestination();
    enforceAt(edge, machines);

    addBlock({ index: 1, value: "198.51.100.7" });
    await pass(1);

    expect(stateOf(1, edge)).toBe(SecurityBlockEnforcementState.Applied);
    expect(rowOf(1, machines)).toBeUndefined();
    expect(machines.applied).toEqual([]);
  });

  test("holds an address blocked everywhere, beside the edge", async () => {
    const edge: TestSecurityBlockDestination =
      new TestSecurityBlockDestination();
    const machines: EveryMachineDestination = new EveryMachineDestination();
    enforceAt(edge, machines);

    addBlock({
      index: 1,
      value: "198.51.100.7",
      reach: SecurityBlockReach.Everywhere,
    });
    await pass(1);

    expect(stateOf(1, edge)).toBe(SecurityBlockEnforcementState.Applied);
    expect(stateOf(1, machines)).toBe(SecurityBlockEnforcementState.Applied);
  });

  test("holds a domain, a URL and a file, and says why it cannot hold a range", async () => {
    const machines: EveryMachineDestination = new EveryMachineDestination();
    enforceAt(machines);

    addBlock({ index: 1, value: "Evil.Example." });
    addBlock({ index: 2, value: "https://evil.example/Login" });
    addBlock({ index: 3, value: "44D88612FEA8A8F36DE82E1278ABB02F" });
    addBlock({
      index: 4,
      value: "198.51.100.0/24",
      reach: SecurityBlockReach.Everywhere,
    });
    await pass(1);

    expect(machines.applied).toEqual([
      "evil.example",
      "https://evil.example/Login",
      "44d88612fea8a8f36de82e1278abb02f",
    ]);

    for (const index of [1, 2, 3]) {
      expect(stateOf(index, machines)).toBe(
        SecurityBlockEnforcementState.Applied,
      );
    }

    expect(stateOf(4, machines)).toBe(SecurityBlockEnforcementState.Failed);
    expect(errorOf(4, machines)).toBe(
      "Not applied: it blocks one address at a time",
    );
  });

  test("a held URL its provider wrote in lower case is the block it was given", async () => {
    const machines: EveryMachineDestination = new EveryMachineDestination();
    enforceAt(machines);

    machines.items.set("Block|https://evil.example/login", {
      value: "https://evil.example/login",
      action: SecurityBlockAction.Block,
      expiresAt: at(1 + 24 * 60),
    });
    addBlock({ index: 1, value: "https://evil.example/Login" });
    await pass(1);

    // Held, not added again, nor removed.
    expect(machines.applied).toEqual([]);
    expect(machines.items.size).toBe(1);
    expect(stateOf(1, machines)).toBe(SecurityBlockEnforcementState.Applied);
  });

  test("its blocks' ends are the provider's: a renewed block is renewed there, a block made permanent loses its end", async () => {
    const machines: EveryMachineDestination = new EveryMachineDestination();
    enforceAt(machines);

    addBlock({ index: 1, value: "evil.example" });
    addBlock({ index: 2, value: "bad.example" });
    await pass(1);

    expect(machines.updates).toEqual([]);

    const renewed: Date = at(7 * 24 * 60);
    blocks.get(blockId(1).toString())!.expiresAt = renewed;
    blocks.get(blockId(2).toString())!.expiresAt = null as unknown as Date;
    await pass(2);

    expect(machines.updates).toEqual([
      { value: "evil.example", expiresAt: renewed },
      { value: "bad.example", expiresAt: null },
    ]);
    expect(stateOf(1, machines)).toBe(SecurityBlockEnforcementState.Applied);
    expect(errorOf(1, machines)).toBeNull();

    // Read back with the new ends: nothing to move on the next pass.
    await pass(3);

    expect(machines.updates.length).toBe(2);
  });

  test("an end within a minute of the block's is left alone", async () => {
    const machines: EveryMachineDestination = new EveryMachineDestination();
    enforceAt(machines);

    const block: SecurityBlock = addBlock({ index: 1, value: "evil.example" });
    await pass(1);

    machines.items.get("Block|evil.example")!.expiresAt = new Date(
      new Date(block.expiresAt!).getTime() + 59 * 1000,
    );
    await pass(2);

    expect(machines.updates).toEqual([]);
  });

  test("an end the provider would not move is said on the row, which still holds", async () => {
    const machines: EveryMachineDestination = new EveryMachineDestination();
    enforceAt(machines);

    addBlock({ index: 1, value: "evil.example" });
    await pass(1);

    machines.updateError = "HTTP 500";
    blocks.get(blockId(1).toString())!.expiresAt = at(7 * 24 * 60);
    await pass(2);

    expect(stateOf(1, machines)).toBe(SecurityBlockEnforcementState.Applied);
    expect(errorOf(1, machines)).toBe(
      "Its end at Microsoft Defender was not moved: HTTP 500",
    );

    machines.updateError = null;
    await pass(3);

    expect(errorOf(1, machines)).toBeNull();
  });

  test("a destination that cannot move an end is never asked to", () => {
    const block: SecurityBlock = planBlock(1, "evil.example");
    const plan: SecurityBlocklistDestinationPlan =
      planSecurityBlocklistDestination({
        destination: {
          supports: (): SecurityBlockSupport => {
            return { isSupported: true };
          },
        },
        blocks: [block],
        rowsByBlock: new Map(),
        held: [
          {
            value: "evil.example",
            action: SecurityBlockAction.Block,
            expiresAt: new Date(0),
          },
        ],
        capacity: { limit: null },
        now: NOW,
      });

    expect(plan.toMoveEnd).toEqual([]);
  });

  test("an end the provider does not say is never moved", () => {
    const destination: EveryMachineDestination = new EveryMachineDestination();
    const plan: SecurityBlocklistDestinationPlan =
      planSecurityBlocklistDestination({
        destination,
        blocks: [planBlock(1, "evil.example")],
        rowsByBlock: new Map(),
        held: [{ value: "evil.example", action: SecurityBlockAction.Block }],
        capacity: { limit: null },
        now: NOW,
      });

    expect(plan.toMoveEnd).toEqual([]);
    expect(plan.toAdd).toEqual([]);
  });

  test("a case hears its block made on every machine, and its steps are checked at once", async () => {
    const machines: EveryMachineDestination = new EveryMachineDestination();
    enforceAt(machines);

    addBlock({ index: 1, value: "evil.example", hasCase: true });
    await pass(1);

    expect(linesSaying("is enforced at Microsoft Defender").length).toBe(1);
    expect(checkRequests).toEqual([
      { projectId: PROJECT_ID, securityCaseId: CASE_ID },
    ]);
  });
});

describe("getHeldItemKey, for every kind of value (#10346)", () => {
  test("a value as blocks write it, without case", () => {
    expect(getHeldItemKey("Evil.Example.", SecurityBlockAction.Block)).toBe(
      "Block|evil.example",
    );
    expect(
      getHeldItemKey("HTTPS://Evil.Example/Login", SecurityBlockAction.Block),
    ).toBe(
      getHeldItemKey("https://evil.example/login", SecurityBlockAction.Block),
    );
    expect(
      getHeldItemKey(
        "44D88612FEA8A8F36DE82E1278ABB02F",
        SecurityBlockAction.BlockAndQuarantine,
      ),
    ).toBe("BlockAndQuarantine|44d88612fea8a8f36de82e1278abb02f");
  });
});

/*
 * A provider whose lists are replaced whole - an AWS WAF IP set (#10344),
 * and as they come an Azure WAF custom rule or a Cloud Armor rule - takes a
 * pass's removals and additions in one call (update), so each list is
 * written once a pass however many blocks ended and began in it.
 */
describe("a destination that takes a pass's changes in one call", () => {
  test("is given what ended and what began together, and its rows are written as remove and apply would write them", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({ batchesWrites: true });
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });

    await pass(1);

    expect(destination.countCalls("update")).toBe(1);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Applied);

    setState(1, SecurityBlockState.Lifted);
    addBlock({ index: 2, value: "35.205.11.132" });

    await pass(2);

    expect(
      destination.calls
        .filter((made: { call: string }): boolean => {
          return made.call === "update";
        })
        .map((made: { values: Array<string> }): Array<string> => {
          return made.values;
        }),
    ).toEqual([["+35.205.11.131"], ["-35.205.11.131", "+35.205.11.132"]]);
    // Never the two calls of a destination that writes item by item.
    expect(destination.countCalls("apply")).toBe(0);
    expect(destination.countCalls("remove")).toBe(0);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Removed);
    expect(stateOf(2, destination)).toBe(SecurityBlockEnforcementState.Applied);
    expect(destination.getOneUptimeValues()).toEqual(["35.205.11.132"]);
  });

  test("a pass with nothing to change does not call it", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({ batchesWrites: true });
    enforceAt(destination);
    addBlock({ index: 1, value: "35.205.11.131" });

    await pass(1);
    await pass(2);

    expect(destination.countCalls("update")).toBe(1);
    expect(destination.countCalls("readBack")).toBeGreaterThanOrEqual(3);
  });

  test("one that fails is the destination failing: each row says so, and waits its retry", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({ batchesWrites: true });
    enforceAt(destination);
    destination.failNextCalls("update", 1, "The provider is down.");
    addBlock({ index: 1, value: "35.205.11.131" });

    const result: SecurityBlocklistPassResult = await pass(1);

    expect(result.failed).toBe(1);
    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Pending);
    expect(errorOf(1, destination)).toBe(
      "Could not write to Test destination: The provider is down.",
    );
    expect(retryAtOf(1, destination)).toEqual(
      new Date(at(1).getTime() + SECURITY_BLOCKLIST_FIRST_RETRY_IN_MS),
    );
  });

  test("an entry it turns down says why, as one apply turned down would", async () => {
    const destination: TestSecurityBlockDestination =
      new TestSecurityBlockDestination({ batchesWrites: true });
    enforceAt(destination);
    destination.refuseValue("35.205.11.131", "the list is locked");
    addBlock({ index: 1, value: "35.205.11.131" });

    await pass(1);

    expect(stateOf(1, destination)).toBe(SecurityBlockEnforcementState.Failed);
    expect(errorOf(1, destination)).toBe("Not applied: the list is locked");
  });
});

describe("the destinations a project has in production", () => {
  test("are Cloudflare's lists and rules (#10343), AWS WAF's web ACLs (#10344), Azure WAF policies (#10348), Cloud Armor policies (#10349), the blocklist feeds (#10345), Microsoft Defender's and CrowdStrike Falcon's connections (#10346), CrowdSec's (#11158), and never the test destination", () => {
    SecurityBlockDestinations.resetSourcesForTests();

    expect(SecurityBlockDestinations.hasSources()).toBe(true);
    expect(
      SecurityBlockDestinations.getSources().map(
        (source: SecurityBlockDestinationSource): string => {
          return source.provider;
        },
      ),
    ).toEqual([
      SecurityBlockDestinationProvider.Cloudflare,
      SecurityBlockDestinationProvider.AwsWaf,
      SecurityBlockDestinationProvider.AzureWaf,
      SecurityBlockDestinationProvider.CloudArmor,
      SecurityBlockDestinationProvider.Feed,
      SecurityBlockDestinationProvider.MicrosoftDefender,
      SecurityBlockDestinationProvider.CrowdStrike,
      SecurityBlockDestinationProvider.CrowdSec,
    ]);
  });
});

describe("a challenge where a destination cannot challenge (#10350)", () => {
  function policyChallenge(index: number, value: string): SecurityBlock {
    const block: SecurityBlock = addBlock({
      index,
      value,
      action: SecurityBlockAction.Challenge,
    });
    block.source = SecurityBlockSource.AutomaticResponse;
    block.challengeFallsBackToBlock = true;
    return block;
  }

  test("an automatic response policy's is held there as a block, for the same time", async () => {
    const edge: TestSecurityBlockDestination = new TestSecurityBlockDestination(
      { key: "Test:edge", name: "Cloudflare", canChallenge: true },
    );
    const feed: TestSecurityBlockDestination = new TestSecurityBlockDestination(
      { key: "Test:feed", name: "Palo Alto feed", canChallenge: false },
    );
    enforceAt(edge, feed);
    policyChallenge(1, "35.205.11.131");

    await pass(2);

    expect(edge.getOneUptimeValues(SecurityBlockAction.Challenge)).toEqual([
      "35.205.11.131",
    ]);
    expect(feed.getOneUptimeValues(SecurityBlockAction.Block)).toEqual([
      "35.205.11.131",
    ]);
    expect(feed.getOneUptimeValues(SecurityBlockAction.Challenge)).toEqual([]);
    expect(stateOf(1, edge)).toBe(SecurityBlockEnforcementState.Applied);
    expect(stateOf(1, feed)).toBe(SecurityBlockEnforcementState.Applied);

    // Read back as the block it is there, a second pass changes nothing.
    await pass(3);

    expect(feed.getOneUptimeValues(SecurityBlockAction.Block)).toEqual([
      "35.205.11.131",
    ]);
    expect(stateOf(1, feed)).toBe(SecurityBlockEnforcementState.Applied);
  });

  test("once it ends, the block it was held as is taken away", async () => {
    const feed: TestSecurityBlockDestination = new TestSecurityBlockDestination(
      { key: "Test:feed", name: "Palo Alto feed", canChallenge: false },
    );
    enforceAt(feed);
    policyChallenge(1, "35.205.11.131");

    await pass(2);
    setState(1, SecurityBlockState.Lifted);
    await pass(3);

    expect(feed.getOneUptimeValues()).toEqual([]);
    expect(stateOf(1, feed)).toBe(SecurityBlockEnforcementState.Removed);
  });

  test("a person's challenge is never turned into a block behind their back: it is not applied there, saying why", async () => {
    const feed: TestSecurityBlockDestination = new TestSecurityBlockDestination(
      { key: "Test:feed", name: "Palo Alto feed", canChallenge: false },
    );
    enforceAt(feed);
    addBlock({
      index: 1,
      value: "35.205.11.131",
      action: SecurityBlockAction.Challenge,
    });

    await pass(2);

    expect(feed.getOneUptimeValues()).toEqual([]);
    expect(stateOf(1, feed)).toBe(SecurityBlockEnforcementState.Failed);
    expect(errorOf(1, feed)).toBe(
      "Not applied: Palo Alto feed cannot challenge",
    );
  });

  test("the plan asks each destination for the action it holds", () => {
    const block: SecurityBlock = policyChallenge(1, "35.205.11.131");
    const plan: SecurityBlocklistDestinationPlan =
      planSecurityBlocklistDestination({
        destination: new TestSecurityBlockDestination({ canChallenge: false }),
        blocks: [block],
        rowsByBlock: new Map(),
        held: [],
        capacity: { limit: null },
        now: NOW,
      });

    expect(
      plan.toAdd.map((entry: SecurityBlockEntry) => {
        return entry.action;
      }),
    ).toEqual([SecurityBlockAction.Block]);
    expect(plan.unsupported.size).toBe(0);
  });
});

describe("a block whose address became protected after it was made (#10640)", () => {
  let withheld: Array<string>;
  let isReadable: boolean;
  // What protects a withheld value, when it is not the value itself: a range holds a host.
  let protectedValues: Map<string, string>;

  beforeEach(() => {
    withheld = [];
    isReadable = true;
    protectedValues = new Map();
    jest
      .spyOn(SecurityBlocklistFeedProtection, "check")
      .mockImplementation(
        async (data: {
          entries: ReadonlyArray<SecurityBlocklistFeedEntry>;
        }): Promise<SecurityBlocklistFeedProtectionCheck> => {
          if (!isReadable) {
            return { isReadable: false, served: [], withheld: [] };
          }

          return {
            isReadable: true,
            served: data.entries.filter((entry: SecurityBlocklistFeedEntry) => {
              return !withheld.includes(entry.value);
            }),
            withheld: data.entries
              .filter((entry: SecurityBlocklistFeedEntry) => {
                return withheld.includes(entry.value);
              })
              .map((entry: SecurityBlocklistFeedEntry) => {
                return {
                  entry,
                  protection: {
                    source: SecurityProtectedAddressSource.Host,
                    protectedValue:
                      protectedValues.get(entry.value) || entry.value,
                    name: "web-3",
                  },
                };
              }),
          };
        },
      );
  });

  test("is held back everywhere: taken off where it is held, its row and its case saying why, never naming the record", async () => {
    const edge: TestSecurityBlockDestination = new TestSecurityBlockDestination(
      { key: "Test:edge", name: "Cloudflare" },
    );
    enforceAt(edge);
    addBlock({ index: 1, value: "35.205.11.131", hasCase: true });
    addBlock({ index: 2, value: "35.205.11.132", hasCase: true });

    await pass(2);
    expect(edge.getOneUptimeValues().sort()).toEqual([
      "35.205.11.131",
      "35.205.11.132",
    ]);

    // A host comes up on the first address.
    withheld = ["35.205.11.131"];
    await pass(3);

    expect(edge.getOneUptimeValues()).toEqual(["35.205.11.132"]);
    expect(stateOf(1, edge)).toBe(SecurityBlockEnforcementState.Failed);
    expect(errorOf(1, edge)).toBe(
      "Held back: 35.205.11.131 is protected now, so OneUptime took the block off. 35.205.11.131 is one of your project's own addresses.",
    );
    expect(errorOf(1, edge)).not.toContain("web-3");
    expect(stateOf(2, edge)).toBe(SecurityBlockEnforcementState.Applied);
    expect(
      linesSaying("is not enforced at Cloudflare. Held back"),
    ).toHaveLength(1);

    // Said once: a pass that finds the same changes nothing.
    await pass(4);
    expect(linesSaying("Held back")).toHaveLength(1);
  });

  test("stays held back while what the project protects cannot be read, and nothing new is", async () => {
    const edge: TestSecurityBlockDestination = new TestSecurityBlockDestination(
      { key: "Test:edge", name: "Cloudflare" },
    );
    enforceAt(edge);
    addBlock({ index: 1, value: "35.205.11.131" });
    addBlock({ index: 2, value: "35.205.11.132" });

    withheld = ["35.205.11.131"];
    await pass(2);
    expect(edge.getOneUptimeValues()).toEqual(["35.205.11.132"]);

    isReadable = false;
    await pass(3);

    expect(edge.getOneUptimeValues()).toEqual(["35.205.11.132"]);
    expect(errorOf(1, edge)).toContain("Held back: ");
    expect(stateOf(2, edge)).toBe(SecurityBlockEnforcementState.Applied);
  });

  test("is held again once the address is no longer protected", async () => {
    const edge: TestSecurityBlockDestination = new TestSecurityBlockDestination(
      { key: "Test:edge", name: "Cloudflare" },
    );
    enforceAt(edge);
    addBlock({ index: 1, value: "35.205.11.131" });

    withheld = ["35.205.11.131"];
    await pass(2);
    expect(edge.getOneUptimeValues()).toEqual([]);

    withheld = [];
    await pass(3);

    expect(edge.getOneUptimeValues()).toEqual(["35.205.11.131"]);
    expect(stateOf(1, edge)).toBe(SecurityBlockEnforcementState.Applied);
    expect(errorOf(1, edge)).toBeNull();
  });

  // #12162: a pass of what is due reads a destination at once when a block's row no longer says what holds.
  test("a pass of what is due takes it off as soon as it is protected, and puts it back as soon as it is not, its destination confirmed a minute before", async () => {
    const edge: TestSecurityBlockDestination = new TestSecurityBlockDestination(
      { key: "Test:edge", name: "Cloudflare" },
    );
    enforceAt(edge);
    addBlock({ index: 1, value: "35.205.11.131" });
    await pass(2);
    expect(edge.getOneUptimeValues()).toEqual(["35.205.11.131"]);

    withheld = ["35.205.11.131"];
    await duePass(3);

    expect(edge.getOneUptimeValues()).toEqual([]);
    expect(errorOf(1, edge)).toContain("Held back: ");

    // Held back, and saying so: nothing is due.
    const calls: number = edge.calls.length;
    await duePass(4);
    expect(edge.calls.length).toBe(calls);

    withheld = [];
    await duePass(5);

    expect(edge.getOneUptimeValues()).toEqual(["35.205.11.131"]);
    expect(stateOf(1, edge)).toBe(SecurityBlockEnforcementState.Applied);
  });

  test("while what the project protects cannot be read, a pass of what is due does not read a destination for it", async () => {
    const edge: TestSecurityBlockDestination = new TestSecurityBlockDestination(
      { key: "Test:edge", name: "Cloudflare" },
    );
    enforceAt(edge);
    addBlock({ index: 1, value: "35.205.11.131" });
    withheld = ["35.205.11.131"];
    await pass(2);
    expect(errorOf(1, edge)).toContain("Held back: ");

    isReadable = false;
    const calls: number = edge.calls.length;
    await duePass(3);

    expect(edge.calls.length).toBe(calls);
  });

  test("names the block by id, one active block a value", () => {
    const one: SecurityBlock = addBlock({ index: 1, value: "35.205.11.131" });

    expect(
      findSecurityBlocksHeldBack({
        blocks: [one],
        check: { isReadable: false, withheld: [] },
      }),
    ).toBeNull();
    expect(toSecurityBlockProtectionEntries([one, one])).toHaveLength(1);
    expect(
      describeSecurityBlockHeldBack({
        value: "35.205.11.0/24",
        protection: {
          source: SecurityProtectedAddressSource.Edge,
          protectedValue: "35.205.11.0/24",
          name: "Cloudflare",
        },
      }),
    ).toContain("Cloudflare");
  });

  /*
   * #10804: a held-back row says why in the reader's language. Its
   * English text stays as it was - the column, the logs and the case's
   * timeline read it - and beside it the row keeps the same as a reason
   * the Dashboard words (errorReason), as a destination's own reasons are
   * kept (#10629).
   */
  describe("its row says why in the reader's language (#10804)", () => {
    const germanLocale: Record<string, unknown> = JSON.parse(
      fs.readFileSync(
        path.resolve(
          __dirname,
          "../../../../../App/FeatureSet/Dashboard/src/Locales/de.json",
        ),
        "utf8",
      ),
    ) as Record<string, unknown>;
    const german: Translator = createTranslator(
      (text: string): string | undefined => {
        const wording: unknown = germanLocale[text];

        return typeof wording === "string" ? wording : undefined;
      },
      "de",
    );

    // The German Dashboard's wording of a key: a locale that lacks it fails here first.
    function germanWording(key: string): string {
      const wording: unknown = germanLocale[key];

      expect({ key, worded: typeof wording === "string" }).toEqual({
        key,
        worded: true,
      });

      return wording as string;
    }

    function fillByHand(
      template: string,
      values: Record<string, string>,
    ): string {
      let text: string = template;

      for (const [key, value] of Object.entries(values)) {
        text = text.split(`{{${key}}}`).join(value);
      }

      return text;
    }

    function reasonOf(
      index: number,
      destination: SecurityBlockDestination,
    ): SecurityBlockReason | null {
      return readSecurityBlockReason(rowOf(index, destination)?.errorReason);
    }

    test("a held-back row keeps why as a reason, read in German as the chip beside it is, its English unchanged", async () => {
      const edge: TestSecurityBlockDestination =
        new TestSecurityBlockDestination({
          key: "Test:edge",
          name: "Cloudflare",
        });
      enforceAt(edge);
      addBlock({ index: 1, value: "35.205.11.131", hasCase: true });

      await pass(2);
      withheld = ["35.205.11.131"];
      await pass(3);

      const reason: SecurityBlockReason | null = reasonOf(1, edge);

      expect(reason).not.toBeNull();
      expect(isSecurityBlockHeldBackReason(reason)).toBe(true);
      expect(reason!.template).toBe(SECURITY_BLOCK_REASON_FRAMES.heldBack);
      expect(errorOf(1, edge)).toBe(
        "Held back: 35.205.11.131 is protected now, so OneUptime took the block off. 35.205.11.131 is one of your project's own addresses.",
      );
      expect(fillSecurityBlockReason(reason!)).toBe(errorOf(1, edge));
      expect(wordSecurityBlockReason(reason!, german)).toBe(
        fillByHand(germanWording(SECURITY_BLOCK_REASON_FRAMES.heldBack), {
          value: "35.205.11.131",
          protection: fillByHand(
            germanWording(SECURITY_PROTECTED_OWN_ADDRESS),
            { address: "35.205.11.131" },
          ),
        }),
      );
      // German, not English: the frame and what protects the address alike.
      expect(wordSecurityBlockReason(reason!, german)).not.toContain(
        "is protected now",
      );
      expect(wordSecurityBlockReason(reason!, german)).not.toContain(
        "one of your project's own addresses",
      );
      // The record that protects it is never named, in any language.
      expect(JSON.stringify(rowOf(1, edge)?.errorReason)).not.toContain(
        "web-3",
      );
      // The case hears it once, in English, as before.
      expect(
        linesSaying("is not enforced at Cloudflare. Held back"),
      ).toHaveLength(1);
    });

    test("a range that holds a protected address says how they meet, in the reader's language too", async () => {
      const edge: TestSecurityBlockDestination =
        new TestSecurityBlockDestination({
          key: "Test:edge",
          name: "Cloudflare",
        });
      enforceAt(edge);
      addBlock({ index: 1, value: "35.205.11.0/24" });

      // A host comes up on an address the range holds.
      withheld = ["35.205.11.0/24"];
      protectedValues.set("35.205.11.0/24", "35.205.11.131");
      await pass(2);

      const reason: SecurityBlockReason | null = reasonOf(1, edge);

      expect(reason?.template).toBe(
        SECURITY_BLOCK_REASON_FRAMES.heldBackOverlapping,
      );
      expect(errorOf(1, edge)).toBe(
        "Held back: 35.205.11.0/24 is protected now, so OneUptime took the block off. 35.205.11.0/24 holds 35.205.11.131. 35.205.11.131 is one of your project's own addresses.",
      );

      const worded: string = wordSecurityBlockReason(reason!, german);

      expect(worded).toContain("35.205.11.0/24");
      expect(worded).toContain("35.205.11.131");
      expect(worded).not.toContain("holds 35.205.11.131");
      expect(worded).not.toContain("is protected now");
      expect(edge.getOneUptimeValues()).toEqual([]);
    });

    test("stays worded while what the project protects cannot be read: the row keeps the reason it had", async () => {
      const edge: TestSecurityBlockDestination =
        new TestSecurityBlockDestination({
          key: "Test:edge",
          name: "Cloudflare",
        });
      enforceAt(edge);
      addBlock({ index: 1, value: "35.205.11.131" });

      withheld = ["35.205.11.131"];
      await pass(2);
      const before: SecurityBlockReason | null = reasonOf(1, edge);
      const writes: number = rowWrites.length;

      isReadable = false;
      await pass(3);

      expect(reasonOf(1, edge)).toEqual(before);
      expect(isSecurityBlockHeldBackReason(reasonOf(1, edge))).toBe(true);
      expect(errorOf(1, edge)).toContain("Held back: ");
      // Nothing it says changed, so nothing was written.
      expect(
        rowWrites.slice(writes).filter((write: { data: JSONObject }) => {
          return (
            write.data["errorReason"] !== undefined ||
            write.data["error"] !== undefined
          );
        }),
      ).toEqual([]);
    });

    test("a row held back before rows kept a reason gets one on the next pass that can read, its English and its case left as they were", async () => {
      const edge: TestSecurityBlockDestination =
        new TestSecurityBlockDestination({
          key: "Test:edge",
          name: "Cloudflare",
        });
      enforceAt(edge);
      addBlock({ index: 1, value: "35.205.11.131", hasCase: true });

      withheld = ["35.205.11.131"];
      await pass(2);

      // As an earlier version left it: the English, and no reason.
      const row: SecurityBlockEnforcement = rowOf(1, edge)!;
      const english: string = row.error!;
      delete row.errorReason;
      const lines: number = timelineLines().length;

      // Unreadable: kept as it is, English only.
      isReadable = false;
      await pass(3);
      expect(reasonOf(1, edge)).toBeNull();
      expect(errorOf(1, edge)).toBe(english);

      // Readable again: the reason is written, nothing else changes.
      isReadable = true;
      await pass(4);
      expect(isSecurityBlockHeldBackReason(reasonOf(1, edge))).toBe(true);
      expect(fillSecurityBlockReason(reasonOf(1, edge)!)).toBe(english);
      expect(errorOf(1, edge)).toBe(english);
      expect(stateOf(1, edge)).toBe(SecurityBlockEnforcementState.Failed);
      expect(timelineLines()).toHaveLength(lines);
    });

    test("is held again once the address is no longer protected, its reason gone with its error", async () => {
      const edge: TestSecurityBlockDestination =
        new TestSecurityBlockDestination({
          key: "Test:edge",
          name: "Cloudflare",
        });
      enforceAt(edge);
      addBlock({ index: 1, value: "35.205.11.131" });

      withheld = ["35.205.11.131"];
      await pass(2);
      expect(reasonOf(1, edge)).not.toBeNull();

      withheld = [];
      await pass(3);

      expect(stateOf(1, edge)).toBe(SecurityBlockEnforcementState.Applied);
      expect(rowOf(1, edge)?.errorReason || null).toBeNull();
      expect(errorOf(1, edge)).toBeNull();
    });

    test("the finder hands each block the reason and its English, the same sentence twice", () => {
      const one: SecurityBlock = addBlock({
        index: 1,
        value: "35.205.11.131",
      });
      const two: SecurityBlock = addBlock({
        index: 2,
        value: "35.205.11.132",
      });

      const found: Map<string, SecurityBlockHeldBack> | null =
        findSecurityBlocksHeldBack({
          blocks: [one, two],
          check: {
            isReadable: true,
            withheld: [
              {
                entry: { value: "35.205.11.131", family: 4 } as never,
                protection: {
                  source: SecurityProtectedAddressSource.Edge,
                  protectedValue: "35.205.11.131",
                  name: "Cloudflare",
                },
              },
            ],
          },
        });

      expect(found).not.toBeNull();
      expect(Array.from(found!.keys())).toEqual([one.id!.toString()]);

      const heldBack: SecurityBlockHeldBack = found!.get(one.id!.toString())!;

      expect(heldBack.error).toBe(fillSecurityBlockReason(heldBack.reason!));
      expect(heldBack.error).toBe(
        "Held back: 35.205.11.131 is protected now, so OneUptime took the block off. 35.205.11.131 is one of Cloudflare's addresses, and Cloudflare is in front of your app: blocking it would take your site down.",
      );
      // An edge is no record of the project's: it is named.
      expect(
        getSecurityBlockHeldBackReason({
          value: "35.205.11.131",
          protection: {
            source: SecurityProtectedAddressSource.Edge,
            protectedValue: "35.205.11.131",
            name: "Cloudflare",
          },
        }),
      ).toEqual(heldBack.reason);
    });
  });
});

/*
 * THE BLOCKLIST IN CROWDSEC (#11158), through the real reconciler: the
 * CrowdSec destination over HTTP to a Local API that answers as CrowdSec
 * v1.8.2 does (FakeCrowdSecLapi), its clock the pass's. A block is a ban
 * until its end, a block until lifted a ban renewed before it lapses, a
 * lifted block's ban ended, a ban LAPI lost put back - and LAPI down
 * changes what LAPI holds in nothing, while the rows say why.
 */
describe("the blocklist in CrowdSec (#11158)", () => {
  const MACHINE: string = "oneuptime";
  const PASSWORD: string = "Rv8n2Qw7xKp4Lm9ZtY3sB6dF";
  const CONNECTION_ID: ObjectID = new ObjectID(
    "cccccccc-cccc-4ccc-8ccc-000000000001",
  );

  let lapi: FakeCrowdSecLapi;
  let crowdsec: CrowdSecBlockDestination;
  let clock: Date;

  // A pass at a minute, with LAPI's clock and the destination's at that minute.
  async function passAt(minutes: number): Promise<SecurityBlocklistPassResult> {
    clock = at(minutes);
    lapi.setNow(clock);
    return await pass(minutes);
  }

  function bans(): Array<FakeLapiDecision & { alert: FakeLapiAlert }> {
    return lapi
      .activeDecisions()
      .filter((decision: FakeLapiDecision): boolean => {
        return decision.scenario === CROWDSEC_ONEUPTIME_SCENARIO;
      });
  }

  function bannedValues(): Array<string> {
    return bans()
      .map((decision: FakeLapiDecision): string => {
        return decision.value;
      })
      .sort();
  }

  beforeEach(async () => {
    clock = NOW;
    lapi = new FakeCrowdSecLapi();
    lapi.setNow(clock);
    lapi.addMachine(MACHINE, { password: PASSWORD });
    const url: string = await lapi.start();

    crowdsec = new CrowdSecBlockDestination({
      connectionId: CONNECTION_ID,
      name: "CrowdSec",
      client: new CrowdSecLapiClient({
        lapiUrl: url,
        machineId: MACHINE,
        password: PASSWORD,
        transport: loopbackTransport,
      }),
      now: (): Date => {
        return clock;
      },
    });

    enforceAt(crowdsec);

    jest
      .spyOn(SecurityBlocklistFeedProtection, "check")
      .mockImplementation(
        async (data: {
          entries: ReadonlyArray<SecurityBlocklistFeedEntry>;
        }): Promise<SecurityBlocklistFeedProtectionCheck> => {
          return { isReadable: true, served: [...data.entries], withheld: [] };
        },
      );
  });

  afterEach(async () => {
    await lapi.stop();
  });

  test("a block is a ban until its end, Applied once LAPI is read back holding it, and its case hears it once", async () => {
    const block: SecurityBlock = addBlock({
      index: 1,
      value: "35.205.11.131",
      hasCase: true,
    });

    await passAt(2);

    expect(bannedValues()).toEqual(["35.205.11.131"]);
    expect(bans()[0]?.until.toISOString()).toBe(
      new Date(block.expiresAt!).toISOString(),
    );
    expect(bans()[0]?.origin).toBe("cscli");
    expect(stateOf(1, crowdsec)).toBe(SecurityBlockEnforcementState.Applied);
    expect(errorOf(1, crowdsec)).toBeNull();
    expect(bans()[0]?.alert.message).toBe(
      "OneUptime case CASE-42 until 2026-11-21 10:43 UTC",
    );

    await passAt(3);
    expect(bannedValues()).toEqual(["35.205.11.131"]);
    expect(linesSaying("enforced at CrowdSec")).toHaveLength(1);
  });

  test("a lifted block's ban is ended at once, and a person's ban of the same address is left alone", async () => {
    lapi.addDecisionAlert({
      machineId: "localhost",
      scenario: "manual 'ban' from 'localhost'",
      origin: "cscli",
      value: "35.205.11.131",
      durationInMs: 2 * DAY,
    });
    addBlock({ index: 1, value: "35.205.11.131" });
    addBlock({ index: 2, value: "35.205.11.132" });

    await passAt(2);
    expect(bannedValues()).toEqual(["35.205.11.131", "35.205.11.132"]);

    setState(1, SecurityBlockState.Lifted);
    await passAt(3);

    expect(bannedValues()).toEqual(["35.205.11.132"]);
    expect(stateOf(1, crowdsec)).toBe(SecurityBlockEnforcementState.Removed);
    // The person's own ban stands.
    expect(
      lapi.activeDecisions().filter((decision: FakeLapiDecision) => {
        return decision.value === "35.205.11.131";
      }),
    ).toHaveLength(1);
  });

  test("a block until lifted is a week's ban, renewed with three days left, and never a moment unbanned", async () => {
    addBlock({ index: 1, value: "35.205.11.131", expiresAt: null });

    await passAt(2);
    const first: FakeLapiDecision = bans()[0]!;
    expect(first.until.getTime()).toBe(
      at(2).getTime() + CROWDSEC_UNTIL_LIFTED_IN_MS,
    );

    // A day on, nothing to do: it reads as never ending.
    await passAt(2 + 24 * 60);
    expect(
      bans().map((decision: FakeLapiDecision) => {
        return decision.id;
      }),
    ).toEqual([first.id]);

    // With three days left, renewed: the new ban first, the old one ended after it.
    const renewAt: number =
      2 +
      (CROWDSEC_UNTIL_LIFTED_IN_MS - CROWDSEC_RENEW_WHEN_LEFT_IN_MS) / MINUTE;
    await passAt(renewAt);

    expect(bans()).toHaveLength(1);
    expect(bans()[0]?.id).not.toBe(first.id);
    expect(bans()[0]?.until.getTime()).toBe(
      at(renewAt).getTime() + CROWDSEC_UNTIL_LIFTED_IN_MS,
    );
    expect(stateOf(1, crowdsec)).toBe(SecurityBlockEnforcementState.Applied);
  });

  test("a block extended is a ban extended", async () => {
    const block: SecurityBlock = addBlock({ index: 1, value: "35.205.11.131" });

    await passAt(2);
    const extended: Date = new Date(at(2).getTime() + 30 * DAY);
    blocks.get(block.id!.toString())!.expiresAt = extended;

    await passAt(3);

    expect(bans()).toHaveLength(1);
    expect(bans()[0]?.until.toISOString()).toBe(extended.toISOString());
  });

  test("LAPI down: bans already made stay in force, rows keep their state and say why, new blocks wait - and are banned once it is back", async () => {
    addBlock({ index: 1, value: "35.205.11.131" });
    await passAt(2);
    expect(stateOf(1, crowdsec)).toBe(SecurityBlockEnforcementState.Applied);

    lapi.failEveryRequestWith = 502;
    addBlock({ index: 2, value: "35.205.11.132" });
    const failed: SecurityBlocklistPassResult = await passAt(3);

    expect(failed.failed).toBe(1);
    expect(stateOf(1, crowdsec)).toBe(SecurityBlockEnforcementState.Applied);
    expect(stateOf(2, crowdsec)).toBe(SecurityBlockEnforcementState.Pending);
    expect(errorOf(2, crowdsec)).toContain(
      "CrowdSec is not ready to hold blocks: CrowdSec Local API login failed (HTTP 502)",
    );
    expect(retryAtOf(2, crowdsec)?.getTime()).toBe(
      at(3).getTime() + SECURITY_BLOCKLIST_FIRST_RETRY_IN_MS,
    );
    // What LAPI holds is untouched: the first ban still in force there.
    lapi.failEveryRequestWith = null;
    expect(bannedValues()).toEqual(["35.205.11.131"]);

    await passAt(5);
    expect(bannedValues()).toEqual(["35.205.11.131", "35.205.11.132"]);
    expect(stateOf(2, crowdsec)).toBe(SecurityBlockEnforcementState.Applied);
    expect(errorOf(2, crowdsec)).toBeNull();
  });

  test("a ban deleted in CrowdSec, or flushed by a LAPI before 1.8, is put back on the next pass", async () => {
    addBlock({ index: 1, value: "35.205.11.131" });
    await passAt(2);

    // `cscli decisions delete --scenario oneuptime/blocklist`: the decision ended by hand.
    bans()[0]!.alert.decisions[0]!.until = at(3);
    await passAt(4);
    expect(bannedValues()).toEqual(["35.205.11.131"]);

    // LAPI's flush before 1.8 deleted old alerts, decisions and all.
    expect(lapi.flushOlderThan(0)).toBeGreaterThan(0);
    expect(bannedValues()).toEqual([]);
    await passAt(5);
    expect(bannedValues()).toEqual(["35.205.11.131"]);
    expect(stateOf(1, crowdsec)).toBe(SecurityBlockEnforcementState.Applied);
  });

  test("an address one of CrowdSec's allowlists holds is never banned there, says which, and a ban already made is taken off", async () => {
    addBlock({ index: 1, value: "35.205.11.131", hasCase: true });
    addBlock({ index: 2, value: "35.205.11.132" });
    await passAt(2);
    expect(bannedValues()).toEqual(["35.205.11.131", "35.205.11.132"]);

    lapi.allowlists = [{ name: "office", items: [{ value: "35.205.11.131" }] }];
    await passAt(3);

    expect(bannedValues()).toEqual(["35.205.11.132"]);
    expect(stateOf(1, crowdsec)).toBe(SecurityBlockEnforcementState.Failed);
    expect(errorOf(1, crowdsec)).toBe(
      `Not applied: ${getCrowdSecAllowlistReason({ value: "35.205.11.131", allowlist: "office" })}`,
    );
    expect(
      linesSaying("CrowdSec's allowlist office holds 35.205.11.131"),
    ).toHaveLength(1);
  });

  test("a challenge CrowdSec cannot hold - its connection's Challenge with a captcha off - says why, and an automatic response's challenge is banned there", async () => {
    addBlock({
      index: 1,
      value: "35.205.11.131",
      action: SecurityBlockAction.Challenge,
    });
    const fallsBack: SecurityBlock = addBlock({
      index: 2,
      value: "35.205.11.132",
      action: SecurityBlockAction.Challenge,
    });
    blocks.get(fallsBack.id!.toString())!.challengeFallsBackToBlock = true;

    await passAt(2);

    expect(bannedValues()).toEqual(["35.205.11.132"]);
    // Why, in the words the destination gives it (#11516): how to let CrowdSec challenge.
    expect(errorOf(1, crowdsec)).toBe(
      `Not applied: ${CROWDSEC_CANNOT_CHALLENGE}`,
    );
    expect(CROWDSEC_CANNOT_CHALLENGE).toContain("Challenge with a captcha");
    expect(stateOf(2, crowdsec)).toBe(SecurityBlockEnforcementState.Applied);
  });

  test("another connection's bans on the same LAPI are never ended", async () => {
    lapi.addDecisionAlert({
      machineId: MACHINE,
      scenario: CROWDSEC_ONEUPTIME_SCENARIO,
      origin: "cscli",
      value: "198.51.100.9",
      durationInMs: DAY,
      meta: [
        {
          key: CROWDSEC_META_CONNECTION,
          value: "cccccccc-cccc-4ccc-8ccc-000000000002",
        },
      ],
    });
    addBlock({ index: 1, value: "35.205.11.131" });

    await passAt(2);

    expect(bannedValues()).toEqual(["198.51.100.9", "35.205.11.131"]);
  });

  test("OneUptime's ban, as the notification plugin sends it back, reads as OneUptime's own: no case, no block, no loop", async () => {
    addBlock({ index: 1, value: "35.205.11.131", hasCase: true });
    await passAt(2);

    expect(lapi.notified).toHaveLength(1);
    const echoed: JSONObject = lapi.notified[0]!;

    expect(CrowdSecNormalizer.isCrowdSecAlert(echoed)).toBe(true);
    const event: ReturnType<typeof CrowdSecNormalizer.normalize> =
      CrowdSecNormalizer.normalize(echoed);
    expect(event.attributes[CROWDSEC_ALERT_TYPE_ATTRIBUTE]).toBe(
      CrowdSecAlertType.OneUptime,
    );
    expect(CrowdSecNormalizer.isDetection(event)).toBe(false);
  });
});
