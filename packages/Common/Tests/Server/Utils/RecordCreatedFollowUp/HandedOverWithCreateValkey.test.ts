/**
 * @jest-environment-options {"customExportConditions": ["node", "require", "default"]}
 */
/*
 * The record's create pulls the native isolated-vm addon through its
 * template renderer (MonitorIncident → MonitorTemplateUtil → VMAPI →
 * VMRunner). Nothing here touches the sandbox, so stub the module out
 * before anything imports it (see MonitorIncidentResourceLinking.test.ts).
 */
jest.mock("isolated-vm", () => {
  return {};
});

import type * as BullMQ from "bullmq";
import Alert from "../../../../Models/DatabaseModels/Alert";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentMember from "../../../../Models/DatabaseModels/IncidentMember";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../../Models/DatabaseModels/MonitorStatus";
import NetworkSite from "../../../../Models/DatabaseModels/NetworkSite";
import Queue, { QueueJob } from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import AlertGroupingEngineService from "../../../../Server/Services/AlertGroupingEngineService";
import AlertIncidentRuleEngineService from "../../../../Server/Services/AlertIncidentRuleEngineService";
import AlertLabelRuleEngineService from "../../../../Server/Services/AlertLabelRuleEngineService";
import AlertOnCallRuleEngineService from "../../../../Server/Services/AlertOnCallRuleEngineService";
import AlertOwnerRuleEngineService from "../../../../Server/Services/AlertOwnerRuleEngineService";
import AlertPrivacyRuleEngineService from "../../../../Server/Services/AlertPrivacyRuleEngineService";
import AlertService from "../../../../Server/Services/AlertService";
import AlertStateTimelineService from "../../../../Server/Services/AlertStateTimelineService";
import DataAlertService from "../../../../Server/Services/DataAlertService";
import IncidentGroupingEngineService from "../../../../Server/Services/IncidentGroupingEngineService";
import IncidentLabelRuleEngineService from "../../../../Server/Services/IncidentLabelRuleEngineService";
import IncidentMemberService from "../../../../Server/Services/IncidentMemberService";
import IncidentOnCallRuleEngineService from "../../../../Server/Services/IncidentOnCallRuleEngineService";
import IncidentOwnerRuleEngineService from "../../../../Server/Services/IncidentOwnerRuleEngineService";
import IncidentPrivacyRuleEngineService from "../../../../Server/Services/IncidentPrivacyRuleEngineService";
import IncidentService from "../../../../Server/Services/IncidentService";
import IncidentStateTimelineService from "../../../../Server/Services/IncidentStateTimelineService";
import NetworkDeviceOwnerUserService from "../../../../Server/Services/NetworkDeviceOwnerUserService";
import NetworkSiteOwnerUserService from "../../../../Server/Services/NetworkSiteOwnerUserService";
import NetworkSiteService from "../../../../Server/Services/NetworkSiteService";
import RunbookExecutionService from "../../../../Server/Services/RunbookExecutionService";
import RunbookRuleEngineService from "../../../../Server/Services/RunbookRuleEngineService";
import TeamMemberService from "../../../../Server/Services/TeamMemberService";
import CreateBy from "../../../../Server/Types/Database/CreateBy";
import AiFirstResponder from "../../../../Server/Utils/AI/FirstResponder/AiFirstResponder";
import ProjectScopedReferenceValidator from "../../../../Server/Utils/Database/ProjectScopedReferenceValidator";
import DataAlertCause, {
  DataAlertSubject,
} from "../../../../Server/Utils/DataObservability/DataAlertCause";
import IncidentRoleFeedText from "../../../../Server/Utils/Incident/IncidentRoleFeedText";
import MonitorAlert from "../../../../Server/Utils/Monitor/MonitorAlert";
import { MONITOR_ADDITIONS_STEP } from "../../../../Server/Utils/Monitor/MonitorCreateAdditions";
import MonitorIncident from "../../../../Server/Utils/Monitor/MonitorIncident";
import MonitorResourceContextUtil from "../../../../Server/Utils/Monitor/MonitorResourceContext";
import RecordCreatedFollowUp, {
  CreatedRecordType,
  HandOverResult,
  RecordCreatedFollowUpHandle,
} from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import RecordCreatedFollowUpRun from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUpRun";
import OwnerRuleAssignment from "../../../../Server/Utils/Rules/OwnerRuleAssignment";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONObject } from "../../../../Types/JSON";
import MonitorCriteriaInstance from "../../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import ProbeMonitorResponse from "../../../../Types/Probe/ProbeMonitorResponse";
import { StartingStage } from "../../../../Utils/StartingStage";
import { mockProjectStates } from "../../TestingUtils/Services/ProjectStatesHelper";
import {
  TestRedisClient,
  connectTestRedis,
} from "../../TestingUtils/Redis/TestRedisClient";
import getTestRedisConnectionOptions from "../../TestingUtils/Redis/TestRedisOptions";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../Server/Utils/Logger");

