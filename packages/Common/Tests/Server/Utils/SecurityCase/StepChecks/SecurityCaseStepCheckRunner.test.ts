import Project from "../../../../../Models/DatabaseModels/Project";
import SecurityBlock from "../../../../../Models/DatabaseModels/SecurityBlock";
import SecurityBlockEnforcement from "../../../../../Models/DatabaseModels/SecurityBlockEnforcement";
import SecurityBlockEnforcementService from "../../../../../Server/Services/SecurityBlockEnforcementService";
import SecurityBlockService from "../../../../../Server/Services/SecurityBlockService";
import AddressBlocks, {
  AddressBlockEvidence,
} from "../../../../../Server/Utils/SecurityCase/StepChecks/Evidence/AddressBlocks";
import {
  SecurityBlockAction,
  SecurityBlockIndicatorType,
  SecurityBlockState,
} from "../../../../../Types/SecurityBlocklist/SecurityBlock";
import { SecurityBlockEnforcementState } from "../../../../../Types/SecurityBlocklist/SecurityBlockEnforcement";
import SecurityCase from "../../../../../Models/DatabaseModels/SecurityCase";
import { SecurityCaseFeedEventType } from "../../../../../Models/DatabaseModels/SecurityCaseFeed";
import SecurityCaseStepCheck from "../../../../../Models/DatabaseModels/SecurityCaseStepCheck";
import SecurityCaseTask from "../../../../../Models/DatabaseModels/SecurityCaseTask";
import ProjectService from "../../../../../Server/Services/ProjectService";
import SecurityCaseFeedService from "../../../../../Server/Services/SecurityCaseFeedService";
import SecurityCaseService, {
  SECURITY_CASE_CONTAINED_BY_CHECKS_KEY,
} from "../../../../../Server/Services/SecurityCaseService";
import SecurityCaseStepCheckService from "../../../../../Server/Services/SecurityCaseStepCheckService";
import SecurityCaseTaskService from "../../../../../Server/Services/SecurityCaseTaskService";
import SecurityPlaybookRunService from "../../../../../Server/Services/SecurityPlaybookRunService";
import SecurityPlaybookService from "../../../../../Server/Services/SecurityPlaybookService";
import SecurityCaseMatches from "../../../../../Server/Utils/SecurityCase/Context/SecurityCaseMatches";
import SecurityCaseNotifications from "../../../../../Server/Utils/SecurityCase/SecurityCaseNotifications";
import { ContainmentStateReading } from "../../../../../Server/Utils/SecurityCase/StepChecks/Evidence/ContainmentState";
import SecurityCaseStepCheckRunner, {
  SECURITY_CASE_STEP_CHECK_IDLE_MINUTES,
  SECURITY_CASE_STEP_CHECK_LEASE_MINUTES,
  StepCheckRunOutcome,
} from "../../../../../Server/Utils/SecurityCase/StepChecks/SecurityCaseStepCheckRunner";
import {
  StepCheck,
  StepCheckCase,
  StepCheckEvidence,
} from "../../../../../Server/Utils/SecurityCase/StepChecks/StepCheck";
import { getStepChecks } from "../../../../../Server/Utils/SecurityCase/StepChecks/StepCheckRegistry";
import {
  ProductContainment,
  ProductContainmentHow,
} from "../../../../../Server/Utils/SecurityPlaybook/SecurityPlaybookContainment";
import QueryTimeoutException from "../../../../../Types/Exception/QueryTimeoutException";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import {
  SecurityCaseMatchBasis,
  SecurityCaseMatchedDetectionJson,
  SecurityCaseMatchesJson,
} from "../../../../../Types/SecurityCase/SecurityCaseMatches";
import SecurityCaseStage from "../../../../../Types/SecurityCase/SecurityCaseStage";
import { SecurityEntityType } from "../../../../../Types/SecurityCase/SecurityEntity";
import SecurityCaseStepCheckState from "../../../../../Types/SecurityCase/SecurityCaseStepCheckState";
import SecurityEventRequestOutcome from "../../../../../Types/SecurityEvent/SecurityEventRequestOutcome";
import {
  CHECK_BLOCK_REGRESSED,
  CHECK_COULD_NOT_CHECK,
} from "../../../../../Utils/SecurityCase/ResponsePlan/StepCheckWords";
import LogService from "../../../../../Server/Services/LogService";
import SpanService from "../../../../../Server/Services/SpanService";
import BlockAddressStepCheck from "../../../../../Server/Utils/SecurityCase/StepChecks/BlockAddressStepCheck";
import RequestsStepCheck from "../../../../../Server/Utils/SecurityCase/StepChecks/RequestsStepCheck";
import { createStepCheckEvidence } from "../../../../../Server/Utils/SecurityCase/StepChecks/StepCheckEvidenceReaders";
import { AddressRequestsSource } from "../../../../../Server/Utils/SecurityCase/StepChecks/Evidence/AddressRequestBuckets";
import {
  AnsweredStatement,
  FakeClickhouse,
  bucketReads,
  fakeClickhouse,
  rangeReads,
  stubAddressRequestsCache,
  stubReadClock,
} from "../../../../Helpers/AddressRequestsClickhouse";
import { getJestSpyOn } from "../../../../Spy";
import {
  ADDRESS,
  AppRequest,
  CASE_ID,
  FakeEvidence,
  MINUTE,
  PROJECT_ID,
  at,
  fakeEvidence,
  requests,
} from "../../../../Helpers/SecurityCaseStepChecks";
import { testStatusId } from "../../../../Helpers/SecurityCaseValues";
import { stubSecurityCaseValues } from "../../../../Helpers/SecurityCaseValuesStub";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * One run of OneUptime's checks over a security case (#10340): the case is
 * claimed compare-and-set, so of two workers handed it one checks it; each
 * step's result is written compare-and-set too, so a step that stops
 * holding is told once, on the timeline and to the people on the case; a
 * case whose every containment step OneUptime verified moves to Contained,
 * when the project lets it; and the case is next read when its soonest step
 * is due.
 */

const RULE_ID: string = "44444444-4444-4444-8444-444444444444";
const USER: string = "alice@acme.com";
const BLOCK_KEY: string = `contain:block-ip:${ADDRESS}`;
const USER_KEY: string = `contain:user:${USER}`;

