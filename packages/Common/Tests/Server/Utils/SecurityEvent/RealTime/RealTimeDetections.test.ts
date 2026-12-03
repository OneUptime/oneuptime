import DetectionRule from "../../../../../Models/DatabaseModels/DetectionRule";
import Queue, {
  QueueBulkJobInput,
} from "../../../../../Server/Infrastructure/Queue";
import DetectionRuleService from "../../../../../Server/Services/DetectionRuleService";
import { TelemetryServiceMetadata } from "../../../../../Server/Services/OpenTelemetryIngestService";
import DetectionRuleEvaluator from "../../../../../Server/Utils/SecurityEvent/DetectionRuleEvaluator";
import RealTimeDetectionJob, {
  getRealTimeEventsCondition,
  readRealTimeJobData,
} from "../../../../../Server/Utils/SecurityEvent/RealTime/RealTimeDetectionJob";
import RealTimeDetections, {
  REAL_TIME_DETECTION_JOB,
  REAL_TIME_EVENTS_PER_JOB,
  REAL_TIME_FIRST_DELAY_MS,
  REAL_TIME_MAX_ATTEMPTS,
  REAL_TIME_RULES_CACHE_TTL_MS,
  REAL_TIME_TIME_PADDING_MS,
  RealTimeArrival,
  RealTimeJobData,
  RealTimeJobRule,
  RealTimeRule,
  getRealTimeArrival,
  readRowTime,
} from "../../../../../Server/Utils/SecurityEvent/RealTime/RealTimeDetections";
import RealTimeJobs, {
  REAL_TIME_HANDOVER_MARGIN_MS,
  REAL_TIME_WINDOWED_FIRST_DELAY_MS,
  getRealTimeHandoverWindow,
  getRealTimeJobDelayInMs,
} from "../../../../../Server/Utils/SecurityEvent/RealTime/RealTimeJobs";
import ProjectSigmaRules from "../../../../../Server/Utils/SecurityEvent/Correlation/ProjectSigmaRules";
import EventLoop, {
  EVENT_LOOP_BUDGET_MS,
} from "../../../../../Server/Utils/EventLoop";
import logger from "../../../../../Server/Utils/Logger";
import { SigmaRuleReferenceResolver } from "../../../../../Types/SecurityEvent/SigmaCorrelation";
import { indexSigmaRules } from "../../../../../Utils/SecurityEvent/Sigma/SigmaRuleIndex";
import { buildSecurityEventDbRow } from "../../../../../Server/Utils/SecurityEvent/SecurityEventRow";
import {
  DETECTION_EVALUATION_DELAY_IN_SECONDS,
  DETECTION_MAX_LOOKBACK_IN_MINUTES,
  DETECTION_MAX_WINDOWS_PER_RUN,
} from "../../../../../Types/SecurityEvent/DetectionFindingConstants";
import OneUptimeDate from "../../../../../Types/Date";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import NormalizedSecurityEvent from "../../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import OcsfSeverity from "../../../../../Types/SecurityEvent/OcsfSeverity";
import ServiceType from "../../../../../Types/Telemetry/ServiceType";
import { getJestSpyOn } from "../../../../Spy";
import StoredJobsQueueInMemory from "../../../TestingUtils/StoredJobsQueueInMemory";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import timers from "timers";
import { FindOperator } from "typeorm";

/*
 * The screen gives the event loop a turn every few hundred rows
 * (EventLoop.yieldToEventLoop, setImmediate), and Common's jest environment
 * is jsdom, which has no setImmediate: lend it Node's, as
 * MultipartFormData.test.ts does.
 */
if (
  typeof (globalThis as unknown as { setImmediate?: unknown }).setImmediate !==
  "function"
) {
  (globalThis as unknown as { setImmediate: unknown }).setImmediate =
    timers.setImmediate;
}

/*
 * Real-time detection rules, both halves: a write's rows screened against
 * the project's real-time rules (kept for half a minute, never failing the
 * write) - a single rule against its detection, a correlation against
 * every rule it reads - and one job queued for the events some rule may
 * match, with every such rule and when the write arrived, its events in
 * chunks (#12268); and the job, which reads its rules at once, confirms
 * only for those still on and in real time, counts once for all of them
 * whether its events can be read - waiting, twice as long each time, for
 * events not yet readable - and hands each rule's own query its events: in
 * the seconds the write arrived for a rule that fires on one event, the
 * windows around them for one that counts, a dozen at most a job, after a
 * little longer.
 */

type Spy = ReturnType<typeof getJestSpyOn>;

const PROJECT_ID: ObjectID = new ObjectID(
  "41414141-4141-4414-8414-414141414141",
);
const RULE_ID: string = "42424242-4242-4424-8424-424242424242";
const OTHER_RULE_ID: string = "43434343-4343-4434-8434-434343434343";

const SERVICE: TelemetryServiceMetadata = {
  serviceName: "Real-time fixtures",
  primaryEntityId: new ObjectID("44444444-4444-4444-8444-444444444444"),
  primaryEntityType: ServiceType.OpenTelemetry,
  dataRententionInDays: 15,
  serviceRetentionConfig: null,
  serviceRetentionInDays: null,
  projectRetentionConfig: null,
  projectRetentionInDays: 15,
};

const AUDIT_CLEARED: string = `title: Audit log cleared
level: high
detection:
  selection:
    activityName|contains: cleared
  condition: selection`;

const ROOT_SIGN_IN: string = `title: Root sign-in
level: critical
detection:
  selection:
    principalUser: root
    statusName: Success
  condition: selection`;

function event(overrides: Partial<NormalizedSecurityEvent>): JSONObject {
  return buildSecurityEventDbRow({
    normalized: {
      time: new Date("2026-10-30T09:00:00.000Z"),
      eventUid: "fixture",
      categoryUid: 3,
      categoryName: "Identity & Access Management",
      classUid: 3002,
      className: "Authentication",
      activityName: "Logon",
      severityId: 1,
      severityName: OcsfSeverity.Informational,
      statusName: "Success",
      message: "",
      vendorName: "Fixture",
      productName: "Fixture",
      ruleId: "",
      ruleName: "",
      mitreTactics: [],
      mitreTechniques: [],
      principalUser: "alice",
      principalHost: "",
      principalIp: "",
      principalProcess: "",
      processName: "",
      processPath: "",
      processCommandLine: "",
      parentProcessName: "",
      parentProcessPath: "",
      parentProcessCommandLine: "",
      targetUser: "",
      targetHost: "",
      targetIp: "",
      targetPort: 0,
      targetResource: "",
      observables: [],
      attributes: {},
      ...overrides,
    },
    projectId: PROJECT_ID,
    serviceMetadata: SERVICE,
    retentionDays: 15,
  });
}

function storedRule(id: string, sigmaRuleYaml: string): DetectionRule {
  const rule: DetectionRule = new DetectionRule();
  rule._id = id;
  rule.projectId = PROJECT_ID;
  rule.sigmaRuleYaml = sigmaRuleYaml;
  rule.isEnabled = true;
  rule.isRealTime = true;
  return rule;
}

let findBy: Spy;
// A handover's add, on its own.
let addJob: Spy;
// Every confirming job's: a write's jobs together, or a job's next.
let addJobs: Spy;