/*
 * WHAT OneUptime HANDS OVER WITH A NEW INCIDENT'S OR ALERT'S CREATE
 * SURVIVES A SERVER THAT STOPS RIGHT AFTER THE CREATE (#12533, #12642).
 *
 * A monitor adds more to the record it opens than its row holds: the owners
 * its criteria names and those of the network device it watches, notified,
 * the criteria's incident member roles, what the rules on an OpenStack
 * project add and who asked to hear of it, and what a data alert is about.
 * A network site makes its owners the owners of the alert it raises, and an
 * SLO rule its owners those of its alert or incident, notified too. Each
 * used to add them itself once the create had returned. A server that
 * stopped right then lost them for good: the record's follow-up job
 * (RecordCreatedFollowUp, #12323) took over the record's own steps, but
 * knew nothing of these, and the retry found the record open and created
 * nothing.
 *
 * Here the real MonitorIncident (MonitorAlert, NetworkSiteService) opens the
 * record. Its create queues the follow-up job as the service's
 * onCreateSuccess does, from the create it is handed - and then the server
 * stops: nothing after the insert runs here, not the create's own steps, not
 * the code that made it. A worker runs the job on a real BullMQ queue once
 * its lease runs out, as the Workers feature set does
 * (RecordCreatedFollowUpRun). (The SLO rule lives in the App: its worker's
 * tests check that it hands its owners over the same way.)
 *
 * It needs Valkey, as RecordCreatedFollowUpValkey.test.ts does: CI's
 * test-setup.sh starts one on localhost:6310. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16323:6379 valkey/valkey:9.1-alpine
 *   RECORD_CREATED_FOLLOW_UP_TEST_REDIS_URL=redis://localhost:16323 \
 *     npx jest Tests/Server/Utils/RecordCreatedFollowUp/HandedOverWithCreateValkey.test.ts
 */

const redisUrl: string | undefined =
  process.env["RECORD_CREATED_FOLLOW_UP_TEST_REDIS_URL"];

function connection(): BullMQ.ConnectionOptions {
  if (redisUrl) {
    const url: URL = new URL(redisUrl);

    return {
      host: url.hostname,
      port: Number(url.port || 6379),
      ...(url.username ? { username: decodeURIComponent(url.username) } : {}),
      ...(url.password ? { password: decodeURIComponent(url.password) } : {}),
      maxRetriesPerRequest: null,
    };
  }

  return {
    ...getTestRedisConnectionOptions(),
    lazyConnect: false,
    maxRetriesPerRequest: null,
  };
}

const LEASE_MS: number = 1000;
const HEARTBEAT_MS: number = 200;

const saved: { leaseMs: number; heartbeatMs: number } = {
  leaseMs: RecordCreatedFollowUp.LEASE_MS,
  heartbeatMs: RecordCreatedFollowUp.HEARTBEAT_MS,
};

// The criteria's owners, the network device's, and the criteria's member roles.
const SEVERITY_ID: ObjectID = new ObjectID(
  "12533000-0000-4000-8000-0000000000a1",
);
const CRITERIA_USER: ObjectID = new ObjectID(
  "12533000-0000-4000-8000-0000000000b1",
);
const CRITERIA_TEAM: ObjectID = new ObjectID(
  "12533000-0000-4000-8000-0000000000b2",
);
const DEVICE_USER: ObjectID = new ObjectID(
  "12533000-0000-4000-8000-0000000000b3",
);
const SCRIBE_ROLE: ObjectID = new ObjectID(
  "12533000-0000-4000-8000-0000000000c1",
);
const COMMANDER_ROLE: ObjectID = new ObjectID(
  "12533000-0000-4000-8000-0000000000c2",
);
const MEMBER: ObjectID = new ObjectID("12533000-0000-4000-8000-0000000000d1");
// Somebody who has since left the project: no role for them.
const DEPARTED: ObjectID = new ObjectID("12533000-0000-4000-8000-0000000000d2");
const DATA_ASSET_ID: ObjectID = new ObjectID(
  "12533000-0000-4000-8000-0000000000e1",
);

// A network site's owners: two people and a team.
const SITE_USER: ObjectID = new ObjectID(
  "12642000-0000-4000-8000-0000000000b1",
);
const SECOND_SITE_USER: ObjectID = new ObjectID(
  "12642000-0000-4000-8000-0000000000b2",
);
const SITE_TEAM: ObjectID = new ObjectID(
  "12642000-0000-4000-8000-0000000000b3",
);

