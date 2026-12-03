import { mockRouter } from "./Helpers";
import {
  ANALYSIS_COMPLETION_CLOCK_SKEW_MS,
  ANALYSIS_FINALIZATION_TIMEOUT_MS,
  getRestrictedGapNextStep,
  InvestigationPanelClusterAccess,
  isAnalysisPendingForRun,
  RESTRICTED_GAP_DESCRIPTION,
  RESTRICTED_GAP_NEXT_STEP,
  RESTRICTED_PROJECT_GAP_NEXT_STEP,
  toPanelClusterAccess,
} from "../../../Server/API/AIInvestigationAPI";
import Runner from "../../../Models/DatabaseModels/Runner";
import KubernetesAiAgent from "../../../Models/DatabaseModels/KubernetesAiAgent";
import KubernetesAiAgentService from "../../../Server/Services/KubernetesAiAgentService";
import RunnerService from "../../../Server/Services/RunnerService";
import logger from "../../../Server/Utils/Logger";
import KubernetesClusterService from "../../../Server/Services/KubernetesClusterService";
import KubernetesCluster from "../../../Models/DatabaseModels/KubernetesCluster";
import Permission, { UserPermission } from "../../../Types/Permission";
import CommonAPI from "../../../Server/API/CommonAPI";
import AIRunEventService from "../../../Server/Services/AIRunEventService";
import AIRunService from "../../../Server/Services/AIRunService";
import AlertService from "../../../Server/Services/AlertService";
import IncidentService from "../../../Server/Services/IncidentService";
import PostedRootCause from "../../../Server/Utils/AI/SRE/PostedRootCause";
import InvestigationEligibility from "../../../Server/Utils/AI/SRE/InvestigationEligibility";
import InvestigationRuleWait from "../../../Server/Utils/AI/SRE/InvestigationRuleWait";
import { parseInvestigationReport } from "../../../Utils/AI/InvestigationReport";
import KubernetesClusterAiAccessService, {
  AI_BALANCE_INSUFFICIENT_NEXT_STEP,
} from "../../../Server/Services/KubernetesClusterAiAccessService";
import {
  KubernetesAiAccessGap,
  KubernetesAiRemediationMode,
  KubernetesClusterAiAccessStatus,
} from "../../../Types/Kubernetes/KubernetesClusterAiAccess";
import InvestigationNotStartedReason from "../../../Types/AI/InvestigationNotStartedReason";
import FixFromIncidentTaskTrigger from "../../../Server/Utils/AI/SRE/FixFromIncidentTaskTrigger";
import ProfileFixTaskTrigger from "../../../Server/Utils/AI/SRE/ProfileFixTaskTrigger";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import PrivateRecordWriteCheck from "../../../Server/Utils/Permission/PrivateRecordWriteCheck";
import { OPEN_CODE_FIX_PULL_REQUEST_ACTION } from "../../../Server/Utils/AutoRemediation/RemediationApproval";
import DatabaseRequestType from "../../../Server/Types/BaseDatabase/DatabaseRequestType";
import AIRun from "../../../Models/DatabaseModels/AIRun";
import AIRunEvent from "../../../Models/DatabaseModels/AIRunEvent";
import Alert from "../../../Models/DatabaseModels/Alert";
import Incident from "../../../Models/DatabaseModels/Incident";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { AIChatCitationTargetType } from "../../../Types/AI/AIChatTypes";
import AIRunEventType from "../../../Types/AI/AIRunEventType";
import AIRunHumanVerdict from "../../../Types/AI/AIRunHumanVerdict";
import AIRunStatus from "../../../Types/AI/AIRunStatus";
import AIRunType from "../../../Types/AI/AIRunType";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendJsonObjectResponse: jest.fn(),
  };
});

const INCIDENT_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const ALERT_ID: ObjectID = new ObjectID("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");
const USER_ID: ObjectID = new ObjectID("cccccccc-cccc-4ccc-8ccc-cccccccccccc");
const PROJECT_ID: ObjectID = new ObjectID(
  "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
);

// A second project the same viewer belongs to.
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12121212-1212-4121-8121-121212121212",
);

const props: DatabaseCommonInteractionProps = {
  userId: USER_ID,
  tenantId: PROJECT_ID,
} as DatabaseCommonInteractionProps;

/*
 * What the subject lookup and the reference lookups must receive: the
 * viewer's own props pinned to the request tenant, never multi-tenant.
 */
const pinnedProps: DatabaseCommonInteractionProps = {
  ...props,
  isMultiTenantRequest: false,
};

function incidentInProject(projectId: ObjectID): Incident {
  const incident: Incident = new Incident(INCIDENT_ID);
  incident.projectId = projectId;
  return incident;
}

function alertInProject(projectId: ObjectID): Alert {
  const alert: Alert = new Alert(ALERT_ID);
  alert.projectId = projectId;
  return alert;
}

function investigationRun(data: {
  status: AIRunStatus;
  createdAt?: Date | undefined;
  completedAt?: Date | undefined;
  analysisTldr?: string | undefined;
}): AIRun {
  const run: AIRun = new AIRun(
    new ObjectID("eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee"),
  );
  run.status = data.status;
  if (data.createdAt) {
    run.createdAt = data.createdAt;
  }
  if (data.completedAt) {
    run.completedAt = data.completedAt;
  }
  if (data.analysisTldr !== undefined) {
    run.analysisTldr = data.analysisTldr;
  }
  return run;
}

function investigationEvent(eventType: AIRunEventType): AIRunEvent {
  const event: AIRunEvent = new AIRunEvent();
  event.eventType = eventType;
  return event;
}

const CLUSTER_ID: string = "56565656-5656-4565-8565-565656565656";
const RUNNER_ID: string = "67676767-6767-4676-8676-676767676767";
const RUNNER_KEY: string = "runner-secret-key-89898989";

/*
 * What the access service answers with — and, defensively, a runner key a
 * future summary might carry, which may never reach the panel. (A status
 * named a runbook credential too, until runbook credentials were removed.)
 */
function clusterAccessStatus(): KubernetesClusterAiAccessStatus {
  return {
    clusterId: CLUSTER_ID,
    clusterName: "prod-us",
    clusterIdentifier: "prod-us",
    runner: {
      id: RUNNER_ID,
      name: "kubernetes-agent/prod-us",
      isOnline: true,
      lastAliveAt: "2026-09-14T18:00:00.000Z",
      canRunAiCommands: true,
      posture: {
        inCluster: true,
        allowWrites: false,
        clusterIdentifier: "prod-us",
      },
      key: RUNNER_KEY,
    } as KubernetesClusterAiAccessStatus["runner"],
    accessMethod: "in_cluster",
    aiAgent: null,
    automaticInvestigation: { incidents: false, alerts: false },
    kubectlAllowlist: ["kubectl rollout restart deployment/*"],
    isInvestigationEnabled: true,
    isInvestigationReady: true,
    remediationMode: KubernetesAiRemediationMode.RequireApproval,
    isRemediationReady: true,
    gaps: [
      {
        code: "remediation_disabled",
        title: "AI remediation is turned off for this cluster",
        description: "x",
        nextStep: "y",
        blocks: "remediation",
      },
    ],
    lastVerifiedAt: "2026-09-14T17:59:00.000Z",
    lastError: undefined,
    evaluatedAt: "2026-09-14T18:00:00.000Z",
  };
}

/*
 * A signed-in viewer of the tenant holding exactly these permissions (and
 * these block rows). What they may read of a cluster is decided by the
 * model layer, which the tests stand in for with KubernetesClusterService's
 * findBy; the permissions decide whether credential names are theirs.
 */
function viewerWithPermissions(
  permissions: Array<Permission>,
  blocked: Array<Permission> = [],
): DatabaseCommonInteractionProps {
  const rows: Array<UserPermission> = [
    ...permissions.map((permission: Permission): UserPermission => {
      return { _type: "UserPermission", permission, labelIds: [] };
    }),
    ...blocked.map((permission: Permission): UserPermission => {
      return {
        _type: "UserPermission",
        permission,
        labelIds: [],
        isBlockPermission: true,
      };
    }),
  ];

  return {
    ...props,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: rows,
      },
    },
  } as DatabaseCommonInteractionProps;
}

function readableCluster(clusterId: string): KubernetesCluster {
  return new KubernetesCluster(new ObjectID(clusterId));
}

function requestFor(body: JSONObject): ExpressRequest {
  return {
    body,
  } as unknown as ExpressRequest;
}

function response(): ExpressResponse {
  return {} as ExpressResponse;
}

function sentPayload(): JSONObject {
  const send: jest.Mock =
    Response.sendJsonObjectResponse as unknown as jest.Mock;
  return send.mock.calls[0]![2] as JSONObject;
}

async function callIncidentRoute(data?: {
  run?: AIRun | undefined;
  events?: Array<AIRunEvent> | undefined;
  analysisMarkdown?: string | null | undefined;
  // What the panel says it holds (#12430).
  held?: unknown;
  // The header's read (#12512).
  summaryOnly?: unknown;
}): Promise<void> {
  const run: AIRun | undefined = data?.run;
  jest.spyOn(AIRunService, "findBy").mockResolvedValue(run ? [run] : []);
  jest
    .spyOn(PostedRootCause, "getForInvestigation")
    .mockResolvedValue(data?.analysisMarkdown ?? null);
  /*
   * The route reads a run's newest events first, so a long run shows its
   * latest steps and how it ended (issue #6437): the read answers so.
   */
  jest
    .spyOn(AIRunEventService, "findBy")
    .mockResolvedValue([...(data?.events || [])].reverse());

  const req: ExpressRequest = requestFor({
    incidentId: INCIDENT_ID.toString(),
    ...(data?.held !== undefined ? { held: data.held as JSONObject } : {}),
    ...(data?.summaryOnly !== undefined
      ? { summaryOnly: data.summaryOnly as JSONObject }
      : {}),
  });
  const res: ExpressResponse = response();
  const next: ReturnType<typeof jest.fn> = jest.fn();

  await mockRouter
    .match("post", "/ai-investigation/incident")
    .handlerFunction(req, res, next as unknown as NextFunction);
}

