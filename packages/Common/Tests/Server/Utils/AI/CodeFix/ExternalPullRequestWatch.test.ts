import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import AIAgentTaskPullRequest from "../../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import CodeRepository from "../../../../../Models/DatabaseModels/CodeRepository";
import AIAgentTaskPullRequestService from "../../../../../Server/Services/AIAgentTaskPullRequestService";
import AIRunService from "../../../../../Server/Services/AIRunService";
import ChangeEventService from "../../../../../Server/Services/ChangeEventService";
import CodeRepositoryService from "../../../../../Server/Services/CodeRepositoryService";
import ExceptionInstanceService from "../../../../../Server/Services/ExceptionInstanceService";
import IncidentService from "../../../../../Server/Services/IncidentService";
import ServiceService from "../../../../../Server/Services/ServiceService";
import TelemetryExceptionService from "../../../../../Server/Services/TelemetryExceptionService";
import ExternalPullRequestWatch, {
  MAX_EXTERNAL_WATCH_MONITOR_IDS,
  MAX_EXTERNAL_WATCH_TELEMETRY_CANDIDATES,
  PullRequestProductionVerdictResult,
  WatchPullRequestResult,
  buildPullRequestUrlForRepository,
  mapProductionStatusToVerdictStatus,
  parseExternalPullRequestReference,
  parseGetPullRequestVerdictInput,
  parseWatchPullRequestInput,
  resolveExternalWatchPlan,
  verifyRepositoryMatchesPullRequestLink,
} from "../../../../../Server/Utils/AI/CodeFix/ExternalPullRequestWatch";
import FixProductionSideEffectGuard, {
  SideEffectGuardInput,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionSideEffectGuard";
import FixProductionTelemetry from "../../../../../Server/Utils/AI/CodeFix/FixProductionTelemetry";
import FixProductionVerifier, {
  VerifierRun,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerifier";
import FixPullRequestRead from "../../../../../Server/Utils/AI/CodeFix/FixPullRequestRead";
import FixRegressionFollowUp, {
  FixRegressionFollowUpOutcome,
} from "../../../../../Server/Utils/AI/CodeFix/FixRegressionFollowUp";
import CodeTaskAccess from "../../../../../Server/Utils/AI/CodeTask/CodeTaskAccess";
import LinkedPullRequestReader, {
  LinkedPullRequestReadError,
  LinkedPullRequestReadProblem,
} from "../../../../../Server/Utils/CodeRepository/LinkedPullRequests/LinkedPullRequestReader";
import logger from "../../../../../Server/Utils/Logger";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import {
  ExternalPullRequestCheckType,
  ExternalPullRequestWatchMode,
  LogPatternFixKind,
  MetricHealthFixKind,
  TelemetryFixSignal,
} from "../../../../../Types/AI/FixProductionBaseline";
import FixProductionCheck from "../../../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";
import URL from "../../../../../Types/API/URL";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import CodeRepositoryType from "../../../../../Types/CodeRepository/CodeRepositoryType";
import {
  PullRequestLink,
  parsePullRequestLink,
} from "../../../../../Types/CodeRepository/PullRequestLink";
import PullRequestState from "../../../../../Types/CodeRepository/PullRequestState";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../../../../Types/Exception/NotFoundException";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import PositiveNumber from "../../../../../Types/PositiveNumber";
import UserType from "../../../../../Types/UserType";

const PROJECT_ID: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000099",
);
const USER_ID: ObjectID = new ObjectID("a1000000-0000-4000-8000-000000000002");
const REPO_ID: ObjectID = new ObjectID("a1000000-0000-4000-8000-000000000003");
const SERVICE_ID: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000004",
);
const EXCEPTION_ID: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000005",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000006",
);
const ALERT_ID: ObjectID = new ObjectID("a1000000-0000-4000-8000-000000000007");
const MONITOR_ID: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000008",
);
const INSIGHT_ID: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000009",
);
const PR_ROW_ID: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000010",
);

const MERGE_SHA: string = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2";
const NOW: Date = new Date("2026-12-07T16:00:00.000Z");
const HOUR_MS: number = 60 * 60 * 1000;

function makeProps(
  overrides: Partial<DatabaseCommonInteractionProps> = {},
): DatabaseCommonInteractionProps {
  return {
    tenantId: PROJECT_ID,
    userId: USER_ID,
    userType: UserType.User,
    ...overrides,
  };
}

function makeRepo(overrides: Partial<CodeRepository> = {}): CodeRepository {
  return {
    id: REPO_ID,
    _id: REPO_ID.toString(),
    projectId: PROJECT_ID,
    name: "checkout",
    repositoryHostedAt: CodeRepositoryType.GitHub,
    organizationName: "acme",
    repositoryName: "checkout",
    repositoryUrl: URL.fromString("https://github.com/acme/checkout"),
    ...overrides,
  } as unknown as CodeRepository;
}