let bullmq: typeof BullMQ;
let queue: BullMQ.Queue;
let client: TestRedisClient;
let workers: Array<BullMQ.Worker> = [];
const projects: Array<ObjectID> = [];

// Whether the Valkey answered and the queue is up: what the teardown has to undo.
let isReady: boolean = false;

function startWorker(): BullMQ.Worker {
  const worker: BullMQ.Worker = new bullmq.Worker(
    queue.name,
    async (job: BullMQ.Job): Promise<void> => {
      await RecordCreatedFollowUpRun.run(job as unknown as QueueJob);
    },
    { connection: connection(), concurrency: 1 },
  );
  workers.push(worker);
  return worker;
}

async function waitUntil(
  isDone: () => boolean | Promise<boolean>,
  timeoutMs: number,
): Promise<void> {
  const until: number = Date.now() + timeoutMs;

  while (!(await isDone()) && Date.now() < until) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 25);
    });
  }
}

function project(): ObjectID {
  const projectId: ObjectID = ObjectID.generate();
  projects.push(projectId);
  return projectId;
}

function monitorIn(projectId: ObjectID): Monitor {
  const monitor: Monitor = new Monitor();
  monitor._id = ObjectID.generate().toString();
  monitor.projectId = projectId;
  monitor.monitorType = MonitorType.Metrics;
  monitor.name = "Checkout API";
  return monitor;
}

function criteriaInstance(kind: "incident" | "alert"): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data!.id = "criteria-1";
  instance.data!.name = "Checkout is down";
  instance.data!.createIncidents = kind === "incident";
  instance.data!.createAlerts = kind === "alert";

  if (kind === "incident") {
    instance.data!.incidents = [
      {
        id: "incident-template-1",
        title: "Checkout is down",
        description: "The checkout API stopped responding.",
        incidentSeverityId: SEVERITY_ID,
        autoResolveIncident: false,
        ownerUserIds: [CRITERIA_USER],
        ownerTeamIds: [CRITERIA_TEAM],
        incidentMemberRoles: [
          { roleId: COMMANDER_ROLE, userId: DEPARTED },
          { roleId: SCRIBE_ROLE, userId: MEMBER },
        ],
      },
    ];
  } else {
    instance.data!.alerts = [
      {
        id: "alert-template-1",
        title: "Checkout is down",
        description: "The checkout API stopped responding.",
        alertSeverityId: SEVERITY_ID,
        autoResolveAlert: false,
        ownerUserIds: [CRITERIA_USER],
        ownerTeamIds: [CRITERIA_TEAM],
      },
    ];
  }

  return instance;
}

function dataToProcess(
  projectId: ObjectID,
  monitor: Monitor,
): ProbeMonitorResponse {
  return {
    projectId: projectId,
    monitorId: monitor.id,
    monitoredAt: new Date(),
  } as unknown as ProbeMonitorResponse;
}

// What the monitor's code reads to open the record.
function stubMonitorReads(): void {
  mockProjectStates();
  jest.spyOn(IncidentService, "findBy").mockResolvedValue([]);
  jest.spyOn(AlertService, "findBy").mockResolvedValue([]);
  jest
    .spyOn(ProjectScopedReferenceValidator, "isUsableInProject")
    .mockResolvedValue(true);
  jest
    .spyOn(MonitorResourceContextUtil, "resolveResourceContextForMonitor")
    .mockResolvedValue({
      ...MonitorResourceContextUtil.emptyContext(),
    } as never);
  jest
    .spyOn(MonitorResourceContextUtil, "resolveLinkedResourcesForMonitor")
    .mockResolvedValue(MonitorResourceContextUtil.emptyContext());
  jest
    .spyOn(NetworkDeviceOwnerUserService, "getDeviceOwnersForMonitor")
    .mockResolvedValue({ ownerUserIds: [DEVICE_USER], ownerTeamIds: [] });
}

/*
 * The create the monitor makes: written, and its follow-up job queued from
 * it as the service's onCreateSuccess queues it - then the server stops.
 * Nothing after the insert runs here: neither the create's steps nor the
 * monitor's code after the create.
 */