beforeEach(() => {
  RealTimeDetections.clearCache();
  findBy = getJestSpyOn(DetectionRuleService, "findBy").mockResolvedValue([
    storedRule(RULE_ID, AUDIT_CLEARED),
    storedRule(OTHER_RULE_ID, ROOT_SIGN_IN),
  ] as never);
  addJob = getJestSpyOn(Queue, "addJob").mockResolvedValue(undefined as never);
  addJobs = getJestSpyOn(Queue, "addJobs").mockResolvedValue([] as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  RealTimeDetections.clearCache();
});

// Every confirming job queued, in order, as the queue was handed it.
function queuedJobs(): Array<QueueBulkJobInput> {
  return addJobs.mock.calls.flatMap(
    (call: Array<unknown>): Array<QueueBulkJobInput> => {
      return call[1] as Array<QueueBulkJobInput>;
    },
  );
}

function jobs(): Array<RealTimeJobData> {
  return queuedJobs().map((job: QueueBulkJobInput): RealTimeJobData => {
    return job.data as unknown as RealTimeJobData;
  });
}

// When rows arrived, as their createdAt says: whole seconds, the first and the last.
function arrivalOf(rows: Array<JSONObject>): RealTimeArrival {
  const times: Array<number> = rows.map((row: JSONObject): number => {
    return readRowTime(row["createdAt"])!.getTime();
  });

  return {
    startTime: new Date(Math.min(...times)).toISOString(),
    endTime: new Date(Math.max(...times)).toISOString(),
  };
}

// The values a QueryHelper.any filter holds.
function anyOf(filter: unknown): Array<string> {
  const parameters: Record<string, unknown> | undefined =
    filter instanceof FindOperator
      ? (filter.objectLiteralParameters as Record<string, unknown>)
      : undefined;
  const value: unknown = parameters ? Object.values(parameters)[0] : undefined;

  return Array.isArray(value) ? value.map(String) : [];
}

describe("RealTimeDetections.screen: a write's half", () => {
  test("reads the project's enabled real-time rules, as OneUptime", async () => {
    await RealTimeDetections.screen({
      projectId: PROJECT_ID,
      rows: [event({})],
    });

    expect(findBy).toHaveBeenCalledTimes(1);
    expect(
      (findBy.mock.calls[0]![0] as { query: JSONObject; props: JSONObject })
        .query,
    ).toEqual({ projectId: PROJECT_ID, isEnabled: true, isRealTime: true });
    expect((findBy.mock.calls[0]![0] as { props: JSONObject }).props).toEqual({
      isRoot: true,
    });
  });

  test("queues one confirming job for the events some rule may match: each rule's, when they happened, and when they arrived", async () => {
    const cleared: JSONObject = event({
      activityName: "Audit log cleared",
      time: new Date("2026-10-30T09:00:01.000Z"),
    });
    const root: JSONObject = event({
      principalUser: "ROOT",
      time: new Date("2026-10-30T09:00:02.000Z"),
    });
    const quiet: JSONObject = event({});

    const queued: number = await RealTimeDetections.screen({
      projectId: PROJECT_ID,
      rows: [cleared, root, quiet],
    });

    expect(queued).toBe(1);
    expect(jobs()).toEqual([
      {
        projectId: PROJECT_ID.toString(),
        events: [
          { id: cleared["_id"], time: "2026-10-30T09:00:01.000Z" },
          { id: root["_id"], time: "2026-10-30T09:00:02.000Z" },
        ],
        rules: [
          { ruleId: RULE_ID, events: [0] },
          { ruleId: OTHER_RULE_ID, events: [1] },
        ],
        attempt: 1,
        arrival: arrivalOf([cleared, root]),
      },
    ]);

    const options: { delayInMs: number; attempts: number } = queuedJobs()[0]!
      .options as { delayInMs: number; attempts: number };

    expect(queuedJobs()[0]!.jobName).toBe(REAL_TIME_DETECTION_JOB);
    expect(options).toEqual({
      delayInMs: REAL_TIME_FIRST_DELAY_MS,
      attempts: 1,
    });
    // A job id of its own: the first event, the attempt, and how far it went on.
    expect(queuedJobs()[0]!.jobId).toBe(
      `real-time-detection-${String(cleared["_id"])}-1-0`,
    );
  });

  test("an event several rules may match is named once, and each of them names it", async () => {
    const root: JSONObject = event({ principalUser: "root" });
    const both: JSONObject = event({
      principalUser: "root",
      activityName: "Audit log cleared",
    });

    await expect(
      RealTimeDetections.screen({ projectId: PROJECT_ID, rows: [root, both] }),
    ).resolves.toBe(1);

    expect(jobs()[0]!.events).toEqual([
      { id: root["_id"], time: "2026-10-30T09:00:00.000Z" },
      { id: both["_id"], time: "2026-10-30T09:00:00.000Z" },
    ]);
    expect(jobs()[0]!.rules).toEqual([
      { ruleId: RULE_ID, events: [1] },
      { ruleId: OTHER_RULE_ID, events: [0, 1] },
    ]);
  });

  test("says when the write arrived from its rows' createdAt, and nothing when one of them does not say", async () => {
    expect(
      getRealTimeArrival([
        { createdAt: "2026-10-30 09:00:02" },
        { createdAt: "2026-10-30 09:00:01" },
        { createdAt: "2026-10-30T09:00:03.250Z" },
      ]),
    ).toEqual({
      startTime: "2026-10-30T09:00:01.000Z",
      endTime: "2026-10-30T09:00:04.000Z",
    });
    expect(
      getRealTimeArrival([{ createdAt: "2026-10-30 09:00:02" }, {}]),
    ).toBeUndefined();
    expect(getRealTimeArrival([])).toBeUndefined();

    // A row that does not say: its job reads by the events' ids and times alone.
    const unstamped: JSONObject = event({ activityName: "log cleared" });
    delete unstamped["createdAt"];

    await RealTimeDetections.screen({
      projectId: PROJECT_ID,
      rows: [event({ activityName: "log cleared" }), unstamped],
    });

    expect(jobs()).toHaveLength(1);
    expect("arrival" in jobs()[0]!).toBe(false);
  });

  test("queues nothing when no event may match", async () => {
    await expect(
      RealTimeDetections.screen({
        projectId: PROJECT_ID,
        rows: [event({}), event({ principalUser: "bob" })],
      }),
    ).resolves.toBe(0);
    expect(addJobs).not.toHaveBeenCalled();
  });

  test("hands a rule's candidates over in jobs of at most 500 events", async () => {
    const rows: Array<JSONObject> = [];

    for (let index: number = 0; index < REAL_TIME_EVENTS_PER_JOB + 3; index++) {
      rows.push(event({ activityName: "log cleared" }));
    }

    await RealTimeDetections.screen({ projectId: PROJECT_ID, rows });

    expect(
      jobs().map((job: RealTimeJobData): number => {
        return job.events.length;
      }),
    ).toEqual([REAL_TIME_EVENTS_PER_JOB, 3]);
    // Each job names the rule's events by their places in its own events.
    expect(jobs()[1]!.rules).toEqual([{ ruleId: RULE_ID, events: [0, 1, 2] }]);
    // Both in one call to the queue, none on its own (#12586).
    expect(addJobs).toHaveBeenCalledTimes(1);
    expect(addJob).not.toHaveBeenCalled();
  });

  test("a write's chunks hold every rule's events where the write did", async () => {
    const rows: Array<JSONObject> = [];

    for (let index: number = 0; index < REAL_TIME_EVENTS_PER_JOB + 1; index++) {
      rows.push(event({ activityName: "log cleared" }));
    }

    const root: JSONObject = event({ principalUser: "root" });
    rows.push(root);

    await expect(
      RealTimeDetections.screen({ projectId: PROJECT_ID, rows }),
    ).resolves.toBe(2);

    expect(jobs()[0]!.rules).toEqual([
      {
        ruleId: RULE_ID,
        events: Array.from(
          { length: REAL_TIME_EVENTS_PER_JOB },
          (_value: unknown, place: number): number => {
            return place;
          },
        ),
      },
    ]);
    expect(
      jobs()[1]!.events.map((candidate: { id: string }): string => {
        return candidate.id;
      }),
    ).toEqual([rows[REAL_TIME_EVENTS_PER_JOB]!["_id"], root["_id"]]);
    expect(jobs()[1]!.rules).toEqual([
      { ruleId: RULE_ID, events: [0] },
      { ruleId: OTHER_RULE_ID, events: [1] },
    ]);
  });

  test("keeps a project's rules for half a minute, then reads them again", async () => {
    const now: Spy = getJestSpyOn(OneUptimeDate, "getCurrentDate");
    const start: number = new Date("2026-10-30T09:00:00.000Z").getTime();

    now.mockReturnValue(new Date(start) as never);
    await RealTimeDetections.screen({
      projectId: PROJECT_ID,
      rows: [event({})],
    });

    now.mockReturnValue(
      new Date(start + REAL_TIME_RULES_CACHE_TTL_MS - 1) as never,
    );
    await RealTimeDetections.screen({
      projectId: PROJECT_ID,
      rows: [event({})],
    });
    expect(findBy).toHaveBeenCalledTimes(1);

    now.mockReturnValue(
      new Date(start + REAL_TIME_RULES_CACHE_TTL_MS) as never,
    );
    await RealTimeDetections.screen({
      projectId: PROJECT_ID,
      rows: [event({})],
    });
    expect(findBy).toHaveBeenCalledTimes(2);
    expect(REAL_TIME_RULES_CACHE_TTL_MS).toBe(30 * 1000);
  });

  test("a project with no real-time rule is remembered as such, and costs no read per write", async () => {
    findBy.mockResolvedValue([] as never);

    for (let write: number = 0; write < 5; write++) {
      await RealTimeDetections.screen({
        projectId: PROJECT_ID,
        rows: [event({ activityName: "log cleared" })],
      });
    }

    expect(findBy).toHaveBeenCalledTimes(1);
    expect(addJobs).not.toHaveBeenCalled();
  });

  test("writes that arrive together read the project's rules once", async () => {
    await Promise.all([
      RealTimeDetections.screen({ projectId: PROJECT_ID, rows: [event({})] }),
      RealTimeDetections.screen({ projectId: PROJECT_ID, rows: [event({})] }),
      RealTimeDetections.screen({ projectId: PROJECT_ID, rows: [event({})] }),
    ]);

    expect(findBy).toHaveBeenCalledTimes(1);
  });

  test("a rule that no longer reads is left out, and costs the write nothing", async () => {
    const error: Spy = getJestSpyOn(logger, "error").mockImplementation((() => {
      return undefined;
    }) as never);
    findBy.mockResolvedValue([
      storedRule(RULE_ID, "detection: [not yaml"),
    ] as never);

    await expect(
      RealTimeDetections.screen({
        projectId: PROJECT_ID,
        rows: [event({ activityName: "log cleared" })],
      }),
    ).resolves.toBe(0);

    expect(addJobs).not.toHaveBeenCalled();
    expect(String(error.mock.calls[0]![0])).toContain(
      `rule ${RULE_ID} could not be read`,
    );
  });

  test("reads what tells a rule that counts from one that fires on each event", async () => {
    await RealTimeDetections.screen({
      projectId: PROJECT_ID,
      rows: [event({})],
    });

    expect((findBy.mock.calls[0]![0] as { select: JSONObject }).select).toEqual(
      {
        _id: true,
        projectId: true,
        sigmaRuleYaml: true,
        matchCountThreshold: true,
        distinctCountField: true,
      },
    );
  });

  test("a correlation is screened against every rule it reads, and its job counts in windows", async () => {
    findBy.mockResolvedValue([
      storedRule(
        OTHER_RULE_ID,
        `title: Failures, then a success
correlation:
  type: temporal_ordered
  rules: [failed, succeeded]
  group-by: [principalUser]
  timespan: 10m
---
title: Failed
name: failed
detection:
  selection:
    statusName: Failure
  condition: selection
---
title: Succeeded
name: succeeded
detection:
  selection:
    statusName: Success
    principalUser: alice
  condition: selection`,
      ),
    ] as never);

    const failure: JSONObject = event({
      statusName: "Failure",
      principalUser: "bob",
    });
    const success: JSONObject = event({ statusName: "Success" });
    // A success of somebody else's matches neither rule.
    const neither: JSONObject = event({
      statusName: "Success",
      principalUser: "carol",
    });

    await expect(
      RealTimeDetections.screen({
        projectId: PROJECT_ID,
        rows: [failure, success, neither],
      }),
    ).resolves.toBe(1);

    expect(jobs()).toEqual([
      {
        projectId: PROJECT_ID.toString(),
        events: [
          { id: failure["_id"], time: "2026-10-30T09:00:00.000Z" },
          { id: success["_id"], time: "2026-10-30T09:00:00.000Z" },
        ],
        rules: [
          { ruleId: OTHER_RULE_ID, events: [0, 1], countsInWindows: true },
        ],
        attempt: 1,
        arrival: arrivalOf([failure, success]),
      },
    ]);
    // It reads what every write before its own brought: a job of rules that count waits longer.
    expect(queuedJobs()[0]!.options!.delayInMs).toBe(
      REAL_TIME_WINDOWED_FIRST_DELAY_MS,
    );
  });

  test("a counting step's rules are screened as the step reads them", async () => {
    findBy.mockResolvedValue([
      storedRule(
        RULE_ID,
        `title: Burst
correlation:
  type: event_count
  rules: [cleared, deleted]
  group-by: [principalHost]
  timespan: 5m
  condition:
    gte: 3
---
title: Cleared
name: cleared
detection:
  selection:
    activityName|contains: cleared
  condition: selection
---
title: Deleted
name: deleted
detection:
  selection:
    activityName|contains: deleted
  condition: selection`,
      ),
    ] as never);

    await RealTimeDetections.screen({
      projectId: PROJECT_ID,
      rows: [
        event({ activityName: "log cleared" }),
        event({ activityName: "file deleted" }),
        event({ activityName: "Logon" }),
      ],
    });

    expect(jobs()).toHaveLength(1);
    expect(jobs()[0]!.events).toHaveLength(2);
    expect(jobs()[0]!.rules![0]!.countsInWindows).toBe(true);
  });

  test("a single rule that counts - a threshold above 1, a distinct count - is told from one that fires on each event, which a write's job does not keep waiting", async () => {
    const counting: DetectionRule = storedRule(RULE_ID, AUDIT_CLEARED);
    counting.matchCountThreshold = 5;
    const distinct: DetectionRule = storedRule(OTHER_RULE_ID, ROOT_SIGN_IN);
    distinct.distinctCountField = "principalHost";
    const single: DetectionRule = storedRule(
      "45454545-4545-4454-8454-454545454545",
      AUDIT_CLEARED,
    );
    single.matchCountThreshold = 1;
    single.distinctCountField = "  ";
    findBy.mockResolvedValue([counting, distinct, single] as never);

    await RealTimeDetections.screen({
      projectId: PROJECT_ID,
      rows: [
        event({ activityName: "Audit log cleared" }),
        event({ principalUser: "root" }),
      ],
    });

    expect(jobs()).toHaveLength(1);
    expect(
      jobs()[0]!.rules!.map((rule: RealTimeJobRule): [string, boolean] => {
        return [rule.ruleId, rule.countsInWindows === true];
      }),
    ).toEqual([
      [RULE_ID, true],
      [OTHER_RULE_ID, true],
      ["45454545-4545-4454-8454-454545454545", false],
    ]);
    // The rule that fires on each event is confirmed first; the job goes on for the ones that count.
    expect(queuedJobs()[0]!.options!.delayInMs).toBe(REAL_TIME_FIRST_DELAY_MS);
  });

  test("a correlation that names the project's other rules reads them, without itself, and is screened against them", async () => {
    const resolver: SigmaRuleReferenceResolver = indexSigmaRules([
      {
        id: "46464646-4646-4464-8464-464646464646",
        sigmaRuleYaml: `title: Failed sign-in
name: failed_sign_in
detection:
  selection:
    statusName: Failure
  condition: selection`,
      },
    ]);
    const load: Spy = getJestSpyOn(ProjectSigmaRules, "load").mockResolvedValue(
      resolver as never,
    );
    findBy.mockResolvedValue([
      storedRule(
        RULE_ID,
        `title: Brute force
correlation:
  type: event_count
  rules: [failed_sign_in]
  group-by: [principalIp]
  timespan: 5m
  condition:
    gte: 10`,
      ),
    ] as never);

    const failure: JSONObject = event({ statusName: "Failure" });

    await RealTimeDetections.screen({
      projectId: PROJECT_ID,
      rows: [failure, event({})],
    });

    expect(load).toHaveBeenCalledTimes(1);
    expect(load.mock.calls[0]![0]).toEqual(PROJECT_ID);
    expect(
      (load.mock.calls[0]![1] as { excludeRuleId?: ObjectID }).excludeRuleId,
    ).toEqual(new ObjectID(RULE_ID));
    expect(jobs()).toHaveLength(1);
    expect(jobs()[0]!.events).toEqual([
      { id: failure["_id"], time: "2026-10-30T09:00:00.000Z" },
    ]);
  });

  test("a rule whose YAML holds every rule it reads reads no other", async () => {
    const load: Spy = getJestSpyOn(ProjectSigmaRules, "load");

    await RealTimeDetections.screen({
      projectId: PROJECT_ID,
      rows: [event({})],
    });

    expect(load).not.toHaveBeenCalled();
  });

  test("a correlation naming a rule the project no longer has screens nothing, and says it could not be read", async () => {
    const error: Spy = getJestSpyOn(logger, "error").mockImplementation((() => {
      return undefined;
    }) as never);
    getJestSpyOn(ProjectSigmaRules, "load").mockResolvedValue(
      indexSigmaRules([]) as never,
    );
    findBy.mockResolvedValue([
      storedRule(
        RULE_ID,
        `title: Brute force
correlation:
  type: event_count
  rules: [gone]
  group-by: [principalIp]
  timespan: 5m
  condition:
    gte: 10`,
      ),
    ] as never);

    await expect(
      RealTimeDetections.screen({
        projectId: PROJECT_ID,
        rows: [event({ statusName: "Failure" })],
      }),
    ).resolves.toBe(0);

    expect(addJobs).not.toHaveBeenCalled();
    expect(String(error.mock.calls[0]![0])).toContain(
      `rule ${RULE_ID} could not be read`,
    );
    // Why: the rule it names, which the project no longer has.
    expect(String(error.mock.calls[1]![0])).toContain("gone");
  });

  test("never fails the write: a read or a queue that fails is logged, nothing more", async () => {
    findBy.mockRejectedValue(new Error("Postgres is down") as never);

    await expect(
      RealTimeDetections.screen({ projectId: PROJECT_ID, rows: [event({})] }),
    ).resolves.toBe(0);

    RealTimeDetections.clearCache();
    findBy.mockResolvedValue([storedRule(RULE_ID, AUDIT_CLEARED)] as never);
    addJobs.mockRejectedValue(new Error("Redis is down") as never);

    await expect(
      RealTimeDetections.screen({
        projectId: PROJECT_ID,
        rows: [event({ activityName: "log cleared" })],
      }),
    ).resolves.toBe(0);
  });

  test("an empty write reads nothing", async () => {
    await expect(
      RealTimeDetections.screen({ projectId: PROJECT_ID, rows: [] }),
    ).resolves.toBe(0);
    expect(findBy).not.toHaveBeenCalled();
  });

  test("reads a row's time as it is written for ClickHouse", () => {
    expect(readRowTime("2026-10-30 09:00:01.250")?.toISOString()).toBe(
      "2026-10-30T09:00:01.250Z",
    );
    expect(readRowTime("2026-10-30T09:00:01.000Z")?.toISOString()).toBe(
      "2026-10-30T09:00:01.000Z",
    );
    expect(readRowTime("")).toBeNull();
    expect(readRowTime("not a time")).toBeNull();
    expect(readRowTime(42)).toBeNull();
  });
});

describe("RealTimeDetectionJob: the worker's half", () => {
  const ARRIVAL: RealTimeArrival = {
    startTime: "2026-10-30T09:00:06.000Z",
    endTime: "2026-10-30T09:00:07.000Z",
  };
  const JOB: RealTimeJobData = {
    projectId: PROJECT_ID.toString(),
    events: [
      { id: "row-1", time: "2026-10-30T09:00:01.000Z" },
      { id: "row-2", time: "2026-10-30T09:00:05.000Z" },
    ],
    rules: [{ ruleId: RULE_ID, events: [0, 1] }],
    attempt: 1,
    arrival: ARRIVAL,
  };
  const COUNTING_RULE_ID: string = "47474747-4747-4474-8474-474747474747";

  // A rule that counts: five matches of a group in a window of its interval.
  function countingRule(id: string = COUNTING_RULE_ID): DetectionRule {
    const rule: DetectionRule = storedRule(id, AUDIT_CLEARED);
    rule.matchCountThreshold = 5;
    rule.evaluationIntervalInMinutes = 1;
    return rule;
  }

  let countReadable: Spy;
  let evaluateRealTime: Spy;

  beforeEach(() => {
    findBy.mockResolvedValue([storedRule(RULE_ID, AUDIT_CLEARED)] as never);
    countReadable = getJestSpyOn(
      RealTimeDetectionJob,
      "countReadable",
    ).mockResolvedValue(2 as never);
    evaluateRealTime = getJestSpyOn(
      DetectionRuleEvaluator,
      "evaluateRealTime",
    ).mockResolvedValue(null as never);
  });

  test("confirms the events with the rule's own query, restricted to them, over the times they happened and the seconds they arrived", async () => {
    await RealTimeDetectionJob.evaluate(JOB);

    // The job's rules, read at once, as OneUptime.
    expect(findBy).toHaveBeenCalledTimes(1);

    const read: {
      query: JSONObject;
      limit: number;
      props: JSONObject;
    } = findBy.mock.calls[0]![0] as never;

    expect(read.query["projectId"]).toEqual(PROJECT_ID);
    expect(anyOf(read.query["_id"])).toEqual([RULE_ID]);
    expect(read.limit).toBe(1);
    expect(read.props).toEqual({ isRoot: true });

    // One count, by the events' ids and times and the seconds they arrived.
    expect(countReadable).toHaveBeenCalledTimes(1);
    expect(countReadable.mock.calls[0]![0]).toEqual({
      projectId: PROJECT_ID,
      ids: ["row-1", "row-2"],
      startTime: new Date(
        new Date("2026-10-30T09:00:01.000Z").getTime() -
          REAL_TIME_TIME_PADDING_MS,
      ),
      endTime: new Date(
        new Date("2026-10-30T09:00:05.000Z").getTime() +
          REAL_TIME_TIME_PADDING_MS,
      ),
      arrival: ARRIVAL,
    });

    expect(evaluateRealTime).toHaveBeenCalledTimes(1);

    const run: {
      restrictTo: { query: string; query_params: JSONObject };
      startTime: Date;
      endTime: Date;
      candidates: unknown;
    } = evaluateRealTime.mock.calls[0]![1] as never;

    expect(run.startTime.toISOString()).toBe(
      new Date(
        new Date("2026-10-30T09:00:01.000Z").getTime() -
          REAL_TIME_TIME_PADDING_MS,
      ).toISOString(),
    );
    expect(run.endTime.toISOString()).toBe(
      new Date(
        new Date("2026-10-30T09:00:05.000Z").getTime() +
          REAL_TIME_TIME_PADDING_MS,
      ).toISOString(),
    );
    // Restricted by the rows' ids, bound as one parameter, and the write's seconds.
    expect(run.restrictTo.query).toMatch(
      /^_id IN \{p\d+:Array\(String\)\} AND createdAt >= \{p\d+:DateTime\} AND createdAt <= \{p\d+:DateTime\}$/,
    );
    expect(Object.values(run.restrictTo.query_params)).toEqual([
      ["row-1", "row-2"],
      "2026-10-30 09:00:06",
      "2026-10-30 09:00:07",
    ]);
    // The events themselves too: a rule that counts reads the windows they fall in.
    expect(run.candidates).toEqual(JOB.events);
  });

  test("the count is bounded by the seconds the write arrived in, and by the events' times and ids", () => {
    const condition: { query: string; query_params: JSONObject } =
      getRealTimeEventsCondition({
        ids: ["row-1"],
        arrival: ARRIVAL,
      }) as unknown as { query: string; query_params: JSONObject };

    expect(condition.query).toContain("createdAt >= {");
    expect(condition.query).toContain("createdAt <= {");

    // A job that does not know when its write arrived reads by the ids alone.
    expect(
      (
        getRealTimeEventsCondition({ ids: ["row-1"] }) as unknown as {
          query: string;
        }
      ).query,
    ).toMatch(/^_id IN \{p\d+:Array\(String\)\}$/);
  });

  test("N rules on one write make one count, and each rule reads only its own events", async () => {
    const third: string = "48484848-4848-4484-8484-484848484848";
    findBy.mockResolvedValue([
      storedRule(RULE_ID, AUDIT_CLEARED),
      storedRule(OTHER_RULE_ID, ROOT_SIGN_IN),
      storedRule(third, AUDIT_CLEARED),
    ] as never);
    countReadable.mockResolvedValue(3 as never);

    await RealTimeDetectionJob.evaluate({
      ...JOB,
      events: [
        { id: "row-1", time: "2026-10-30T09:00:01.000Z" },
        { id: "row-2", time: "2026-10-30T09:00:05.000Z" },
        { id: "row-3", time: "2026-10-30T09:00:09.000Z" },
      ],
      rules: [
        { ruleId: RULE_ID, events: [0] },
        { ruleId: OTHER_RULE_ID, events: [1, 2] },
        { ruleId: third, events: [0, 2] },
      ],
    });

    expect(findBy).toHaveBeenCalledTimes(1);
    expect(
      anyOf((findBy.mock.calls[0]![0] as { query: JSONObject }).query["_id"]),
    ).toEqual([RULE_ID, OTHER_RULE_ID, third]);
    expect(countReadable).toHaveBeenCalledTimes(1);
    expect((countReadable.mock.calls[0]![0] as { ids: unknown }).ids).toEqual([
      "row-1",
      "row-2",
      "row-3",
    ]);
    expect(
      evaluateRealTime.mock.calls.map(
        (call: Array<unknown>): [string, Array<string>] => {
          return [
            (call[0] as DetectionRule).id!.toString(),
            (call[1] as { candidates: Array<{ id: string }> }).candidates.map(
              (candidate: { id: string }): string => {
                return candidate.id;
              },
            ),
          ];
        },
      ),
    ).toEqual([
      [RULE_ID, ["row-1"]],
      [OTHER_RULE_ID, ["row-2", "row-3"]],
      [third, ["row-1", "row-3"]],
    ]);
  });

  test("a write that several rules may match is counted once, from the screen to the worker", async () => {
    // A rule a write's rows may match, as the worker reads it again: by id, whichever read it takes.
    const third: string = "49494949-4949-4494-8494-494949494949";
    const stored: Array<DetectionRule> = [
      storedRule(RULE_ID, AUDIT_CLEARED),
      storedRule(OTHER_RULE_ID, ROOT_SIGN_IN),
      storedRule(third, AUDIT_CLEARED),
    ];
    findBy.mockResolvedValue(stored as never);
    getJestSpyOn(DetectionRuleService, "findOneBy").mockImplementation(((args: {
      query: { _id: string };
    }) => {
      return Promise.resolve(
        stored.find((rule: DetectionRule): boolean => {
          return rule.id!.toString() === args.query._id;
        }) || null,
      );
    }) as never);
    countReadable.mockImplementation(((data: { ids: Array<string> }) => {
      return Promise.resolve(data.ids.length);
    }) as never);

    await RealTimeDetections.screen({
      projectId: PROJECT_ID,
      rows: [
        event({ activityName: "Audit log cleared" }),
        event({ principalUser: "root" }),
      ],
    });

    for (const job of jobs()) {
      await RealTimeDetectionJob.evaluate(readRealTimeJobData(job)!);
    }

    expect(countReadable).toHaveBeenCalledTimes(1);
    expect(evaluateRealTime).toHaveBeenCalledTimes(3);
  });

  test("a rule turned off, back on its schedule, or gone confirms nothing", async () => {
    const off: DetectionRule = storedRule(RULE_ID, AUDIT_CLEARED);
    off.isEnabled = false;
    const scheduled: DetectionRule = storedRule(RULE_ID, AUDIT_CLEARED);
    scheduled.isRealTime = false;

    for (const rules of [[off], [scheduled], []]) {
      findBy.mockResolvedValueOnce(rules as never);
      await RealTimeDetectionJob.evaluate(JOB);
    }

    expect(evaluateRealTime).not.toHaveBeenCalled();
    expect(countReadable).not.toHaveBeenCalled();
  });

  test("the events only a rule turned off since may match are left out of the count", async () => {
    const off: DetectionRule = storedRule(OTHER_RULE_ID, ROOT_SIGN_IN);
    off.isEnabled = false;
    findBy.mockResolvedValue([
      storedRule(RULE_ID, AUDIT_CLEARED),
      off,
    ] as never);
    countReadable.mockResolvedValue(1 as never);

    await RealTimeDetectionJob.evaluate({
      ...JOB,
      rules: [
        { ruleId: RULE_ID, events: [0] },
        { ruleId: OTHER_RULE_ID, events: [1] },
      ],
    });

    expect((countReadable.mock.calls[0]![0] as { ids: unknown }).ids).toEqual([
      "row-1",
    ]);
    expect(evaluateRealTime).toHaveBeenCalledTimes(1);
    expect(addJobs).not.toHaveBeenCalled();
  });

  test("events not readable yet are waited for again, twice as long each time", async () => {
    countReadable.mockResolvedValue(1 as never);

    await RealTimeDetectionJob.evaluate({ ...JOB, attempt: 2 });

    expect(evaluateRealTime).not.toHaveBeenCalled();
    expect(jobs()).toEqual([{ ...JOB, attempt: 3 }]);
    expect(queuedJobs()[0]!.options!.delayInMs).toBe(
      REAL_TIME_FIRST_DELAY_MS * 4,
    );
  });

  test("a job of rules that count is waited for as long again, from its own longer first wait", async () => {
    countReadable.mockResolvedValue(1 as never);
    const counting: RealTimeJobData = {
      ...JOB,
      rules: [{ ruleId: RULE_ID, events: [0, 1], countsInWindows: true }],
      attempt: 2,
    };

    await RealTimeDetectionJob.evaluate(counting);

    expect(jobs()).toEqual([{ ...counting, attempt: 3 }]);
    expect(queuedJobs()[0]!.options!.delayInMs).toBe(
      REAL_TIME_WINDOWED_FIRST_DELAY_MS * 4,
    );
    expect(
      [1, 2, 3, 4, 5].map((attempt: number): number => {
        return getRealTimeJobDelayInMs({ attempt });
      }),
    ).toEqual([5000, 10000, 20000, 40000, 80000]);
    expect(getRealTimeJobDelayInMs({ attempt: 1, countsInWindows: true })).toBe(
      REAL_TIME_WINDOWED_FIRST_DELAY_MS,
    );
    // A job that goes on from another waits out what is left of a rule that counts' own wait.
    expect(getRealTimeJobDelayInMs({ attempt: 1, continued: 1 })).toBe(
      REAL_TIME_WINDOWED_FIRST_DELAY_MS - REAL_TIME_FIRST_DELAY_MS,
    );
    // A job of a rule that counts waits out the writer's batch, five seconds at most.
    expect(REAL_TIME_WINDOWED_FIRST_DELAY_MS).toBeGreaterThanOrEqual(
      REAL_TIME_FIRST_DELAY_MS + 5000,
    );
  });

  test("after the last attempt, what can be read is confirmed; nothing readable confirms nothing", async () => {
    countReadable.mockResolvedValueOnce(1 as never);
    await RealTimeDetectionJob.evaluate({
      ...JOB,
      attempt: REAL_TIME_MAX_ATTEMPTS,
    });

    expect(evaluateRealTime).toHaveBeenCalledTimes(1);
    expect(addJobs).not.toHaveBeenCalled();

    countReadable.mockResolvedValueOnce(0 as never);
    await RealTimeDetectionJob.evaluate({
      ...JOB,
      attempt: REAL_TIME_MAX_ATTEMPTS,
    });

    expect(evaluateRealTime).toHaveBeenCalledTimes(1);
  });

  test("a job with no events, or no rules, does nothing", async () => {
    await RealTimeDetectionJob.evaluate({ ...JOB, events: [] });
    await RealTimeDetectionJob.evaluate({ ...JOB, rules: [] });

    expect(findBy).not.toHaveBeenCalled();
  });

  test("a rule that counts reads its windows once its own wait is over: the job goes on for it, without counting again", async () => {
    findBy.mockResolvedValue([
      storedRule(RULE_ID, AUDIT_CLEARED),
      countingRule(),
    ] as never);

    await RealTimeDetectionJob.evaluate({
      ...JOB,
      rules: [
        { ruleId: RULE_ID, events: [0] },
        { ruleId: COUNTING_RULE_ID, events: [1], countsInWindows: true },
      ],
    });

    // The rule that fires on each event now; the one that counts later.
    expect(
      evaluateRealTime.mock.calls.map((call: Array<unknown>): string => {
        return (call[0] as DetectionRule).id!.toString();
      }),
    ).toEqual([RULE_ID]);
    expect(jobs()).toHaveLength(1);

    const continuation: RealTimeJobData = jobs()[0]!;

    expect(continuation).toEqual({
      projectId: PROJECT_ID.toString(),
      events: [{ id: "row-2", time: "2026-10-30T09:00:05.000Z" }],
      rules: [{ ruleId: COUNTING_RULE_ID, events: [0], countsInWindows: true }],
      attempt: 1,
      arrival: ARRIVAL,
      continued: 1,
    });
    expect(queuedJobs()[0]!.jobId).toBe("real-time-detection-row-2-1-1");
    expect(queuedJobs()[0]!.options!.delayInMs).toBe(
      REAL_TIME_WINDOWED_FIRST_DELAY_MS - REAL_TIME_FIRST_DELAY_MS,
    );

    // The job that goes on reads the windows, and counts nothing again.
    await RealTimeDetectionJob.evaluate(readRealTimeJobData(continuation)!);

    expect(countReadable).toHaveBeenCalledTimes(1);
    expect(evaluateRealTime).toHaveBeenCalledTimes(2);
    expect(
      (evaluateRealTime.mock.calls[1]![0] as DetectionRule).id!.toString(),
    ).toBe(COUNTING_RULE_ID);
    expect(
      (evaluateRealTime.mock.calls[1]![1] as { candidates: unknown })
        .candidates,
    ).toEqual([{ id: "row-2", time: "2026-10-30T09:00:05.000Z" }]);
  });

  test("a job whose events span 500 one-minute windows reads 13 times at most - one count, a dozen windows - and goes on with the rest", async () => {
    evaluateRealTime.mockRestore();
    findBy.mockResolvedValue([countingRule()] as never);
    // The rule, as the worker reads it again: by id, whichever read it takes.
    getJestSpyOn(DetectionRuleService, "findOneBy").mockResolvedValue(
      countingRule() as never,
    );
    countReadable.mockResolvedValue(REAL_TIME_EVENTS_PER_JOB as never);

    // Every window a run of a rule that counts reads: what it found, as the run left it.
    const evaluateRule: Spy = getJestSpyOn(
      DetectionRuleEvaluator,
      "evaluateRule",
    ).mockResolvedValue({
      ruleId: new ObjectID(COUNTING_RULE_ID),
      matchedGroups: 0,
      overflowGroups: 0,
      totalMatches: 0,
      alertsCreated: 0,
      alertsDeduped: 0,
      findingsWritten: 0,
      casesOpened: 0,
      evaluatedAt: new Date("2026-10-30T09:00:00.000Z"),
    } as never);

    // A write a shipper held back: an event a minute, for 500 minutes.
    const start: number = new Date("2026-10-30T00:00:30.000Z").getTime();
    const rows: Array<JSONObject> = [];

    for (let minute: number = 0; minute < REAL_TIME_EVENTS_PER_JOB; minute++) {
      rows.push(
        event({
          activityName: "log cleared",
          time: new Date(start + minute * 60 * 1000),
        }),
      );
    }

    await RealTimeDetections.screen({ projectId: PROJECT_ID, rows });

    expect(jobs()).toHaveLength(1);

    const events: Array<{ id: string; time: string }> = jobs()[0]!.events;

    expect(events).toHaveLength(REAL_TIME_EVENTS_PER_JOB);

    await RealTimeDetectionJob.evaluate(readRealTimeJobData(jobs()[0])!);

    expect(countReadable).toHaveBeenCalledTimes(1);
    expect(evaluateRule).toHaveBeenCalledTimes(DETECTION_MAX_WINDOWS_PER_RUN);
    expect(DETECTION_MAX_WINDOWS_PER_RUN).toBe(12);

    // A window reads every event of it, whenever it arrived: none of the write's seconds.
    for (const call of evaluateRule.mock.calls) {
      const realTime: { restrictTo?: unknown; countWindow?: unknown } = (
        call[1] as { realTime: { restrictTo?: unknown; countWindow?: unknown } }
      ).realTime;

      expect(realTime.restrictTo).toBeUndefined();
      expect(realTime.countWindow).toBeDefined();
    }

    // The rest goes on, a dozen windows a job, until every window is read once.
    expect(jobs()).toHaveLength(2);

    let continuation: RealTimeJobData = jobs()[1]!;

    expect(continuation.events).toHaveLength(
      REAL_TIME_EVENTS_PER_JOB - DETECTION_MAX_WINDOWS_PER_RUN,
    );
    expect(continuation.continued).toBe(1);

    // The write's job and the ones it queued: the first job queued is the write's.
    let jobsRun: number = 1;

    while (jobs().length === jobsRun + 1) {
      const reads: number = evaluateRule.mock.calls.length;

      await RealTimeDetectionJob.evaluate(readRealTimeJobData(continuation)!);
      jobsRun++;

      expect(evaluateRule.mock.calls.length - reads).toBeLessThanOrEqual(
        DETECTION_MAX_WINDOWS_PER_RUN,
      );

      if (jobs().length === jobsRun + 1) {
        continuation = jobs()[jobsRun]!;
      }
    }

    expect(countReadable).toHaveBeenCalledTimes(1);
    expect(evaluateRule).toHaveBeenCalledTimes(REAL_TIME_EVENTS_PER_JOB);
    expect(jobsRun).toBe(
      Math.ceil(REAL_TIME_EVENTS_PER_JOB / DETECTION_MAX_WINDOWS_PER_RUN),
    );

    // Each window once, in the order they come.
    expect(
      evaluateRule.mock.calls.map((call: Array<unknown>): string => {
        return (
          call[1] as { realTime: { startTime: Date } }
        ).realTime.startTime.toISOString();
      }),
    ).toEqual(
      events.map((candidate: { time: string }): string => {
        return new Date(
          Math.floor(new Date(candidate.time).getTime() / 60000) * 60000,
        ).toISOString();
      }),
    );
  });

  test("reads a job defensively: a broken one names nothing", () => {
    expect(readRealTimeJobData(JOB as unknown as JSONObject)).toEqual(JOB);
    expect(readRealTimeJobData(null)).toBeNull();
    expect(
      readRealTimeJobData({ ...JOB, projectId: "project-1" } as never),
    ).toBeNull();
    // Neither rules nor a rule: nothing to confirm for.
    expect(
      readRealTimeJobData({ ...JOB, rules: undefined } as never),
    ).toBeNull();
    // An event that is not one is dropped, and the rules name the rest where they are now.
    expect(
      readRealTimeJobData({
        ...JOB,
        events: [
          { id: "", time: "2026-10-30T09:00:01.000Z" },
          { id: "row-1", time: "2026-10-30T09:00:01.000Z" },
          { id: "row-3", time: "never" },
          "row-4",
          { id: "row-5", time: "2026-10-30T09:00:02.000Z" },
        ],
        rules: [
          { ruleId: RULE_ID, events: [1, 4, 4, 2, 9, "1"] },
          { ruleId: OTHER_RULE_ID, events: [0, 3] },
          { ruleId: "rule-1", events: [1] },
          "rule",
        ],
        attempt: "x",
      } as never),
    ).toEqual({
      ...JOB,
      events: [
        { id: "row-1", time: "2026-10-30T09:00:01.000Z" },
        { id: "row-5", time: "2026-10-30T09:00:02.000Z" },
      ],
      rules: [{ ruleId: RULE_ID, events: [0, 1] }],
      attempt: 1,
    });
    // A rule that counts says so; anything else is not taken for it.
    expect(
      readRealTimeJobData({
        ...JOB,
        rules: [{ ruleId: RULE_ID, events: [0, 1], countsInWindows: "true" }],
      } as never),
    ).toEqual(JOB);
    // When the write arrived: whole seconds, the first no later than the last.
    expect(
      readRealTimeJobData({
        ...JOB,
        arrival: { startTime: ARRIVAL.startTime, endTime: ARRIVAL.startTime },
      } as never)?.arrival,
    ).toEqual({ startTime: ARRIVAL.startTime, endTime: ARRIVAL.startTime });
    expect(
      readRealTimeJobData({
        ...JOB,
        arrival: { startTime: ARRIVAL.endTime, endTime: ARRIVAL.startTime },
      } as never),
    ).toEqual({ ...JOB, arrival: undefined });
    // How far it went on: a whole number, or nothing.
    expect(
      readRealTimeJobData({ ...JOB, continued: 2 } as never)?.continued,
    ).toBe(2);
    expect(
      readRealTimeJobData({ ...JOB, continued: "2" } as never)?.continued,
    ).toBe(2);
    expect(
      "continued" in readRealTimeJobData({ ...JOB, continued: -1 } as never)!,
    ).toBe(false);
  });

  test("a job queued before every rule shared one reads as one for its rule, every event its own", () => {
    const older: JSONObject = {
      projectId: PROJECT_ID.toString(),
      ruleId: RULE_ID,
      events: JOB.events,
      attempt: 2,
      countsInWindows: true,
    } as unknown as JSONObject;

    expect(readRealTimeJobData(older)).toEqual({
      projectId: PROJECT_ID.toString(),
      events: JOB.events,
      rules: [{ ruleId: RULE_ID, events: [0, 1], countsInWindows: true }],
      attempt: 2,
    });
    expect(
      readRealTimeJobData({ ...older, ruleId: 7 } as unknown as JSONObject),
    ).toBeNull();
  });
});

/*
 * THE HANDOVER: a rule that starts to run in real time - taken off its
 * schedule, turned back on, or created so - would miss what arrives before
 * every process has read it again, and, off its schedule, what arrived
 * since its last scheduled run. One read of that window, once its late
 * events are in, closes the gap.
 */
describe("the handover to real time", () => {
  const NOW: Date = new Date("2026-10-30T09:00:00.000Z");
  const HANDED_UNTIL: Date = new Date(
    NOW.getTime() + REAL_TIME_RULES_CACHE_TTL_MS + REAL_TIME_HANDOVER_MARGIN_MS,
  );

  test("reads from the rule's last scheduled run until every process screens for it", () => {
    const lastRun: Date = new Date("2026-10-30T08:52:00.000Z");

    expect(
      getRealTimeHandoverWindow({
        now: NOW,
        lastEvaluatedAt: lastRun,
        evaluationIntervalInMinutes: 5,
      }),
    ).toEqual({ startTime: lastRun, endTime: HANDED_UNTIL });
    // Every process has read the rule again by then.
    expect(HANDED_UNTIL.getTime() - NOW.getTime()).toBeGreaterThan(
      REAL_TIME_RULES_CACHE_TTL_MS,
    );
  });

  test("a rule that never ran reads the interval a scheduled rule's first run would", () => {
    expect(
      getRealTimeHandoverWindow({ now: NOW, evaluationIntervalInMinutes: 5 })
        .startTime,
    ).toEqual(
      new Date(
        NOW.getTime() -
          DETECTION_EVALUATION_DELAY_IN_SECONDS * 1000 -
          5 * 60000,
      ),
    );
    // No interval reads one minute.
    expect(
      getRealTimeHandoverWindow({ now: NOW, lastEvaluatedAt: null }).startTime,
    ).toEqual(
      new Date(
        NOW.getTime() - DETECTION_EVALUATION_DELAY_IN_SECONDS * 1000 - 60000,
      ),
    );
  });

  test("reads at most as far back as a run does", () => {
    expect(
      getRealTimeHandoverWindow({
        now: NOW,
        lastEvaluatedAt: new Date("2026-10-01T00:00:00.000Z"),
      }).startTime,
    ).toEqual(
      new Date(
        HANDED_UNTIL.getTime() - DETECTION_MAX_LOOKBACK_IN_MINUTES * 60000,
      ),
    );
  });

  test("is queued to run once the window's late events are in, once for each time the rule starts", async () => {
    getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW as never);

    await RealTimeJobs.enqueueHandover({
      projectId: PROJECT_ID,
      ruleId: new ObjectID(RULE_ID),
      startTime: new Date("2026-10-30T08:52:00.000Z"),
      endTime: HANDED_UNTIL,
    });

    expect(addJob).toHaveBeenCalledTimes(1);

    const [, jobId, name, data, options] = addJob.mock.calls[0] as [
      unknown,
      string,
      string,
      RealTimeJobData,
      { delayInMs: number; attempts: number },
    ];

    expect(jobId).toBe(
      `real-time-handover-${RULE_ID}-${HANDED_UNTIL.getTime()}`,
    );
    expect(name).toBe(REAL_TIME_DETECTION_JOB);
    expect(data).toEqual({
      projectId: PROJECT_ID.toString(),
      ruleId: RULE_ID,
      events: [],
      attempt: 1,
      window: {
        startTime: "2026-10-30T08:52:00.000Z",
        endTime: HANDED_UNTIL.toISOString(),
      },
    });
    // As a scheduled run reads: its window's end, and the time late events take.
    expect(options).toEqual({
      delayInMs:
        HANDED_UNTIL.getTime() -
        NOW.getTime() +
        DETECTION_EVALUATION_DELAY_IN_SECONDS * 1000,
      attempts: 1,
    });
    expect(readRealTimeJobData(data)).toEqual(data);
  });

  test("the Worker reads every event of the window, for a rule still on and in real time", async () => {
    getJestSpyOn(DetectionRuleService, "findOneBy").mockResolvedValue(
      storedRule(RULE_ID, AUDIT_CLEARED) as never,
    );
    const countReadable: Spy = getJestSpyOn(
      RealTimeDetectionJob,
      "countReadable",
    );
    const evaluateRealTime: Spy = getJestSpyOn(
      DetectionRuleEvaluator,
      "evaluateRealTime",
    ).mockResolvedValue(null as never);

    await RealTimeDetectionJob.evaluate({
      projectId: PROJECT_ID.toString(),
      ruleId: RULE_ID,
      events: [],
      attempt: 1,
      window: {
        startTime: "2026-10-30T08:52:00.000Z",
        endTime: "2026-10-30T09:00:35.000Z",
      },
    });

    expect(countReadable).not.toHaveBeenCalled();
    expect(evaluateRealTime).toHaveBeenCalledTimes(1);
    // No ids: every event of the window.
    expect(evaluateRealTime.mock.calls[0]![1]).toEqual({
      startTime: new Date("2026-10-30T08:52:00.000Z"),
      endTime: new Date("2026-10-30T09:00:35.000Z"),
    });
  });

  test("a rule turned off, or back on its schedule, before its handover reads nothing", async () => {
    const off: DetectionRule = storedRule(RULE_ID, AUDIT_CLEARED);
    off.isEnabled = false;
    const scheduled: DetectionRule = storedRule(RULE_ID, AUDIT_CLEARED);
    scheduled.isRealTime = false;
    const findOneBy: Spy = getJestSpyOn(DetectionRuleService, "findOneBy");
    const evaluateRealTime: Spy = getJestSpyOn(
      DetectionRuleEvaluator,
      "evaluateRealTime",
    ).mockResolvedValue(null as never);

    for (const rule of [off, scheduled, null]) {
      findOneBy.mockResolvedValueOnce(rule as never);
      await RealTimeDetectionJob.evaluate({
        projectId: PROJECT_ID.toString(),
        ruleId: RULE_ID,
        events: [],
        attempt: 1,
        window: {
          startTime: "2026-10-30T08:52:00.000Z",
          endTime: "2026-10-30T09:00:35.000Z",
        },
      });
    }

    expect(evaluateRealTime).not.toHaveBeenCalled();
  });

  test("a window that is not one is read as none", () => {
    const job: JSONObject = {
      projectId: PROJECT_ID.toString(),
      ruleId: RULE_ID,
      events: [],
      attempt: 1,
    };

    for (const window of [
      {
        startTime: "2026-10-30T09:00:35.000Z",
        endTime: "2026-10-30T08:52:00.000Z",
      },
      { startTime: "never", endTime: "2026-10-30T09:00:35.000Z" },
      { startTime: 1 },
      "2026-10-30",
    ]) {
      // No handover: a confirmation of its rule with no events, which confirms nothing.
      expect(readRealTimeJobData({ ...job, window } as never)).toEqual({
        projectId: PROJECT_ID.toString(),
        events: [],
        rules: [],
        attempt: 1,
      });
    }
  });
});