describe("AIInvestigationAPI latest-investigation payload", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(props);
    jest
      .spyOn(IncidentService, "findOneById")
      .mockResolvedValue(incidentInProject(PROJECT_ID));
    jest
      .spyOn(AlertService, "findOneById")
      .mockResolvedValue(alertInProject(PROJECT_ID));
    jest.spyOn(AIRunEventService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(KubernetesClusterAiAccessService, "getStatusesForSubject")
      .mockResolvedValue([]);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("returns an explicit empty analysis state when no investigation exists", async () => {
    const reason: InvestigationNotStartedReason = {
      ...InvestigationEligibility.reason("no_run_recorded", {
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
      }),
      source: "unknown",
    };
    jest
      .spyOn(InvestigationEligibility, "getNotStartedReason")
      .mockResolvedValue(reason);
    await callIncidentRoute();

    expect(sentPayload()).toEqual({
      run: null,
      notInvestigatedReason: reason,
      events: [],
      // No run, so no steps were left out (issue #6489).
      hasEarlierEvents: false,
      analysisMarkdown: null,
      analysisTldr: null,
      isAnalysisPending: false,
      evidence: [],
      references: [],
      clusterAccess: [],
      // Nothing waits (issue #5074): the reason stands.
      waitingInvestigation: null,
      // No run, so nothing to try again (issue #6438).
      mayTryAgain: false,
    });
    expect(PostedRootCause.getForInvestigation).not.toHaveBeenCalled();
  });

  /*
   * The Dashboard words the reason in its reader's language from its code
   * and these facts (#6656); the English sentences stay for API readers.
   */
  it("sends the facts a reason was worded from beside its English", async () => {
    const reason: InvestigationNotStartedReason =
      InvestigationEligibility.reason(
        "severity_below_threshold",
        { projectId: PROJECT_ID, incidentId: INCIDENT_ID },
        undefined,
        { severityName: "Minor", minimumSeverityName: "Critical" },
      );
    jest
      .spyOn(InvestigationEligibility, "getNotStartedReason")
      .mockResolvedValue(reason);
    await callIncidentRoute();

    const sent: InvestigationNotStartedReason = (
      sentPayload() as unknown as {
        notInvestigatedReason: InvestigationNotStartedReason;
      }
    ).notInvestigatedReason;

    expect(sent.facts).toEqual({
      severityName: "Minor",
      minimumSeverityName: "Critical",
    });
    expect(sent.code).toBe("severity_below_threshold");
    expect(sent.description).toContain("Minor");
    expect(sent.description).toContain("Critical");
  });

  it.each([
    AIRunStatus.Queued,
    AIRunStatus.Running,
    AIRunStatus.Error,
    AIRunStatus.Cancelled,
    AIRunStatus.Stale,
  ])(
    "does not read or report a final analysis for a %s run",
    async (status: AIRunStatus) => {
      await callIncidentRoute({
        run: investigationRun({
          status,
          createdAt: new Date("2026-08-07T10:00:00.000Z"),
          completedAt: new Date(),
        }),
      });

      expect(PostedRootCause.getForInvestigation).not.toHaveBeenCalled();
      expect(sentPayload()).toEqual(
        expect.objectContaining({
          analysisMarkdown: null,
          isAnalysisPending: false,
        }),
      );
    },
  );

  it("returns the completed run's exactly associated analysis", async () => {
    const run: AIRun = investigationRun({
      status: AIRunStatus.Completed,
      createdAt: new Date("2026-08-07T09:55:00.000Z"),
      completedAt: new Date("2026-08-07T10:00:00.000Z"),
    });
    await callIncidentRoute({
      run,
      analysisMarkdown:
        "## Current investigation\nDatabase connections are exhausted.",
    });

    expect(PostedRootCause.getForInvestigation).toHaveBeenCalledWith({
      incidentId: INCIDENT_ID,
      aiRunId: run.id,
      runCompletedAt: run.completedAt,
    });
    expect(sentPayload()).toEqual(
      expect.objectContaining({
        analysisMarkdown:
          "## Current investigation\nDatabase connections are exhausted.",
        isAnalysisPending: false,
      }),
    );
  });

  /*
   * The TL;DR summarizes the report, so the payload must never carry one
   * without the report it describes — a reader would otherwise see a claim
   * with nothing to check it against.
   */
  it("returns the stored TL;DR alongside a published report", async () => {
    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-08-07T09:55:00.000Z"),
        completedAt: new Date("2026-08-07T10:00:00.000Z"),
        analysisTldr: "The checkout API is failing on an exhausted pool.",
      }),
      analysisMarkdown: "## Current investigation\nPool exhausted.",
    });

    expect(sentPayload()).toEqual(
      expect.objectContaining({
        analysisTldr: "The checkout API is failing on an exhausted pool.",
      }),
    );
  });

  /*
   * The column is selected, so it also travels inside the serialized run.
   * Both copies must obey the same gate — otherwise a client reading
   * run.analysisTldr shows a summary of a report the payload does not carry.
   */
  it("applies the report gate to the serialized run as well as the top-level field", async () => {
    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-08-07T10:00:00.000Z"),
        completedAt: new Date(Date.now() - 1000),
        analysisTldr: "The checkout API is failing on an exhausted pool.",
      }),
    });

    const payload: JSONObject = sentPayload();
    expect(payload["analysisTldr"]).toBeNull();
    expect((payload["run"] as JSONObject)["analysisTldr"]).toBeNull();
  });

  it("carries the same TL;DR in the run and at the top level once the report exists", async () => {
    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-08-07T09:55:00.000Z"),
        completedAt: new Date("2026-08-07T10:00:00.000Z"),
        analysisTldr: "The checkout API is failing on an exhausted pool.",
      }),
      analysisMarkdown: "## Current investigation\nPool exhausted.",
    });

    const payload: JSONObject = sentPayload();
    expect(payload["analysisTldr"]).toBe(
      "The checkout API is failing on an exhausted pool.",
    );
    expect((payload["run"] as JSONObject)["analysisTldr"]).toBe(
      payload["analysisTldr"],
    );
  });

  it("normalizes the run's blank TL;DR to null too", async () => {
    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-08-07T09:55:00.000Z"),
        completedAt: new Date("2026-08-07T10:00:00.000Z"),
        analysisTldr: "   ",
      }),
      analysisMarkdown: "## Current investigation\nPool exhausted.",
    });

    expect((sentPayload()["run"] as JSONObject)["analysisTldr"]).toBeNull();
  });

  /*
   * The route always returns the LATEST run, while the report is bound to
   * that run's id. A re-investigation therefore replaces both — and must not
   * leave the previous run's summary on screen describing an analysis the
   * payload no longer carries.
   */
  it("never shows a previous run's summary once a new run supersedes it", async () => {
    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Running,
        createdAt: new Date("2026-08-07T11:00:00.000Z"),
      }),
    });

    const payload: JSONObject = sentPayload();
    expect(payload["analysisMarkdown"]).toBeNull();
    expect(payload["analysisTldr"]).toBeNull();
    expect((payload["run"] as JSONObject)["analysisTldr"]).toBeNull();
  });

  it("selects the TL;DR column so a live panel can render it", async () => {
    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-08-07T09:55:00.000Z"),
        completedAt: new Date("2026-08-07T10:00:00.000Z"),
      }),
      analysisMarkdown: "## Current investigation\nPool exhausted.",
    });

    expect(AIRunService.findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        select: expect.objectContaining({ analysisTldr: true }),
      }),
    );
  });

  it("withholds the TL;DR while the report is still being published", async () => {
    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-08-07T10:00:00.000Z"),
        completedAt: new Date(Date.now() - 1000),
        analysisTldr: "The checkout API is failing on an exhausted pool.",
      }),
    });

    expect(sentPayload()).toEqual(
      expect.objectContaining({
        analysisMarkdown: null,
        analysisTldr: null,
        isAnalysisPending: true,
      }),
    );
  });

  it("normalizes a blank stored TL;DR to null so the panel has one empty shape", async () => {
    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-08-07T09:55:00.000Z"),
        completedAt: new Date("2026-08-07T10:00:00.000Z"),
        analysisTldr: "   \n  ",
      }),
      analysisMarkdown: "## Current investigation\nPool exhausted.",
    });

    expect(sentPayload()).toEqual(
      expect.objectContaining({ analysisTldr: null }),
    );
  });

  it("reports no TL;DR for a legacy run that predates the column", async () => {
    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-08-07T09:55:00.000Z"),
        completedAt: new Date("2026-08-07T10:00:00.000Z"),
      }),
      analysisMarkdown: "## Current investigation\nPool exhausted.",
    });

    expect(sentPayload()).toEqual(
      expect.objectContaining({ analysisTldr: null }),
    );
  });

  it.each([AIRunStatus.Running, AIRunStatus.Error])(
    "never reports a TL;DR for a %s run",
    async (status: AIRunStatus) => {
      await callIncidentRoute({
        run: investigationRun({
          status,
          createdAt: new Date("2026-08-07T09:55:00.000Z"),
          completedAt: new Date("2026-08-07T10:00:00.000Z"),
          analysisTldr: "The checkout API is failing on an exhausted pool.",
        }),
      });

      expect(sentPayload()).toEqual(
        expect.objectContaining({ analysisTldr: null }),
      );
    },
  );

  it("returns a branded pre-migration report through the null-associated legacy path", async () => {
    const run: AIRun = investigationRun({
      status: AIRunStatus.Completed,
      createdAt: new Date("2026-08-08T09:55:00.000Z"),
      completedAt: new Date("2026-08-08T10:00:00.000Z"),
    });
    const legacyReport: string =
      "## AI — Automated Root Cause Analysis\n\nLegacy database evidence.";

    await callIncidentRoute({
      run,
      events: [investigationEvent(AIRunEventType.RunCompleted)],
      analysisMarkdown: legacyReport,
    });

    expect(PostedRootCause.getForInvestigation).toHaveBeenCalledWith({
      incidentId: INCIDENT_ID,
      aiRunId: run.id,
      runCompletedAt: run.completedAt,
    });
    expect(sentPayload()).toEqual(
      expect.objectContaining({
        analysisMarkdown: legacyReport,
        isAnalysisPending: false,
      }),
    );
  });

  it("reports a recent completed run as pending while its feed item is being posted", async () => {
    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-08-07T10:00:00.000Z"),
        completedAt: new Date(Date.now() - 1000),
      }),
    });

    expect(sentPayload()).toEqual(
      expect.objectContaining({
        analysisMarkdown: null,
        isAnalysisPending: true,
      }),
    );
  });

  it("stops reporting pending after the finalization crash failsafe", async () => {
    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-08-07T10:00:00.000Z"),
        completedAt: new Date(
          Date.now() - ANALYSIS_FINALIZATION_TIMEOUT_MS - 1000,
        ),
      }),
    });

    expect(sentPayload()).toEqual(
      expect.objectContaining({
        analysisMarkdown: null,
        isAnalysisPending: false,
      }),
    );
  });

  it("never falls back to an unscoped feed lookup when completedAt is absent", async () => {
    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-08-07T10:00:00.000Z"),
      }),
    });

    expect(PostedRootCause.getForInvestigation).not.toHaveBeenCalled();
    expect(sentPayload()).toEqual(
      expect.objectContaining({
        analysisMarkdown: null,
        isAnalysisPending: false,
      }),
    );
  });

  it("uses the exact run association on the alert route", async () => {
    const runCreatedAt: Date = new Date("2026-08-07T10:55:00.000Z");
    const runCompletedAt: Date = new Date("2026-08-07T11:00:00.000Z");
    const run: AIRun = investigationRun({
      status: AIRunStatus.Completed,
      createdAt: runCreatedAt,
      completedAt: runCompletedAt,
    });
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([run]);
    jest
      .spyOn(PostedRootCause, "getForInvestigation")
      .mockResolvedValue("Alert investigation result");

    const req: ExpressRequest = requestFor({ alertId: ALERT_ID.toString() });
    const res: ExpressResponse = response();
    const next: ReturnType<typeof jest.fn> = jest.fn();

    await mockRouter
      .match("post", "/ai-investigation/alert")
      .handlerFunction(req, res, next as unknown as NextFunction);

    expect(next).not.toHaveBeenCalled();
    expect(PostedRootCause.getForInvestigation).toHaveBeenCalledWith({
      alertId: ALERT_ID,
      aiRunId: run.id,
      runCompletedAt: run.completedAt,
    });
    expect(sentPayload()).toEqual(
      expect.objectContaining({
        analysisMarkdown: "Alert investigation result",
        isAnalysisPending: false,
      }),
    );
  });

  it("preserves the subject access check before reading a run or analysis", async () => {
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue(null);
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);
    jest.spyOn(PostedRootCause, "getForInvestigation").mockResolvedValue(null);

    const req: ExpressRequest = requestFor({
      incidentId: INCIDENT_ID.toString(),
    });
    const res: ExpressResponse = response();
    const next: ReturnType<typeof jest.fn> = jest.fn();

    await mockRouter
      .match("post", "/ai-investigation/incident")
      .handlerFunction(req, res, next as unknown as NextFunction);

    expect(next).toHaveBeenCalledWith(
      new BadDataException(
        "Incident not found (or you do not have access to it).",
      ),
    );
    expect(AIRunService.findBy).not.toHaveBeenCalled();
    expect(PostedRootCause.getForInvestigation).not.toHaveBeenCalled();
    expect(Response.sendJsonObjectResponse).not.toHaveBeenCalled();
  });
});

