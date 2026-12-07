/*
 * Integration tests for the Reproduce-before-Fixing (Red-to-Green) workflow
 * across FixExceptionTaskHandler, FixFromIncidentTaskHandler, and
 * FixPerformanceTaskHandler (plus negative controls for recipes that must NOT
 * opt in, such as WriteRegressionTestTaskHandler and
 * ImproveInstrumentationTaskHandler).
 */

import { afterEach, describe, expect, test } from "@jest/globals";
import FixExceptionTaskHandler from "../../TaskHandlers/FixExceptionTaskHandler";
import FixFromIncidentTaskHandler from "../../TaskHandlers/FixFromIncidentTaskHandler";
import FixPerformanceTaskHandler from "../../TaskHandlers/FixPerformanceTaskHandler";
import ImproveInstrumentationTaskHandler from "../../TaskHandlers/ImproveInstrumentationTaskHandler";
import WriteRegressionTestTaskHandler from "../../TaskHandlers/WriteRegressionTestTaskHandler";
import {
  BaseTaskHandler,
  TaskContext,
} from "../../TaskHandlers/TaskHandlerInterface";
import BackendAPI, {
  CodeRepositoryInfo,
  ExceptionDetails,
  OpenPullRequestOptions,
  RecordPullRequestOptions,
  SubjectTaskDetails,
} from "../../Utils/BackendAPI";
import BuildVerification from "../../Utils/BuildVerification";
import GlobalRunnerMode from "../../Utils/GlobalRunnerMode";
import PullRequestCreator, {
  PullRequestOptions,
  PullRequestResult,
} from "../../Utils/PullRequestCreator";
import RepositoryManager, { CloneResult } from "../../Utils/RepositoryManager";
import TaskLogger from "../../Utils/TaskLogger";
import WorkspaceManager, { WorkspaceInfo } from "../../Utils/WorkspaceManager";
import { CodeAgentFactory } from "../../CodeAgents/Index";
import {
  CodeAgent,
  CodeAgentResult,
  CodeAgentTask,
} from "../../CodeAgents/CodeAgentInterface";
import FixReproductionStatus, {
  FixReproductionEvidence,
} from "Common/Types/AI/FixReproductionStatus";
import FixVerificationStatus from "Common/Types/AI/FixVerificationStatus";
import ObjectID from "Common/Types/ObjectID";

const REPOSITORY: CodeRepositoryInfo = {
  id: "6650f0b1-a1b2-4c3d-8e5f-607180000001",
  name: "checkout",
  repositoryHostedAt: "GitHub",
  organizationName: "acme",
  repositoryName: "checkout",
  mainBranchName: "main",
  setupCommand: null,
  buildCommand: null,
  testCommand: null,
  servicePathInRepository: null,
  gitHubAppInstallationId: "installation-id",
};

const EXCEPTION_DETAILS: ExceptionDetails = {
  exception: {
    id: "exception-id",
    message: "TypeError: Cannot read properties of undefined (reading 'price')",
    stackTrace: "    at total (/app/src/cart/total.ts:12:5)",
    exceptionType: "TypeError",
    fingerprint: "fingerprint",
  },
  service: { id: "service-id", name: "cart-api", description: "" },
};

function subjectDetails(
  subjectType: "incident" | "trace",
  isPrivate: boolean = false,
): SubjectTaskDetails {
  return {
    subjectType,
    subjectTitle:
      subjectType === "trace"
        ? "N+1 queries in GET /checkout"
        : "Checkout 500 spike after deploy",
    analysisMarkdown:
      subjectType === "trace"
        ? "## Finding\nRepeated SELECT per cart item."
        : "## Root Cause\nMissing null check on discount object.",
    serviceName: "cart-api",
    subjectIsPrivate: isPrivate,
    repositories: [REPOSITORY],
    resolutionError: null,
    traceId:
      subjectType === "trace" ? "4bf92f3577b34da6a3ce929d0e0e4736" : null,
    performanceFindings: [],
    spanSummaries: [],
  };
}