/*
 * #8925: a write's rows are screened by the time the screening took, not
 * every 500 rows. EventLoop.now is a fake clock each row's screening moves.
 */
describe("RealTimeDetections.screen hands the event loop back by the work done", () => {
  let fakeNow: number;
  let handBacksAt: Array<number>;

  // A rule whose screening of each row costs `ms` on the fake clock.
  function ruleScreeningIn(id: string, ms: number): RealTimeRule {
    const rules: Array<never> = [];

    rules.some = (): boolean => {
      fakeNow += ms;
      return false;
    };

    return { id: id, rules: rules, countsInWindows: false };
  }

  function longestStretch(): number {
    let longest: number = 0;
    let from: number = 0;

    for (const at of handBacksAt) {
      longest = Math.max(longest, at - from);
      from = at;
    }

    return Math.max(longest, fakeNow - from);
  }

  beforeEach(() => {
    fakeNow = 0;
    handBacksAt = [];
    getJestSpyOn(EventLoop, "now").mockImplementation((): number => {
      return fakeNow;
    });
    getJestSpyOn(EventLoop, "yieldToEventLoop").mockImplementation(
      async (): Promise<void> => {
        handBacksAt.push(fakeNow);
      },
    );
  });

  test("rows that each take 7 ms to screen are never held longer than the budget and one row", async () => {
    getJestSpyOn(RealTimeDetections, "getRules").mockResolvedValue([
      ruleScreeningIn(RULE_ID, 7),
      ruleScreeningIn(OTHER_RULE_ID, 7),
    ] as never);

    const rows: Array<JSONObject> = [];

    for (let index: number = 0; index < 15; index++) {
      rows.push(event({}));
    }

    await expect(
      RealTimeDetections.screen({ projectId: PROJECT_ID, rows }),
    ).resolves.toBe(0);

    // 30 screenings of 7 ms, the two rules' rows alike.
    expect(fakeNow).toBe(210);
    expect(longestStretch()).toBeLessThan(EVENT_LOOP_BUDGET_MS + 7);
    expect(handBacksAt).toEqual([21, 42, 63, 84, 105, 126, 147, 168, 189]);
  });

  test("a write of small rows is handed back no more often than every 500 rows, and a short one not at all", async () => {
    getJestSpyOn(RealTimeDetections, "getRules").mockResolvedValue([
      ruleScreeningIn(RULE_ID, 0.01),
    ] as never);

    const rows: Array<JSONObject> = [];

    for (let index: number = 0; index < 3_000; index++) {
      rows.push(event({}));
    }

    await RealTimeDetections.screen({ projectId: PROJECT_ID, rows });

    // 30 ms of screening: one hand-back, where every 500 rows made six.
    expect(handBacksAt).toHaveLength(1);

    handBacksAt = [];
    fakeNow = 0;
    await RealTimeDetections.screen({
      projectId: PROJECT_ID,
      rows: rows.slice(0, 500),
    });

    expect(handBacksAt).toEqual([]);
  });
});