function serverStopsRightAfterTheCreate(kind: "incident" | "alert"): {
  created: () => {
    handle: RecordCreatedFollowUpHandle;
    recordId: ObjectID;
    createBy: CreateBy<Incident> | CreateBy<Alert>;
  } | null;
} {
  let created: {
    handle: RecordCreatedFollowUpHandle;
    recordId: ObjectID;
    createBy: CreateBy<Incident> | CreateBy<Alert>;
  } | null = null;

  const neverReturns: () => Promise<never> = (): Promise<never> => {
    return new Promise<never>(() => {
      // The server stopped.
    });
  };

  if (kind === "incident") {
    jest.spyOn(IncidentService, "create").mockImplementation((async (
      createBy: CreateBy<Incident>,
    ): Promise<Incident> => {
      const recordId: ObjectID = ObjectID.generate();
      createBy.data.id = recordId;

      created = {
        recordId,
        createBy,
        handle: RecordCreatedFollowUp.begin({
          recordType: CreatedRecordType.Incident,
          recordId: recordId,
          projectId: createBy.data.projectId!,
          context: (
            IncidentService as unknown as {
              getCreatedFollowUpContext: (data: JSONObject) => JSONObject;
            }
          ).getCreatedFollowUpContext({
            onCreate: { createBy, carryForward: null },
            incident: createBy.data,
            startingStage: StartingStage.Open,
            feedStartsAt: new Date(),
          } as unknown as JSONObject),
        }),
      };

      return neverReturns();
    }) as never);
  } else {
    jest.spyOn(AlertService, "create").mockImplementation((async (
      createBy: CreateBy<Alert>,
    ): Promise<Alert> => {
      const recordId: ObjectID = ObjectID.generate();
      createBy.data.id = recordId;

      created = {
        recordId,
        createBy,
        handle: RecordCreatedFollowUp.begin({
          recordType: CreatedRecordType.Alert,
          recordId: recordId,
          projectId: createBy.data.projectId!,
          context: (
            AlertService as unknown as {
              getCreatedFollowUpContext: (data: JSONObject) => JSONObject;
            }
          ).getCreatedFollowUpContext({
            onCreate: { createBy, carryForward: null },
            startingStage: StartingStage.Open,
            feedStartsAt: new Date(),
          } as unknown as JSONObject),
        }),
      };

      return neverReturns();
    }) as never);
  }

  return {
    created: () => {
      return created;
    },
  };
}

// Owners the job adds: by whom, and whether they are told.
interface OwnersAddedCall {
  userIds: Array<string>;
  teamIds: Array<string>;
  notifyOwners: boolean;
  props: DatabaseCommonInteractionProps;
}

function recordOwnersAdded(
  service: { addOwners: (...args: Array<never>) => Promise<unknown> },
  calls: Array<OwnersAddedCall>,
  // Where the take-over's steps are logged: "owners", as each add happens.
  steps?: Array<string>,
): void {
  jest.spyOn(service, "addOwners").mockImplementation(((
    _projectId: ObjectID,
    _recordId: ObjectID,
    userIds: Array<ObjectID>,
    teamIds: Array<ObjectID>,
    notifyOwners: boolean,
    props: DatabaseCommonInteractionProps,
  ) => {
    steps?.push("owners");
    calls.push({
      userIds: userIds.map((id: ObjectID): string => {
        return id.toString();
      }),
      teamIds: teamIds.map((id: ObjectID): string => {
        return id.toString();
      }),
      notifyOwners,
      props,
    });
    return Promise.resolve(OwnerRuleAssignment.noOwnersAdded());
  }) as never);
}

// The incident's take-over, stood in at the services its other steps call.
function stubIncidentTakeOver(data: {
  incident: Incident;
  steps: Array<string>;
}): void {
  const log: (name: string) => () => Promise<undefined> = (
    name: string,
  ): (() => Promise<undefined>) => {
    return async (): Promise<undefined> => {
      data.steps.push(name);
      return undefined;
    };
  };

  jest
    .spyOn(
      IncidentService as unknown as {
        readCreatedIncidentForFollowUp: () => Promise<Incident>;
      },
      "readCreatedIncidentForFollowUp",
    )
    .mockResolvedValue(data.incident);
  jest.spyOn(IncidentService, "isIncidentResolved").mockResolvedValue(false);
  jest
    .spyOn(IncidentStateTimelineService, "countBy")
    .mockResolvedValue(new PositiveNumber(1));
  jest
    .spyOn(RunbookExecutionService, "countBy")
    .mockResolvedValue(new PositiveNumber(0));
  jest
    .spyOn(IncidentPrivacyRuleEngineService, "applyRulesToIncident")
    .mockImplementation(log("privacy") as never);
  jest
    .spyOn(IncidentOwnerRuleEngineService, "applyRulesToIncident")
    .mockImplementation(log("owner rules") as never);
  jest
    .spyOn(
      IncidentService as unknown as {
        releaseCreatedNotificationHeldForOwners: () => Promise<void>;
      },
      "releaseCreatedNotificationHeldForOwners",
    )
    .mockImplementation(log("owners told") as never);
  jest
    .spyOn(IncidentLabelRuleEngineService, "applyRulesToIncident")
    .mockImplementation(log("label rules") as never);
  jest
    .spyOn(RunbookRuleEngineService, "applyRulesToIncident")
    .mockImplementation(log("runbooks") as never);
  jest
    .spyOn(IncidentOnCallRuleEngineService, "applyRulesToIncident")
    .mockImplementation(log("on-call rules") as never);
  jest
    .spyOn(AiFirstResponder, "onRecordCreated")
    .mockImplementation(log("first responder") as never);
  jest
    .spyOn(
      IncidentService as unknown as {
        executeOnCallDutyPoliciesAsync: () => Promise<void>;
      },
      "executeOnCallDutyPoliciesAsync",
    )
    .mockImplementation(log("paging") as never);
  jest
    .spyOn(IncidentGroupingEngineService, "processIncident")
    .mockImplementation(log("grouping") as never);
  jest
    .spyOn(
      IncidentService as unknown as {
        changeMonitorsForCreatedIncident: () => Promise<void>;
      },
      "changeMonitorsForCreatedIncident",
    )
    .mockImplementation(log("monitor status") as never);
  // The rest of its steps, as the job always runs them: not what this is about.
  jest
    .spyOn(
      IncidentService as unknown as {
        readCreatedIncidentForFeed: () => Promise<Incident>;
      },
      "readCreatedIncidentForFeed",
    )
    .mockResolvedValue(data.incident);
  jest
    .spyOn(IncidentService, "followUpCreated")
    .mockImplementation(log("the rest") as never);
}