describe("AIInvestigationAPI latest-investigation evidence and references", () => {
  const completedRun: () => AIRun = (): AIRun => {
    return investigationRun({
      status: AIRunStatus.Completed,
      createdAt: new Date("2026-09-14T18:00:00.000Z"),
      completedAt: new Date("2026-09-14T18:04:00.000Z"),
    });
  };

  const REPORT: string = [
    "## 🧠 AI — Automated Root Cause Analysis",
    "",
    "**Summary** — a recurrence of #6954 [C1].",
    "",
    "**Evidence checked**",
    "- **[C1]** Active incidents (7 total) — 7 row(s)",
  ].join("\n");

  function trailEvents(): Array<AIRunEvent> {
    const runStarted: AIRunEvent = investigationEvent(
      AIRunEventType.RunStarted,
    );

    const toolStarted: AIRunEvent = investigationEvent(
      AIRunEventType.ToolCallStarted,
    );
    toolStarted.toolName = "query_incidents";
    toolStarted.toolArguments = { state: "active", secretish: "raw-llm-arg" };
    toolStarted.createdAt = new Date("2026-09-14T18:01:00.000Z");

    const toolCompleted: AIRunEvent = investigationEvent(
      AIRunEventType.ToolCallCompleted,
    );
    toolCompleted.toolName = "query_incidents";
    toolCompleted.citationId = "C1";
    toolCompleted.toolArguments = {
      state: "active",
      secretish: "raw-llm-arg",
    };
    toolCompleted.resultSummary = {
      rowCount: 7,
      durationInMs: 300,
      citationLabel: "Active incidents (7 total)",
      citationTarget: { type: AIChatCitationTargetType.Incidents },
    };
    toolCompleted.createdAt = new Date("2026-09-14T18:01:01.000Z");

    return [
      runStarted,
      toolStarted,
      toolCompleted,
      investigationEvent(AIRunEventType.RunCompleted),
    ];
  }

  let incidentFindBy: SpyInstance<typeof IncidentService.findBy>;
  let alertFindBy: SpyInstance<typeof AlertService.findBy>;

  beforeEach(() => {
    jest.clearAllMocks();
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(props);
    jest
      .spyOn(IncidentService, "findOneById")
      .mockResolvedValue(incidentInProject(PROJECT_ID));
    jest
      .spyOn(AlertService, "findOneById")
      .mockResolvedValue(alertInProject(PROJECT_ID));
    incidentFindBy = jest
      .spyOn(IncidentService, "findBy")
      .mockResolvedValue([]);
    alertFindBy = jest.spyOn(AlertService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(KubernetesClusterAiAccessService, "getStatusesForSubject")
      .mockResolvedValue([]);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("adds structured evidence next to a published report", async () => {
    await callIncidentRoute({
      run: completedRun(),
      events: trailEvents(),
      analysisMarkdown: REPORT,
    });

    expect(sentPayload()["evidence"]).toEqual([
      {
        citationId: "C1",
        toolName: "query_incidents",
        label: "Active incidents (7 total)",
        rowCount: 7,
        durationInMs: 300,
        queryArguments: { state: "active", secretish: "raw-llm-arg" },
        target: { type: AIChatCitationTargetType.Incidents },
        executedAt: "2026-09-14T18:01:00.000Z",
        canLoadRows: true,
      },
    ]);
  });

  it.each([AIRunStatus.Running, AIRunStatus.Error, AIRunStatus.Queued])(
    "sends no evidence or references for a %s run",
    async (status: AIRunStatus) => {
      await callIncidentRoute({
        run: investigationRun({
          status,
          createdAt: new Date("2026-09-14T18:00:00.000Z"),
        }),
        events: trailEvents(),
      });

      const payload: JSONObject = sentPayload();
      expect(payload["evidence"]).toEqual([]);
      expect(payload["references"]).toEqual([]);
      expect(incidentFindBy).not.toHaveBeenCalled();
      expect(alertFindBy).not.toHaveBeenCalled();
    },
  );

  it("sends no evidence while a completed run's report is still being published", async () => {
    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-09-14T18:00:00.000Z"),
        completedAt: new Date(Date.now() - 1000),
      }),
      events: trailEvents().slice(0, 3),
    });

    const payload: JSONObject = sentPayload();
    expect(payload["isAnalysisPending"]).toBe(true);
    expect(payload["evidence"]).toEqual([]);
    expect(payload["references"]).toEqual([]);
  });

  it("never ships tool arguments, citation ids or citation metadata in the events JSON", async () => {
    const events: Array<AIRunEvent> = trailEvents();

    await callIncidentRoute({
      run: completedRun(),
      events,
      analysisMarkdown: REPORT,
    });

    const eventsJson: Array<JSONObject> = sentPayload()[
      "events"
    ] as Array<JSONObject>;

    expect(eventsJson).toHaveLength(4);

    for (const eventJson of eventsJson) {
      expect(eventJson).not.toHaveProperty("toolArguments");
      expect(eventJson).not.toHaveProperty("citationId");
    }

    const completedJson: JSONObject = eventsJson[2]!;
    expect(completedJson["toolName"]).toBe("query_incidents");
    expect(completedJson["resultSummary"]).toEqual({
      rowCount: 7,
      durationInMs: 300,
    });
    expect(JSON.stringify(eventsJson)).not.toContain("raw-llm-arg");
    expect(JSON.stringify(eventsJson)).not.toContain("citationLabel");

    // The models themselves are untouched — only the client copy is stripped.
    expect(events[2]!.toolArguments).toEqual({
      state: "active",
      secretish: "raw-llm-arg",
    });
    expect(events[2]!.resultSummary?.citationLabel).toBe(
      "Active incidents (7 total)",
    );
  });

  it("reads the newest events, and sends them in the order they happened", async () => {
    await callIncidentRoute({
      run: completedRun(),
      events: trailEvents(),
      analysisMarkdown: REPORT,
    });

    expect(AIRunEventService.findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        sort: { sequence: SortOrder.Descending },
      }),
    );
    expect(
      (sentPayload()["events"] as Array<JSONObject>).map(
        (event: JSONObject): unknown => {
          return event["eventType"];
        },
      ),
    ).toEqual([
      AIRunEventType.RunStarted,
      AIRunEventType.ToolCallStarted,
      AIRunEventType.ToolCallCompleted,
      AIRunEventType.RunCompleted,
    ]);
  });

  /*
   * Issue #6489: a run with more events than the panel reads keeps its
   * newest (issue #6437), and says its first ones were left out - one row
   * past the cap is read, and dropped - so the panel can say so.
   */
  function manyEvents(count: number): Array<AIRunEvent> {
    return Array.from({ length: count }, (_: unknown, index: number) => {
      const item: AIRunEvent = new AIRunEvent(ObjectID.generate());
      item.sequence = index;
      item.eventType = AIRunEventType.ToolCallStarted;
      item.toolName = "search_logs";
      return item;
    });
  }

  it("a run with 501 events sends its newest 500, in order, and says earlier ones were left out", async () => {
    await callIncidentRoute({ run: completedRun(), events: manyEvents(501) });

    expect(AIRunEventService.findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        sort: { sequence: SortOrder.Descending },
        limit: 501,
      }),
    );
    const sent: Array<JSONObject> = sentPayload()[
      "events"
    ] as Array<JSONObject>;
    expect(sent).toHaveLength(500);
    // The oldest, sequence 0, is the one left out.
    expect(sent[0]!["sequence"]).toBe(1);
    expect(sent[499]!["sequence"]).toBe(500);
    expect(sentPayload()["hasEarlierEvents"]).toBe(true);
  });

  it("a run with exactly 500 events sends all of them, and none were left out", async () => {
    await callIncidentRoute({ run: completedRun(), events: manyEvents(500) });

    const sent: Array<JSONObject> = sentPayload()[
      "events"
    ] as Array<JSONObject>;
    expect(sent).toHaveLength(500);
    expect(sent[0]!["sequence"]).toBe(0);
    expect(sentPayload()["hasEarlierEvents"]).toBe(false);
  });

  it("selects citation ids and tool arguments to build evidence", async () => {
    await callIncidentRoute({
      run: completedRun(),
      events: trailEvents(),
      analysisMarkdown: REPORT,
    });

    expect(AIRunEventService.findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        select: {
          _id: true,
          sequence: true,
          eventType: true,
          toolName: true,
          resultSummary: true,
          createdAt: true,
          citationId: true,
          toolArguments: true,
        },
        props: { isRoot: true },
      }),
    );
  });

  /*
   * The panel polls every few seconds while a run is active, and evidence is
   * only ever built for a Completed run's report — so an active run's poll
   * must not pay to read (potentially large) raw tool arguments.
   */
  it.each([
    AIRunStatus.Queued,
    AIRunStatus.Running,
    AIRunStatus.WaitingForApproval,
    AIRunStatus.Error,
    AIRunStatus.Cancelled,
    AIRunStatus.Stale,
  ])(
    "does not select citation ids or tool arguments for a %s run",
    async (status: AIRunStatus) => {
      await callIncidentRoute({
        run: investigationRun({
          status,
          createdAt: new Date("2026-09-14T18:00:00.000Z"),
        }),
        events: trailEvents(),
      });

      expect(AIRunEventService.findBy).toHaveBeenCalledWith(
        expect.objectContaining({
          select: {
            _id: true,
            sequence: true,
            eventType: true,
            toolName: true,
            resultSummary: true,
            createdAt: true,
          },
          props: { isRoot: true },
        }),
      );
    },
  );

  it("still selects them for a completed run whose report is not yet published", async () => {
    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-09-14T18:00:00.000Z"),
        completedAt: new Date(Date.now() - 1000),
      }),
      events: trailEvents(),
    });

    expect(AIRunEventService.findBy).toHaveBeenCalledWith(
      expect.objectContaining({
        select: expect.objectContaining({
          citationId: true,
          toolArguments: true,
        }),
      }),
    );
  });

  it("resolves the report's references under the viewer's tenant-pinned props inside the tenant", async () => {
    const prior: Incident = new Incident(
      new ObjectID("34343434-3434-4343-8343-343434343434"),
    );
    prior.incidentNumber = 6954;
    prior.incidentNumberWithPrefix = "INC-6954";
    prior.title = "Checkout pool exhausted";
    incidentFindBy.mockResolvedValue([prior]);

    await callIncidentRoute({
      run: completedRun(),
      events: trailEvents(),
      analysisMarkdown: REPORT,
    });

    expect(IncidentService.findOneById).toHaveBeenCalledWith(
      expect.objectContaining({
        select: { _id: true, projectId: true },
        props: pinnedProps,
      }),
    );
    expect(sentPayload()["references"]).toEqual([
      {
        kind: "incident",
        number: 6954,
        id: "34343434-3434-4343-8343-343434343434",
        displayNumber: "INC-6954",
        title: "Checkout pool exhausted",
      },
    ]);
    expect(incidentFindBy).toHaveBeenCalledTimes(1);

    const lookup: JSONObject = incidentFindBy.mock
      .calls[0]![0] as unknown as JSONObject;
    expect(lookup["props"]).toEqual(pinnedProps);
    expect((lookup["query"] as JSONObject)["projectId"]).toBe(PROJECT_ID);
  });

  it("treats a subject row without a project as not found and reads nothing else", async () => {
    jest
      .spyOn(IncidentService, "findOneById")
      .mockResolvedValue(new Incident(INCIDENT_ID));
    const runFindBy: SpyInstance<typeof AIRunService.findBy> = jest
      .spyOn(AIRunService, "findBy")
      .mockResolvedValue([completedRun()]);

    const next: ReturnType<typeof jest.fn> = jest.fn();

    await mockRouter
      .match("post", "/ai-investigation/incident")
      .handlerFunction(
        requestFor({ incidentId: INCIDENT_ID.toString() }),
        response(),
        next as unknown as NextFunction,
      );

    expect(next).toHaveBeenCalledWith(
      new BadDataException(
        "Incident not found (or you do not have access to it).",
      ),
    );
    expect(runFindBy).not.toHaveBeenCalled();
    expect(incidentFindBy).not.toHaveBeenCalled();
    expect(Response.sendJsonObjectResponse).not.toHaveBeenCalled();
  });

  it("resolves unqualified numbers as alerts on the alert route", async () => {
    const run: AIRun = completedRun();
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([run]);
    jest
      .spyOn(PostedRootCause, "getForInvestigation")
      .mockResolvedValue("**Summary** — same as #12 last week.");
    jest.spyOn(AIRunEventService, "findBy").mockResolvedValue([]);

    const next: ReturnType<typeof jest.fn> = jest.fn();

    await mockRouter
      .match("post", "/ai-investigation/alert")
      .handlerFunction(
        requestFor({ alertId: ALERT_ID.toString() }),
        response(),
        next as unknown as NextFunction,
      );

    expect(next).not.toHaveBeenCalled();
    expect(alertFindBy).toHaveBeenCalledTimes(1);
    expect(incidentFindBy).not.toHaveBeenCalled();
    expect(
      (alertFindBy.mock.calls[0]![0] as unknown as JSONObject)["props"],
    ).toEqual(pinnedProps);
    expect(sentPayload()["evidence"]).toEqual([]);
  });

  it("still sends the report when reference resolution fails", async () => {
    incidentFindBy.mockRejectedValue(new Error("database unavailable"));

    await callIncidentRoute({
      run: completedRun(),
      events: trailEvents(),
      analysisMarkdown: REPORT,
    });

    const payload: JSONObject = sentPayload();
    expect(payload["analysisMarkdown"]).toBe(REPORT);
    expect(payload["references"]).toEqual([]);
    expect(payload["evidence"]).toHaveLength(1);
  });

  it("a report without a structured trail still gets an (empty) evidence list", async () => {
    await callIncidentRoute({
      run: completedRun(),
      events: [investigationEvent(AIRunEventType.RunCompleted)],
      analysisMarkdown: "## Current investigation\nPool exhausted.",
    });

    const payload: JSONObject = sentPayload();
    expect(payload["evidence"]).toEqual([]);
    expect(payload["references"]).toEqual([]);
    expect(incidentFindBy).not.toHaveBeenCalled();
  });
});

/*
 * #12430: the panel looks again every 2.5 seconds while a run is going and
 * every 30 seconds after, and each look brought the run's latest 500 events
 * again - and a finished run's report, its evidence and its references. It
 * now says what it holds of the run: the run, the status it read it in, its
 * newest event's sequence, and whether it holds the report. It is sent only
 * what changed: the events after its newest, and nothing of a report it
 * shows. Whatever does not match what it holds is sent whole, as before.
 */