function detection(
  overrides: Partial<SecurityCaseMatchedDetectionJson> = {},
): SecurityCaseMatchedDetectionJson {
  return {
    id: "66666666-6666-4666-8666-666666666666",
    source: "Detection Rule",
    title: `Path traversal attempts — ${ADDRESS}`,
    severity: "Medium",
    groupValue: ADDRESS,
    ruleName: "Path traversal attempts",
    eventCount: 12,
    fireCount: 1,
    firstSeenAt: at(0).toISOString(),
    lastSeenAt: at(5).toISOString(),
    sampleMessage: "",
    isOpening: true,
    rule: {
      id: RULE_ID,
      name: "Path traversal attempts",
      description: "",
      isEnabled: true,
      isRealTime: false,
      isCorrelation: false,
      threshold: 3,
      groupByField: "principalIp",
      distinctCountField: "",
      windowInMinutes: 5,
      sigmaRuleYaml: "",
      falsePositives: [],
      references: [],
      lookFor: [],
      responseSteps: [],
    },
    threatIntelFeedId: "",
    securityEventConnectionId: "",
    basis: SecurityCaseMatchBasis.RuleCondition,
    windowStart: at(0).toISOString(),
    windowEnd: at(5).toISOString(),
    events: [],
    isKept: false,
    keptPastRetentionCount: 0,
    hiddenEventCount: 0,
    matchedEventCount: 12,
    outcomes: { [SecurityEventRequestOutcome.Rejected]: 12 },
    ...overrides,
  };
}

// The account's detection: grouped on the user who signed in.
function accountDetection(): SecurityCaseMatchedDetectionJson {
  const opening: SecurityCaseMatchedDetectionJson = detection({
    groupValue: USER,
    title: `Impossible travel — ${USER}`,
    outcomes: {},
  });

  return {
    ...opening,
    rule: { ...opening.rule!, groupByField: "principalUser" },
  };
}

function matchesOf(
  opening: SecurityCaseMatchedDetectionJson,
): SecurityCaseMatchesJson {
  return {
    detections: [opening],
    detectionCount: 1,
    unreadableSources: [],
    failedSources: [],
  };
}

// CASE-52: a public scanner's path traversal, every request turned away.
function scannerCase(overrides: Partial<SecurityCase> = {}): SecurityCase {
  const securityCase: SecurityCase = new SecurityCase();
  securityCase.id = CASE_ID;
  securityCase.projectId = PROJECT_ID;
  securityCase.groupingKey = `rule:${ADDRESS}`;
  securityCase.securityCaseStatusId = testStatusId(SecurityCaseStage.New);
  securityCase.entities = [
    { type: SecurityEntityType.IpAddress, value: ADDRESS },
  ] as unknown as NonNullable<SecurityCase["entities"]>;
  securityCase.mitreTactics = ["TA0001"];
  securityCase.mitreTechniques = ["T1190"];
  securityCase.createdAt = at(2);
  securityCase.firstDetectedAt = at(0);
  securityCase.lastDetectedAt = at(5);
  securityCase.nextStepCheckAt = at(10);
  Object.assign(securityCase, overrides);
  return securityCase;
}

// A compromised account: grouped on the user, nothing about an address.
function accountCase(overrides: Partial<SecurityCase> = {}): SecurityCase {
  return scannerCase({
    groupingKey: `rule:${USER}`,
    entities: [
      { type: SecurityEntityType.User, value: USER },
    ] as unknown as NonNullable<SecurityCase["entities"]>,
    ...overrides,
  });
}

const OKTA_SUSPENDED: ContainmentStateReading = {
  answers: [
    {
      provider: "Okta",
      reading: {
        provider: "Okta",
        containment: ProductContainment.Contained,
        how: ProductContainmentHow.Suspended,
        since: at(8),
      },
    },
  ],
};

interface Recorded {
  claims: Array<JSONObject>;
  created: Array<SecurityCaseStepCheck>;
  rewritten: Array<JSONObject>;
  feed: Array<JSONObject>;
  regressions: Array<JSONObject>;
  updates: Array<JSONObject>;
}

let recorded: Recorded;
let rows: Array<SecurityCaseStepCheck>;
let tasks: Array<SecurityCaseTask>;
let matches: SecurityCaseMatchesJson | null;
let isClaimed: boolean;
let isRowWritten: boolean;
let markContained: boolean | undefined;