describe("the confirmations, on the queue as BullMQ keeps them (#12586)", () => {
  let queue: StoredJobsQueueInMemory;

  // Queue's own adds, on a queue that keeps its jobs by id.
  beforeEach(() => {
    addJob.mockRestore();
    addJobs.mockRestore();
    queue = new StoredJobsQueueInMemory();
    getJestSpyOn(Queue, "getQueue").mockReturnValue(queue as never);
    findBy.mockResolvedValue([storedRule(RULE_ID, AUDIT_CLEARED)] as never);
  });

  // A write the rule may match every event of: a job's worth and three more.
  function writeOfTwoJobs(): Array<JSONObject> {
    const rows: Array<JSONObject> = [];

    for (let index: number = 0; index < REAL_TIME_EVENTS_PER_JOB + 3; index++) {
      rows.push(event({ activityName: "log cleared" }));
    }

    return rows;
  }

  test("a write's jobs go in one pipeline, with no look for a stored job, and one running for the same work stops none of them", async () => {
    const rows: Array<JSONObject> = writeOfTwoJobs();
    const firstId: string = `real-time-detection-${String(rows[0]!["_id"])}-1-0`;
    const secondId: string = `real-time-detection-${String(rows[REAL_TIME_EVENTS_PER_JOB]!["_id"])}-1-0`;

    // The same work, already held by a worker.
    queue.store({
      id: firstId,
      name: REAL_TIME_DETECTION_JOB,
      data: { running: true },
      state: "active",
    });

    await expect(
      RealTimeDetections.screen({ projectId: PROJECT_ID, rows }),
    ).resolves.toBe(2);

    expect(queue.pipelines).toEqual([[firstId, secondId]]);
    expect(queue.looks).toEqual([]);
    expect(queue.adds).toEqual([]);
    expect(queue.jobs.get(firstId)).toMatchObject({
      state: "active",
      data: { running: true },
    });
    expect(queue.jobs.get(secondId)!.state).toBe("delayed");
  });

  test("a job's next attempt, queued again for the same work, keeps the job stored and never throws", async () => {
    const next: RealTimeJobData = {
      projectId: PROJECT_ID.toString(),
      events: [{ id: "row-1", time: "2026-10-30T09:00:01.000Z" }],
      rules: [{ ruleId: RULE_ID, events: [0] }],
      attempt: 2,
    };

    for (const state of ["active", "completed"] as const) {
      queue = new StoredJobsQueueInMemory();
      getJestSpyOn(Queue, "getQueue").mockReturnValue(queue as never);
      queue.store({
        id: "real-time-detection-row-1-2-0",
        name: REAL_TIME_DETECTION_JOB,
        data: { stored: true },
        state,
      });

      await expect(RealTimeDetections.enqueue(next)).resolves.toBeUndefined();

      expect(queue.looks).toEqual([]);
      expect(queue.jobs.get("real-time-detection-row-1-2-0")).toMatchObject({
        state,
        data: { stored: true },
      });
    }
  });
});