const VERIFIED_REPRO: FixReproductionEvidence = {
  status: FixReproductionStatus.VerifiedRedToGreen,
  reproductionTestFile: "tests/cart.test.ts",
  reproductionCommand: "npx jest tests/cart.test.ts",
  redPhase: {
    confirmed: true,
    exitCode: 1,
    summary: "FAIL tests/cart.test.ts\nTypeError: cannot read price",
    observedAt: "2026-12-07T15:00:00.000Z",
    ranOnBaseCode: true,
  },
  greenPhase: {
    confirmed: true,
    exitCode: 0,
    summary: "PASS tests/cart.test.ts",
    observedAt: "2026-12-07T15:01:00.000Z",
  },
  testWeakeningCheck: {
    passed: true,
    findings: [],
    summary: "Passed",
  },
};

interface RunCapture {
  taskHandedToAgent: CodeAgentTask;
  prBody: string;
  recordedOptions?: RecordPullRequestOptions | undefined;
  openedOptions?: OpenPullRequestOptions | undefined;
}

async function runHandler(data: {
  handler: BaseTaskHandler;
  details?: SubjectTaskDetails | undefined;
  isGlobalRunner?: boolean | undefined;
  serverOpensPr?: boolean | undefined;
  agentResult?: Partial<CodeAgentResult> | undefined;
}): Promise<RunCapture> {
  GlobalRunnerMode.setFromServer(data.isGlobalRunner === true);

  const executeTask: jest.Mock = jest.fn().mockResolvedValue({
    success: true,
    filesModified: ["src/cart.ts", "tests/cart.test.ts"],
    summary: "Fixed the defect and added a reproduction test.",
    logs: [],
    exitCode: 0,
    ...(data.agentResult || {}),
  } as CodeAgentResult);

  jest.spyOn(CodeAgentFactory, "createDefaultAgent").mockReturnValue({
    name: "InHouse",
    initialize: jest.fn().mockResolvedValue(undefined),
    executeTask,
    onProgress: jest.fn(),
    isAvailable: jest.fn().mockResolvedValue(true),
    abort: jest.fn().mockResolvedValue(undefined),
    cleanup: jest.fn().mockResolvedValue(undefined),
  } as unknown as CodeAgent);

  jest.spyOn(WorkspaceManager, "createWorkspace").mockResolvedValue({
    workspacePath: "/tmp/oneuptime-repro-handler-test",
    taskId: "task-id",
    createdAt: new Date(0),
  } as WorkspaceInfo);
  jest.spyOn(WorkspaceManager, "deleteWorkspace").mockResolvedValue(undefined);
  jest.spyOn(RepositoryManager.prototype, "cloneRepository").mockResolvedValue({
    workingDirectory: "/tmp/oneuptime-repro-handler-test",
    repositoryPath: "/tmp/oneuptime-repro-handler-test/checkout",
    baseBranch: "main",
  } as CloneResult);
  jest
    .spyOn(RepositoryManager.prototype, "createBranch")
    .mockResolvedValue(undefined);
  jest
    .spyOn(RepositoryManager.prototype, "addPaths")
    .mockResolvedValue(undefined);
  jest
    .spyOn(RepositoryManager.prototype, "commitChanges")
    .mockResolvedValue(undefined);
  jest
    .spyOn(RepositoryManager.prototype, "pushBranch")
    .mockResolvedValue(undefined);
  jest.spyOn(BuildVerification, "verifyWithRepairs").mockResolvedValue({
    status: FixVerificationStatus.Skipped,
    summary: "No separate verification pass ran.",
    repairAttemptsUsed: 0,
    repairSummaries: [],
    repairPaths: [],
  });

  const createPullRequest: jest.Mock = jest.fn().mockResolvedValue({
    id: 101,
    number: 7,
    url: "https://api.github.com/repos/acme/checkout/pulls/7",
    htmlUrl: "https://github.com/acme/checkout/pull/7",
    state: "open",
    title: "fix",
  } as PullRequestResult);
  jest
    .spyOn(PullRequestCreator.prototype, "createPullRequest")
    .mockImplementation(createPullRequest as never);

  const openPullRequestMock: jest.Mock = jest.fn().mockResolvedValue({
    id: 101,
    number: 7,
    htmlUrl: "https://github.com/acme/checkout/pull/7",
    title: "fix",
    isNew: true,
  });
  const recordPullRequestMock: jest.Mock = jest
    .fn()
    .mockResolvedValue({ success: true, pullRequestId: "pr-row-1" });

  const backendAPI: BackendAPI = {
    getExceptionDetails: jest.fn().mockResolvedValue(EXCEPTION_DETAILS),
    getCodeRepositories: jest.fn().mockResolvedValue([REPOSITORY]),
    getSubjectTaskDetails: jest
      .fn()
      .mockResolvedValue(data.details || subjectDetails("incident")),
    getRepositoryToken: jest.fn().mockResolvedValue({
      token: "ghs_test_token",
      expiresAt: new Date(Date.now() + 3600_000),
      repositoryUrl: "https://github.com/acme/checkout.git",
      organizationName: "acme",
      repositoryName: "checkout",
      ...(data.serverOpensPr ? { opensPullRequestOnServer: true } : {}),
    }),
    openPullRequest: openPullRequestMock,
    recordPullRequest: recordPullRequestMock,
  } as unknown as BackendAPI;

  const context: TaskContext = {
    taskId: ObjectID.generate(),
    projectId: ObjectID.generate(),
    taskType: data.handler.taskType,
    exceptionId: "exception-id",
    logger: {
      info: jest.fn().mockResolvedValue(undefined),
      debug: jest.fn().mockResolvedValue(undefined),
      warning: jest.fn().mockResolvedValue(undefined),
      error: jest.fn().mockResolvedValue(undefined),
      flush: jest.fn().mockResolvedValue(undefined),
      logProcessOutput: jest.fn(),
    } as unknown as TaskLogger,
    backendAPI,
    startedAt: new Date(0),
  };

  await data.handler.execute(context);

  const taskHandedToAgent: CodeAgentTask = executeTask.mock
    .calls[0]![0] as CodeAgentTask;
  const openedOptions: OpenPullRequestOptions | undefined = openPullRequestMock
    .mock.calls[0]?.[0] as OpenPullRequestOptions | undefined;
  const recordedOptions: RecordPullRequestOptions | undefined =
    recordPullRequestMock.mock.calls[0]?.[0] as
      | RecordPullRequestOptions
      | undefined;
  const prBody: string = data.serverOpensPr
    ? openedOptions?.body || ""
    : (createPullRequest.mock.calls[0]?.[0] as PullRequestOptions)?.body || "";

  return {
    taskHandedToAgent,
    prBody,
    recordedOptions,
    openedOptions,
  };
}