describe("AIInvestigationAPI latest-investigation sends only what changed (#12430)", () => {
  const RUN_ID: string = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
  const OTHER_RUN_ID: string = "fefefefe-fefe-4efe-8efe-fefefefefefe";
  const REPORT: string =
    "## AI — Automated Root Cause Analysis\n\nThe pool was exhausted.";

  function eventAt(
    sequence: number,
    eventType: AIRunEventType = AIRunEventType.ToolCallStarted,
  ): AIRunEvent {
    const event: AIRunEvent = new AIRunEvent(ObjectID.generate());
    event.sequence = sequence;
    event.eventType = eventType;
    event.toolName = "search_logs";
    return event;
  }

  function runningRun(): AIRun {
    return investigationRun({
      status: AIRunStatus.Running,
      createdAt: new Date("2026-09-14T18:00:00.000Z"),
    });
  }

  function completedRun(): AIRun {
    return investigationRun({
      status: AIRunStatus.Completed,
      createdAt: new Date("2026-09-14T18:00:00.000Z"),
      completedAt: new Date("2026-09-14T18:04:00.000Z"),
      analysisTldr: "  The pool was exhausted.  ",
    });
  }

  function heldRunning(changes: JSONObject = {}): JSONObject {
    return {
      runId: RUN_ID,
      runStatus: AIRunStatus.Running,
      lastEventSequence: 7,
      ...changes,
    };
  }

  function sequencesSent(): Array<unknown> {
    return (sentPayload()["events"] as Array<JSONObject>).map(
      (event: JSONObject): unknown => {
        return event["sequence"];
      },
    );
  }

  let eventsSince: SpyInstance<
    typeof AIRunEventService.findEventsOfRunAfterSequence
  >;
  let latestEvents: SpyInstance<typeof AIRunEventService.findLatestEventsOfRun>;

  function readSince(): Parameters<
    typeof AIRunEventService.findEventsOfRunAfterSequence
  >[0] {
    return eventsSince.mock.calls[0]![0];
  }

  beforeEach(() => {
    jest.clearAllMocks();
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(props);
    jest
      .spyOn(IncidentService, "findOneById")
      .mockResolvedValue(incidentInProject(PROJECT_ID));
    jest.spyOn(IncidentService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(KubernetesClusterAiAccessService, "getStatusesForSubject")
      .mockResolvedValue([]);
    eventsSince = jest
      .spyOn(AIRunEventService, "findEventsOfRunAfterSequence")
      .mockResolvedValue({ events: [], hasMoreEvents: false });
    latestEvents = jest
      .spyOn(AIRunEventService, "findLatestEventsOfRun")
      .mockResolvedValue({
        events: [eventAt(1), eventAt(2)],
        hasEarlierEvents: false,
      });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("a going run the panel holds: only the events after its newest, for it to add to the ones it has", async () => {
    eventsSince.mockResolvedValue({
      events: [eventAt(8), eventAt(9)],
      hasMoreEvents: false,
    });

    await callIncidentRoute({ run: runningRun(), held: heldRunning() });

    expect(eventsSince).toHaveBeenCalledTimes(1);
    expect(readSince().afterSequence).toBe(7);
    expect(readSince().aiRunId.toString()).toBe(RUN_ID);
    // Pinned to the request's project, as the run's latest are.
    expect(readSince().projectId).toEqual(PROJECT_ID);
    expect(readSince().limit).toBe(500);
    // A going run's raw tool arguments are not read, as before.
    expect(readSince().select).not.toHaveProperty("toolArguments");
    expect(readSince().select).not.toHaveProperty("citationId");
    expect(latestEvents).not.toHaveBeenCalled();

    const payload: JSONObject = sentPayload();
    expect(sequencesSent()).toEqual([8, 9]);
    expect(payload["eventsAfterSequence"]).toBe(7);
    // Whether earlier ones were left out is the panel's to know: it holds them.
    expect(payload).not.toHaveProperty("hasEarlierEvents");
    expect(payload["analysisMarkdown"]).toBeNull();
    expect(payload["isAnalysisPending"]).toBe(false);
    expect(payload).not.toHaveProperty("isReportUnchanged");
    expect(payload["run"]).toEqual(
      expect.objectContaining({ status: AIRunStatus.Running }),
    );
  });

  it("nothing new since: no events, rather than the run's latest 500 again", async () => {
    await callIncidentRoute({ run: runningRun(), held: heldRunning() });

    expect(sentPayload()["events"]).toEqual([]);
    expect(sentPayload()["eventsAfterSequence"]).toBe(7);
    expect(latestEvents).not.toHaveBeenCalled();
  });

  it.each([
    [
      "its status changed since it read it",
      { runStatus: AIRunStatus.Queued } as JSONObject,
    ],
    ["it holds another run", { runId: OTHER_RUN_ID } as JSONObject],
    [
      "it holds none of its events",
      { lastEventSequence: undefined } as unknown as JSONObject,
    ],
  ])(
    "the run is read whole when %s",
    async (_: string, changes: JSONObject) => {
      await callIncidentRoute({
        run: runningRun(),
        held: heldRunning(changes),
      });

      expect(eventsSince).not.toHaveBeenCalled();
      expect(latestEvents).toHaveBeenCalledTimes(1);
      expect(sequencesSent()).toEqual([1, 2]);
      expect(sentPayload()).not.toHaveProperty("eventsAfterSequence");
      expect(sentPayload()["hasEarlierEvents"]).toBe(false);
    },
  );

  it.each([
    ["no object", "held" as unknown],
    ["a list", [RUN_ID] as unknown],
    ["a run id that is no id", heldRunning({ runId: "run-1" }) as unknown],
    [
      "no status",
      { runId: RUN_ID, lastEventSequence: 7 } as unknown as JSONObject,
    ],
    ["a negative sequence", heldRunning({ lastEventSequence: -1 }) as unknown],
    [
      "a sequence in pieces",
      heldRunning({ lastEventSequence: 6.5 }) as unknown,
    ],
    ["a sequence as text", heldRunning({ lastEventSequence: "7" }) as unknown],
  ])(
    "a hint with %s is no hint: the run is read whole",
    async (_: string, held: unknown) => {
      await callIncidentRoute({ run: runningRun(), held });

      expect(eventsSince).not.toHaveBeenCalled();
      expect(latestEvents).toHaveBeenCalledTimes(1);
      expect(sentPayload()).not.toHaveProperty("eventsAfterSequence");
    },
  );

  it("the run's id is read whatever its case", async () => {
    await callIncidentRoute({
      run: runningRun(),
      held: heldRunning({ runId: RUN_ID.toUpperCase() }),
    });

    expect(eventsSince).toHaveBeenCalledTimes(1);
    expect(latestEvents).not.toHaveBeenCalled();
  });

  it("more new events than the panel is ever sent: the run's latest instead, saying earlier ones were left out", async () => {
    eventsSince.mockResolvedValue({
      events: Array.from({ length: 500 }, (_: unknown, index: number) => {
        return eventAt(8 + index);
      }),
      hasMoreEvents: true,
    });
    latestEvents.mockResolvedValue({
      events: [eventAt(600), eventAt(601)],
      hasEarlierEvents: true,
    });

    await callIncidentRoute({ run: runningRun(), held: heldRunning() });

    expect(eventsSince).toHaveBeenCalledTimes(1);
    expect(latestEvents).toHaveBeenCalledTimes(1);
    expect(sequencesSent()).toEqual([600, 601]);
    expect(sentPayload()).not.toHaveProperty("eventsAfterSequence");
    expect(sentPayload()["hasEarlierEvents"]).toBe(true);
  });

  it("a completed run whose report the panel shows: the report, its evidence and its references are neither read nor sent again", async () => {
    eventsSince.mockResolvedValue({
      events: [eventAt(4, AIRunEventType.RunCompleted)],
      hasMoreEvents: false,
    });

    await callIncidentRoute({
      run: completedRun(),
      analysisMarkdown: REPORT,
      held: {
        runId: RUN_ID,
        runStatus: AIRunStatus.Completed,
        lastEventSequence: 3,
        hasReport: true,
      },
    });

    expect(PostedRootCause.getForInvestigation).not.toHaveBeenCalled();
    expect(latestEvents).not.toHaveBeenCalled();
    // Evidence is not built again, so its raw arguments are not read.
    expect(readSince().select).not.toHaveProperty("toolArguments");
    expect(readSince().select).not.toHaveProperty("citationId");

    const payload: JSONObject = sentPayload();
    expect(payload["isReportUnchanged"]).toBe(true);
    expect(payload).not.toHaveProperty("analysisMarkdown");
    expect(payload).not.toHaveProperty("evidence");
    expect(payload).not.toHaveProperty("references");
    expect(payload["isAnalysisPending"]).toBe(false);
    expect(sequencesSent()).toEqual([4]);
    expect(payload["eventsAfterSequence"]).toBe(3);
    // The TL;DR stays beside the report the panel shows, in the run too.
    expect(payload["analysisTldr"]).toBe("The pool was exhausted.");
    expect((payload["run"] as JSONObject)["analysisTldr"]).toBe(
      "The pool was exhausted.",
    );
  });

  it("a completed run whose report the panel does not hold yet is read whole, as before: whether the report is still being written is told from all its events", async () => {
    await callIncidentRoute({
      run: completedRun(),
      analysisMarkdown: REPORT,
      held: {
        runId: RUN_ID,
        runStatus: AIRunStatus.Completed,
        lastEventSequence: 3,
      },
    });

    expect(eventsSince).not.toHaveBeenCalled();
    expect(latestEvents).toHaveBeenCalledWith(
      expect.objectContaining({
        select: expect.objectContaining({
          citationId: true,
          toolArguments: true,
        }),
      }),
    );
    expect(PostedRootCause.getForInvestigation).toHaveBeenCalledTimes(1);
    expect(sentPayload()["analysisMarkdown"]).toBe(REPORT);
    expect(sentPayload()).not.toHaveProperty("isReportUnchanged");
  });

  it("a report held of a run that is not completed is no report: there is none to keep", async () => {
    await callIncidentRoute({
      run: runningRun(),
      held: heldRunning({ hasReport: true }),
    });

    expect(eventsSince).toHaveBeenCalledTimes(1);
    expect(sentPayload()).not.toHaveProperty("isReportUnchanged");
    expect(sentPayload()["analysisMarkdown"]).toBeNull();
  });

  it("a request that says nothing it holds is answered whole, as every panel before this one was", async () => {
    await callIncidentRoute({ run: runningRun() });

    expect(eventsSince).not.toHaveBeenCalled();
    expect(latestEvents).toHaveBeenCalledTimes(1);
    expect(sentPayload()).toEqual(
      expect.objectContaining({
        hasEarlierEvents: false,
        analysisMarkdown: null,
        evidence: [],
        references: [],
      }),
    );
    expect(sentPayload()).not.toHaveProperty("eventsAfterSequence");
    expect(sentPayload()).not.toHaveProperty("isReportUnchanged");
  });
});

/*
 * #12512: what the incident or alert page's header shows of its AI
 * investigation - the run's status, its report's summary, a responder's
 * verdict - read alone until "Telemetry & AI" is opened: none of the run's
 * events, the report, its evidence or references, nor the clusters' access.
 */
describe("AIInvestigationAPI summary read for the page's header (#12512)", () => {
  const RUN_ID: string = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
  const OTHER_RUN_ID: string = "fefefefe-fefe-4efe-8efe-fefefefefefe";
  const REPORT_WITH_SUMMARY: string =
    "## AI — Automated Root Cause Analysis\n\n**Summary** — The checkout pool was exhausted by a deploy that cut DB_POOL_MAX.\n\n**Root cause** — DB_POOL_MAX went from 40 to 10.";

  let runFindBy: SpyInstance<typeof AIRunService.findBy>;
  let postedReport: SpyInstance<typeof PostedRootCause.getForInvestigation>;
  let latestEvents: SpyInstance<typeof AIRunEventService.findLatestEventsOfRun>;
  let eventsSince: SpyInstance<
    typeof AIRunEventService.findEventsOfRunAfterSequence
  >;
  let eventFindBy: SpyInstance<typeof AIRunEventService.findBy>;
  let clusterAccess: SpyInstance<
    typeof KubernetesClusterAiAccessService.getStatusesForSubject
  >;
  let notStartedReason: SpyInstance<
    typeof InvestigationEligibility.getNotStartedReason
  >;
  let waiting: SpyInstance<typeof InvestigationRuleWait.getWaiting>;
  let mayChange: SpyInstance<typeof IncidentService.findOneUpdatableById>;

  function completedRun(data: {
    completedAt?: Date | undefined;
    analysisTldr?: string | undefined;
    humanVerdict?: AIRunHumanVerdict | undefined;
  }): AIRun {
    const run: AIRun = investigationRun({
      status: AIRunStatus.Completed,
      createdAt: new Date("2026-09-14T18:00:00.000Z"),
      completedAt: data.completedAt || new Date("2026-09-14T18:04:00.000Z"),
      analysisTldr: data.analysisTldr,
    });

    if (data.humanVerdict) {
      run.humanVerdict = data.humanVerdict;
    }

    return run;
  }

  // What the card would have been sent instead.
  function expectNothingOfTheCard(): void {
    const payload: JSONObject = sentPayload();

    for (const key of [
      "events",
      "hasEarlierEvents",
      "eventsAfterSequence",
      "analysisMarkdown",
      "evidence",
      "references",
      "clusterAccess",
      "mayTryAgain",
      "notInvestigatedReason",
      "waitingInvestigation",
    ]) {
      expect(payload).not.toHaveProperty(key);
    }

    expect(eventsSince).not.toHaveBeenCalled();
    expect(eventFindBy).not.toHaveBeenCalled();
    expect(clusterAccess).not.toHaveBeenCalled();
    expect(notStartedReason).not.toHaveBeenCalled();
    expect(waiting).not.toHaveBeenCalled();
    // Whether the viewer may try again is the card's question.
    expect(mayChange).not.toHaveBeenCalled();
  }

  beforeEach(() => {
    jest.clearAllMocks();
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(props);
    jest
      .spyOn(IncidentService, "findOneById")
      .mockResolvedValue(incidentInProject(PROJECT_ID));
    jest
      .spyOn(AlertService, "findOneById")
      .mockResolvedValue(alertInProject(PROJECT_ID));
    runFindBy = jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);
    postedReport = jest
      .spyOn(PostedRootCause, "getForInvestigation")
      .mockResolvedValue(null);
    latestEvents = jest
      .spyOn(AIRunEventService, "findLatestEventsOfRun")
      .mockResolvedValue({ events: [], hasEarlierEvents: false });
    eventsSince = jest
      .spyOn(AIRunEventService, "findEventsOfRunAfterSequence")
      .mockResolvedValue({ events: [], hasMoreEvents: false });
    eventFindBy = jest.spyOn(AIRunEventService, "findBy").mockResolvedValue([]);
    clusterAccess = jest
      .spyOn(KubernetesClusterAiAccessService, "getStatusesForSubject")
      .mockResolvedValue([]);
    notStartedReason = jest
      .spyOn(InvestigationEligibility, "getNotStartedReason")
      .mockResolvedValue(null as never);
    waiting = jest
      .spyOn(InvestigationRuleWait, "getWaiting")
      .mockResolvedValue(null);
    mayChange = jest
      .spyOn(IncidentService, "findOneUpdatableById")
      .mockResolvedValue(null);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  // Inside the minutes a completed run's report may still be written in.
  function aMinuteAgo(): Date {
    return new Date(Date.now() - 60 * 1000);
  }

  async function readSummary(data: {
    run?: AIRun | undefined;
    held?: unknown;
  }): Promise<void> {
    runFindBy.mockResolvedValue(data.run ? [data.run] : []);

    const req: ExpressRequest = requestFor({
      incidentId: INCIDENT_ID.toString(),
      summaryOnly: true,
      ...(data.held !== undefined ? { held: data.held as JSONObject } : {}),
    });
    const next: ReturnType<typeof jest.fn> = jest.fn();

    await mockRouter
      .match("post", "/ai-investigation/incident")
      .handlerFunction(req, response(), next as unknown as NextFunction);

    expect(next).not.toHaveBeenCalled();
  }

  it("no investigation: says so, and reads nothing else - neither why nothing ran nor the clusters' access", async () => {
    await readSummary({});

    expect(sentPayload()).toEqual({
      isSummary: true,
      run: null,
      hasReport: false,
      isAnalysisPending: false,
      analysisTldr: null,
      reportSummary: null,
    });
    expectNothingOfTheCard();
    expect(postedReport).not.toHaveBeenCalled();
    expect(latestEvents).not.toHaveBeenCalled();
  });

  it("reads only the run's id, status, completion, TL;DR and verdict, as root, the subject's latest investigation in the tenant", async () => {
    await readSummary({
      run: investigationRun({ status: AIRunStatus.Running }),
    });

    const read: Parameters<typeof AIRunService.findBy>[0] =
      runFindBy.mock.calls[0]![0];
    expect(read.select).toEqual({
      _id: true,
      status: true,
      completedAt: true,
      analysisTldr: true,
      humanVerdict: true,
    });
    expect(read.query).toEqual({
      projectId: PROJECT_ID,
      triggeredByIncidentId: INCIDENT_ID,
      runType: AIRunType.Investigation,
    });
    expect(read.sort).toEqual({ createdAt: SortOrder.Descending });
    expect(read.limit).toBe(1);
    expect(read.props).toEqual({ isRoot: true });
  });

  it("a run that is going: its id and status, and none of its events, its report or the clusters' access", async () => {
    await readSummary({
      run: investigationRun({
        status: AIRunStatus.Running,
        analysisTldr: "A summary of a report not out yet.",
      }),
    });

    expect(sentPayload()).toEqual({
      isSummary: true,
      run: { _id: RUN_ID, status: AIRunStatus.Running, humanVerdict: null },
      hasReport: false,
      isAnalysisPending: false,
      // Only next to a report, as the card is sent it.
      analysisTldr: null,
      reportSummary: null,
    });
    expectNothingOfTheCard();
    expect(postedReport).not.toHaveBeenCalled();
    expect(latestEvents).not.toHaveBeenCalled();
  });

  it("a completed run's report with a TL;DR: the TL;DR, trimmed, and none of the report", async () => {
    postedReport.mockResolvedValue(REPORT_WITH_SUMMARY);

    await readSummary({
      run: completedRun({ analysisTldr: "  The pool was exhausted.  " }),
    });

    expect(postedReport).toHaveBeenCalledWith({
      incidentId: INCIDENT_ID,
      aiRunId: new ObjectID(RUN_ID),
      runCompletedAt: new Date("2026-09-14T18:04:00.000Z"),
    });
    expect(sentPayload()).toEqual({
      isSummary: true,
      run: { _id: RUN_ID, status: AIRunStatus.Completed, humanVerdict: null },
      hasReport: true,
      isAnalysisPending: false,
      analysisTldr: "The pool was exhausted.",
      // The header shows the TL;DR: the report's own Summary is not sent.
      reportSummary: null,
    });
    expectNothingOfTheCard();
    // A report that is out is not still being written: no events are read.
    expect(latestEvents).not.toHaveBeenCalled();
  });

  it("a completed run's report without a TL;DR: the report's own Summary, which the header shows instead, and no more of it", async () => {
    postedReport.mockResolvedValue(`  ${REPORT_WITH_SUMMARY}\n`);

    await readSummary({ run: completedRun({}) });

    const payload: JSONObject = sentPayload();
    expect(payload["hasReport"]).toBe(true);
    expect(payload["analysisTldr"]).toBeNull();
    // As the card parses the report it is sent (trimmed).
    expect(payload["reportSummary"]).toBe(
      parseInvestigationReport(REPORT_WITH_SUMMARY).summary,
    );
    expect(payload["reportSummary"]).toContain(
      "The checkout pool was exhausted",
    );
    expect(payload["reportSummary"]).not.toContain("DB_POOL_MAX went");
    expectNothingOfTheCard();
  });

  it("a report with neither a TL;DR nor a Summary: no summary to show", async () => {
    postedReport.mockResolvedValue(
      "## AI — Automated Root Cause Analysis\n\nThe pool was exhausted.",
    );

    await readSummary({ run: completedRun({}) });

    expect(sentPayload()["hasReport"]).toBe(true);
    expect(sentPayload()["reportSummary"]).toBe(
      parseInvestigationReport(
        "## AI — Automated Root Cause Analysis\n\nThe pool was exhausted.",
      ).summary || null,
    );
  });

  it.each(Object.values(AIRunHumanVerdict))(
    "a %s verdict on the report rides with the run",
    async (verdict: AIRunHumanVerdict) => {
      postedReport.mockResolvedValue(REPORT_WITH_SUMMARY);

      await readSummary({
        run: completedRun({ analysisTldr: "TL;DR", humanVerdict: verdict }),
      });

      expect(sentPayload()["run"]).toEqual({
        _id: RUN_ID,
        status: AIRunStatus.Completed,
        humanVerdict: verdict,
      });
    },
  );

  it("a run that completed a minute ago with no report yet: still being written, told from its events' kinds and order alone", async () => {
    latestEvents.mockResolvedValue({
      events: [
        investigationEvent(AIRunEventType.RunStarted),
        investigationEvent(AIRunEventType.ToolCallStarted),
      ],
      hasEarlierEvents: false,
    });

    await readSummary({
      run: completedRun({
        completedAt: aMinuteAgo(),
        analysisTldr: "TL;DR",
      }),
    });

    expect(sentPayload()).toEqual(
      expect.objectContaining({
        hasReport: false,
        isAnalysisPending: true,
        analysisTldr: null,
        reportSummary: null,
      }),
    );
    expect(latestEvents).toHaveBeenCalledTimes(1);
    const eventsRead: Parameters<
      typeof AIRunEventService.findLatestEventsOfRun
    >[0] = latestEvents.mock.calls[0]![0];
    expect(eventsRead.select).toEqual({
      _id: true,
      sequence: true,
      eventType: true,
    });
    expect(eventsRead.aiRunId.toString()).toBe(RUN_ID);
    expect(eventsRead.projectId).toEqual(PROJECT_ID);
    expect(eventsRead.limit).toBe(500);
    expectNothingOfTheCard();
  });

  it("a run whose last attempt ended without a report is not still being written", async () => {
    latestEvents.mockResolvedValue({
      events: [
        investigationEvent(AIRunEventType.RunStarted),
        investigationEvent(AIRunEventType.RunCompleted),
      ],
      hasEarlierEvents: false,
    });

    await readSummary({ run: completedRun({ completedAt: aMinuteAgo() }) });

    expect(latestEvents).toHaveBeenCalledTimes(1);
    expect(sentPayload()["isAnalysisPending"]).toBe(false);
    expect(sentPayload()["hasReport"]).toBe(false);
  });

  it("a run that completed long ago with no report: not being written, and none of its events read", async () => {
    await readSummary({
      run: completedRun({
        completedAt: new Date(
          Date.now() - ANALYSIS_FINALIZATION_TIMEOUT_MS - 1000,
        ),
      }),
    });

    expect(sentPayload()["isAnalysisPending"]).toBe(false);
    expect(latestEvents).not.toHaveBeenCalled();
  });

  it("a reader that holds the run's report: neither read nor sent again, the TL;DR and verdict still are", async () => {
    await readSummary({
      run: completedRun({
        analysisTldr: " The pool was exhausted. ",
        humanVerdict: AIRunHumanVerdict.Confirmed,
      }),
      held: {
        runId: RUN_ID.toUpperCase(),
        runStatus: AIRunStatus.Completed,
        hasReport: true,
      },
    });

    expect(postedReport).not.toHaveBeenCalled();
    expect(latestEvents).not.toHaveBeenCalled();
    expect(sentPayload()).toEqual({
      isSummary: true,
      run: {
        _id: RUN_ID,
        status: AIRunStatus.Completed,
        humanVerdict: AIRunHumanVerdict.Confirmed,
      },
      hasReport: true,
      isAnalysisPending: false,
      analysisTldr: "The pool was exhausted.",
      isReportUnchanged: true,
    });
  });

  it.each([
    [
      "of another run",
      {
        runId: OTHER_RUN_ID,
        runStatus: AIRunStatus.Completed,
        hasReport: true,
      },
    ],
    [
      "read while the run was going",
      { runId: RUN_ID, runStatus: AIRunStatus.Running, hasReport: true },
    ],
    ["that holds none", { runId: RUN_ID, runStatus: AIRunStatus.Completed }],
    ["that is no hint", "a report"],
  ])(
    "a reader %s is sent the report's summary afresh",
    async (_label: string, held: unknown) => {
      postedReport.mockResolvedValue(REPORT_WITH_SUMMARY);

      await readSummary({ run: completedRun({}), held });

      expect(postedReport).toHaveBeenCalledTimes(1);
      expect(sentPayload()).not.toHaveProperty("isReportUnchanged");
      expect(sentPayload()["hasReport"]).toBe(true);
      expect(sentPayload()["reportSummary"]).toContain(
        "The checkout pool was exhausted",
      );
    },
  );

  it("an alert's header is read the same way", async () => {
    postedReport.mockResolvedValue(REPORT_WITH_SUMMARY);
    runFindBy.mockResolvedValue([completedRun({ analysisTldr: "TL;DR" })]);

    const next: ReturnType<typeof jest.fn> = jest.fn();
    await mockRouter
      .match("post", "/ai-investigation/alert")
      .handlerFunction(
        requestFor({ alertId: ALERT_ID.toString(), summaryOnly: true }),
        response(),
        next as unknown as NextFunction,
      );

    expect(next).not.toHaveBeenCalled();
    expect(runFindBy.mock.calls[0]![0].query).toEqual({
      projectId: PROJECT_ID,
      triggeredByAlertId: ALERT_ID,
      runType: AIRunType.Investigation,
    });
    expect(postedReport).toHaveBeenCalledWith(
      expect.objectContaining({ alertId: ALERT_ID }),
    );
    expect(sentPayload()).toEqual(
      expect.objectContaining({
        isSummary: true,
        hasReport: true,
        analysisTldr: "TL;DR",
      }),
    );
    expectNothingOfTheCard();
  });

  it("still only for a viewer who may read the incident: nothing is read or sent for one who may not", async () => {
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue(null);
    runFindBy.mockResolvedValue([completedRun({ analysisTldr: "TL;DR" })]);

    const next: ReturnType<typeof jest.fn> = jest.fn();
    await mockRouter
      .match("post", "/ai-investigation/incident")
      .handlerFunction(
        requestFor({ incidentId: INCIDENT_ID.toString(), summaryOnly: true }),
        response(),
        next as unknown as NextFunction,
      );

    expect(next).toHaveBeenCalledTimes(1);
    expect(runFindBy).not.toHaveBeenCalled();
    expect(
      Response.sendJsonObjectResponse as unknown as jest.Mock,
    ).not.toHaveBeenCalled();
  });

  it.each([["true"], [1], [{}]])(
    "summaryOnly that is not true (%p) asks for the card's whole answer, as before",
    async (summaryOnly: unknown) => {
      await callIncidentRoute({
        run: investigationRun({ status: AIRunStatus.Running }),
        summaryOnly,
      });

      expect(sentPayload()).not.toHaveProperty("isSummary");
      expect(sentPayload()).toHaveProperty("events");
      expect(sentPayload()).toHaveProperty("clusterAccess");
    },
  );
});

describe("AIInvestigationAPI latest-investigation tenant pinning", () => {
  const REPORT: string = "**Summary** — a recurrence of #6954.";

  let incidentFindOne: SpyInstance<typeof IncidentService.findOneById>;
  let alertFindOne: SpyInstance<typeof AlertService.findOneById>;
  let runFindBy: SpyInstance<typeof AIRunService.findBy>;
  let eventFindBy: SpyInstance<typeof AIRunEventService.findBy>;
  let incidentFindBy: SpyInstance<typeof IncidentService.findBy>;
  let alertFindBy: SpyInstance<typeof AlertService.findBy>;

  beforeEach(() => {
    jest.clearAllMocks();
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(props);
    incidentFindOne = jest
      .spyOn(IncidentService, "findOneById")
      .mockResolvedValue(incidentInProject(PROJECT_ID));
    alertFindOne = jest
      .spyOn(AlertService, "findOneById")
      .mockResolvedValue(alertInProject(PROJECT_ID));
    runFindBy = jest.spyOn(AIRunService, "findBy").mockResolvedValue([
      investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-09-14T18:00:00.000Z"),
        completedAt: new Date("2026-09-14T18:04:00.000Z"),
      }),
    ]);
    eventFindBy = jest.spyOn(AIRunEventService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(PostedRootCause, "getForInvestigation")
      .mockResolvedValue(REPORT);
    incidentFindBy = jest
      .spyOn(IncidentService, "findBy")
      .mockResolvedValue([]);
    alertFindBy = jest.spyOn(AlertService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(KubernetesClusterAiAccessService, "getStatusesForSubject")
      .mockResolvedValue([]);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function callRoute(
    subjectType: "incident" | "alert",
  ): Promise<ReturnType<typeof jest.fn>> {
    const next: ReturnType<typeof jest.fn> = jest.fn();

    await mockRouter
      .match("post", `/ai-investigation/${subjectType}`)
      .handlerFunction(
        requestFor(
          subjectType === "incident"
            ? { incidentId: INCIDENT_ID.toString() }
            : { alertId: ALERT_ID.toString() },
        ),
        response(),
        next as unknown as NextFunction,
      );

    return next;
  }

  function expectNothingRead(): void {
    expect(runFindBy).not.toHaveBeenCalled();
    expect(eventFindBy).not.toHaveBeenCalled();
    expect(PostedRootCause.getForInvestigation).not.toHaveBeenCalled();
    expect(incidentFindBy).not.toHaveBeenCalled();
    expect(alertFindBy).not.toHaveBeenCalled();
    expect(Response.sendJsonObjectResponse).not.toHaveBeenCalled();
  }

  /*
   * With the multi-tenant header the model layer can return a subject from
   * any project the viewer belongs to, and the reference lookups then lose
   * their project filter. The panel always sends its own tenant, so a
   * subject outside it is refused before the run is read.
   */
  it.each(["incident", "alert"] as const)(
    "refuses a multi-tenant request for an %s in another project",
    async (subjectType: "incident" | "alert") => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue({ ...props, isMultiTenantRequest: true });
      incidentFindOne.mockResolvedValue(incidentInProject(OTHER_PROJECT_ID));
      alertFindOne.mockResolvedValue(alertInProject(OTHER_PROJECT_ID));

      const next: ReturnType<typeof jest.fn> = await callRoute(subjectType);

      expect(next).toHaveBeenCalledWith(expect.any(NotAuthorizedException));
      expectNothingRead();
    },
  );

  it.each(["incident", "alert"] as const)(
    "looks up the %s and its references with the multi-tenant flag cleared",
    async (subjectType: "incident" | "alert") => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue({ ...props, isMultiTenantRequest: true });

      const next: ReturnType<typeof jest.fn> = await callRoute(subjectType);

      expect(next).not.toHaveBeenCalled();

      const subjectCalls: Array<Array<unknown>> =
        subjectType === "incident"
          ? incidentFindOne.mock.calls
          : alertFindOne.mock.calls;
      const referenceCalls: Array<Array<unknown>> =
        subjectType === "incident"
          ? incidentFindBy.mock.calls
          : alertFindBy.mock.calls;

      expect(subjectCalls).toHaveLength(1);
      const lookupProps: DatabaseCommonInteractionProps = (
        subjectCalls[0]![0] as {
          props: DatabaseCommonInteractionProps;
        }
      ).props;
      expect(lookupProps.isMultiTenantRequest).toBe(false);
      expect(lookupProps.tenantId).toBe(PROJECT_ID);

      expect(referenceCalls).toHaveLength(1);
      const referenceCall: JSONObject = referenceCalls[0]![0] as JSONObject;
      expect(
        (referenceCall["props"] as DatabaseCommonInteractionProps)
          .isMultiTenantRequest,
      ).toBe(false);
      expect((referenceCall["query"] as JSONObject)["projectId"]).toBe(
        PROJECT_ID,
      );
    },
  );

  it.each(["incident", "alert"] as const)(
    "reads the %s's run and events inside the tenant",
    async (subjectType: "incident" | "alert") => {
      await callRoute(subjectType);

      expect(
        (runFindBy.mock.calls[0]![0] as unknown as { query: JSONObject }).query,
      ).toEqual(
        subjectType === "incident"
          ? {
              projectId: PROJECT_ID,
              triggeredByIncidentId: INCIDENT_ID,
              runType: AIRunType.Investigation,
            }
          : {
              projectId: PROJECT_ID,
              triggeredByAlertId: ALERT_ID,
              runType: AIRunType.Investigation,
            },
      );
      expect(
        (eventFindBy.mock.calls[0]![0] as unknown as { query: JSONObject })
          .query["projectId"],
      ).toBe(PROJECT_ID);
    },
  );

  it.each(["incident", "alert"] as const)(
    "rejects a %s request without a tenant before any read",
    async (subjectType: "incident" | "alert") => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue({
          userId: USER_ID,
        } as DatabaseCommonInteractionProps);

      const next: ReturnType<typeof jest.fn> = await callRoute(subjectType);

      expect(next).toHaveBeenCalledWith(expect.any(BadDataException));
      expect(incidentFindOne).not.toHaveBeenCalled();
      expect(alertFindOne).not.toHaveBeenCalled();
      expectNothingRead();
    },
  );

  it("keeps the legacy payload keys for a request inside the tenant", async () => {
    const next: ReturnType<typeof jest.fn> = await callRoute("incident");

    expect(next).not.toHaveBeenCalled();
    expect(Object.keys(sentPayload()).sort()).toEqual(
      [
        "analysisMarkdown",
        "analysisTldr",
        "clusterAccess",
        "events",
        "evidence",
        // Whether the run's first steps were left out (issue #6489).
        "hasEarlierEvents",
        "isAnalysisPending",
        "mayTryAgain",
        "notInvestigatedReason",
        "references",
        "run",
        "waitingInvestigation",
      ].sort(),
    );
  });
});

/*
 * The panel's cluster access rows: which clusters the signal is about and
 * whether OneUptime AI can reach them, from CURRENT configuration. The rows
 * exist in every response shape, are read inside the tenant only, and never
 * carry the credential or Runner secrets the jobs behind them use.
 */
describe("AIInvestigationAPI latest-investigation cluster access", () => {
  let getStatuses: SpyInstance<
    typeof KubernetesClusterAiAccessService.getStatusesForSubject
  >;
  let clusterFindBy: SpyInstance<typeof KubernetesClusterService.findBy>;

  beforeEach(() => {
    jest.clearAllMocks();
    /*
     * By default the viewer can read the cluster: the full row. The
     * viewer-permission cases below narrow this.
     */
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(
        viewerWithPermissions([Permission.ReadKubernetesCluster]),
      );
    clusterFindBy = jest
      .spyOn(KubernetesClusterService, "findBy")
      .mockResolvedValue([readableCluster(CLUSTER_ID)]);
    jest
      .spyOn(IncidentService, "findOneById")
      .mockResolvedValue(incidentInProject(PROJECT_ID));
    jest
      .spyOn(AlertService, "findOneById")
      .mockResolvedValue(alertInProject(PROJECT_ID));
    jest.spyOn(AIRunEventService, "findBy").mockResolvedValue([]);
    jest.spyOn(IncidentService, "findBy").mockResolvedValue([]);
    jest.spyOn(AlertService, "findBy").mockResolvedValue([]);
    // No run by default; callIncidentRoute overrides these per case.
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);
    jest.spyOn(PostedRootCause, "getForInvestigation").mockResolvedValue(null);
    jest
      .spyOn(InvestigationEligibility, "getNotStartedReason")
      .mockResolvedValue({
        ...InvestigationEligibility.reason("no_run_recorded", {
          projectId: PROJECT_ID,
          incidentId: INCIDENT_ID,
        }),
        source: "unknown",
      });
    getStatuses = jest
      .spyOn(KubernetesClusterAiAccessService, "getStatusesForSubject")
      .mockResolvedValue([clusterAccessStatus()]);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function sentClusterAccess(): Array<JSONObject> {
    return sentPayload()["clusterAccess"] as Array<JSONObject>;
  }

  it("never carries a credential or a Runner key to the panel", async () => {
    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-09-14T18:00:00.000Z"),
        completedAt: new Date("2026-09-14T18:04:00.000Z"),
      }),
      analysisMarkdown: "## Current investigation\nPool exhausted.",
    });

    const rows: Array<JSONObject> = sentClusterAccess();
    expect(rows).toHaveLength(1);

    const row: JSONObject = rows[0]!;
    expect(row).not.toHaveProperty("credentialId");
    expect(row).not.toHaveProperty("credentialName");
    expect(row["runner"]).not.toHaveProperty("key");

    const serialized: string = JSON.stringify(rows);
    expect(serialized).not.toContain(RUNNER_KEY);

    /*
     * A viewer who can read the cluster gets the row the cluster's AI page
     * would show them — nothing more.
     */
    expect(row).toEqual({
      clusterId: CLUSTER_ID,
      clusterName: "prod-us",
      clusterIdentifier: "prod-us",
      runner: {
        id: RUNNER_ID,
        name: "kubernetes-agent/prod-us",
        // A summary without a kind is a Runner (the documented default).
        kind: "runner",
        isOnline: true,
        lastAliveAt: "2026-09-14T18:00:00.000Z",
        canRunAiCommands: true,
        posture: {
          inCluster: true,
          allowWrites: false,
          clusterIdentifier: "prod-us",
        },
      },
      accessMethod: "in_cluster",
      kubectlAllowlist: ["kubectl rollout restart deployment/*"],
      isInvestigationEnabled: true,
      isInvestigationReady: true,
      remediationMode: KubernetesAiRemediationMode.RequireApproval,
      isRemediationReady: true,
      gaps: [
        {
          code: "remediation_disabled",
          title: "AI remediation is turned off for this cluster",
          description: "x",
          nextStep: "y",
          blocks: "remediation",
        },
      ],
      lastVerifiedAt: "2026-09-14T17:59:00.000Z",
      evaluatedAt: "2026-09-14T18:00:00.000Z",
    });
  });

  /*
   * A status from an older server named the cluster's runbook credential.
   * The panel's row is an allowlist, so neither field is forwarded.
   */
  it("drops unknown fields on the status and the runner summary rather than forwarding them", async () => {
    const status: KubernetesClusterAiAccessStatus = clusterAccessStatus();
    (status as unknown as JSONObject)["runnerKey"] = RUNNER_KEY;
    (status as unknown as JSONObject)["kubeconfig"] = "apiVersion: v1";
    (status as unknown as JSONObject)["credentialId"] =
      "78787878-7878-4787-8787-787878787878";
    (status as unknown as JSONObject)["credentialName"] = "prod-sa-token";
    getStatuses.mockResolvedValue([status]);

    await callIncidentRoute();

    const serialized: string = JSON.stringify(sentClusterAccess());
    expect(serialized).not.toContain("runnerKey");
    expect(serialized).not.toContain("kubeconfig");
    expect(serialized).not.toContain(RUNNER_KEY);
    expect(serialized).not.toContain("78787878-7878-4787-8787-787878787878");
    expect(serialized).not.toContain("prod-sa-token");
  });

  it("keeps a cluster with no Runner bound as an explicit null runner", async () => {
    getStatuses.mockResolvedValue([
      {
        ...clusterAccessStatus(),
        runner: null,
        accessMethod: "none",
        isInvestigationReady: false,
        isRemediationReady: false,
        gaps: [
          {
            code: "no_runner_bound",
            title: "No Runner is bound to this cluster",
            description: "x",
            nextStep: "y",
            blocks: "both",
          },
        ],
      },
    ]);

    await callIncidentRoute();

    const row: JSONObject = sentClusterAccess()[0]!;
    expect(row["runner"]).toBeNull();
    expect(row["isInvestigationReady"]).toBe(false);
    expect((row["gaps"] as Array<JSONObject>)[0]!["code"]).toBe(
      "no_runner_bound",
    );
  });

  it("is present in the no-investigation shape too", async () => {
    await callIncidentRoute();

    const payload: JSONObject = sentPayload();
    expect(payload["run"]).toBeNull();
    expect(sentClusterAccess()).toHaveLength(1);
    expect(sentClusterAccess()[0]!["clusterId"]).toBe(CLUSTER_ID);
    expect(sentClusterAccess()[0]).not.toHaveProperty("credentialId");
  });

  it.each([
    AIRunStatus.Queued,
    AIRunStatus.Running,
    AIRunStatus.Error,
    AIRunStatus.Completed,
  ])(
    "is present, sanitized, alongside a %s run",
    async (status: AIRunStatus) => {
      await callIncidentRoute({
        run: investigationRun({
          status,
          createdAt: new Date("2026-09-14T18:00:00.000Z"),
          completedAt: new Date(Date.now() - 1000),
        }),
      });

      expect(sentClusterAccess()).toHaveLength(1);
      expect(JSON.stringify(sentClusterAccess())).not.toContain(RUNNER_KEY);
    },
  );

  it("is an empty array when the signal is about no cluster", async () => {
    getStatuses.mockResolvedValue([]);

    await callIncidentRoute();

    expect(sentPayload()["clusterAccess"]).toEqual([]);
  });

  it("is an empty array, and the payload still sends, when the lookup fails", async () => {
    getStatuses.mockRejectedValue(new Error("database unavailable"));

    await callIncidentRoute({
      run: investigationRun({
        status: AIRunStatus.Completed,
        createdAt: new Date("2026-09-14T18:00:00.000Z"),
        completedAt: new Date("2026-09-14T18:04:00.000Z"),
      }),
      analysisMarkdown: "## Current investigation\nPool exhausted.",
    });

    const payload: JSONObject = sentPayload();
    expect(payload["clusterAccess"]).toEqual([]);
    expect(payload["analysisMarkdown"]).toBe(
      "## Current investigation\nPool exhausted.",
    );
  });

  it.each(["incident", "alert"] as const)(
    "looks the %s's clusters up inside the tenant for that subject only",
    async (subjectType: "incident" | "alert") => {
      const next: ReturnType<typeof jest.fn> = jest.fn();

      await mockRouter
        .match("post", `/ai-investigation/${subjectType}`)
        .handlerFunction(
          requestFor(
            subjectType === "incident"
              ? { incidentId: INCIDENT_ID.toString() }
              : { alertId: ALERT_ID.toString() },
          ),
          response(),
          next as unknown as NextFunction,
        );

      expect(next).not.toHaveBeenCalled();
      expect(getStatuses).toHaveBeenCalledTimes(1);
      expect(getStatuses).toHaveBeenCalledWith(
        subjectType === "incident"
          ? { projectId: PROJECT_ID, incidentId: INCIDENT_ID }
          : { projectId: PROJECT_ID, alertId: ALERT_ID },
      );
      expect(sentClusterAccess()).toHaveLength(1);
    },
  );

  it("is not looked up when the subject is not readable", async () => {
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue(null);

    const next: ReturnType<typeof jest.fn> = jest.fn();

    await mockRouter
      .match("post", "/ai-investigation/incident")
      .handlerFunction(
        requestFor({ incidentId: INCIDENT_ID.toString() }),
        response(),
        next as unknown as NextFunction,
      );

    expect(next).toHaveBeenCalledWith(expect.any(BadDataException));
    expect(getStatuses).not.toHaveBeenCalled();
    expect(Response.sendJsonObjectResponse).not.toHaveBeenCalled();
  });

  /*
   * The statuses are computed as root. What reaches the panel follows the
   * VIEWER's own read access to each cluster (and to credentials), not
   * their access to the incident: a responder who may read the incident
   * but not the cluster learns whether AI could reach it and what to do,
   * never the Runner, credential, allowlist, posture or last error.
   */
  describe("under the viewer's own permissions", () => {
    const OTHER_CLUSTER_ID: string = "90909090-9090-4909-8909-909090909090";
    const LAST_ERROR: string =
      'forbidden: User "system:serviceaccount:oneuptime:ai-runner" cannot list pods';

    // A cluster whose status carries every detail a reader could leak.
    function detailedStatus(
      overrides: Partial<KubernetesClusterAiAccessStatus> = {},
    ): KubernetesClusterAiAccessStatus {
      return {
        ...clusterAccessStatus(),
        lastError: LAST_ERROR,
        runner: {
          id: RUNNER_ID,
          name: "kubernetes-agent/prod-us",
          isOnline: true,
          lastAliveAt: "2026-09-14T18:00:00.000Z",
          canRunAiCommands: true,
          posture: {
            inCluster: true,
            allowWrites: true,
            kubectlVersion: "v1.31.2",
            agentChartVersion: "0.7.0",
          },
        },
        isInvestigationReady: false,
        gaps: [
          {
            code: "runner_offline",
            title: "The previous in-cluster Runner is offline",
            description:
              'Runner "kubernetes-agent/prod-us" was last seen at 18:00, in namespace "payments-team".',
            nextStep:
              "Upgrade the Kubernetes agent chart: the Kubernetes AI agent replaces Runner kubernetes-agent/prod-us.",
            blocks: "both",
          },
          {
            code: "runner_cluster_mismatch",
            title:
              "The bound Runner is the in-cluster Runner of a different cluster",
            description:
              'Runner "kubernetes-agent/prod-us" runs inside cluster "staging-eu", not "prod-us".',
            nextStep: "Install the in-cluster Runner on THIS cluster.",
            blocks: "both",
          },
        ],
        ...overrides,
      };
    }

    function expectNoClusterDetails(row: JSONObject): void {
      const serialized: string = JSON.stringify(row);
      for (const secretish of [
        "payments-team",
        "kubernetes-agent/prod-us",
        "rollout restart",
        LAST_ERROR,
        "staging-eu",
        "v1.31.2",
        RUNNER_ID,
      ]) {
        expect(serialized).not.toContain(secretish);
      }
      for (const key of [
        "runner",
        "credentialName",
        "credentialId",
        "kubectlAllowlist",
        "lastError",
        "lastVerifiedAt",
        "accessMethod",
        "isInvestigationEnabled",
        "clusterIdentifier",
      ]) {
        expect(row).not.toHaveProperty(key);
      }
    }

    it("gives an incident-only viewer the summary the notice needs and nothing else", async () => {
      const viewer: DatabaseCommonInteractionProps = viewerWithPermissions([
        Permission.IncidentViewer,
      ]);
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue(viewer);
      // The model layer refuses a viewer with no read on the cluster table.
      clusterFindBy.mockRejectedValue(
        new NotAuthorizedException(
          "You do not have permissions to read Kubernetes Cluster.",
        ),
      );
      getStatuses.mockResolvedValue([detailedStatus()]);

      await callIncidentRoute();

      const row: JSONObject = sentClusterAccess()[0]!;
      expectNoClusterDetails(row);
      expect(row).toEqual({
        clusterId: CLUSTER_ID,
        clusterName: "prod-us",
        isInvestigationReady: false,
        remediationMode: KubernetesAiRemediationMode.RequireApproval,
        isRemediationReady: true,
        evaluatedAt: "2026-09-14T18:00:00.000Z",
        /*
         * Next steps are replaced too (IP-5): the service writes them for
         * the cluster's AI page, and they can name the Runner to select.
         */
        gaps: [
          {
            code: "runner_offline",
            title: "The previous in-cluster Runner is offline",
            description: RESTRICTED_GAP_DESCRIPTION,
            nextStep: RESTRICTED_GAP_NEXT_STEP,
            blocks: "both",
          },
          {
            code: "runner_cluster_mismatch",
            title:
              "The bound Runner is the in-cluster Runner of a different cluster",
            description: RESTRICTED_GAP_DESCRIPTION,
            nextStep: RESTRICTED_GAP_NEXT_STEP,
            blocks: "both",
          },
        ],
      });
    });

    /*
     * IP-5: the no_runner_bound gap as KubernetesClusterAiAccessService
     * builds it when this cluster's agent Runner is registered but unbound.
     * Its next step names the Runner ("kubernetes-agent/<cluster
     * identifier>"), which the summary row otherwise withholds.
     */
    const NO_RUNNER_BOUND_GAP: KubernetesAiAccessGap = {
      code: "no_runner_bound",
      title: "The in-cluster Runner is installed but not selected",
      description:
        'Runner "kubernetes-agent/prod-us", this cluster\'s in-cluster Runner, is registered and online, but no Runner is bound to this cluster, so OneUptime AI does not use it.',
      nextStep:
        'Select the kubernetes-agent Runner "kubernetes-agent/prod-us" as this cluster\'s Runner on this page (leave the credential empty). No helm change is needed.',
      blocks: "both",
    };

    it("never passes a Runner-naming next step to an incident-only viewer", async () => {
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue(viewerWithPermissions([Permission.IncidentViewer]));
      clusterFindBy.mockRejectedValue(
        new NotAuthorizedException(
          "You do not have permissions to read Kubernetes Cluster.",
        ),
      );
      getStatuses.mockResolvedValue([
        detailedStatus({ runner: null, gaps: [NO_RUNNER_BOUND_GAP] }),
      ]);

      await callIncidentRoute();

      const row: JSONObject = sentClusterAccess()[0]!;
      expectNoClusterDetails(row);
      expect(row["gaps"]).toEqual([
        {
          code: "no_runner_bound",
          title: "The in-cluster Runner is installed but not selected",
          description: RESTRICTED_GAP_DESCRIPTION,
          nextStep: RESTRICTED_GAP_NEXT_STEP,
          blocks: "both",
        },
      ]);
    });

    // Negative control: a reader of the cluster keeps the actionable step.
    it("keeps the Runner-naming next step for a viewer who can read the cluster", async () => {
      getStatuses.mockResolvedValue([
        detailedStatus({ runner: null, gaps: [NO_RUNNER_BOUND_GAP] }),
      ]);
      clusterFindBy.mockResolvedValue([readableCluster(CLUSTER_ID)]);

      await callIncidentRoute();

      const gaps: Array<JSONObject> = sentClusterAccess()[0]![
        "gaps"
      ] as Array<JSONObject>;
      expect(gaps[0]!["nextStep"]).toBe(NO_RUNNER_BOUND_GAP.nextStep);
      expect(gaps[0]!["nextStep"]).toContain("kubernetes-agent/prod-us");
    });

    it("checks readability with the viewer's own tenant-pinned props, never as root", async () => {
      const viewer: DatabaseCommonInteractionProps = viewerWithPermissions([
        Permission.IncidentViewer,
      ]);
      jest
        .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
        .mockResolvedValue(viewer);
      getStatuses.mockResolvedValue([
        detailedStatus(),
        detailedStatus({ clusterId: OTHER_CLUSTER_ID }),
      ]);

      await callIncidentRoute();

      expect(clusterFindBy).toHaveBeenCalledTimes(1);
      const request: {
        query: JSONObject;
        select: JSONObject;
        props: DatabaseCommonInteractionProps;
        limit: number;
      } = clusterFindBy.mock.calls[0]![0] as unknown as {
        query: JSONObject;
        select: JSONObject;
        props: DatabaseCommonInteractionProps;
        limit: number;
      };
      expect(request.props).toEqual({
        ...viewer,
        isMultiTenantRequest: false,
      });
      expect(request.props.isRoot).toBeFalsy();
      expect(request.query["projectId"]).toBe(PROJECT_ID);
      expect(request.select).toEqual({ _id: true });
      expect(request.limit).toBe(2);
    });

    it("decides per cluster: a readable cluster keeps its details, an unreadable one gets the summary", async () => {
      getStatuses.mockResolvedValue([
        detailedStatus(),
        detailedStatus({ clusterId: OTHER_CLUSTER_ID, clusterName: "prod-eu" }),
      ]);
      clusterFindBy.mockResolvedValue([readableCluster(CLUSTER_ID)]);

      await callIncidentRoute();

      const rows: Array<JSONObject> = sentClusterAccess();
      const readable: JSONObject = rows[0]!;
      const unreadable: JSONObject = rows[1]!;
      expect(readable["clusterId"]).toBe(CLUSTER_ID);
      expect(readable["lastError"]).toBe(LAST_ERROR);
      expect((readable["runner"] as JSONObject)["name"]).toBe(
        "kubernetes-agent/prod-us",
      );
      expect(readable["kubectlAllowlist"]).toEqual([
        "kubectl rollout restart deployment/*",
      ]);

      expect(unreadable["clusterId"]).toBe(OTHER_CLUSTER_ID);
      expect(unreadable["clusterName"]).toBe("prod-eu");
      expectNoClusterDetails(unreadable);
    });

    /*
     * Reading runbook credentials decided whether a cluster reader saw the
     * cluster's credential name. Runbook credentials are gone: reading the
     * cluster is the one thing that decides the row, whatever else the
     * viewer may or may not read.
     */
    it("decides the row by cluster read alone: no credential read is asked", async () => {
      for (const permissions of [
        [Permission.ReadKubernetesCluster],
        [Permission.ProjectAdmin],
        [Permission.ProjectMember],
      ]) {
        jest
          .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
          .mockResolvedValue(viewerWithPermissions(permissions));
        getStatuses.mockResolvedValue([detailedStatus()]);
        clusterFindBy.mockResolvedValue([readableCluster(CLUSTER_ID)]);

        await callIncidentRoute();

        const row: JSONObject = sentClusterAccess()[0]!;
        expect((row["runner"] as JSONObject)["name"]).toBe(
          "kubernetes-agent/prod-us",
        );
        expect(
          (row["gaps"] as Array<JSONObject>).map((gap: JSONObject): unknown => {
            return gap["description"];
          }),
        ).toEqual(
          detailedStatus().gaps.map((gap: KubernetesAiAccessGap): string => {
            return gap.description;
          }),
        );
        expect(row).not.toHaveProperty("credentialName");
      }
    });

    it("falls back to the summary, and still sends, when the readability check fails", async () => {
      clusterFindBy.mockRejectedValue(new Error("database unavailable"));
      getStatuses.mockResolvedValue([detailedStatus()]);

      await callIncidentRoute({
        run: investigationRun({
          status: AIRunStatus.Completed,
          createdAt: new Date("2026-09-14T18:00:00.000Z"),
          completedAt: new Date("2026-09-14T18:04:00.000Z"),
        }),
        analysisMarkdown: "## Current investigation\nPool exhausted.",
      });

      const rows: Array<JSONObject> = sentClusterAccess();
      expect(rows).toHaveLength(1);
      expectNoClusterDetails(rows[0]!);
      expect(sentPayload()["analysisMarkdown"]).toBe(
        "## Current investigation\nPool exhausted.",
      );
    });

    it("does not check readability when the signal is about no cluster", async () => {
      getStatuses.mockResolvedValue([]);

      await callIncidentRoute();

      expect(clusterFindBy).not.toHaveBeenCalled();
      expect(sentClusterAccess()).toEqual([]);
    });

    it.each(["incident", "alert"] as const)(
      "applies the same viewer check on the %s route",
      async (subjectType: "incident" | "alert") => {
        const viewer: DatabaseCommonInteractionProps = viewerWithPermissions([
          Permission.IncidentViewer,
          Permission.AlertViewer,
        ]);
        jest
          .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
          .mockResolvedValue(viewer);
        clusterFindBy.mockResolvedValue([]);
        getStatuses.mockResolvedValue([detailedStatus()]);

        const next: ReturnType<typeof jest.fn> = jest.fn();
        await mockRouter
          .match("post", `/ai-investigation/${subjectType}`)
          .handlerFunction(
            requestFor(
              subjectType === "incident"
                ? { incidentId: INCIDENT_ID.toString() }
                : { alertId: ALERT_ID.toString() },
            ),
            response(),
            next as unknown as NextFunction,
          );

        expect(next).not.toHaveBeenCalled();
        expect(
          (
            clusterFindBy.mock.calls[0]![0] as unknown as {
              props: DatabaseCommonInteractionProps;
            }
          ).props,
        ).toEqual({ ...viewer, isMultiTenantRequest: false });
        expectNoClusterDetails(sentClusterAccess()[0]!);
      },
    );
  });
});