describe("ExternalPullRequestWatch pure parsers & planners", () => {
  describe("parseExternalPullRequestReference", () => {
    test("parses GitHub, GitLab (including nested groups), and Forgejo/Gitea PR URLs", () => {
      const gh: ReturnType<typeof parseExternalPullRequestReference> =
        parseExternalPullRequestReference({
          pullRequestUrl:
            "https://github.com/acme/checkout/pull/482/files?w=1#diff-123",
        });
      expect(gh.kind).toBe("url");
      expect(gh.pullRequestNumber).toBe(482);
      if (gh.kind === "url") {
        expect(gh.link.type).toBe(CodeRepositoryType.GitHub);
        expect(gh.link.owner).toBe("acme");
        expect(gh.link.repository).toBe("checkout");
        expect(gh.link.url).toBe("https://github.com/acme/checkout/pull/482");
      }

      const gl: ReturnType<typeof parseExternalPullRequestReference> =
        parseExternalPullRequestReference({
          pullRequestUrl:
            "https://gitlab.example.com/acme/platform/payments/api/-/merge_requests/91/diffs",
        });
      expect(gl.kind).toBe("url");
      expect(gl.pullRequestNumber).toBe(91);
      if (gl.kind === "url") {
        expect(gl.link.type).toBe(CodeRepositoryType.GitLab);
        expect(gl.link.owner).toBe("acme/platform/payments");
        expect(gl.link.repository).toBe("api");
        expect(gl.link.url).toBe(
          "https://gitlab.example.com/acme/platform/payments/api/-/merge_requests/91",
        );
      }

      const forgejo: ReturnType<typeof parseExternalPullRequestReference> =
        parseExternalPullRequestReference({
          pullRequestUrl: "codeberg.org/acme/checkout/pulls/17",
        });
      expect(forgejo.kind).toBe("url");
      expect(forgejo.pullRequestNumber).toBe(17);
      if (forgejo.kind === "url") {
        expect(forgejo.link.type).toBe(CodeRepositoryType.Forgejo);
        expect(forgejo.link.url).toBe(
          "https://codeberg.org/acme/checkout/pulls/17",
        );
      }
    });

    test("accepts explicit (codeRepositoryId, pullRequestNumber) without URL", () => {
      const parsed: ReturnType<typeof parseExternalPullRequestReference> =
        parseExternalPullRequestReference({
          codeRepositoryId: REPO_ID.toString(),
          pullRequestNumber: 55,
        });
      expect(parsed).toEqual({
        kind: "repository",
        codeRepositoryId: REPO_ID,
        pullRequestNumber: 55,
      });
    });

    test("rejects mismatched pullRequestNumber vs URL, invalid URLs, and missing fields", () => {
      expect(() => {
        parseExternalPullRequestReference({
          pullRequestUrl: "https://github.com/acme/checkout/pull/42",
          pullRequestNumber: 99,
        });
      }).toThrow(BadDataException);

      expect(() => {
        parseExternalPullRequestReference({
          pullRequestUrl: "https://github.com/acme/checkout/issues/42",
        });
      }).toThrow(BadDataException);

      expect(() => {
        parseExternalPullRequestReference({
          pullRequestUrl: "https://user:pass@github.com/acme/checkout/pull/42",
        });
      }).toThrow(BadDataException);

      expect(() => {
        parseExternalPullRequestReference({
          codeRepositoryId: REPO_ID.toString(),
        });
      }).toThrow(BadDataException);

      expect(() => {
        parseExternalPullRequestReference({
          codeRepositoryId: "not-a-uuid",
          pullRequestNumber: 12,
        });
      }).toThrow(BadDataException);

      expect(() => {
        parseExternalPullRequestReference({
          codeRepositoryId: REPO_ID.toString(),
          pullRequestNumber: 0,
        });
      }).toThrow(BadDataException);
    });
  });

  describe("verifyRepositoryMatchesPullRequestLink & buildPullRequestUrlForRepository", () => {
    test("accepts matching repos across GitHub, GitLab, Forgejo, and Gitea", () => {
      const ghLink: PullRequestLink = parsePullRequestLink(
        "https://github.com/ACME/Checkout/pull/10",
      )!;
      expect(() => {
        verifyRepositoryMatchesPullRequestLink(makeRepo(), ghLink);
      }).not.toThrow();

      const glLink: PullRequestLink = parsePullRequestLink(
        "https://gitlab.corp.io/org/sub/api/-/merge_requests/5",
      )!;
      const glRepo: CodeRepository = makeRepo({
        repositoryHostedAt: CodeRepositoryType.GitLab,
        organizationName: "org/sub",
        repositoryName: "api",
        repositoryUrl: URL.fromString("https://gitlab.corp.io/org/sub/api.git"),
      });
      expect(() => {
        verifyRepositoryMatchesPullRequestLink(glRepo, glLink);
      }).not.toThrow();

      const giteaLink: PullRequestLink = parsePullRequestLink(
        "https://git.corp.io/team/web/pulls/3",
      )!;
      const giteaRepo: CodeRepository = makeRepo({
        repositoryHostedAt: CodeRepositoryType.Forgejo,
        organizationName: "team",
        repositoryName: "web",
        repositoryUrl: URL.fromString("https://git.corp.io/team/web"),
      });
      expect(() => {
        verifyRepositoryMatchesPullRequestLink(giteaRepo, giteaLink);
      }).not.toThrow();
    });

    test("rejects owner, repository, host, or provider mismatch", () => {
      const wrongRepoLink: PullRequestLink = parsePullRequestLink(
        "https://github.com/acme/payments/pull/10",
      )!;
      expect(() => {
        verifyRepositoryMatchesPullRequestLink(makeRepo(), wrongRepoLink);
      }).toThrow(BadDataException);

      const wrongHostLink: PullRequestLink = parsePullRequestLink(
        "https://evil.example.com/acme/checkout/pull/10",
      )!;
      expect(() => {
        verifyRepositoryMatchesPullRequestLink(makeRepo(), wrongHostLink);
      }).toThrow(BadDataException);

      const wrongProviderLink: PullRequestLink = parsePullRequestLink(
        "https://github.com/acme/checkout/pulls/10",
      )!;
      expect(() => {
        verifyRepositoryMatchesPullRequestLink(makeRepo(), wrongProviderLink);
      }).toThrow(BadDataException);
    });

    test("builds canonical PR URLs for each supported host type", () => {
      expect(buildPullRequestUrlForRepository(makeRepo(), 42)).toBe(
        "https://github.com/acme/checkout/pull/42",
      );
      expect(
        buildPullRequestUrlForRepository(
          makeRepo({
            repositoryHostedAt: CodeRepositoryType.GitLab,
            repositoryUrl: URL.fromString(
              "https://gitlab.com/acme/checkout.git",
            ),
          }),
          42,
        ),
      ).toBe("https://gitlab.com/acme/checkout/-/merge_requests/42");
      expect(
        buildPullRequestUrlForRepository(
          makeRepo({
            repositoryHostedAt: CodeRepositoryType.Forgejo,
            repositoryUrl: URL.fromString(
              "https://codeberg.org/acme/checkout/",
            ),
          }),
          42,
        ),
      ).toBe("https://codeberg.org/acme/checkout/pulls/42");
      expect(
        buildPullRequestUrlForRepository(
          makeRepo({
            repositoryHostedAt: CodeRepositoryType.Git,
            repositoryUrl: URL.fromString(
              "https://git.example.com/acme/checkout",
            ),
          }),
          42,
        ),
      ).toBeUndefined();
    });
  });

  describe("resolveExternalWatchPlan & input validation", () => {
    test("maps every verification target to the right FixProductionCheck and mode", () => {
      // 1. Exception
      const excPlan: ReturnType<typeof resolveExternalWatchPlan> =
        resolveExternalWatchPlan({
          exceptionId: EXCEPTION_ID.toString(),
          exceptionFingerprint: "fp-null-ref",
          postVerdictComment: true,
          now: NOW,
        });
      expect(excPlan.productionCheck).toBe(FixProductionCheck.Exception);
      expect(excPlan.mode).toBe(ExternalPullRequestWatchMode.TargetCheck);
      expect(excPlan.externalWatch.targetExceptionId).toBe(
        EXCEPTION_ID.toString(),
      );

      // 2. Performance (serviceId + spanName)
      const perfPlan: ReturnType<typeof resolveExternalWatchPlan> =
        resolveExternalWatchPlan({
          serviceId: SERVICE_ID.toString(),
          spanName: "POST /checkout",
          postVerdictComment: true,
          now: NOW,
        });
      expect(perfPlan.productionCheck).toBe(FixProductionCheck.Performance);
      expect(perfPlan.externalWatch.targetSpanName).toBe("POST /checkout");

      // 3. Recurrence (incidentId / alertId / monitorIds)
      const recPlan: ReturnType<typeof resolveExternalWatchPlan> =
        resolveExternalWatchPlan({
          incidentId: INCIDENT_ID.toString(),
          postVerdictComment: true,
          now: NOW,
        });
      expect(recPlan.productionCheck).toBe(FixProductionCheck.Recurrence);
      expect(recPlan.externalWatch.targetIncidentId).toBe(
        INCIDENT_ID.toString(),
      );
      expect(recPlan.externalWatch.targetSubjectKind).toBe("incident");

      const alertRecPlan: ReturnType<typeof resolveExternalWatchPlan> =
        resolveExternalWatchPlan({
          alertId: ALERT_ID.toString(),
          postVerdictComment: false,
          now: NOW,
        });
      expect(alertRecPlan.productionCheck).toBe(FixProductionCheck.Recurrence);
      expect(alertRecPlan.externalWatch.targetSubjectKind).toBe("alert");
      expect(alertRecPlan.externalWatch.postVerdictComment).toBe(false);

      // 4. Telemetry arrival
      const telPlan: ReturnType<typeof resolveExternalWatchPlan> =
        resolveExternalWatchPlan({
          serviceId: SERVICE_ID.toString(),
          telemetrySignals: [TelemetryFixSignal.Spans],
          telemetryCandidates: ["checkout.charge"],
          postVerdictComment: true,
          now: NOW,
        });
      expect(telPlan.productionCheck).toBe(FixProductionCheck.Telemetry);
      expect(telPlan.mode).toBe(ExternalPullRequestWatchMode.TargetCheck);
      expect(telPlan.externalWatch.targetTelemetryCandidates).toEqual([
        "checkout.charge",
      ]);

      // 5. Profile function
      const profPlan: ReturnType<typeof resolveExternalWatchPlan> =
        resolveExternalWatchPlan({
          serviceId: SERVICE_ID.toString(),
          profileFunction: "renderInvoice",
          profileFileName: "src/invoice.ts",
          profileType: "cpu",
          postVerdictComment: true,
          now: NOW,
        });
      expect(profPlan.productionCheck).toBe(FixProductionCheck.Profile);
      expect(profPlan.externalWatch.targetFunctionName).toBe("renderInvoice");

      // 6. Log pattern
      const logPlan: ReturnType<typeof resolveExternalWatchPlan> =
        resolveExternalWatchPlan({
          serviceId: SERVICE_ID.toString(),
          logPattern: "connection pool exhausted",
          postVerdictComment: true,
          now: NOW,
        });
      expect(logPlan.productionCheck).toBe(FixProductionCheck.LogPattern);
      expect(logPlan.externalWatch.targetLogKind).toBe(
        LogPatternFixKind.ErrorPattern,
      );

      // 7. Metric health
      const metricPlan: ReturnType<typeof resolveExternalWatchPlan> =
        resolveExternalWatchPlan({
          serviceId: SERVICE_ID.toString(),
          metricName: "http.server.duration",
          attributeKey: "user_id",
          postVerdictComment: true,
          now: NOW,
        });
      expect(metricPlan.productionCheck).toBe(FixProductionCheck.MetricHealth);
      expect(metricPlan.externalWatch.targetMetricKind).toBe(
        MetricHealthFixKind.HighCardinalityAttribute,
      );

      // 8. General deploy guardrails (serviceId alone & monitorIds)
      const guardrailPlan: ReturnType<typeof resolveExternalWatchPlan> =
        resolveExternalWatchPlan({
          serviceId: SERVICE_ID.toString(),
          monitorIds: [MONITOR_ID.toString()],
          guardrailWatchHours: 6,
          postVerdictComment: true,
          now: NOW,
        });
      expect(guardrailPlan.mode).toBe(
        ExternalPullRequestWatchMode.DeployGuardrail,
      );
      expect(guardrailPlan.productionCheck).toBe(FixProductionCheck.Telemetry);
      expect(guardrailPlan.externalWatch.guardrailWatchHours).toBe(6);
      expect(guardrailPlan.externalWatch.targetMonitorIds).toEqual([
        MONITOR_ID.toString(),
      ]);

      // 9. Insight-inferred check type
      const insightPlan: ReturnType<typeof resolveExternalWatchPlan> =
        resolveExternalWatchPlan({
          insightId: INSIGHT_ID.toString(),
          insightType: AIInsightType.ProfileHotspot,
          postVerdictComment: true,
          now: NOW,
        });
      expect(insightPlan.productionCheck).toBe(FixProductionCheck.Profile);
    });

    test("rejects missing targets and enforces strict input caps", () => {
      expect(() => {
        resolveExternalWatchPlan({
          postVerdictComment: true,
          now: NOW,
        });
      }).toThrow(BadDataException);

      expect(() => {
        resolveExternalWatchPlan({
          checkType: ExternalPullRequestCheckType.Profile,
          serviceId: SERVICE_ID.toString(),
          postVerdictComment: true,
          now: NOW,
        });
      }).toThrow(BadDataException);

      expect(() => {
        parseWatchPullRequestInput({
          pullRequestUrl: "https://github.com/acme/checkout/pull/10",
          mergeCommitSha: "not-a-sha",
        });
      }).toThrow(BadDataException);

      expect(() => {
        parseWatchPullRequestInput({
          pullRequestUrl: "https://github.com/acme/checkout/pull/10",
          guardrailWatchHours: 500,
        });
      }).toThrow(BadDataException);

      expect(() => {
        parseWatchPullRequestInput({
          pullRequestUrl: "https://github.com/acme/checkout/pull/10",
          monitorIds: Array.from(
            { length: MAX_EXTERNAL_WATCH_MONITOR_IDS + 1 },
            () => {
              return ObjectID.generate().toString();
            },
          ),
        });
      }).toThrow(BadDataException);

      expect(() => {
        parseWatchPullRequestInput({
          pullRequestUrl: "https://github.com/acme/checkout/pull/10",
          telemetryCandidates: Array.from(
            { length: MAX_EXTERNAL_WATCH_TELEMETRY_CANDIDATES + 1 },
            (_v: unknown, idx: number) => {
              return `cand-${idx}`;
            },
          ),
        });
      }).toThrow(BadDataException);

      expect(() => {
        parseGetPullRequestVerdictInput({});
      }).toThrow(BadDataException);
    });

    test("maps FixProductionStatus cleanly to PullRequestProductionVerdictStatus", () => {
      expect(mapProductionStatusToVerdictStatus(undefined)).toBe("NotStarted");
      expect(
        mapProductionStatusToVerdictStatus(FixProductionStatus.AwaitingDeploy),
      ).toBe("WaitingForDeploy");
      expect(
        mapProductionStatusToVerdictStatus(FixProductionStatus.Watching),
      ).toBe("Watching");
      expect(
        mapProductionStatusToVerdictStatus(FixProductionStatus.Verified),
      ).toBe("Verified");
      expect(
        mapProductionStatusToVerdictStatus(FixProductionStatus.Regressed),
      ).toBe("Regressed");
      expect(
        mapProductionStatusToVerdictStatus(FixProductionStatus.Unverifiable),
      ).toBe("Unverifiable");
    });
  });
});