beforeEach(() => {
  recorded = {
    claims: [],
    created: [],
    rewritten: [],
    feed: [],
    regressions: [],
    updates: [],
  };
  rows = [];
  tasks = [];
  matches = matchesOf(detection());
  isClaimed = true;
  isRowWritten = true;
  markContained = undefined;

  stubSecurityCaseValues();

  jest
    .spyOn(SecurityCaseService, "compareAndSetColumnsByIdWithoutHooks")
    .mockImplementation(async (data: unknown): Promise<boolean> => {
      recorded.claims.push(data as JSONObject);
      // The claim decides; the case's next moment, written last, always lands.
      return recorded.claims.length === 1 ? isClaimed : true;
    });
  jest
    .spyOn(SecurityCaseMatches, "build")
    .mockImplementation(async (): Promise<SecurityCaseMatchesJson> => {
      if (!matches) {
        throw new Error("the detections could not be read");
      }
      return matches;
    });
  jest.spyOn(SecurityPlaybookService, "findBy").mockResolvedValue([]);
  jest.spyOn(SecurityPlaybookRunService, "findBy").mockResolvedValue([]);
  jest
    .spyOn(SecurityCaseTaskService, "findBy")
    .mockImplementation(async (): Promise<Array<SecurityCaseTask>> => {
      return tasks;
    });
  jest
    .spyOn(SecurityCaseStepCheckService, "findBy")
    .mockImplementation(async (): Promise<Array<SecurityCaseStepCheck>> => {
      return rows;
    });
  jest
    .spyOn(SecurityCaseStepCheckService, "create")
    .mockImplementation(
      async (data: unknown): Promise<SecurityCaseStepCheck> => {
        const check: SecurityCaseStepCheck = (
          data as { data: SecurityCaseStepCheck }
        ).data;
        recorded.created.push(check);
        return check;
      },
    );
  jest
    .spyOn(SecurityCaseStepCheckService, "compareAndSetColumnsByIdWithoutHooks")
    .mockImplementation(async (data: unknown): Promise<boolean> => {
      recorded.rewritten.push(data as JSONObject);
      return isRowWritten;
    });
  jest
    .spyOn(SecurityCaseFeedService, "createSecurityCaseFeedItem")
    .mockImplementation(async (data: unknown): Promise<never> => {
      recorded.feed.push(data as JSONObject);
      return undefined as never;
    });
  jest
    .spyOn(SecurityCaseNotifications, "stepRegressed")
    .mockImplementation(async (data: unknown): Promise<void> => {
      recorded.regressions.push(data as JSONObject);
    });
  jest
    .spyOn(ProjectService, "findOneById")
    .mockImplementation(async (): Promise<Project> => {
      const project: Project = new Project();
      if (markContained !== undefined) {
        project.markSecurityCaseContainedWhenVerified = markContained;
      }
      return project;
    });
  jest
    .spyOn(SecurityCaseService, "updateOneById")
    .mockImplementation(async (data: unknown): Promise<number> => {
      recorded.updates.push(data as JSONObject);
      return 1;
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function run(data: {
  securityCase?: SecurityCase;
  minute: number;
  evidence?: FakeEvidence;
  checks?: ReadonlyArray<StepCheck>;
  isEveryStepDue?: boolean;
}): Promise<StepCheckRunOutcome> {
  return await SecurityCaseStepCheckRunner.checkCase({
    securityCase: data.securityCase || scannerCase(),
    now: at(data.minute),
    isEveryStepDue: data.isEveryStepDue,
    evidence: (): StepCheckEvidence => {
      return fakeEvidence(data.evidence || {}).evidence;
    },
    checks: data.checks,
  });
}

// The rows the first run wrote, as the next run reads them back.
function keepWritten(): void {
  rows = recorded.created.map(
    (check: SecurityCaseStepCheck, index: number): SecurityCaseStepCheck => {
      check.id = new ObjectID(
        `dddddddd-dddd-4ddd-8ddd-${String(index).padStart(12, "0")}`,
      );
      return check;
    },
  );
  recorded.created = [];
}

const TURNED_AWAY: Array<AppRequest> = requests(21, { minute: 0, status: 404 });

describe("claiming a case", () => {
  test("claims it compare-and-set on its next moment, holding it for the lease", async () => {
    const outcome: StepCheckRunOutcome = await run({
      minute: 10,
      evidence: { appRequests: TURNED_AWAY },
    });

    expect(outcome.isClaimed).toBe(true);
    expect(recorded.claims[0]).toMatchObject({
      id: CASE_ID,
      data: {
        nextStepCheckAt: new Date(
          at(10).getTime() + SECURITY_CASE_STEP_CHECK_LEASE_MINUTES * MINUTE,
        ),
      },
      expectedData: { nextStepCheckAt: at(10) },
    });
  });

  test("a case another worker holds is left to it: nothing is read or written", async () => {
    isClaimed = false;

    const outcome: StepCheckRunOutcome = await run({ minute: 10 });

    expect(outcome.isClaimed).toBe(false);
    expect(SecurityCaseStepCheckService.findBy).not.toHaveBeenCalled();
    expect(recorded.created).toEqual([]);
    expect(recorded.claims).toHaveLength(1);
  });

  test("a closed case is checked no more: its next moment is cleared", async () => {
    const outcome: StepCheckRunOutcome = await run({
      securityCase: scannerCase({ closedAt: at(9) }),
      minute: 10,
    });

    expect(outcome.checkedStepKeys).toEqual([]);
    expect(recorded.claims[1]).toMatchObject({
      data: { nextStepCheckAt: null },
    });
  });
});

describe("checking the steps", () => {
  test("checks each step it has a check for, a row of its own each, and reads the case again at its soonest step", async () => {
    const outcome: StepCheckRunOutcome = await run({
      minute: 10,
      evidence: { appRequests: TURNED_AWAY },
    });

    expect(outcome.checkedStepKeys.sort()).toEqual(
      [
        "confirm:requests",
        `confirm:false-positive:${RULE_ID}`,
        BLOCK_KEY,
        "contain:incident",
      ].sort(),
    );
    expect(
      recorded.created.map((check: SecurityCaseStepCheck): string => {
        return `${check.stepKey} ${check.state}`;
      }),
    ).toEqual(
      expect.arrayContaining([
        `confirm:requests ${SecurityCaseStepCheckState.Verified}`,
        `${BLOCK_KEY} ${SecurityCaseStepCheckState.NotDone}`,
        `contain:incident ${SecurityCaseStepCheckState.NotNeeded}`,
        `confirm:false-positive:${RULE_ID} ${SecurityCaseStepCheckState.CannotTell}`,
      ]),
    );
    for (const check of recorded.created) {
      expect(check.projectId).toEqual(PROJECT_ID);
      expect(check.securityCaseId).toEqual(CASE_ID);
      expect(check.checkedAt).toEqual(at(10));
    }
    // The requests and the block are read every five minutes: the soonest.
    expect(recorded.claims[1]).toMatchObject({
      data: { nextStepCheckAt: at(15) },
      expectedData: {
        nextStepCheckAt: new Date(
          at(10).getTime() + SECURITY_CASE_STEP_CHECK_LEASE_MINUTES * MINUTE,
        ),
      },
    });
  });

  test("a step whose moment has not come is left alone, unless something on the case changed", async () => {
    await run({ minute: 10, evidence: { appRequests: TURNED_AWAY } });
    keepWritten();

    const early: StepCheckRunOutcome = await run({
      minute: 11,
      evidence: { appRequests: TURNED_AWAY },
    });

    expect(early.checkedStepKeys).toEqual([]);

    const changed: StepCheckRunOutcome = await run({
      minute: 11,
      evidence: { appRequests: TURNED_AWAY },
      isEveryStepDue: true,
    });

    expect(changed.checkedStepKeys).toHaveLength(4);
    // A row of its own already: written over, compare-and-set on when it was last checked.
    expect(recorded.rewritten[0]).toMatchObject({
      expectedData: { checkedAt: at(10) },
    });
  });

  test("a check that breaks says it could not check, and is read again in five minutes", async () => {
    const broken: StepCheck = {
      kind: "contain:block-ip",
      intervalInMinutes: 5,
      check: async (): Promise<never> => {
        throw new Error("boom");
      },
    };

    await run({
      minute: 10,
      evidence: { appRequests: TURNED_AWAY },
      checks: [broken],
    });

    expect(recorded.created).toHaveLength(1);
    expect(recorded.created[0]!.state).toBe(
      SecurityCaseStepCheckState.CannotTell,
    );
    expect(
      (recorded.created[0]!.evidence as JSONObject)["sentence"],
    ).toMatchObject({ template: CHECK_COULD_NOT_CHECK });
    expect(recorded.created[0]!.nextCheckAt).toEqual(at(15));
  });

  test("detections that cannot be read leave the incident step unknown, never not needed", async () => {
    matches = null;

    await run({ minute: 10, evidence: { appRequests: TURNED_AWAY } });

    const incident: SecurityCaseStepCheck | undefined = recorded.created.find(
      (check: SecurityCaseStepCheck): boolean => {
        return check.stepKey === "contain:incident";
      },
    );

    expect(incident?.state).not.toBe(SecurityCaseStepCheckState.NotNeeded);
  });
});

describe("a step that stops holding", () => {
  // The address went quiet at minute 20; at minute 70 it is back, and answered.
  const BACK: Array<AppRequest> = [
    ...TURNED_AWAY,
    ...requests(4, { minute: 70, status: 200, traceId: "trace" }),
  ];

  async function heldThenBack(): Promise<void> {
    await run({ minute: 60, evidence: { appRequests: TURNED_AWAY } });
    keepWritten();
  }

  test("is said on the case's timeline and to the people on it, once", async () => {
    await heldThenBack();

    const outcome: StepCheckRunOutcome = await run({
      minute: 75,
      evidence: { appRequests: BACK },
      isEveryStepDue: true,
    });

    expect(outcome.regressedStepKeys).toContain(BLOCK_KEY);
    expect(recorded.feed).toHaveLength(outcome.regressedStepKeys.length);
    const blockNotice: JSONObject | undefined = recorded.feed.find(
      (item: JSONObject): boolean => {
        return String(item["feedInfoInMarkdown"]).includes(
          `${ADDRESS} got through again`,
        );
      },
    );

    expect(blockNotice).toMatchObject({
      projectId: PROJECT_ID,
      securityCaseId: CASE_ID,
      eventType: SecurityCaseFeedEventType.StepCheck,
      postedAt: at(75),
    });
    // The step it is about, in English, under the line.
    expect(String(blockNotice!["moreInformationInMarkdown"])).toContain(
      `Block ${ADDRESS} at your firewall, WAF or load balancer.`,
    );
    expect(
      recorded.regressions.map((notice: JSONObject): unknown => {
        return notice["stepKey"];
      }),
    ).toContain(BLOCK_KEY);

    // Read again while it keeps coming: the same regression, told no more.
    rows = rows.map((row: SecurityCaseStepCheck): SecurityCaseStepCheck => {
      const written: JSONObject | undefined = recorded.rewritten.find(
        (rewrite: JSONObject): boolean => {
          return (rewrite["id"] as ObjectID).toString() === row.id!.toString();
        },
      );
      return written ? Object.assign(row, written["data"] as JSONObject) : row;
    });
    recorded.feed = [];
    recorded.regressions = [];

    await run({
      minute: 80,
      evidence: { appRequests: BACK },
      isEveryStepDue: true,
    });

    expect(recorded.feed).toEqual([]);
    expect(recorded.regressions).toEqual([]);
  });

  test("written by another worker first, it is that worker's to tell", async () => {
    await heldThenBack();
    isRowWritten = false;

    const outcome: StepCheckRunOutcome = await run({
      minute: 75,
      evidence: { appRequests: BACK },
      isEveryStepDue: true,
    });

    expect(outcome.regressedStepKeys).toEqual([]);
    expect(recorded.feed).toEqual([]);
    expect(recorded.regressions).toEqual([]);
  });
});

describe("marking a case Contained", () => {
  test("moves a case whose every containment step OneUptime verified to Contained, saying why", async () => {
    matches = matchesOf(accountDetection());

    const outcome: StepCheckRunOutcome = await run({
      securityCase: accountCase(),
      minute: 10,
      evidence: { userState: OKTA_SUSPENDED },
    });

    expect(outcome.checkedStepKeys).toContain(USER_KEY);
    expect(outcome.isContained).toBe(true);
    expect(recorded.updates).toEqual([
      expect.objectContaining({
        id: CASE_ID,
        data: {
          securityCaseStatusId: testStatusId(SecurityCaseStage.Contained),
        },
        miscDataProps: { [SECURITY_CASE_CONTAINED_BY_CHECKS_KEY]: true },
      }),
    ]);
  });

  test("leaves it to a person when the project turned the setting off", async () => {
    matches = matchesOf(accountDetection());
    markContained = false;

    const outcome: StepCheckRunOutcome = await run({
      securityCase: accountCase(),
      minute: 10,
      evidence: { userState: OKTA_SUSPENDED },
    });

    expect(outcome.isContained).toBe(false);
    expect(recorded.updates).toEqual([]);
  });

  test("never on a step that only looks done: the scanner's address that went quiet waits for a person", async () => {
    const outcome: StepCheckRunOutcome = await run({
      minute: 60,
      evidence: { appRequests: TURNED_AWAY },
    });

    expect(
      recorded.created.find((check: SecurityCaseStepCheck): boolean => {
        return check.stepKey === BLOCK_KEY;
      })?.state,
    ).toBe(SecurityCaseStepCheckState.LooksDone);
    expect(outcome.isContained).toBe(false);
    expect(recorded.updates).toEqual([]);
  });

  /*
   * #10562: the project's Blocklist is a source of the address's blocks.
   * The case's block step is read through the real source, from the
   * blocks and enforcement rows the database holds, with the app's
   * requests faked as before.
   */
  describe("through the Blocklist", () => {
    let blocklist: Array<SecurityBlock>;
    let enforcement: Array<SecurityBlockEnforcement>;

    beforeEach(() => {
      blocklist = [];
      enforcement = [];

      jest
        .spyOn(SecurityBlockService, "findBy")
        .mockImplementation(async (findBy: unknown): Promise<any> => {
          const query: JSONObject = (findBy as { query: JSONObject }).query;

          return blocklist.filter((block: SecurityBlock): boolean => {
            return (
              block.state === query["state"] &&
              (query["value"] === undefined ||
                block.value === query["value"]) &&
              (query["indicatorType"] === undefined ||
                block.indicatorType === query["indicatorType"])
            );
          });
        });
      jest
        .spyOn(SecurityBlockEnforcementService, "findForBlocks")
        .mockImplementation(
          async (): Promise<Array<SecurityBlockEnforcement>> => {
            return enforcement;
          },
        );
    });

    function blockOfAddress(): SecurityBlock {
      const block: SecurityBlock = new SecurityBlock(
        new ObjectID("bbbbbbbb-bbbb-4bbb-8bbb-000000000001"),
      );
      block.projectId = PROJECT_ID;
      block.value = ADDRESS;
      block.indicatorType = SecurityBlockIndicatorType.IpAddress;
      block.action = SecurityBlockAction.Block;
      block.state = SecurityBlockState.Active;
      block.createdAt = at(24);
      block.expiresAt = at(24 * 60);
      return block;
    }

    function rowAt(data: {
      state: SecurityBlockEnforcementState;
      appliedAt?: Date;
      lastConfirmedAt?: Date;
    }): SecurityBlockEnforcement {
      const row: SecurityBlockEnforcement = new SecurityBlockEnforcement();
      row.securityBlockId = new ObjectID(
        "bbbbbbbb-bbbb-4bbb-8bbb-000000000001",
      );
      row.destinationName = "Cloudflare";
      row.state = data.state;

      if (data.appliedAt) {
        row.appliedAt = data.appliedAt;
      }

      if (data.lastConfirmedAt) {
        row.lastConfirmedAt = data.lastConfirmedAt;
      }

      return row;
    }

    async function runThroughBlocklist(
      minute: number,
    ): Promise<StepCheckRunOutcome> {
      return await SecurityCaseStepCheckRunner.checkCase({
        securityCase: scannerCase(),
        now: at(minute),
        evidence: (): StepCheckEvidence => {
          return {
            ...fakeEvidence({ appRequests: TURNED_AWAY }).evidence,
            readAddressBlocks: (
              address: string,
            ): Promise<Array<AddressBlockEvidence>> => {
              return AddressBlocks.read({
                projectId: PROJECT_ID,
                address,
                now: at(minute),
              });
            },
          };
        },
      });
    }

    function blockStepCheck(): SecurityCaseStepCheck | undefined {
      return recorded.created.find((check: SecurityCaseStepCheck): boolean => {
        return check.stepKey === BLOCK_KEY;
      });
    }

    test("moves the case to Contained once a destination holds the block and read it back", async () => {
      blocklist.push(blockOfAddress());
      enforcement.push(
        rowAt({
          state: SecurityBlockEnforcementState.Applied,
          appliedAt: at(25),
          lastConfirmedAt: at(59),
        }),
      );

      const outcome: StepCheckRunOutcome = await runThroughBlocklist(60);

      expect(blockStepCheck()?.state).toBe(SecurityCaseStepCheckState.Verified);
      expect(outcome.isContained).toBe(true);
      expect(recorded.updates).toEqual([
        expect.objectContaining({
          id: CASE_ID,
          data: {
            securityCaseStatusId: testStatusId(SecurityCaseStage.Contained),
          },
          miscDataProps: { [SECURITY_CASE_CONTAINED_BY_CHECKS_KEY]: true },
        }),
      ]);
    });

    test("a block the Blocklist records that nothing holds leaves the case to a person", async () => {
      blocklist.push(blockOfAddress());
      enforcement.push(rowAt({ state: SecurityBlockEnforcementState.Pending }));

      const outcome: StepCheckRunOutcome = await runThroughBlocklist(60);

      expect(blockStepCheck()?.state).toBe(
        SecurityCaseStepCheckState.LooksDone,
      );
      expect(outcome.isContained).toBe(false);
      expect(recorded.updates).toEqual([]);
    });

    test("a lifted block is no block: the case waits for a person", async () => {
      blocklist.push(blockOfAddress());
      blocklist[0]!.state = SecurityBlockState.Lifted;
      enforcement.push(
        rowAt({
          state: SecurityBlockEnforcementState.Removed,
          appliedAt: at(25),
          lastConfirmedAt: at(40),
        }),
      );

      const outcome: StepCheckRunOutcome = await runThroughBlocklist(60);

      expect(blockStepCheck()?.state).toBe(
        SecurityCaseStepCheckState.LooksDone,
      );
      expect(outcome.isContained).toBe(false);
    });
  });

  test("never moves a case that is contained already", async () => {
    matches = matchesOf(accountDetection());

    await run({
      securityCase: accountCase({
        securityCaseStatusId: testStatusId(SecurityCaseStage.Contained),
      }),
      minute: 10,
      evidence: { userState: OKTA_SUSPENDED },
    });

    expect(recorded.updates).toEqual([]);
  });
});

describe("the every-minute run over the due cases", () => {
  test("reads the cases whose moment has come, the oldest first, each once a run", async () => {
    const first: SecurityCase = scannerCase();
    const findBy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(SecurityCaseService, "findBy")
      .mockImplementationOnce(async (): Promise<Array<SecurityCase>> => {
        return [first];
      })
      .mockImplementationOnce(async (): Promise<Array<SecurityCase>> => {
        // Held by another worker, it comes back: it is not looked at twice.
        return [first];
      });
    const checkCase: ReturnType<typeof jest.spyOn> = jest
      .spyOn(SecurityCaseStepCheckRunner, "checkCase")
      .mockResolvedValue({
        isClaimed: true,
        checkedStepKeys: [],
        regressedStepKeys: [],
        isContained: false,
      });

    expect(await SecurityCaseStepCheckRunner.checkDueCases(at(10))).toBe(1);
    expect(checkCase).toHaveBeenCalledTimes(1);
    expect(findBy.mock.calls[0]![0]).toMatchObject({
      sort: { nextStepCheckAt: "ASC" },
      props: { isRoot: true },
    });
  });

  test("a case whose check fails - a read that ran out of its time - stops no other case of the run (#12247)", async () => {
    const stuck: SecurityCase = scannerCase();
    const next: SecurityCase = scannerCase({
      id: new ObjectID("77777777-7777-4777-8777-777777777777"),
    });

    jest
      .spyOn(SecurityCaseService, "findBy")
      .mockResolvedValueOnce([stuck, next])
      .mockResolvedValue([]);

    const checked: Array<string> = [];

    jest
      .spyOn(SecurityCaseStepCheckRunner, "checkCase")
      .mockImplementation(
        async (data: {
          securityCase: SecurityCase;
        }): Promise<StepCheckRunOutcome> => {
          checked.push(data.securityCase.id!.toString());

          if (data.securityCase === stuck) {
            throw new QueryTimeoutException(
              "The read was stopped at its time limit.",
            );
          }

          return {
            isClaimed: true,
            checkedStepKeys: [],
            regressedStepKeys: [],
            isContained: false,
          };
        },
      );

    expect(await SecurityCaseStepCheckRunner.checkDueCases(at(10))).toBe(2);
    expect(checked).toEqual([CASE_ID.toString(), next.id!.toString()]);
  });

  test("the idle moment of a case with nothing due is half an hour on (control)", () => {
    expect(SECURITY_CASE_STEP_CHECK_IDLE_MINUTES).toBe(30);
    /*
     * #10340's six, #10347's three Fix steps, #10346's three: a domain, a
     * file and an address blocked on every machine - and #10603's account
     * changes undone.
     */
    expect(getStepChecks().length).toBe(13);
  });
});

// ---------- A step whose data cannot be read, run after run ----------

// What every run wrote, as the next run reads it back: new rows kept, rows written over changed.
function keepEveryWrite(): void {
  for (const created of recorded.created) {
    created.id = new ObjectID(
      `eeeeeeee-eeee-4eee-8eee-${String(rows.length).padStart(12, "0")}`,
    );
    rows.push(created);
  }

  recorded.created = [];

  for (const rewrite of recorded.rewritten) {
    const written: { id: ObjectID; data: Partial<SecurityCaseStepCheck> } =
      rewrite as unknown as {
        id: ObjectID;
        data: Partial<SecurityCaseStepCheck>;
      };
    const row: SecurityCaseStepCheck | undefined = rows.find(
      (each: SecurityCaseStepCheck): boolean => {
        return each.id?.toString() === written.id.toString();
      },
    );

    if (row) {
      Object.assign(row, written.data);
    }
  }

  recorded.rewritten = [];
}

function stepRow(stepKey: string): SecurityCaseStepCheck {
  return rows.find((row: SecurityCaseStepCheck): boolean => {
    return row.stepKey === stepKey;
  })!;
}

function dataOf(row: SecurityCaseStepCheck): JSONObject {
  return ((row.evidence as JSONObject)["data"] || {}) as JSONObject;
}

// A step's row as an earlier run left it.
function writtenRow(data: {
  stepKey: string;
  state: SecurityCaseStepCheckState;
  template: string;
  data: JSONObject;
  checkedAt: Date;
  stateSince: Date;
  nextCheckAt: Date;
}): SecurityCaseStepCheck {
  const row: SecurityCaseStepCheck = new SecurityCaseStepCheck();

  row.id = new ObjectID(
    `ffffffff-ffff-4fff-8fff-${String(rows.length).padStart(12, "0")}`,
  );
  row.projectId = PROJECT_ID;
  row.securityCaseId = CASE_ID;
  row.stepKey = data.stepKey;
  row.state = data.state;
  row.evidence = {
    sentence: { template: data.template, values: { address: ADDRESS } },
    facts: [],
    links: [],
    data: data.data,
  };
  row.checkedAt = data.checkedAt;
  row.stateSince = data.stateSince;
  row.nextCheckAt = data.nextCheckAt;

  return row;
}

interface RunSeen {
  wait: number;
  state: SecurityCaseStepCheckState | undefined;
  readFailures: unknown;
  isStillReading: unknown;
}

const BLOCK_ONLY: ReadonlyArray<StepCheck> = [BlockAddressStepCheck];

// Requests from the address every ten minutes for ten hours: still reaching the app, Not Done.
const STILL_REACHING: Array<AppRequest> = requests(60, {
  minute: 0,
  status: 200,
  everyMinutes: 10,
});

/*
 * Runs the case each time its block step is due, as the every-minute run
 * would, with what each run's readers answer: how long each run said to
 * wait, what the step said, and how many reads in a row it could not make.
 */
async function runWhenDue(data: {
  evidences: Array<FakeEvidence>;
  firstMinute?: number;
  securityCase?: SecurityCase;
  checks?: ReadonlyArray<StepCheck>;
}): Promise<Array<RunSeen>> {
  let minute: number = data.firstMinute ?? 10;
  const seen: Array<RunSeen> = [];

  for (const evidence of data.evidences) {
    await run({
      ...(data.securityCase ? { securityCase: data.securityCase } : {}),
      minute,
      evidence,
      checks: data.checks || BLOCK_ONLY,
    });
    keepEveryWrite();

    const row: SecurityCaseStepCheck = stepRow(BLOCK_KEY);
    const wait: number =
      (new Date(row.nextCheckAt!).getTime() - at(minute).getTime()) / MINUTE;
    // The case is read again by its soonest step, or half an hour on.
    const caseNext: JSONObject = recorded.claims[recorded.claims.length - 1]!;

    expect((caseNext["data"] as JSONObject)["nextStepCheckAt"]).toEqual(
      at(minute + Math.min(wait, SECURITY_CASE_STEP_CHECK_IDLE_MINUTES)),
    );

    seen.push({
      wait,
      state: row.state,
      readFailures: dataOf(row)["readFailures"],
      isStillReading: dataOf(row)["isStillReading"],
    });
    minute += wait;
  }

  return seen;
}

function waitsOf(seen: Array<RunSeen>): Array<number> {
  return seen.map((each: RunSeen): number => {
    return each.wait;
  });
}

const CANNOT_READ: FakeEvidence = { failing: ["readAddressRequests"] };

describe("a step whose data cannot be read, run after run", () => {
  test("waits twice as long each run it still cannot - 2, 4, 8, 16 and 32 minutes, then an hour - the count kept on the step between runs", async () => {
    const seen: Array<RunSeen> = await runWhenDue({
      evidences: Array(8).fill(CANNOT_READ),
    });

    expect(waitsOf(seen)).toEqual([2, 4, 8, 16, 32, 60, 60, 60]);
    expect(
      seen.map((each: RunSeen): unknown => {
        return each.readFailures;
      }),
    ).toEqual([1, 2, 3, 4, 5, 6, 7, 8]);

    for (const each of seen) {
      expect(each.state).toBe(SecurityCaseStepCheckState.CannotTell);
    }

    // One row for the step, written over each run.
    expect(
      rows.filter((row: SecurityCaseStepCheck): boolean => {
        return row.stepKey === BLOCK_KEY;
      }),
    ).toHaveLength(1);
  });

  test("once a read works, it is read again at its kind's cadence with no count kept, and its next failure waits two minutes again", async () => {
    const seen: Array<RunSeen> = await runWhenDue({
      evidences: [
        ...Array(4).fill(CANNOT_READ),
        { appRequests: STILL_REACHING },
        CANNOT_READ,
        CANNOT_READ,
      ],
      firstMinute: 290,
    });

    expect(waitsOf(seen)).toEqual([2, 4, 8, 16, 5, 2, 4]);
    expect(seen[4]).toEqual({
      wait: 5,
      state: SecurityCaseStepCheckState.NotDone,
      readFailures: undefined,
      isStillReading: undefined,
    });
    expect(
      seen.map((each: RunSeen): unknown => {
        return each.readFailures;
      }),
    ).toEqual([1, 2, 3, 4, undefined, 1, 2]);
  });

  test("a check that breaks, run after run, waits five minutes, then twice as long each time", async () => {
    const broken: StepCheck = {
      kind: "contain:block-ip",
      intervalInMinutes: 5,
      check: async (): Promise<never> => {
        throw new Error("boom");
      },
    };

    expect(
      waitsOf(
        await runWhenDue({
          evidences: Array(4).fill({}),
          checks: [broken],
        }),
      ),
    ).toEqual([5, 10, 20, 40]);
  });

  test("a step that stopped holding stays so through the runs that cannot read, its wait growing, and is told once", async () => {
    rows = [
      writtenRow({
        stepKey: BLOCK_KEY,
        state: SecurityCaseStepCheckState.Regressed,
        template: CHECK_BLOCK_REGRESSED,
        data: { regressedAt: at(38).toISOString() },
        checkedAt: at(40),
        stateSince: at(40),
        nextCheckAt: at(45),
      }),
    ];

    const seen: Array<RunSeen> = await runWhenDue({
      evidences: Array(3).fill(CANNOT_READ),
      firstMinute: 45,
    });

    expect(seen).toEqual([
      {
        wait: 2,
        state: SecurityCaseStepCheckState.Regressed,
        readFailures: 1,
        isStillReading: undefined,
      },
      {
        wait: 4,
        state: SecurityCaseStepCheckState.Regressed,
        readFailures: 2,
        isStillReading: undefined,
      },
      {
        wait: 8,
        state: SecurityCaseStepCheckState.Regressed,
        readFailures: 3,
        isStillReading: undefined,
      },
    ]);
    expect(dataOf(stepRow(BLOCK_KEY))["regressedAt"]).toBe(
      at(38).toISOString(),
    );
    expect(recorded.feed).toEqual([]);
    expect(recorded.regressions).toEqual([]);
  });

  test("still counting the address's requests: read again each minute, no failure counted, until the count is done", async () => {
    const seen: Array<RunSeen> = await runWhenDue({
      evidences: [
        ...Array(3).fill({ appRequests: STILL_REACHING, stillReading: true }),
        { appRequests: STILL_REACHING },
      ],
      firstMinute: 290,
    });

    expect(seen).toEqual([
      ...Array(3).fill({
        wait: 1,
        state: SecurityCaseStepCheckState.CannotTell,
        readFailures: undefined,
        isStillReading: true,
      }),
      {
        wait: 5,
        state: SecurityCaseStepCheckState.NotDone,
        readFailures: undefined,
        isStillReading: undefined,
      },
    ]);
  });

  test("a count that keeps nothing is a read that failed: its wait grows", async () => {
    expect(
      waitsOf(
        await runWhenDue({
          evidences: Array(3).fill({ stillReading: true, stillReadingKept: 0 }),
        }),
      ),
    ).toEqual([2, 4, 8]);
  });

  test.each([
    ["closed", { closedAt: at(9) }],
    [
      "in a closed status",
      { securityCaseStatusId: testStatusId(SecurityCaseStage.Closed) },
    ],
  ])(
    "a case %s is checked no more, whatever its steps wait for: nothing is read or written, its next moment cleared",
    async (_name: string, overrides: Partial<SecurityCase>) => {
      rows = [
        writtenRow({
          stepKey: BLOCK_KEY,
          state: SecurityCaseStepCheckState.CannotTell,
          template: CHECK_COULD_NOT_CHECK,
          data: { readFailed: true, readFailures: 4 },
          checkedAt: at(-30),
          stateSince: at(-60),
          nextCheckAt: at(2),
        }),
      ];

      const recording: ReturnType<typeof fakeEvidence> =
        fakeEvidence(CANNOT_READ);
      const outcome: StepCheckRunOutcome =
        await SecurityCaseStepCheckRunner.checkCase({
          securityCase: scannerCase(overrides),
          now: at(10),
          evidence: (): StepCheckEvidence => {
            return recording.evidence;
          },
          checks: BLOCK_ONLY,
        });

      expect(outcome.checkedStepKeys).toEqual([]);
      expect(recording.reads).toEqual([]);
      expect(recorded.created).toEqual([]);
      expect(recorded.rewritten).toEqual([]);
      expect(recorded.claims[1]).toMatchObject({
        data: { nextStepCheckAt: null },
      });
    },
  );

  /*
   * Reopened, a case's next moment is now (SecurityCaseService), and its
   * steps are read then: what each was waiting for before the case was
   * closed has long passed, and failures from back then are no longer in a
   * row - a failure now waits two minutes, as a first one does.
   */
  test("reopened, a case starts fresh: its steps are read at once, and the failures from before it was closed start again", async () => {
    const beforeClose: () => Array<SecurityCaseStepCheck> =
      (): Array<SecurityCaseStepCheck> => {
        return [
          writtenRow({
            stepKey: BLOCK_KEY,
            state: SecurityCaseStepCheckState.CannotTell,
            template: CHECK_COULD_NOT_CHECK,
            data: { readFailed: true, readFailures: 6 },
            checkedAt: at(30),
            stateSince: at(10),
            nextCheckAt: at(90),
          }),
        ];
      };
    const reopened: SecurityCase = scannerCase({ nextStepCheckAt: at(400) });

    rows = beforeClose();
    expect(
      await runWhenDue({
        evidences: [CANNOT_READ, CANNOT_READ],
        firstMinute: 400,
        securityCase: reopened,
      }),
    ).toEqual([
      {
        wait: 2,
        state: SecurityCaseStepCheckState.CannotTell,
        readFailures: 1,
        isStillReading: undefined,
      },
      {
        wait: 4,
        state: SecurityCaseStepCheckState.CannotTell,
        readFailures: 2,
        isStillReading: undefined,
      },
    ]);

    // And when it can read, it says what it found.
    rows = beforeClose();
    expect(
      await runWhenDue({
        evidences: [{ appRequests: requests(5, { minute: 395, status: 200 }) }],
        firstMinute: 400,
        securityCase: reopened,
      }),
    ).toEqual([
      {
        wait: 5,
        state: SecurityCaseStepCheckState.NotDone,
        readFailures: undefined,
        isStillReading: undefined,
      },
    ]);
  });
});

// ---------- An address's requests, counted once, through the checks of a case ----------

/*
 * The checks of a case, reading the app's requests from ClickHouse
 * through the project's own readers (createStepCheckEvidence), the
 * statements answered as ClickHouse counts them and the counts kept in the
 * shared cache: a case whose window nobody counted yet - one open before
 * the upgrade - is counted over checks a minute apart, then says what it
 * found, and every check after it reads only the last hour or so.
 */
describe("an address's requests, counted once, through the checks of a case", () => {
  const REQUESTS_KEY: string = "confirm:requests";
  // Ten hours of a scanner's probes, every one turned away.
  const PROBES: Array<AppRequest> = requests(40, {
    minute: -30,
    status: 404,
    everyMinutes: 15,
  });
  let logs: FakeClickhouse;
  let spans: FakeClickhouse;

  beforeEach(() => {
    logs = fakeClickhouse({
      source: AddressRequestsSource.Logs,
      requests: PROBES,
    });
    spans = fakeClickhouse({ source: AddressRequestsSource.Spans });
    getJestSpyOn(LogService, "executeQuery").mockImplementation(
      logs.executeQuery,
    );
    getJestSpyOn(SpanService, "executeQuery").mockImplementation(
      spans.executeQuery,
    );
    stubAddressRequestsCache();
    stubReadClock();
  });

  async function checkAt(minute: number): Promise<SecurityCaseStepCheck> {
    logs.nowMinute = minute;
    spans.nowMinute = minute;

    await SecurityCaseStepCheckRunner.checkCase({
      securityCase: scannerCase(),
      now: at(minute),
      evidence: (securityCase: StepCheckCase): StepCheckEvidence => {
        return createStepCheckEvidence({ securityCase, now: at(minute) });
      },
      checks: [RequestsStepCheck],
    });
    keepEveryWrite();

    return stepRow(REQUESTS_KEY);
  }

  // The minutes of logs a statement read: each of its stretches.
  function minutesRead(answered: AnsweredStatement): number {
    return answered.ranges.reduce(
      (
        sum: number,
        range: { start: Date; end: Date; isEndIncluded: boolean },
      ): number => {
        return sum + (range.end.getTime() - range.start.getTime()) / MINUTE;
      },
      0,
    );
  }

  test("a window nobody counted is counted over checks a minute apart, then the step says what it found; the next checks read the last hour or so", async () => {
    // Slow logs: three hour reads take longer than a check spends counting.
    logs.bucketReadMs = 8000;

    let minute: number = 600;
    let row: SecurityCaseStepCheck = await checkAt(minute);
    let checks: number = 1;

    while (row.state === SecurityCaseStepCheckState.CannotTell && checks < 15) {
      expect(dataOf(row)).toEqual({ readFailed: true, isStillReading: true });
      expect(row.nextCheckAt).toEqual(at(minute + 1));
      minute += 1;
      row = await checkAt(minute);
      checks++;
    }

    expect(checks).toBeGreaterThan(1);
    expect(row.state).toBe(SecurityCaseStepCheckState.Verified);
    expect(dataOf(row)).toMatchObject({ requests: 40, rejected: 40 });
    expect(dataOf(row)["readFailures"]).toBeUndefined();

    // Ten hours, an hour a read, each counted once.
    const counted: Array<string> = bucketReads(logs.answered).map(
      (range: [number, number]): string => {
        return range.join("..");
      },
    );

    expect(counted).toHaveLength(10);
    expect(new Set(counted).size).toBe(10);
    // Nothing read of the rest of the window until every quarter hour was counted.
    expect(rangeReads(logs.answered)).toHaveLength(1);

    // The next check: the last hour or so, and a new quarter hour at most.
    const before: number = logs.answered.length;
    const next: Date = new Date(row.nextCheckAt!);

    row = await checkAt(
      minute + (next.getTime() - at(minute).getTime()) / MINUTE,
    );

    const sent: Array<AnsweredStatement> = logs.answered.slice(before);

    expect(row.state).toBe(SecurityCaseStepCheckState.Verified);
    expect(bucketReads(sent).length).toBeLessThanOrEqual(1);

    for (const answered of sent) {
      expect(minutesRead(answered)).toBeLessThanOrEqual(90);
    }
  });

  test("a read that runs out of time partway is a failure, told so and tried again later; the next check goes on from what was kept", async () => {
    logs.failingBucketReads.add(1);

    let row: SecurityCaseStepCheck = await checkAt(600);

    expect(row.state).toBe(SecurityCaseStepCheckState.CannotTell);
    expect(dataOf(row)).toEqual({ readFailed: true, readFailures: 1 });
    expect(row.nextCheckAt).toEqual(at(602));
    // The hour counted before the read that failed is kept.
    expect(bucketReads(logs.answered)).toEqual([[480, 540]]);

    row = await checkAt(602);

    expect(row.state).toBe(SecurityCaseStepCheckState.Verified);
    expect(dataOf(row)["readFailures"]).toBeUndefined();
    expect(row.nextCheckAt).toEqual(at(607));
    // Every quarter hour counted once, the one that failed counted when it was read again.
    expect(new Set(bucketReads(logs.answered).map(String)).size).toBe(10);
    expect(bucketReads(logs.answered)).toHaveLength(10);
  });
});