describe("AIInvestigationAPI run-scoped actions", () => {
  const investigationRunId: ObjectID = new ObjectID(
    "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
  );
  const fixRunId: ObjectID = new ObjectID(
    "ffffffff-ffff-4fff-8fff-ffffffffffff",
  );

  beforeEach(() => {
    jest.clearAllMocks();
    /*
     * The incidents and alerts here are not private, or the person reaches
     * them; the refusal is asked of its own below.
     */
    jest.spyOn(PrivateRecordWriteCheck, "reaches").mockResolvedValue(true);
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(props);

    const incident: Incident = new Incident(INCIDENT_ID);
    incident.projectId = PROJECT_ID;
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue(incident);

    const alert: Alert = new Alert(ALERT_ID);
    alert.projectId = PROJECT_ID;
    jest.spyOn(AlertService, "findOneById").mockResolvedValue(alert);
    jest
      .spyOn(AIRunService, "applyHumanVerdictToInvestigation")
      .mockResolvedValue({
        runId: investigationRunId,
        verdict: AIRunHumanVerdict.Confirmed,
      });
    jest
      .spyOn(FixFromIncidentTaskTrigger, "createFixTaskFromInvestigation")
      .mockResolvedValue(new AIRun(fixRunId));
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it.each(["/ai-investigation/verdict", "/ai-investigation/create-fix-task"])(
    "rejects a malformed aiRunId on %s before any subject read",
    async (path: string) => {
      const req: ExpressRequest = requestFor({
        subjectType: "incident",
        subjectId: INCIDENT_ID.toString(),
        aiRunId: "not-a-uuid",
        verdict: AIRunHumanVerdict.Confirmed,
      });
      const next: ReturnType<typeof jest.fn> = jest.fn();

      await mockRouter
        .match("post", path)
        .handlerFunction(req, response(), next as unknown as NextFunction);

      expect(next).toHaveBeenCalledWith(expect.any(BadDataException));
      expect(IncidentService.findOneById).not.toHaveBeenCalled();
      expect(
        AIRunService.applyHumanVerdictToInvestigation,
      ).not.toHaveBeenCalled();
      expect(
        FixFromIncidentTaskTrigger.createFixTaskFromInvestigation,
      ).not.toHaveBeenCalled();
    },
  );

  it("records a verdict only against the displayed run and ACL-scoped project", async () => {
    const req: ExpressRequest = requestFor({
      subjectType: "incident",
      subjectId: INCIDENT_ID.toString(),
      aiRunId: investigationRunId.toString(),
      verdict: AIRunHumanVerdict.Confirmed,
    });
    const next: ReturnType<typeof jest.fn> = jest.fn();

    await mockRouter
      .match("post", "/ai-investigation/verdict")
      .handlerFunction(req, response(), next as unknown as NextFunction);

    expect(next).not.toHaveBeenCalled();
    expect(AIRunService.applyHumanVerdictToInvestigation).toHaveBeenCalledWith({
      aiRunId: investigationRunId,
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      verdict: AIRunHumanVerdict.Confirmed,
      verdictByUserId: USER_ID,
    });
    expect(sentPayload()).toEqual({
      runId: investigationRunId.toString(),
      verdict: AIRunHumanVerdict.Confirmed,
    });
  });

  it("creates an alert fix task from the displayed investigation run", async () => {
    const req: ExpressRequest = requestFor({
      subjectType: "alert",
      subjectId: ALERT_ID.toString(),
      aiRunId: investigationRunId.toString(),
    });
    const next: ReturnType<typeof jest.fn> = jest.fn();

    await mockRouter
      .match("post", "/ai-investigation/create-fix-task")
      .handlerFunction(req, response(), next as unknown as NextFunction);

    expect(next).not.toHaveBeenCalled();
    expect(
      FixFromIncidentTaskTrigger.createFixTaskFromInvestigation,
    ).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      alertId: ALERT_ID,
      investigationRunId,
      userId: USER_ID,
      // Whose repositories the fix may use: the caller's own, in this project.
      props: { ...props, isMultiTenantRequest: false },
      repositoryId: undefined,
    });
    expect(sentPayload()).toEqual({ aiRunId: fixRunId.toString() });
  });

  it("hands the trigger the repository the person picked, read before the record", async () => {
    const repositoryId: ObjectID = ObjectID.generate();
    const next: ReturnType<typeof jest.fn> = jest.fn();

    await mockRouter
      .match("post", "/ai-investigation/create-fix-task")
      .handlerFunction(
        requestFor({
          subjectType: "incident",
          subjectId: INCIDENT_ID.toString(),
          aiRunId: investigationRunId.toString(),
          repositoryId: repositoryId.toString(),
        }),
        response(),
        next as unknown as NextFunction,
      );

    expect(next).not.toHaveBeenCalled();
    expect(
      (
        (
          FixFromIncidentTaskTrigger.createFixTaskFromInvestigation as unknown as jest.Mock
        ).mock.calls[0]![0] as { repositoryId?: ObjectID }
      ).repositoryId?.toString(),
    ).toBe(repositoryId.toString());
  });

  it.each([
    ["a name", "billing-api"],
    ["a number", 7],
    ["an id that is no uuid", "repo-1"],
  ])(
    "refuses a pick that is %s before the record is read, and starts nothing",
    async (_label: string, repositoryId: string | number) => {
      const next: ReturnType<typeof jest.fn> = jest.fn();

      await mockRouter
        .match("post", "/ai-investigation/create-fix-task")
        .handlerFunction(
          requestFor({
            subjectType: "incident",
            subjectId: INCIDENT_ID.toString(),
            aiRunId: investigationRunId.toString(),
            repositoryId,
          }),
          response(),
          next as unknown as NextFunction,
        );

      expect(next).toHaveBeenCalledWith(expect.any(BadDataException));
      expect((next.mock.calls[0]![0] as Error).message).toBe(
        "repositoryId must be a repository's ID.",
      );
      expect(IncidentService.findOneById).not.toHaveBeenCalled();
      expect(
        FixFromIncidentTaskTrigger.createFixTaskFromInvestigation,
      ).not.toHaveBeenCalled();
    },
  );

  it("refuses a record of another project the person reads across projects, and starts nothing", async () => {
    const incident: Incident = new Incident(INCIDENT_ID);
    incident.projectId = ObjectID.generate();
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue(incident);
    const next: ReturnType<typeof jest.fn> = jest.fn();

    await mockRouter
      .match("post", "/ai-investigation/create-fix-task")
      .handlerFunction(
        requestFor({
          subjectType: "incident",
          subjectId: INCIDENT_ID.toString(),
          aiRunId: investigationRunId.toString(),
        }),
        response(),
        next as unknown as NextFunction,
      );

    expect(next).toHaveBeenCalledWith(expect.any(NotAuthorizedException));
    expect(
      FixFromIncidentTaskTrigger.createFixTaskFromInvestigation,
    ).not.toHaveBeenCalled();
  });

  /*
   * On a private incident or alert, opening its fix pull request takes what
   * approving one of its fixes takes, through a team that owns it (#9165):
   * asked of the record the person read, with the action in the refusal.
   */
  it.each([
    ["incident", INCIDENT_ID, "Incident"],
    ["alert", ALERT_ID, "Alert"],
  ])(
    "asks whether the person's permission reaches the %s, before anything starts",
    async (subjectType: string, subjectId: ObjectID, tableName: string) => {
      const reaches: SpyInstance<typeof PrivateRecordWriteCheck.reaches> = jest
        .spyOn(PrivateRecordWriteCheck, "reaches")
        .mockResolvedValue(true);

      const next: ReturnType<typeof jest.fn> = jest.fn();

      await mockRouter
        .match("post", "/ai-investigation/create-fix-task")
        .handlerFunction(
          requestFor({
            subjectType,
            subjectId: subjectId.toString(),
            aiRunId: investigationRunId.toString(),
          }),
          response(),
          next as unknown as NextFunction,
        );

      expect(next).not.toHaveBeenCalled();

      const asked: {
        modelType: { name: string };
        type: DatabaseRequestType;
        recordService: { modelType: { new (): { tableName?: string } } };
        recordId: ObjectID;
        props: unknown;
      } = reaches.mock.calls[0]![0] as never;

      // What approving a fix asks: a runbook run about the record.
      expect(asked.modelType.name).toBe("RunbookExecution");
      expect(asked.type).toBe(DatabaseRequestType.Create);
      expect(new asked.recordService.modelType().tableName).toBe(tableName);
      expect(asked.recordId.toString()).toBe(subjectId.toString());
      expect(asked.props).toBe(props);
    },
  );

  it("refuses a person the private record's owners do not let, saying why, and starts nothing", async () => {
    jest.spyOn(PrivateRecordWriteCheck, "reaches").mockResolvedValue(false);

    const next: ReturnType<typeof jest.fn> = jest.fn();

    await mockRouter
      .match("post", "/ai-investigation/create-fix-task")
      .handlerFunction(
        requestFor({
          subjectType: "incident",
          subjectId: INCIDENT_ID.toString(),
          aiRunId: investigationRunId.toString(),
        }),
        response(),
        next as unknown as NextFunction,
      );

    const refusal: unknown = next.mock.calls[0]![0];

    expect(refusal).toBeInstanceOf(NotAuthorizedException);
    expect((refusal as Error).message).toBe(
      `You do not have permission to ${OPEN_CODE_FIX_PULL_REQUEST_ACTION}. This incident is private, so it is changed only with the permissions of the teams that own it and of the people named as its owners, and none of them lets you do this. Ask a Project Admin to give one of the teams that own it this permission, or to add you as an owner.`,
    );
    expect(
      FixFromIncidentTaskTrigger.createFixTaskFromInvestigation,
    ).not.toHaveBeenCalled();
  });
});