afterEach(() => {
  GlobalRunnerMode.setFromServer(false);
  jest.restoreAllMocks();
});

const FIX_RECIPES: Array<{
  name: string;
  build: () => BaseTaskHandler;
  details?: SubjectTaskDetails;
}> = [
  {
    name: "FixExceptionTaskHandler",
    build: () => {
      return new FixExceptionTaskHandler();
    },
  },
  {
    name: "FixFromIncidentTaskHandler",
    build: () => {
      return new FixFromIncidentTaskHandler();
    },
    details: subjectDetails("incident"),
  },
  {
    name: "FixPerformanceTaskHandler",
    build: () => {
      return new FixPerformanceTaskHandler();
    },
    details: subjectDetails("trace"),
  },
];

describe.each(FIX_RECIPES)(
  "$name Red-to-Green reproduction workflow",
  (recipe: {
    name: string;
    build: () => BaseTaskHandler;
    details?: SubjectTaskDetails;
  }) => {
    test("injects Red-to-Green prompt instructions, enables agent tracking, renders PR section, and records VerifiedRedToGreen evidence", async () => {
      const captured: RunCapture = await runHandler({
        handler: recipe.build(),
        details: recipe.details,
        isGlobalRunner: false,
        serverOpensPr: true,
        agentResult: {
          reproductionEvidence: VERIFIED_REPRO,
        },
      });

      expect(captured.taskHandedToAgent.reproduceBeforeFixing).toBe(true);
      expect(captured.taskHandedToAgent.prompt).toContain(
        "## Reproduce before fixing (Red → Green)",
      );
      expect(captured.prBody).toContain(
        "## ✅ Reproduction verification (Red → Green)",
      );
      expect(captured.prBody).toContain("`VerifiedRedToGreen`");
      expect(captured.prBody).toContain("`tests/cart.test.ts`");
      expect(captured.openedOptions?.reproductionEvidence).toEqual(
        VERIFIED_REPRO,
      );
    });

    test("forwards reproductionEvidence on runner-opened recordPullRequest too", async () => {
      const captured: RunCapture = await runHandler({
        handler: recipe.build(),
        details: recipe.details,
        isGlobalRunner: false,
        serverOpensPr: false,
        agentResult: {
          reproductionEvidence: VERIFIED_REPRO,
        },
      });

      expect(captured.recordedOptions?.reproductionEvidence).toEqual(
        VERIFIED_REPRO,
      );
    });

    test("gracefully marks Skipped and omits Red-to-Green shell instructions on an un-sandboxed Global Runner", async () => {
      const captured: RunCapture = await runHandler({
        handler: recipe.build(),
        details: recipe.details,
        isGlobalRunner: true,
        serverOpensPr: true,
      });

      expect(captured.taskHandedToAgent.reproduceBeforeFixing).toBeUndefined();
      expect(captured.taskHandedToAgent.prompt).not.toContain(
        "## Reproduce before fixing (Red → Green)",
      );
      expect(captured.prBody).toContain(
        "## ℹ️ Reproduction verification (Skipped)",
      );
      expect(captured.prBody).toContain("`Skipped`");
      expect(captured.openedOptions?.reproductionEvidence?.status).toBe(
        FixReproductionStatus.Skipped,
      );
    });

    test("renders NotReproduced cleanly when agent could not reproduce locally", async () => {
      const notReproduced: FixReproductionEvidence = {
        status: FixReproductionStatus.NotReproduced,
        reason: "Requires live payment provider sandbox unavailable offline.",
      };

      const captured: RunCapture = await runHandler({
        handler: recipe.build(),
        details: recipe.details,
        isGlobalRunner: false,
        serverOpensPr: true,
        agentResult: {
          reproductionEvidence: notReproduced,
        },
      });

      expect(captured.prBody).toContain(
        "## ⚠️ Reproduction verification (Not reproduced)",
      );
      expect(captured.prBody).toContain("`NotReproduced`");
      expect(captured.prBody).toContain("live payment provider sandbox");
      expect(captured.openedOptions?.reproductionEvidence).toEqual(
        notReproduced,
      );
    });
  },
);