// The alert's take-over, stood in at the services its other steps call.
function stubAlertTakeOver(data: { alert: Alert; steps: Array<string> }): void {
  const log: (name: string) => () => Promise<undefined> = (
    name: string,
  ): (() => Promise<undefined>) => {
    return async (): Promise<undefined> => {
      data.steps.push(name);
      return undefined;
    };
  };

  jest
    .spyOn(
      AlertService as unknown as {
        readCreatedAlertForFollowUp: () => Promise<Alert>;
      },
      "readCreatedAlertForFollowUp",
    )
    .mockResolvedValue(data.alert);
  jest.spyOn(AlertService, "isAlertResolved").mockResolvedValue(false);
  jest
    .spyOn(AlertStateTimelineService, "countBy")
    .mockResolvedValue(new PositiveNumber(1));
  jest
    .spyOn(RunbookExecutionService, "countBy")
    .mockResolvedValue(new PositiveNumber(0));
  jest
    .spyOn(AlertPrivacyRuleEngineService, "applyRulesToAlert")
    .mockImplementation(log("privacy") as never);
  jest
    .spyOn(AlertOwnerRuleEngineService, "applyRulesToAlert")
    .mockImplementation(log("owner rules") as never);
  jest
    .spyOn(
      AlertService as unknown as {
        releaseCreatedNotificationHeldForOwners: () => Promise<void>;
      },
      "releaseCreatedNotificationHeldForOwners",
    )
    .mockImplementation(log("owners told") as never);
  jest
    .spyOn(AlertLabelRuleEngineService, "applyRulesToAlert")
    .mockImplementation(log("label rules") as never);
  jest
    .spyOn(RunbookRuleEngineService, "applyRulesToAlert")
    .mockImplementation(log("runbooks") as never);
  jest
    .spyOn(AlertOnCallRuleEngineService, "applyRulesToAlert")
    .mockImplementation(log("on-call rules") as never);
  jest
    .spyOn(AiFirstResponder, "onRecordCreated")
    .mockImplementation(log("first responder") as never);
  jest
    .spyOn(
      AlertService as unknown as {
        executeAlertOnCallDutyPoliciesAsync: () => Promise<void>;
      },
      "executeAlertOnCallDutyPoliciesAsync",
    )
    .mockImplementation(log("paging") as never);
  jest
    .spyOn(AlertIncidentRuleEngineService, "applyRulesToAlert")
    .mockImplementation(log("incident rules") as never);
  jest
    .spyOn(AlertGroupingEngineService, "processAlert")
    .mockImplementation(log("grouping") as never);
  jest
    .spyOn(AlertService, "followUpCreated")
    .mockImplementation(log("the rest") as never);
}

// The criteria's member roles, as the job gives them: to project members only, once each.
function recordMemberRoles(created: Array<CreateBy<IncidentMember>>): void {
  jest
    .spyOn(TeamMemberService, "isUserMemberOfProject")
    .mockImplementation((async (data: { userId: ObjectID }) => {
      return data.userId.toString() === MEMBER.toString();
    }) as never);
  jest.spyOn(IncidentMemberService, "countBy").mockImplementation((async () => {
    return new PositiveNumber(created.length);
  }) as never);
  jest.spyOn(IncidentMemberService, "create").mockImplementation((async (
    createBy: CreateBy<IncidentMember>,
  ) => {
    created.push(createBy);
    return createBy.data;
  }) as never);
}