describe("ExternalPullRequestWatch.watchPullRequest & getPullRequestVerdict", () => {
  beforeEach(() => {
    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("rejects cross-tenant requests before touching repositories", async () => {
    const repoSpy: SpyInstance<typeof CodeTaskAccess.listReadableRepositories> =
      jest.spyOn(CodeTaskAccess, "listReadableRepositories");

    await expect(
      ExternalPullRequestWatch.watchPullRequest({
        projectId: OTHER_PROJECT_ID,
        props: makeProps({ tenantId: PROJECT_ID }),
        input: {
          pullRequestUrl: "https://github.com/acme/checkout/pull/42",
          serviceId: SERVICE_ID.toString(),
        },
        now: NOW,
      }),
    ).rejects.toThrow(NotAuthorizedException);

    await expect(
      ExternalPullRequestWatch.getPullRequestVerdict({
        projectId: OTHER_PROJECT_ID,
        props: makeProps({ tenantId: PROJECT_ID }),
        input: { pullRequestId: PR_ROW_ID.toString() },
      }),
    ).rejects.toThrow(NotAuthorizedException);

    expect(repoSpy).not.toHaveBeenCalled();
  });

  test("rejects read-only callers who lack repository edit permission", async () => {
    jest
      .spyOn(CodeTaskAccess, "listReadableRepositories")
      .mockResolvedValue([makeRepo()]);
    jest.spyOn(CodeTaskAccess, "canAskInRepository").mockResolvedValue(false);

    await expect(
      ExternalPullRequestWatch.watchPullRequest({
        projectId: PROJECT_ID,
        props: makeProps(),
        input: {
          pullRequestUrl: "https://github.com/acme/checkout/pull/42",
          serviceId: SERVICE_ID.toString(),
        },
        now: NOW,
      }),
    ).rejects.toThrow(NotAuthorizedException);
  });

  test("rejects PR URL whose repo does not match explicit codeRepositoryId", async () => {
    jest
      .spyOn(CodeTaskAccess, "getReadableRepository")
      .mockResolvedValue(makeRepo());

    await expect(
      ExternalPullRequestWatch.watchPullRequest({
        projectId: PROJECT_ID,
        props: makeProps(),
        input: {
          codeRepositoryId: REPO_ID.toString(),
          pullRequestUrl: "https://github.com/acme/other-repo/pull/42",
          serviceId: SERVICE_ID.toString(),
        },
        now: NOW,
      }),
    ).rejects.toThrow(BadDataException);
  });

  test("rejects inaccessible or foreign target records under caller RBAC", async () => {
    jest
      .spyOn(CodeTaskAccess, "listReadableRepositories")
      .mockResolvedValue([makeRepo()]);
    jest.spyOn(CodeTaskAccess, "canAskInRepository").mockResolvedValue(true);
    jest.spyOn(IncidentService, "findOneBy").mockResolvedValue(null);

    await expect(
      ExternalPullRequestWatch.watchPullRequest({
        projectId: PROJECT_ID,
        props: makeProps(),
        input: {
          pullRequestUrl: "https://github.com/acme/checkout/pull/42",
          incidentId: INCIDENT_ID.toString(),
        },
        now: NOW,
      }),
    ).rejects.toThrow(NotFoundException);

    expect(IncidentService.findOneBy).toHaveBeenCalledWith(
      expect.objectContaining({
        query: { _id: INCIDENT_ID.toString(), projectId: PROJECT_ID },
        props: makeProps(),
      }),
    );
  });

  test("rejects Closed and NotFound pull requests on the code host", async () => {
    jest
      .spyOn(CodeTaskAccess, "listReadableRepositories")
      .mockResolvedValue([makeRepo()]);
    jest.spyOn(CodeTaskAccess, "canAskInRepository").mockResolvedValue(true);
    jest
      .spyOn(ServiceService, "findOneBy")
      .mockResolvedValue({ id: SERVICE_ID, name: "checkout" } as never);
    jest
      .spyOn(CodeRepositoryService, "findOneBy")
      .mockResolvedValue(makeRepo() as never);

    jest.spyOn(LinkedPullRequestReader, "readState").mockResolvedValueOnce({
      state: PullRequestState.Closed,
    });

    await expect(
      ExternalPullRequestWatch.watchPullRequest({
        projectId: PROJECT_ID,
        props: makeProps(),
        input: {
          pullRequestUrl: "https://github.com/acme/checkout/pull/42",
          serviceId: SERVICE_ID.toString(),
        },
        now: NOW,
      }),
    ).rejects.toThrow(BadDataException);

    jest
      .spyOn(LinkedPullRequestReader, "readState")
      .mockRejectedValueOnce(
        new LinkedPullRequestReadError(
          LinkedPullRequestReadProblem.NotFound,
          "404",
        ),
      );

    await expect(
      ExternalPullRequestWatch.watchPullRequest({
        projectId: PROJECT_ID,
        props: makeProps(),
        input: {
          pullRequestUrl: "https://github.com/acme/checkout/pull/42",
          serviceId: SERVICE_ID.toString(),
        },
        now: NOW,
      }),
    ).rejects.toThrow(NotFoundException);
  });

  test("registers a new open PR cleanly and carries incident/alert privacy IDs", async () => {
    jest
      .spyOn(CodeTaskAccess, "listReadableRepositories")
      .mockResolvedValue([makeRepo()]);
    jest.spyOn(CodeTaskAccess, "canAskInRepository").mockResolvedValue(true);
    jest
      .spyOn(IncidentService, "findOneBy")
      .mockResolvedValue({ id: INCIDENT_ID } as never);
    jest
      .spyOn(CodeRepositoryService, "findOneBy")
      .mockResolvedValue(makeRepo() as never);
    jest
      .spyOn(LinkedPullRequestReader, "readState")
      .mockResolvedValue({ state: PullRequestState.Open });
    jest
      .spyOn(AIAgentTaskPullRequestService, "findOneBy")
      .mockResolvedValue(null);

    let createdRow: AIAgentTaskPullRequest | null = null;
    jest
      .spyOn(AIAgentTaskPullRequestService, "create")
      .mockImplementation((async (data: { data: AIAgentTaskPullRequest }) => {
        createdRow = data.data;
        createdRow.id = PR_ROW_ID;
        return createdRow;
      }) as never);

    const result: WatchPullRequestResult =
      await ExternalPullRequestWatch.watchPullRequest({
        projectId: PROJECT_ID,
        props: makeProps(),
        input: {
          pullRequestUrl: "https://github.com/acme/checkout/pull/482",
          incidentId: INCIDENT_ID.toString(),
          source: "claude-code",
        },
        now: NOW,
      });

    expect(result).toMatchObject({
      pullRequestId: PR_ROW_ID.toString(),
      codeRepositoryId: REPO_ID.toString(),
      pullRequestNumber: 482,
      pullRequestUrl: "https://github.com/acme/checkout/pull/482",
      pullRequestState: PullRequestState.Open,
      status: "NotStarted",
      productionCheck: FixProductionCheck.Recurrence,
      watchMode: ExternalPullRequestWatchMode.TargetCheck,
      postVerdictComment: true,
      alreadyRegistered: false,
    });

    expect(createdRow).not.toBeNull();
    expect(createdRow!.carriedIncidentIds).toEqual([INCIDENT_ID.toString()]);
    expect(createdRow!.productionBaseline?.externalWatch).toMatchObject({
      registeredByExternalAgent: true,
      mode: ExternalPullRequestWatchMode.TargetCheck,
      productionCheck: FixProductionCheck.Recurrence,
      targetIncidentId: INCIDENT_ID.toString(),
      registeredBySource: "claude-code",
      postVerdictComment: true,
    });
  });

  test("registers an already-merged PR immediately in WaitingForDeploy state", async () => {
    const mergedAt: Date = new Date("2026-12-07T14:00:00.000Z");

    jest
      .spyOn(CodeTaskAccess, "getReadableRepository")
      .mockResolvedValue(makeRepo());
    jest.spyOn(CodeTaskAccess, "canAskInRepository").mockResolvedValue(true);
    jest.spyOn(TelemetryExceptionService, "findOneBy").mockResolvedValue({
      id: EXCEPTION_ID,
      projectId: PROJECT_ID,
      fingerprint: "fp-checkout-1",
      primaryEntityId: SERVICE_ID,
    } as never);
    jest
      .spyOn(CodeRepositoryService, "findOneBy")
      .mockResolvedValue(makeRepo() as never);
    jest.spyOn(LinkedPullRequestReader, "readState").mockResolvedValue({
      state: PullRequestState.Merged,
      mergeCommitSha: MERGE_SHA,
      mergedAt,
    });
    jest
      .spyOn(AIAgentTaskPullRequestService, "findOneBy")
      .mockResolvedValue(null);
    jest
      .spyOn(AIAgentTaskPullRequestService, "create")
      .mockImplementation((async (data: { data: AIAgentTaskPullRequest }) => {
        data.data.id = PR_ROW_ID;
        return data.data;
      }) as never);

    const result: WatchPullRequestResult =
      await ExternalPullRequestWatch.watchPullRequest({
        projectId: PROJECT_ID,
        props: makeProps(),
        input: {
          codeRepositoryId: REPO_ID.toString(),
          pullRequestNumber: 77,
          exceptionFingerprint: "fp-checkout-1",
        },
        now: NOW,
      });

    expect(result).toMatchObject({
      pullRequestId: PR_ROW_ID.toString(),
      pullRequestState: PullRequestState.Merged,
      status: "WaitingForDeploy",
      productionStatus: FixProductionStatus.AwaitingDeploy,
      productionCheck: FixProductionCheck.Exception,
      mergeCommitSha: MERGE_SHA,
      mergedAt: mergedAt.toISOString(),
      alreadyRegistered: false,
    });
  });

  test("re-registration is idempotent (updates existing row, never duplicates) and preserves prior baseline evidence", async () => {
    jest
      .spyOn(CodeTaskAccess, "listReadableRepositories")
      .mockResolvedValue([makeRepo()]);
    jest.spyOn(CodeTaskAccess, "canAskInRepository").mockResolvedValue(true);
    jest
      .spyOn(ServiceService, "findOneBy")
      .mockResolvedValue({ id: SERVICE_ID, name: "checkout" } as never);
    jest
      .spyOn(CodeRepositoryService, "findOneBy")
      .mockResolvedValue(makeRepo() as never);
    jest
      .spyOn(LinkedPullRequestReader, "readState")
      .mockResolvedValue({ state: PullRequestState.Open });

    const existingRow: AIAgentTaskPullRequest = {
      id: PR_ROW_ID,
      projectId: PROJECT_ID,
      codeRepositoryId: REPO_ID,
      pullRequestNumber: 482,
      pullRequestUrl: URL.fromString(
        "https://github.com/acme/checkout/pull/482",
      ),
      pullRequestState: PullRequestState.Open,
      productionCheck: FixProductionCheck.Telemetry,
      productionBaseline: {
        verdictComment: {
          status: FixProductionStatus.Verified,
          commentId: 9001,
          posting: "Review",
          postedAt: NOW.toISOString(),
        },
      },
    } as unknown as AIAgentTaskPullRequest;

    jest
      .spyOn(AIAgentTaskPullRequestService, "findOneBy")
      .mockResolvedValueOnce(existingRow)
      .mockResolvedValueOnce({ id: PR_ROW_ID } as never);

    const createSpy: SpyInstance<typeof AIAgentTaskPullRequestService.create> =
      jest.spyOn(AIAgentTaskPullRequestService, "create");
    const updateSpy: SpyInstance<
      typeof AIAgentTaskPullRequestService.updateOneById
    > = jest
      .spyOn(AIAgentTaskPullRequestService, "updateOneById")
      .mockResolvedValue(undefined as never);

    const result: WatchPullRequestResult =
      await ExternalPullRequestWatch.watchPullRequest({
        projectId: PROJECT_ID,
        props: makeProps(),
        input: {
          pullRequestUrl: "https://github.com/acme/checkout/pull/482",
          serviceId: SERVICE_ID.toString(),
          spanName: "POST /checkout",
        },
        now: NOW,
      });

    expect(result.alreadyRegistered).toBe(true);
    expect(result.productionCheck).toBe(FixProductionCheck.Performance);
    expect(createSpy).not.toHaveBeenCalled();
    expect(updateSpy).toHaveBeenCalledTimes(1);

    const writtenData: JSONObject = (
      updateSpy.mock.calls[0]![0] as unknown as { data: JSONObject }
    ).data;
    const writtenBaseline: JSONObject = writtenData[
      "productionBaseline"
    ] as JSONObject;
    expect(writtenBaseline["verdictComment"]).toBeDefined();
    expect(writtenBaseline["externalWatch"]).toMatchObject({
      targetServiceId: SERVICE_ID.toString(),
      targetSpanName: "POST /checkout",
    });
  });

  test("refuses to overwrite an existing PR hidden from caller by private record rules", async () => {
    jest
      .spyOn(CodeTaskAccess, "listReadableRepositories")
      .mockResolvedValue([makeRepo()]);
    jest.spyOn(CodeTaskAccess, "canAskInRepository").mockResolvedValue(true);
    jest
      .spyOn(ServiceService, "findOneBy")
      .mockResolvedValue({ id: SERVICE_ID, name: "checkout" } as never);
    jest
      .spyOn(CodeRepositoryService, "findOneBy")
      .mockResolvedValue(makeRepo() as never);
    jest
      .spyOn(LinkedPullRequestReader, "readState")
      .mockResolvedValue({ state: PullRequestState.Open });

    // Root query finds existing PR, but caller-scoped visibility query returns null.
    jest
      .spyOn(AIAgentTaskPullRequestService, "findOneBy")
      .mockResolvedValueOnce({
        id: PR_ROW_ID,
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        pullRequestNumber: 482,
        pullRequestState: PullRequestState.Open,
        carriedIncidentIds: [INCIDENT_ID.toString()],
      } as never)
      .mockResolvedValueOnce(null);

    const updateSpy: SpyInstance<
      typeof AIAgentTaskPullRequestService.updateOneById
    > = jest.spyOn(AIAgentTaskPullRequestService, "updateOneById");

    await expect(
      ExternalPullRequestWatch.watchPullRequest({
        projectId: PROJECT_ID,
        props: makeProps(),
        input: {
          pullRequestUrl: "https://github.com/acme/checkout/pull/482",
          serviceId: SERVICE_ID.toString(),
        },
        now: NOW,
      }),
    ).rejects.toThrow(NotFoundException);

    expect(updateSpy).not.toHaveBeenCalled();
  });

  test("getPullRequestVerdict reads strictly under caller RBAC and returns structured verdict without exposing raw baseline", async () => {
    const deployedAt: Date = new Date("2026-12-06T12:00:00.000Z");
    const checkedAt: Date = new Date("2026-12-07T15:00:00.000Z");

    jest
      .spyOn(CodeTaskAccess, "getReadableRepository")
      .mockResolvedValue(makeRepo());

    const findSpy: SpyInstance<typeof AIAgentTaskPullRequestService.findOneBy> =
      jest
        .spyOn(AIAgentTaskPullRequestService, "findOneBy")
        .mockResolvedValueOnce({
          id: PR_ROW_ID,
          projectId: PROJECT_ID,
          codeRepositoryId: REPO_ID,
          pullRequestNumber: 482,
          pullRequestUrl: URL.fromString(
            "https://github.com/acme/checkout/pull/482",
          ),
          pullRequestState: PullRequestState.Merged,
          mergeCommitSha: MERGE_SHA,
          mergedAt: new Date("2026-12-06T10:00:00.000Z"),
          deployedAt,
          deployedVersion: "v2.5.0",
          deployedCommitSha: MERGE_SHA,
          productionCheck: FixProductionCheck.Telemetry,
          productionStatus: FixProductionStatus.Verified,
          productionStatusAt: checkedAt,
          productionSummary:
            "No service-wide error, latency, exception, or SLO regression detected in the 27 hours since version v2.5.0 shipped this pull request.",
        } as never)
        .mockResolvedValueOnce({
          id: PR_ROW_ID,
          productionBaseline: {
            externalWatch: {
              registeredByExternalAgent: true,
              mode: ExternalPullRequestWatchMode.DeployGuardrail,
              productionCheck: FixProductionCheck.Telemetry,
              postVerdictComment: true,
              registeredAt: NOW.toISOString(),
            },
            verdictComment: {
              status: FixProductionStatus.Verified,
              commentId: 123,
              commentUrl:
                "https://github.com/acme/checkout/pull/482#issuecomment-123",
              posting: "Review",
              postedAt: checkedAt.toISOString(),
            },
          },
        } as never);

    const callerProps: DatabaseCommonInteractionProps = makeProps();
    const verdict: PullRequestProductionVerdictResult =
      await ExternalPullRequestWatch.getPullRequestVerdict({
        projectId: PROJECT_ID,
        props: callerProps,
        input: { pullRequestId: PR_ROW_ID.toString() },
      });

    // First query MUST use caller's props and NOT select server-only productionBaseline.
    const firstCall: {
      select: Record<string, unknown>;
      props: DatabaseCommonInteractionProps;
    } = findSpy.mock.calls[0]![0] as unknown as {
      select: Record<string, unknown>;
      props: DatabaseCommonInteractionProps;
    };
    expect(firstCall.props).toBe(callerProps);
    expect(firstCall.select["productionBaseline"]).toBeUndefined();

    // Repository readability must also be verified when looked up by pullRequestId.
    expect(CodeTaskAccess.getReadableRepository).toHaveBeenCalledWith({
      props: callerProps,
      projectId: PROJECT_ID,
      repositoryId: REPO_ID,
    });

    expect(verdict).toEqual({
      pullRequestId: PR_ROW_ID.toString(),
      codeRepositoryId: REPO_ID.toString(),
      pullRequestNumber: 482,
      pullRequestUrl: "https://github.com/acme/checkout/pull/482",
      pullRequestState: PullRequestState.Merged,
      status: "Verified",
      productionStatus: FixProductionStatus.Verified,
      productionCheck: FixProductionCheck.Telemetry,
      watchMode: ExternalPullRequestWatchMode.DeployGuardrail,
      productionSummary:
        "No service-wide error, latency, exception, or SLO regression detected in the 27 hours since version v2.5.0 shipped this pull request.",
      mergedAt: "2026-12-06T10:00:00.000Z",
      mergeCommitSha: MERGE_SHA,
      deployedAt: deployedAt.toISOString(),
      deployedVersion: "v2.5.0",
      deployedCommitSha: MERGE_SHA,
      productionCheckedAt: checkedAt.toISOString(),
      verdictCommentUrl:
        "https://github.com/acme/checkout/pull/482#issuecomment-123",
      isFinal: true,
    });
  });

  test("getPullRequestVerdict supports URL lookup and enforces repository access", async () => {
    jest
      .spyOn(CodeTaskAccess, "listReadableRepositories")
      .mockResolvedValue([]);

    await expect(
      ExternalPullRequestWatch.getPullRequestVerdict({
        projectId: PROJECT_ID,
        props: makeProps(),
        input: {
          pullRequestUrl: "https://github.com/acme/checkout/pull/482",
        },
      }),
    ).rejects.toThrow(NotFoundException);
  });
});

describe("FixProductionVerifier + FixPullRequestRead + FixRegressionFollowUp for externally registered PRs", () => {
  function makeVerifierRun(now: Date): VerifierRun {
    return {
      now,
      tokens: new Map<string, string | null>(),
      failedCompares: new Set<string>(),
    };
  }

  beforeEach(() => {
    FixProductionVerifier.forgetCompares();
    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "info").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("FixPullRequestRead.record transitions an Open external PR (no aiRunId) to Merged + AwaitingDeploy", async () => {
    const updateSpy: SpyInstance<
      typeof AIAgentTaskPullRequestService.updateOneById
    > = jest
      .spyOn(AIAgentTaskPullRequestService, "updateOneById")
      .mockResolvedValue(undefined as never);

    const openExternalPr: AIAgentTaskPullRequest = {
      id: PR_ROW_ID,
      projectId: PROJECT_ID,
      pullRequestNumber: 482,
      pullRequestState: PullRequestState.Open,
      productionCheck: FixProductionCheck.Performance,
      productionBaseline: {
        externalWatch: {
          registeredByExternalAgent: true,
          mode: ExternalPullRequestWatchMode.TargetCheck,
          productionCheck: FixProductionCheck.Performance,
          postVerdictComment: true,
          registeredAt: NOW.toISOString(),
          targetServiceId: SERVICE_ID.toString(),
          targetSpanName: "POST /checkout",
        },
      },
    } as unknown as AIAgentTaskPullRequest;

    await FixPullRequestRead.record({
      pullRequest: openExternalPr,
      state: PullRequestState.Merged,
      mergeCommitSha: MERGE_SHA,
      mergedAt: NOW,
      ci: null,
      label: "acme/checkout#482",
      taskTypeByRunId: new Map(),
    });

    expect(updateSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: PR_ROW_ID,
        data: expect.objectContaining({
          pullRequestState: PullRequestState.Merged,
          mergeCommitSha: MERGE_SHA,
          productionCheck: FixProductionCheck.Performance,
          productionStatus: FixProductionStatus.AwaitingDeploy,
        }),
      }),
    );
  });

  test("FixProductionVerifier verifies an externally registered Exception PR without aiRunId -> Verified + posts verdict comment", async () => {
    const mergedAt: Date = new Date("2026-12-05T10:00:00.000Z");
    const deployedAt: Date = new Date("2026-12-05T12:00:00.000Z");
    const checkNow: Date = new Date(deployedAt.getTime() + 30 * HOUR_MS);

    const updates: Array<JSONObject> = [];
    jest
      .spyOn(AIAgentTaskPullRequestService, "updateOneById")
      .mockImplementation((async (data: JSONObject) => {
        updates.push(data["data"] as JSONObject);
      }) as never);
    jest.spyOn(AIRunService, "findOneById").mockResolvedValue(null);
    jest.spyOn(TelemetryExceptionService, "findOneBy").mockResolvedValue({
      id: EXCEPTION_ID,
      _id: EXCEPTION_ID.toString(),
      projectId: PROJECT_ID,
      fingerprint: "fp-external-crash",
      primaryEntityId: SERVICE_ID,
      isResolved: false,
    } as never);
    jest
      .spyOn(TelemetryExceptionService, "getGroupFingerprintsOf")
      .mockResolvedValue(["fp-external-crash"]);
    const markExcSpy: SpyInstance<
      typeof TelemetryExceptionService.updateOneById
    > = jest
      .spyOn(TelemetryExceptionService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([
      {
        _id: "chg-1",
        time: deployedAt,
        primaryEntityId: SERVICE_ID,
        attributes: {
          "vcs.ref.head.revision": MERGE_SHA,
          "service.version": "3.1.0",
          "oneuptime.change.source": "api",
        },
      } as never,
    ]);
    jest
      .spyOn(FixProductionTelemetry, "reportsVersion")
      .mockResolvedValue(true);
    // 0 occurrences since deploy (release 3.1.0), 40 occurrences in the 7 days before merge -> Verified!
    jest
      .spyOn(ExceptionInstanceService, "countBy")
      .mockImplementation((async (data: { query: JSONObject }) => {
        if (data.query["release"] === "3.1.0") {
          return new PositiveNumber(0);
        }
        return new PositiveNumber(40);
      }) as never);
    jest
      .spyOn(FixProductionSideEffectGuard, "guardVerdict")
      .mockImplementation(async (input: SideEffectGuardInput) => {
        return input.verdict;
      });
    const followUpSpy: SpyInstance<
      typeof FixRegressionFollowUp.onVerdictSettled
    > = jest
      .spyOn(FixRegressionFollowUp, "onVerdictSettled")
      .mockResolvedValue({ comment: { posted: true, commentId: 777 } });

    const externalExceptionPr: AIAgentTaskPullRequest = {
      id: PR_ROW_ID,
      projectId: PROJECT_ID,
      codeRepositoryId: REPO_ID,
      pullRequestNumber: 482,
      pullRequestState: PullRequestState.Merged,
      mergeCommitSha: MERGE_SHA,
      mergedAt,
      productionCheck: FixProductionCheck.Exception,
      productionStatus: FixProductionStatus.AwaitingDeploy,
      productionStatusAt: mergedAt,
      repoOrganizationName: "acme",
      repoName: "checkout",
      productionBaseline: {
        externalWatch: {
          registeredByExternalAgent: true,
          mode: ExternalPullRequestWatchMode.TargetCheck,
          productionCheck: FixProductionCheck.Exception,
          postVerdictComment: true,
          registeredAt: mergedAt.toISOString(),
          targetExceptionId: EXCEPTION_ID.toString(),
          targetExceptionFingerprint: "fp-external-crash",
        },
      },
    } as unknown as AIAgentTaskPullRequest;

    await FixProductionVerifier.verifyFix(
      externalExceptionPr,
      makeVerifierRun(checkNow),
    );

    expect(updates).toHaveLength(1);
    expect(updates[0]!["productionStatus"]).toBe(FixProductionStatus.Verified);
    expect(updates[0]!["deployedVersion"]).toBe("3.1.0");
    expect(markExcSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: EXCEPTION_ID,
        data: expect.objectContaining({ isResolved: true }),
      }),
    );
    expect(followUpSpy).toHaveBeenCalledTimes(1);
  });

  test("FixProductionVerifier settles an externally registered Exception PR as Regressed when exception recurs after deploy", async () => {
    const mergedAt: Date = new Date("2026-12-05T10:00:00.000Z");
    const deployedAt: Date = new Date("2026-12-05T12:00:00.000Z");
    const checkNow: Date = new Date(deployedAt.getTime() + 2 * HOUR_MS);

    const updates: Array<JSONObject> = [];
    jest
      .spyOn(AIAgentTaskPullRequestService, "updateOneById")
      .mockImplementation((async (data: JSONObject) => {
        updates.push(data["data"] as JSONObject);
      }) as never);
    jest.spyOn(AIRunService, "findOneById").mockResolvedValue(null);
    jest.spyOn(TelemetryExceptionService, "findOneBy").mockResolvedValue({
      id: EXCEPTION_ID,
      _id: EXCEPTION_ID.toString(),
      projectId: PROJECT_ID,
      fingerprint: "fp-external-crash",
      primaryEntityId: SERVICE_ID,
      isResolved: true,
    } as never);
    jest
      .spyOn(TelemetryExceptionService, "getGroupFingerprintsOf")
      .mockResolvedValue(["fp-external-crash"]);
    const markExcSpy: SpyInstance<
      typeof TelemetryExceptionService.updateOneById
    > = jest
      .spyOn(TelemetryExceptionService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([
      {
        _id: "chg-2",
        time: deployedAt,
        primaryEntityId: SERVICE_ID,
        attributes: {
          "vcs.ref.head.revision": MERGE_SHA,
          "service.version": "3.1.1",
          "oneuptime.change.source": "api",
        },
      } as never,
    ]);
    jest
      .spyOn(FixProductionTelemetry, "reportsVersion")
      .mockResolvedValue(true);
    jest
      .spyOn(ExceptionInstanceService, "countBy")
      .mockImplementation((async (data: { query: JSONObject }) => {
        if (data.query["release"] === "3.1.1") {
          return new PositiveNumber(3);
        }
        return new PositiveNumber(40);
      }) as never);
    const followUpSpy: SpyInstance<
      typeof FixRegressionFollowUp.onVerdictSettled
    > = jest
      .spyOn(FixRegressionFollowUp, "onVerdictSettled")
      .mockResolvedValue({ comment: { posted: true, commentId: 778 } });

    const externalExceptionPr: AIAgentTaskPullRequest = {
      id: PR_ROW_ID,
      projectId: PROJECT_ID,
      codeRepositoryId: REPO_ID,
      pullRequestNumber: 483,
      pullRequestState: PullRequestState.Merged,
      mergeCommitSha: MERGE_SHA,
      mergedAt,
      productionCheck: FixProductionCheck.Exception,
      productionStatus: FixProductionStatus.AwaitingDeploy,
      productionStatusAt: mergedAt,
      repoOrganizationName: "acme",
      repoName: "checkout",
      productionBaseline: {
        externalWatch: {
          registeredByExternalAgent: true,
          mode: ExternalPullRequestWatchMode.TargetCheck,
          productionCheck: FixProductionCheck.Exception,
          postVerdictComment: true,
          registeredAt: mergedAt.toISOString(),
          targetExceptionFingerprint: "fp-external-crash",
        },
      },
    } as unknown as AIAgentTaskPullRequest;

    await FixProductionVerifier.verifyFix(
      externalExceptionPr,
      makeVerifierRun(checkNow),
    );

    expect(updates).toHaveLength(1);
    expect(updates[0]!["productionStatus"]).toBe(FixProductionStatus.Regressed);
    expect(markExcSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        id: EXCEPTION_ID,
        data: expect.objectContaining({ isResolved: false }),
      }),
    );
    expect(followUpSpy).toHaveBeenCalledTimes(1);
  });

  test("FixProductionVerifier verifies an externally registered Performance PR without aiRunId", async () => {
    const mergedAt: Date = new Date("2026-12-05T10:00:00.000Z");
    const deployedAt: Date = new Date("2026-12-05T12:00:00.000Z");
    const checkNow: Date = new Date(deployedAt.getTime() + 26 * HOUR_MS);

    const updates: Array<JSONObject> = [];
    jest
      .spyOn(AIAgentTaskPullRequestService, "updateOneById")
      .mockImplementation((async (data: JSONObject) => {
        updates.push(data["data"] as JSONObject);
      }) as never);
    jest.spyOn(AIRunService, "findOneById").mockResolvedValue(null);
    jest
      .spyOn(ServiceService, "findOneBy")
      .mockResolvedValue({ id: SERVICE_ID, name: "checkout" } as never);
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([
      {
        _id: "chg-perf",
        time: deployedAt,
        primaryEntityId: SERVICE_ID,
        attributes: {
          "vcs.ref.head.revision": MERGE_SHA,
          "service.version": "3.2.0",
          "oneuptime.change.source": "api",
        },
      } as never,
    ]);
    jest
      .spyOn(FixProductionTelemetry, "reportsVersion")
      .mockResolvedValue(true);
    jest
      .spyOn(FixProductionTelemetry, "measureLatency")
      .mockImplementation(async (data: { version?: string | undefined }) => {
        if (data.version === "3.2.0") {
          return { spanCount: 400, p99Ms: 180 };
        }
        return { spanCount: 1000, p99Ms: 850 };
      });
    jest
      .spyOn(FixProductionSideEffectGuard, "guardVerdict")
      .mockImplementation(async (input: SideEffectGuardInput) => {
        return input.verdict;
      });
    const followUpSpy: SpyInstance<
      typeof FixRegressionFollowUp.onVerdictSettled
    > = jest
      .spyOn(FixRegressionFollowUp, "onVerdictSettled")
      .mockResolvedValue({ comment: { posted: true, commentId: 779 } });

    const perfPr: AIAgentTaskPullRequest = {
      id: PR_ROW_ID,
      projectId: PROJECT_ID,
      codeRepositoryId: REPO_ID,
      pullRequestNumber: 484,
      pullRequestState: PullRequestState.Merged,
      mergeCommitSha: MERGE_SHA,
      mergedAt,
      productionCheck: FixProductionCheck.Performance,
      productionStatus: FixProductionStatus.AwaitingDeploy,
      productionStatusAt: mergedAt,
      repoOrganizationName: "acme",
      repoName: "checkout",
      productionBaseline: {
        externalWatch: {
          registeredByExternalAgent: true,
          mode: ExternalPullRequestWatchMode.TargetCheck,
          productionCheck: FixProductionCheck.Performance,
          postVerdictComment: true,
          registeredAt: mergedAt.toISOString(),
          targetServiceId: SERVICE_ID.toString(),
          targetSpanName: "POST /checkout",
        },
      },
    } as unknown as AIAgentTaskPullRequest;

    await FixProductionVerifier.verifyFix(perfPr, makeVerifierRun(checkNow));

    // Baseline saved (preserving externalWatch) + settled Verified!
    expect(perfPr.productionBaseline?.externalWatch?.targetSpanName).toBe(
      "POST /checkout",
    );
    expect(perfPr.productionBaseline?.performance?.p99Ms).toBe(850);
    expect(perfPr.productionStatus).toBe(FixProductionStatus.Verified);
    expect(followUpSpy).toHaveBeenCalledTimes(1);
  });

  test("FixProductionVerifier verifies an externally registered DeployGuardrail PR -> Watching, Verified, and Regressed", async () => {
    const mergedAt: Date = new Date("2026-12-05T10:00:00.000Z");
    const deployedAt: Date = new Date("2026-12-05T12:00:00.000Z");

    const updates: Array<JSONObject> = [];
    jest
      .spyOn(AIAgentTaskPullRequestService, "updateOneById")
      .mockImplementation((async (data: JSONObject) => {
        updates.push(data["data"] as JSONObject);
      }) as never);
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([
      {
        _id: "chg-guard",
        time: deployedAt,
        primaryEntityId: SERVICE_ID,
        attributes: {
          "vcs.ref.head.revision": MERGE_SHA,
          "service.version": "4.0.0",
          "oneuptime.change.source": "api",
        },
      } as never,
    ]);
    const followUpSpy: SpyInstance<
      typeof FixRegressionFollowUp.onVerdictSettled
    > = jest
      .spyOn(FixRegressionFollowUp, "onVerdictSettled")
      .mockResolvedValue({ comment: { posted: true, commentId: 888 } });

    const makeGuardrailPr: () => AIAgentTaskPullRequest = () => {
      return {
        id: PR_ROW_ID,
        projectId: PROJECT_ID,
        codeRepositoryId: REPO_ID,
        pullRequestNumber: 501,
        pullRequestState: PullRequestState.Merged,
        mergeCommitSha: MERGE_SHA,
        mergedAt,
        productionCheck: FixProductionCheck.Telemetry,
        productionStatus: FixProductionStatus.AwaitingDeploy,
        productionStatusAt: mergedAt,
        repoOrganizationName: "acme",
        repoName: "checkout",
        productionBaseline: {
          externalWatch: {
            registeredByExternalAgent: true,
            mode: ExternalPullRequestWatchMode.DeployGuardrail,
            productionCheck: FixProductionCheck.Telemetry,
            postVerdictComment: true,
            registeredAt: mergedAt.toISOString(),
            targetServiceId: SERVICE_ID.toString(),
            guardrailWatchHours: 4,
          },
        },
      } as unknown as AIAgentTaskPullRequest;
    };

    // Case 1: 1 hour after deploy, guardrail clean -> Watching (no verdict comment yet).
    const guardSpy: SpyInstance<
      typeof FixProductionSideEffectGuard.guardVerdict
    > = jest
      .spyOn(FixProductionSideEffectGuard, "guardVerdict")
      .mockImplementation(async (input: SideEffectGuardInput) => {
        return input.verdict;
      });

    const pr1: AIAgentTaskPullRequest = makeGuardrailPr();
    await FixProductionVerifier.verifyFix(
      pr1,
      makeVerifierRun(new Date(deployedAt.getTime() + HOUR_MS)),
    );
    expect(updates[0]!["productionStatus"]).toBe(FixProductionStatus.Watching);
    expect(followUpSpy).not.toHaveBeenCalled();

    // Case 2: 5 hours after deploy (>= 4h watch window), guardrail clean -> Verified + posts comment!
    await FixProductionVerifier.verifyFix(
      pr1,
      makeVerifierRun(new Date(deployedAt.getTime() + 5 * HOUR_MS)),
    );
    expect(updates[1]!["productionStatus"]).toBe(FixProductionStatus.Verified);
    expect(followUpSpy).toHaveBeenCalledTimes(1);

    // Case 3: Early regression caught during watch window (1 hour after deploy) -> Regressed immediately!
    guardSpy.mockResolvedValueOnce({
      status: FixProductionStatus.Regressed,
      summary:
        "Regressed due to collateral side effects after version 4.0.0 shipped the fix: span error rate jumped 0.2% → 8.5%.",
      sideEffectRegressed: true,
      sideEffectReasons: ["span error rate jumped 0.2% → 8.5%"],
    });

    const pr2: AIAgentTaskPullRequest = makeGuardrailPr();
    await FixProductionVerifier.verifyFix(
      pr2,
      makeVerifierRun(new Date(deployedAt.getTime() + HOUR_MS)),
    );
    expect(updates[2]!["productionStatus"]).toBe(FixProductionStatus.Regressed);
    expect(String(updates[2]!["productionSummary"])).toContain(
      "collateral side effects",
    );
    expect(followUpSpy).toHaveBeenCalledTimes(2);
  });

  test("FixProductionVerifier.saveBaseline preserves externalWatch metadata", async () => {
    const updateSpy: SpyInstance<
      typeof AIAgentTaskPullRequestService.updateOneById
    > = jest
      .spyOn(AIAgentTaskPullRequestService, "updateOneById")
      .mockResolvedValue(undefined as never);

    const fix: AIAgentTaskPullRequest = {
      id: PR_ROW_ID,
      projectId: PROJECT_ID,
      productionBaseline: {
        externalWatch: {
          registeredByExternalAgent: true,
          mode: ExternalPullRequestWatchMode.TargetCheck,
          productionCheck: FixProductionCheck.Performance,
          postVerdictComment: true,
          registeredAt: NOW.toISOString(),
          targetServiceId: SERVICE_ID.toString(),
          targetSpanName: "GET /cart",
        },
      },
    } as unknown as AIAgentTaskPullRequest;

    await FixProductionVerifier.saveBaseline(fix, {
      performance: {
        serviceId: SERVICE_ID.toString(),
        spanName: "GET /cart",
        spanCount: 500,
        p99Ms: 920,
        from: "2026-11-30T00:00:00.000Z",
        to: "2026-12-07T00:00:00.000Z",
      },
    });

    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(fix.productionBaseline?.externalWatch?.targetSpanName).toBe(
      "GET /cart",
    );
    expect(fix.productionBaseline?.performance?.p99Ms).toBe(920);
  });

  test("FixRegressionFollowUp respects postVerdictComment=false and skips auto Round-2 on external PRs", async () => {
    const externalPr: AIAgentTaskPullRequest = {
      id: PR_ROW_ID,
      projectId: PROJECT_ID,
      codeRepositoryId: REPO_ID,
      pullRequestNumber: 482,
      pullRequestState: PullRequestState.Merged,
      productionCheck: FixProductionCheck.Exception,
      productionBaseline: {
        externalWatch: {
          registeredByExternalAgent: true,
          mode: ExternalPullRequestWatchMode.TargetCheck,
          productionCheck: FixProductionCheck.Exception,
          postVerdictComment: false,
          registeredAt: NOW.toISOString(),
        },
      },
    } as unknown as AIAgentTaskPullRequest;

    const commentResult: Awaited<
      ReturnType<typeof FixRegressionFollowUp.postProductionVerdictComment>
    > = await FixRegressionFollowUp.postProductionVerdictComment({
      fix: externalPr,
      verdict: {
        status: FixProductionStatus.Verified,
        summary: "Verified cleanly.",
      },
      now: NOW,
    });
    expect(commentResult.posted).toBe(false);
    expect(commentResult.skippedReason).toContain("disabled");

    const round2Result: Awaited<
      ReturnType<typeof FixRegressionFollowUp.triggerAutomaticRound2Fix>
    > = await FixRegressionFollowUp.triggerAutomaticRound2Fix({
      fix: externalPr,
      verdict: {
        status: FixProductionStatus.Regressed,
        summary: "Exception recurred.",
      },
      now: NOW,
    });
    expect(round2Result.enqueued).toBe(false);
    expect(round2Result.outcome).toBe(FixRegressionFollowUpOutcome.NotOptedIn);
  });
});