describe("privacy and opt-out boundaries", () => {
  test("private incident fix omits raw stdout/stderr excerpts and never leaks 'incident' or 'alert' in reproduction PR section", async () => {
    const captured: RunCapture = await runHandler({
      handler: new FixFromIncidentTaskHandler(),
      details: subjectDetails("incident", true),
      isGlobalRunner: false,
      serverOpensPr: true,
      agentResult: {
        reproductionEvidence: {
          ...VERIFIED_REPRO,
          redPhase: {
            confirmed: true,
            exitCode: 1,
            summary: "Acme Bank secret customer outage stack trace",
            ranOnBaseCode: true,
          },
        },
      },
    });

    expect(captured.prBody).toContain("`VerifiedRedToGreen`");
    expect(captured.prBody).not.toContain("Acme Bank");
    expect(captured.prBody.toLowerCase()).not.toContain("incident");
    expect(captured.prBody.toLowerCase()).not.toContain("alert");
  });

  test("WriteRegressionTestTaskHandler and ImproveInstrumentationTaskHandler do NOT enable Red-to-Green reproduction", async () => {
    const regressionCapture: RunCapture = await runHandler({
      handler: new WriteRegressionTestTaskHandler(),
      isGlobalRunner: false,
      serverOpensPr: true,
    });
    expect(
      regressionCapture.taskHandedToAgent.reproduceBeforeFixing,
    ).toBeUndefined();
    expect(regressionCapture.taskHandedToAgent.prompt).not.toContain(
      "## Reproduce before fixing (Red → Green)",
    );
    expect(regressionCapture.prBody).not.toContain("Reproduction verification");
    expect(
      regressionCapture.openedOptions?.reproductionEvidence,
    ).toBeUndefined();

    const instrumentationCapture: RunCapture = await runHandler({
      handler: new ImproveInstrumentationTaskHandler(),
      details: subjectDetails("incident"),
      isGlobalRunner: false,
      serverOpensPr: true,
    });
    expect(
      instrumentationCapture.taskHandedToAgent.reproduceBeforeFixing,
    ).toBeUndefined();
    expect(instrumentationCapture.taskHandedToAgent.prompt).not.toContain(
      "## Reproduce before fixing (Red → Green)",
    );
    expect(instrumentationCapture.prBody).not.toContain(
      "Reproduction verification",
    );
    expect(
      instrumentationCapture.openedOptions?.reproductionEvidence,
    ).toBeUndefined();
  });
});