beforeAll(async () => {
  /*
   * First, as it gives up at once: without a Valkey the suite fails now,
   * rather than BullMQ retrying until each hook times out.
   */
  client = await connectTestRedis(redisUrl);

  const realBullMq: string = "bullmq/dist/cjs/index.js";
  bullmq = (await import(realBullMq)) as typeof BullMQ;

  queue = new bullmq.Queue(
    `record-created-follow-up-${ObjectID.generate().toString()}`,
    { connection: connection(), skipVersionCheck: true },
  );
  await queue.waitUntilReady();
  isReady = true;
});

beforeEach(() => {
  RecordCreatedFollowUp.LEASE_MS = LEASE_MS;
  RecordCreatedFollowUp.HEARTBEAT_MS = HEARTBEAT_MS;

  // The jobs go onto this suite's own queue, through Queue.addJob.
  jest.spyOn(Queue, "getQueue").mockReturnValue(queue as never);
  jest.spyOn(Redis, "getClient").mockReturnValue(client as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  stubMonitorReads();
});

afterEach(async () => {
  for (const worker of workers) {
    await worker.close();
  }
  workers = [];

  jest.restoreAllMocks();
  RecordCreatedFollowUp.LEASE_MS = saved.leaseMs;
  RecordCreatedFollowUp.HEARTBEAT_MS = saved.heartbeatMs;

  if (!isReady) {
    return;
  }

  await queue.obliterate({ force: true });

  for (const projectId of projects.splice(0)) {
    await client.del(
      `record-created-follow-up:project-count:${projectId.toString()}`,
    );
  }
});

afterAll(async () => {
  if (isReady) {
    await queue.close();
  }

  if (client) {
    await client.quit();
  }
});

describe("what a monitor adds to the incident it opens, when its server stops right after the create", () => {
  test("REGRESSION: the incident's follow-up job adds the criteria's and the device's owners - notified - and the criteria's member roles", async () => {
    const projectId: ObjectID = project();
    const monitor: Monitor = monitorIn(projectId);
    const stop: ReturnType<typeof serverStopsRightAfterTheCreate> =
      serverStopsRightAfterTheCreate("incident");

    const ownersAdded: Array<OwnersAddedCall> = [];
    const memberRoles: Array<CreateBy<IncidentMember>> = [];
    const steps: Array<string> = [];
    recordOwnersAdded(IncidentService, ownersAdded);
    recordMemberRoles(memberRoles);

    // The monitor's criteria is met: it opens the incident, and its server stops.
    void MonitorIncident.criteriaMetCreateIncidentsAndUpdateMonitorStatus({
      criteriaInstance: criteriaInstance("incident"),
      monitor: monitor,
      dataToProcess: dataToProcess(projectId, monitor),
      rootCause: "Checkout returned 503",
      autoResolveCriteriaInstanceIdIncidentIdsDictionary: {},
      props: {},
    });

    await waitUntil(() => {
      return stop.created() !== null;
    }, 5000);
    const { handle, recordId } = stop.created()!;
    expect(await handle.isQueued()).toBe(true);

    // Nothing ran here after the insert: no owner, no role.
    expect(ownersAdded).toEqual([]);
    expect(memberRoles).toEqual([]);

    const incident: Incident = new Incident();
    incident.id = recordId;
    incident.projectId = projectId;
    incident.createdAt = new Date();
    incident.declaredAt = incident.createdAt;
    stubIncidentTakeOver({ incident, steps });

    // The server stopped: its lease is no longer kept, and nothing is handed over.
    (handle as unknown as { stopHeartbeat: () => void }).stopHeartbeat();
    startWorker();

    await waitUntil(() => {
      return steps.includes("the rest");
    }, LEASE_MS + 5000);

    // The criteria's owners with the device's, told: the people the incident is for.
    expect(ownersAdded).toEqual([
      {
        userIds: [CRITERIA_USER.toString(), DEVICE_USER.toString()],
        teamIds: [CRITERIA_TEAM.toString()],
        notifyOwners: true,
        props: { isRoot: true },
      },
    ]);

    // The member left the project gets no role; the other is given, by the monitor.
    expect(memberRoles).toHaveLength(1);
    expect(memberRoles[0]!.data.incidentId!.toString()).toBe(
      recordId.toString(),
    );
    expect(memberRoles[0]!.data.userId!.toString()).toBe(MEMBER.toString());
    expect(memberRoles[0]!.data.incidentRoleId!.toString()).toBe(
      SCRIBE_ROLE.toString(),
    );
    expect(memberRoles[0]!.props).toEqual({ isRoot: true });
    expect(
      IncidentRoleFeedText.readCause({
        miscDataProps: memberRoles[0]!.miscDataProps,
        props: memberRoles[0]!.props,
      }),
    ).toEqual({ kind: "monitor", monitorName: "Checkout API" });

    // In the order the incident's own steps run: its owners before its owner rules tell them.
    expect(steps.indexOf("owner rules")).toBeGreaterThan(-1);
    expect(steps.indexOf("owners told")).toBeGreaterThan(
      steps.indexOf("owner rules"),
    );

    expect(await handle.handOver()).toBe(HandOverResult.TakenOver);
  });

  test("once the server added them and told the job, the job that takes over gives no member role a second time", async () => {
    const projectId: ObjectID = project();
    const monitor: Monitor = monitorIn(projectId);
    const stop: ReturnType<typeof serverStopsRightAfterTheCreate> =
      serverStopsRightAfterTheCreate("incident");

    const ownersAdded: Array<OwnersAddedCall> = [];
    const memberRoles: Array<CreateBy<IncidentMember>> = [];
    const steps: Array<string> = [];
    recordOwnersAdded(IncidentService, ownersAdded);
    recordMemberRoles(memberRoles);

    void MonitorIncident.criteriaMetCreateIncidentsAndUpdateMonitorStatus({
      criteriaInstance: criteriaInstance("incident"),
      monitor: monitor,
      dataToProcess: dataToProcess(projectId, monitor),
      rootCause: "Checkout returned 503",
      autoResolveCriteriaInstanceIdIncidentIdsDictionary: {},
      props: {},
    });

    await waitUntil(() => {
      return stop.created() !== null;
    }, 5000);
    const { handle, recordId, createBy } = stop.created()!;
    expect(await handle.isQueued()).toBe(true);

    const incident: Incident = new Incident();
    incident.id = recordId;
    incident.projectId = projectId;
    incident.createdAt = new Date();
    incident.declaredAt = incident.createdAt;

    // This time its first step gets to add them, as the create's chain does, and tells the job.
    await (
      IncidentService as unknown as {
        addMonitorCreateAdditions: (data: JSONObject) => Promise<void>;
      }
    ).addMonitorCreateAdditions({
      onCreate: { createBy, carryForward: null },
      createdItem: incident,
      followUp: handle,
    } as unknown as JSONObject);

    expect(memberRoles).toHaveLength(1);

    const jobId: string = RecordCreatedFollowUp.getJobId(
      CreatedRecordType.Incident,
      recordId,
    );
    await waitUntil(async () => {
      const job: BullMQ.Job | undefined = await queue.getJob(jobId);
      return JSON.stringify(job?.progress || {}).includes(
        MONITOR_ADDITIONS_STEP,
      );
    }, 5000);

    // Told while it is still held back for the server's first steps.
    const told: BullMQ.Job | undefined = await queue.getJob(jobId);
    expect(told?.progress).toEqual({
      done: [MONITOR_ADDITIONS_STEP],
      values: {},
    });
    expect(await queue.getJobState(jobId)).toBe("delayed");

    // ... and then the server stops, before the rest of its first steps.
    stubIncidentTakeOver({ incident, steps });
    (handle as unknown as { stopHeartbeat: () => void }).stopHeartbeat();
    startWorker();

    await waitUntil(() => {
      return steps.includes("the rest");
    }, LEASE_MS + 5000);

    // The role was given once, here; the job gave none.
    expect(memberRoles).toHaveLength(1);
    // Its owners are the job's to add still: an owner it has already is skipped.
    expect(ownersAdded).toHaveLength(1);
    expect(ownersAdded[0]!.notifyOwners).toBe(true);
  });
});

describe("what a monitor adds to the alert it opens, when its server stops right after the create", () => {
  test("REGRESSION: the alert's follow-up job adds the criteria's and the device's owners - notified - and records what the data alert is about", async () => {
    const projectId: ObjectID = project();
    const monitor: Monitor = monitorIn(projectId);
    const stop: ReturnType<typeof serverStopsRightAfterTheCreate> =
      serverStopsRightAfterTheCreate("alert");

    // A data check's alert, about a table: its cause is looked for before the create.
    const subject: DataAlertSubject = {
      dataAssetId: DATA_ASSET_ID,
      dataPipelineId: null,
      dataStoreId: null,
    };
    jest.spyOn(DataAlertCause, "getSubject").mockResolvedValue(subject);
    jest.spyOn(DataAlertCause, "findCause").mockResolvedValue(null);

    const ownersAdded: Array<OwnersAddedCall> = [];
    const steps: Array<string> = [];
    recordOwnersAdded(AlertService, ownersAdded);
    const recorded: Array<{ alertId: string; subject: DataAlertSubject }> = [];
    jest.spyOn(DataAlertService, "countBy").mockImplementation((async () => {
      return new PositiveNumber(recorded.length);
    }) as never);
    jest.spyOn(DataAlertCause, "record").mockImplementation((async (data: {
      alert: Alert;
      subject: DataAlertSubject;
    }) => {
      recorded.push({
        alertId: data.alert.id!.toString(),
        subject: data.subject,
      });
    }) as never);

    void MonitorAlert.criteriaMetCreateAlertsAndUpdateMonitorStatus({
      criteriaInstance: criteriaInstance("alert"),
      monitor: monitor,
      dataToProcess: dataToProcess(projectId, monitor),
      rootCause: "Checkout returned 503",
      autoResolveCriteriaInstanceIdAlertIdsDictionary: {},
      props: {},
    });

    await waitUntil(() => {
      return stop.created() !== null;
    }, 5000);
    const { handle, recordId } = stop.created()!;
    expect(await handle.isQueued()).toBe(true);

    expect(ownersAdded).toEqual([]);
    expect(recorded).toEqual([]);

    const alert: Alert = new Alert();
    alert.id = recordId;
    alert.projectId = projectId;
    alert.createdAt = new Date();
    jest.spyOn(AlertService, "findOneById").mockResolvedValue(alert);
    stubAlertTakeOver({ alert, steps });

    (handle as unknown as { stopHeartbeat: () => void }).stopHeartbeat();
    startWorker();

    await waitUntil(() => {
      return steps.includes("the rest");
    }, LEASE_MS + 5000);

    expect(ownersAdded).toEqual([
      {
        userIds: [CRITERIA_USER.toString(), DEVICE_USER.toString()],
        teamIds: [CRITERIA_TEAM.toString()],
        notifyOwners: true,
        props: { isRoot: true },
      },
    ]);

    // What the alert is about - and so its table's owners - is recorded once.
    expect(recorded).toEqual([
      {
        alertId: recordId.toString(),
        subject: {
          dataAssetId: DATA_ASSET_ID,
          dataPipelineId: null,
          dataStoreId: null,
        },
      },
    ]);

    expect(await handle.handOver()).toBe(HandOverResult.TakenOver);
  });
});

describe("the owners a network site hands over with the alert it raises, when its server stops right after the create", () => {
  test("REGRESSION: the alert's follow-up job adds the site's owners, notified", async () => {
    const projectId: ObjectID = project();
    const stop: ReturnType<typeof serverStopsRightAfterTheCreate> =
      serverStopsRightAfterTheCreate("alert");

    const ownersAdded: Array<OwnersAddedCall> = [];
    const steps: Array<string> = [];
    recordOwnersAdded(AlertService, ownersAdded, steps);
    jest.spyOn(NetworkSiteOwnerUserService, "getSiteOwners").mockResolvedValue({
      ownerUserIds: [SITE_USER, SECOND_SITE_USER],
      ownerTeamIds: [SITE_TEAM],
    });

    const site: NetworkSite = new NetworkSite(ObjectID.generate());
    site.projectId = projectId;
    site.name = "Store 0660";
    site.shouldAlertWhenUnhealthy = true;
    site.alertSeverityId = SEVERITY_ID;

    const offline: MonitorStatus = new MonitorStatus();
    offline.name = "Offline";
    offline.isOperationalState = false;

    // The site rolls up unhealthy: it raises its alert, and its server stops.
    void (
      NetworkSiteService as unknown as {
        syncSiteAlertForStatusTransition: (data: {
          site: NetworkSite;
          newStatus: MonitorStatus | null;
        }) => Promise<void>;
      }
    ).syncSiteAlertForStatusTransition({ site: site, newStatus: offline });

    await waitUntil(() => {
      return stop.created() !== null;
    }, 5000);
    const { handle, recordId } = stop.created()!;
    expect(await handle.isQueued()).toBe(true);

    // Nothing ran here after the insert: no owner.
    expect(ownersAdded).toEqual([]);

    const alert: Alert = new Alert();
    alert.id = recordId;
    alert.projectId = projectId;
    alert.createdAt = new Date();
    stubAlertTakeOver({ alert, steps });

    (handle as unknown as { stopHeartbeat: () => void }).stopHeartbeat();
    startWorker();

    await waitUntil(() => {
      return steps.includes("the rest");
    }, LEASE_MS + 5000);

    // The site's people and team, told: the people its alert is for.
    expect(ownersAdded).toEqual([
      {
        userIds: [SITE_USER.toString(), SECOND_SITE_USER.toString()],
        teamIds: [SITE_TEAM.toString()],
        notifyOwners: true,
        props: { isRoot: true },
      },
    ]);

    // In the alert's own order: before its owner rules, and before its owners are told.
    expect(steps.indexOf("owners")).toBeGreaterThan(-1);
    expect(steps.indexOf("owner rules")).toBeGreaterThan(
      steps.indexOf("owners"),
    );
    expect(steps.indexOf("owners told")).toBeGreaterThan(
      steps.indexOf("owner rules"),
    );

    expect(await handle.handOver()).toBe(HandOverResult.TakenOver);
  });
});