describe("isAnalysisPendingForRun", () => {
  const now: Date = new Date("2026-08-07T12:00:00.000Z");

  it("is pending while a result-less completed run has no settlement event", () => {
    expect(
      isAnalysisPendingForRun({
        run: investigationRun({
          status: AIRunStatus.Completed,
          completedAt: new Date(
            now.getTime() - ANALYSIS_FINALIZATION_TIMEOUT_MS + 1,
          ),
        }),
        events: [],
        analysisMarkdown: null,
        currentDate: now,
      }),
    ).toBe(true);
  });

  it("is no longer pending at the exact crash-failsafe boundary", () => {
    expect(
      isAnalysisPendingForRun({
        run: investigationRun({
          status: AIRunStatus.Completed,
          completedAt: new Date(
            now.getTime() - ANALYSIS_FINALIZATION_TIMEOUT_MS,
          ),
        }),
        events: [],
        analysisMarkdown: null,
        currentDate: now,
      }),
    ).toBe(false);
  });

  it("is not pending once analysis exists", () => {
    expect(
      isAnalysisPendingForRun({
        run: investigationRun({
          status: AIRunStatus.Completed,
          completedAt: now,
        }),
        events: [],
        analysisMarkdown: "posted",
        currentDate: now,
      }),
    ).toBe(false);
  });

  it("is not pending without a completion timestamp", () => {
    expect(
      isAnalysisPendingForRun({
        run: investigationRun({ status: AIRunStatus.Completed }),
        events: [],
        analysisMarkdown: null,
        currentDate: now,
      }),
    ).toBe(false);
  });

  it("ignores a RunFailed event from an earlier retried attempt", () => {
    expect(
      isAnalysisPendingForRun({
        run: investigationRun({
          status: AIRunStatus.Completed,
          completedAt: new Date(now.getTime() - 1000),
        }),
        events: [
          investigationEvent(AIRunEventType.RunFailed),
          investigationEvent(AIRunEventType.RunStarted),
        ],
        analysisMarkdown: null,
        currentDate: now,
      }),
    ).toBe(true);
  });

  it.each([AIRunEventType.RunCompleted, AIRunEventType.RunFailed])(
    "is not pending once %s proves finalization settled",
    (eventType: AIRunEventType) => {
      expect(
        isAnalysisPendingForRun({
          run: investigationRun({
            status: AIRunStatus.Completed,
            completedAt: new Date(now.getTime() - 1000),
          }),
          events: [investigationEvent(eventType)],
          analysisMarkdown: null,
          currentDate: now,
        }),
      ).toBe(false);
    },
  );

  it("tolerates bounded future clock skew while report publication is pending", () => {
    expect(
      isAnalysisPendingForRun({
        run: investigationRun({
          status: AIRunStatus.Completed,
          completedAt: new Date(now.getTime() + 1),
        }),
        events: [],
        analysisMarkdown: null,
        currentDate: now,
      }),
    ).toBe(true);
  });

  it("does not poll indefinitely for a completion timestamp beyond the skew bound", () => {
    expect(
      isAnalysisPendingForRun({
        run: investigationRun({
          status: AIRunStatus.Completed,
          completedAt: new Date(
            now.getTime() + ANALYSIS_COMPLETION_CLOCK_SKEW_MS + 1,
          ),
        }),
        events: [],
        analysisMarkdown: null,
        currentDate: now,
      }),
    ).toBe(false);
  });
});

/*
 * IP-5, at the function: a row for a viewer who cannot read the cluster
 * carries no service-written gap text at all — not the description, not
 * the next step — whatever the service writes next.
 */
describe("toPanelClusterAccess gap next steps", () => {
  function statusWithGaps(
    gaps: Array<KubernetesAiAccessGap>,
  ): KubernetesClusterAiAccessStatus {
    return { ...clusterAccessStatus(), gaps };
  }

  const RUNNER_NAMING_GAP: KubernetesAiAccessGap = {
    code: "no_runner_bound",
    title: "The in-cluster Runner is installed but not selected",
    description: 'Runner "kubernetes-agent/prod-us" is registered.',
    nextStep:
      'Select the kubernetes-agent Runner "kubernetes-agent/prod-us" as this cluster\'s Runner on this page (leave the credential empty). No helm change is needed.',
    blocks: "both",
  };

  const PROJECT_GAP: KubernetesAiAccessGap = {
    code: "project_ai_disabled",
    title: "AI is disabled for this project",
    description: "OneUptime AI is switched off at the project level.",
    nextStep: "Enable AI under Project Settings → AI.",
    blocks: "both",
  };

  it("replaces every next step for a viewer who cannot read the cluster", () => {
    const row: InvestigationPanelClusterAccess = toPanelClusterAccess(
      statusWithGaps([RUNNER_NAMING_GAP, PROJECT_GAP]),
      { canReadCluster: false },
    );

    expect(
      row.gaps.map((gap: KubernetesAiAccessGap): string => {
        return gap.nextStep;
      }),
    ).toEqual([RESTRICTED_GAP_NEXT_STEP, RESTRICTED_PROJECT_GAP_NEXT_STEP]);
    expect(JSON.stringify(row)).not.toContain("kubernetes-agent/prod-us");
  });

  it("keeps every next step for a viewer who can read the cluster", () => {
    const row: InvestigationPanelClusterAccess = toPanelClusterAccess(
      statusWithGaps([RUNNER_NAMING_GAP, PROJECT_GAP]),
      { canReadCluster: true },
    );

    expect(
      row.gaps.map((gap: KubernetesAiAccessGap): string => {
        return gap.nextStep;
      }),
    ).toEqual([RUNNER_NAMING_GAP.nextStep, PROJECT_GAP.nextStep]);
  });

  it("gives a project-level gap the project-settings step and everything else the cluster step", () => {
    for (const code of [
      "project_ai_disabled",
      /*
       * Retired with the switches Enable AI replaced, and never produced
       * now; still project-level, so a status from an older server reads
       * right on the panel.
       */
      "project_auto_remediation_disabled",
      "project_ai_command_execution_disabled",
      "llm_provider_missing",
    ]) {
      expect(getRestrictedGapNextStep(code)).toBe(
        RESTRICTED_PROJECT_GAP_NEXT_STEP,
      );
    }

    for (const code of [
      "no_runner_bound",
      "runner_offline",
      /*
       * Retired with runbook credentials and never produced now; a status
       * from an older server still gets the step that names nothing.
       */
      "credential_missing",
      "credential_on_agent_runner",
      // A code added later falls back to the step that names nothing.
      "a_gap_code_from_the_future",
    ]) {
      expect(getRestrictedGapNextStep(code)).toBe(RESTRICTED_GAP_NEXT_STEP);
    }

    for (const text of [
      RESTRICTED_GAP_NEXT_STEP,
      RESTRICTED_PROJECT_GAP_NEXT_STEP,
    ]) {
      expect(text).not.toContain("Runner");
      expect(text).not.toContain("credential");
      expect(text).not.toContain("this page");
    }
  });

  /*
   * A contract with the service rather than a fixture: the gaps the real
   * KubernetesClusterAiAccessService builds name details a viewer who may
   * not read the cluster is not shown — the previous in-cluster Runner's
   * name, the Kubernetes AI agent's namespace — and never reach such a
   * viewer's row.
   */
  it("strips what the service's own gaps name from a restricted row", async () => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
    const agentLookup: SpyInstance<
      typeof KubernetesAiAgentService.findForCluster
    > = jest.spyOn(KubernetesAiAgentService, "findForCluster");
    const runnerLookup: SpyInstance<typeof RunnerService.findOneBy> =
      jest.spyOn(RunnerService, "findOneBy");

    const cluster: KubernetesCluster = new KubernetesCluster(
      new ObjectID(CLUSTER_ID),
    );
    cluster.projectId = new ObjectID(PROJECT_ID);
    cluster.clusterIdentifier = "prod-us";
    cluster.isAiInvestigationEnabled = true;

    try {
      // An offline agent whose namespace names the team that runs it.
      agentLookup.mockResolvedValue({
        id: new ObjectID(RUNNER_ID),
        connectionStatus: "connected",
        lastAliveAt: new Date("2026-01-01T00:00:00.000Z"),
        posture: {
          inCluster: true,
          clusterIdentifier: "prod-us",
          podNamespace: "payments-team-agent-namespace",
        },
      } as unknown as KubernetesAiAgent);

      const agentStatus: KubernetesClusterAiAccessStatus =
        await KubernetesClusterAiAccessService.getStatusForClusterModel({
          cluster,
          gates: {
            isAiEnabled: true,
            hasLlmProvider: true,
          },
        });

      // The service's text does name it...
      expect(JSON.stringify(agentStatus.gaps)).toContain(
        "payments-team-agent-namespace",
      );
      // ...and the restricted row does not.
      expect(
        JSON.stringify(
          toPanelClusterAccess(agentStatus, {
            canReadCluster: false,
          }),
        ),
      ).not.toContain("payments-team-agent-namespace");

      // The previous in-cluster Runner, bound and offline, by name.
      agentLookup.mockResolvedValue(null);
      const legacyRunner: Runner = new Runner(new ObjectID(RUNNER_ID));
      legacyRunner.name = "kubernetes-agent/prod-us-identifier";
      legacyRunner.hostInfo = {
        kubernetes: {
          inCluster: true,
          clusterIdentifier: "prod-us-identifier",
        },
      };
      runnerLookup.mockResolvedValue(legacyRunner);
      cluster.aiAccessRunnerId = new ObjectID(RUNNER_ID);
      cluster.clusterIdentifier = "prod-us-identifier";

      const runnerStatus: KubernetesClusterAiAccessStatus =
        await KubernetesClusterAiAccessService.getStatusForClusterModel({
          cluster,
          gates: {
            isAiEnabled: true,
            hasLlmProvider: true,
          },
        });

      expect(JSON.stringify(runnerStatus.gaps)).toContain(
        "kubernetes-agent/prod-us-identifier",
      );
      expect(
        JSON.stringify(
          toPanelClusterAccess(runnerStatus, {
            canReadCluster: false,
          }),
        ),
      ).not.toContain("kubernetes-agent/prod-us-identifier");
    } finally {
      jest.restoreAllMocks();
    }
  });

  it("carries the target's kind to the panel, so it can name the Kubernetes AI agent", () => {
    const status: KubernetesClusterAiAccessStatus = clusterAccessStatus();
    status.runner = {
      ...status.runner!,
      name: "Kubernetes AI agent",
      kind: "ai_agent",
    };

    const row: InvestigationPanelClusterAccess = toPanelClusterAccess(status, {
      canReadCluster: true,
    });

    expect(row.runner?.kind).toBe("ai_agent");
    expect(row.runner?.name).toBe("Kubernetes AI agent");
  });

  /*
   * Credits are not a project admin's to add, so the generic "Ask a project
   * owner or admin" step would send the reader to the wrong person. The
   * gap's own step names who can - a project owner or someone with Manage
   * Billing - and nothing of the cluster, so every viewer may read it.
   */
  it("gives the out-of-credits gap its own step: who can add credits, and nothing of the cluster", () => {
    expect(getRestrictedGapNextStep("ai_balance_insufficient")).toBe(
      AI_BALANCE_INSUFFICIENT_NEXT_STEP,
    );
    expect(AI_BALANCE_INSUFFICIENT_NEXT_STEP).toBe(
      "A Project Owner or someone with Manage Billing can add AI credits in Project Settings → AI → AI Credits.",
    );
    expect(AI_BALANCE_INSUFFICIENT_NEXT_STEP).not.toContain("Runner");
    expect(AI_BALANCE_INSUFFICIENT_NEXT_STEP).not.toContain("credential");
    expect(AI_BALANCE_INSUFFICIENT_NEXT_STEP.toLowerCase()).not.toContain(
      "admin",
    );
    expect(RESTRICTED_GAP_NEXT_STEP).toContain(
      "the cluster's AI agent page (AI → Agent)",
    );
  });

  it("a viewer who cannot read the cluster still reads who can add credits", () => {
    const row: InvestigationPanelClusterAccess = toPanelClusterAccess(
      statusWithGaps([
        RUNNER_NAMING_GAP,
        {
          code: "ai_balance_insufficient",
          title: "The project is out of AI credits",
          description:
            "This project's AI credit balance is used up and auto-recharge is off, so OneUptime AI cannot run.",
          nextStep: AI_BALANCE_INSUFFICIENT_NEXT_STEP,
          blocks: "both",
        },
      ]),
      { canReadCluster: false },
    );

    expect(
      row.gaps.map((gap: KubernetesAiAccessGap): string => {
        return gap.nextStep;
      }),
    ).toEqual([RESTRICTED_GAP_NEXT_STEP, AI_BALANCE_INSUFFICIENT_NEXT_STEP]);
    expect(row.gaps[1]?.description).toBe(RESTRICTED_GAP_DESCRIPTION);
  });
});

/*
 * "Fix with AI" from the Profiler, or from a slow-code finding - what an AI
 * rule that asks before fixing leaves to a person. The finding the person
 * asked from is handed to the task, and a malformed one is refused before
 * anything starts.
 */
describe("AIInvestigationAPI create-profile-fix-task", () => {
  const PATH: string = "/ai-investigation/create-profile-fix-task";
  const INSIGHT_ID: string = "5092abab-0000-4000-8000-0000000000a1";
  const BODY: JSONObject = {
    serviceId: "5092abab-0000-4000-8000-0000000000b2",
    functionName: "OrderParser.parse",
    fileName: "src/orders/parser.ts",
    startTime: "2026-10-24T08:00:00.000Z",
    endTime: "2026-10-24T09:00:00.000Z",
  };

  let createFixTask: SpyInstance<typeof ProfileFixTaskTrigger.createFixTask>;

  beforeEach(() => {
    jest.clearAllMocks();
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(props);
    createFixTask = jest
      .spyOn(ProfileFixTaskTrigger, "createFixTask")
      .mockResolvedValue({ taskId: "5092abab-0000-4000-8000-0000000000c3" });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function post(body: JSONObject): Promise<ReturnType<typeof jest.fn>> {
    const next: ReturnType<typeof jest.fn> = jest.fn();

    await mockRouter
      .match("post", PATH)
      .handlerFunction(
        requestFor(body),
        response(),
        next as unknown as NextFunction,
      );

    return next;
  }

  it("hands the finding it was asked from to the task", async () => {
    const next: ReturnType<typeof jest.fn> = await post({
      ...BODY,
      insightId: INSIGHT_ID,
    });

    expect(next).not.toHaveBeenCalled();

    const request: Parameters<typeof ProfileFixTaskTrigger.createFixTask>[0] =
      createFixTask.mock.calls[0]![0];

    expect(request.insightId?.toString()).toBe(INSIGHT_ID);
    expect(request.projectId.toString()).toBe(PROJECT_ID.toString());
    expect(request.props.isMultiTenantRequest).toBe(false);
    expect(sentPayload()).toEqual({
      taskId: "5092abab-0000-4000-8000-0000000000c3",
    });
  });

  it("names no finding when it was not asked from one", async () => {
    await post(BODY);

    expect(createFixTask.mock.calls[0]![0].insightId).toBeUndefined();
  });

  it.each([["not-a-uuid"], [42], [{ id: INSIGHT_ID }]])(
    "refuses a malformed insightId (%j) before anything starts",
    async (insightId: unknown) => {
      const next: ReturnType<typeof jest.fn> = await post({
        ...BODY,
        insightId: insightId as never,
      });

      expect(next).toHaveBeenCalledWith(expect.any(BadDataException));
      expect(createFixTask).not.toHaveBeenCalled();
    },
  );
});
