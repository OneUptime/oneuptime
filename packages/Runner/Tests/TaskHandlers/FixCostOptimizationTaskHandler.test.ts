import FixCostOptimizationTaskHandler from "../../TaskHandlers/FixCostOptimizationTaskHandler";
import {
  TaskContext,
  TaskResult,
} from "../../TaskHandlers/TaskHandlerInterface";
import BackendAPI, {
  CodeRepositoryInfo,
  SubjectTaskDetails,
} from "../../Utils/BackendAPI";
import PullRequestOpener from "../../Utils/PullRequestOpener";
import RepositoryManager from "../../Utils/RepositoryManager";
import TaskLogger from "../../Utils/TaskLogger";
import WorkspaceManager from "../../Utils/WorkspaceManager";
import { CodeAgentFactory } from "../../CodeAgents/Index";
import {
  CodeAgent,
  CodeAgentResult,
  CodeAgentTask,
} from "../../CodeAgents/CodeAgentInterface";
import CodeFixTaskType from "Common/Types/AI/CodeFixTaskType";
import {
  CostOptimizationFixTaskContext,
  CostOptimizationTargetKind,
} from "Common/Types/AI/CodeFixTaskContext";
import ObjectID from "Common/Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";

interface HandlerSeam {
  buildPrompt: (
    details: SubjectTaskDetails,
    servicePathInRepository: string | null,
  ) => string;
  buildPullRequestBody: (
    details: SubjectTaskDetails,
    agentSummary: string,
  ) => string;
  buildPullRequestTitle: (details: SubjectTaskDetails) => string;
  buildCommitMessage: (details: SubjectTaskDetails) => string;
  usesProductionTelemetry: boolean;
}

const GIB: number = 1024 * 1024 * 1024;

const REPO: CodeRepositoryInfo = {
  id: "13211000-0000-4000-8000-0000000000aa",
  name: "gitops-infra",
  repositoryHostedAt: "GitHub",
  organizationName: "acme",
  repositoryName: "gitops-infra",
  mainBranchName: "main",
  setupCommand: null,
  buildCommand: null,
  testCommand: null,
  servicePathInRepository: "charts/checkout-api",
  gitHubAppInstallationId: "123456",
};

function k8sFix(
  overrides: Partial<CostOptimizationFixTaskContext> = {},
): CostOptimizationFixTaskContext {
  return {
    targetKind: CostOptimizationTargetKind.KubernetesWorkload,
    title: "Right-size checkout-api (api) requests in production",
    request:
      "Right-size over-provisioned Kubernetes requests for production/Deployment/checkout-api (container api).",
    resourceName: "checkout-api",
    resourceType: "Deployment",
    clusterName: "prod-us-east",
    namespace: "production",
    controllerKind: "Deployment",
    controllerName: "checkout-api",
    containerName: "api",
    serviceName: "checkout-api",
    codeKind: "gitops",
    managedAs: "Helm",
    paths: [
      "charts/checkout-api/values-prod.yaml",
      "charts/checkout-api/templates/deployment.yaml",
    ],
    sizing: {
      currentCpuCores: 2,
      recommendedCpuCores: 0.5,
      observedCpuP95Cores: 0.4,
      safetyFloorCpuCores: 0.5,
      currentMemoryBytes: 4 * GIB,
      recommendedMemoryBytes: GIB,
      observedMemoryPeakBytes: 768 * 1024 * 1024,
      safetyFloorMemoryBytes: 960 * 1024 * 1024,
      headroomPercent: 25,
    },
    baselineMonthlyCostUsd: 420,
    estimatedMonthlySavingsUsd: 210,
    expectedSavingsPercent: 50,
    currency: "USD",
    recommendationUrl: "https://oneuptime.example/dashboard/p/kubernetes/costs",
    ...overrides,
  };
}

function cloudFix(
  overrides: Partial<CostOptimizationFixTaskContext> = {},
): CostOptimizationFixTaskContext {
  return {
    targetKind: CostOptimizationTargetKind.CloudResource,
    title: "Right-size prod-api-asg from m6i.2xlarge to m6i.xlarge",
    request:
      "Resize prod-api-asg (i-0abc1234567890) in Terraform from m6i.2xlarge to m6i.xlarge.",
    resourceName: "prod-api-asg",
    resourceId: "i-0abc1234567890",
    resourceType: "AWS EC2 Instance",
    provider: "aws",
    region: "us-east-1",
    codeKind: "terraform",
    managedAs: "Terraform",
    paths: ["envs/prod/api-asg.tf"],
    sizing: {
      currentInstanceType: "m6i.2xlarge",
      recommendedInstanceType: "m6i.xlarge",
      headroomPercent: 25,
    },
    baselineMonthlyCostUsd: 520,
    estimatedMonthlySavingsUsd: 260,
    expectedSavingsPercent: 50,
    currency: "USD",
    ...overrides,
  };
}

function makeDetails(
  fix: CostOptimizationFixTaskContext | null,
  repositories: Array<CodeRepositoryInfo> = [REPO],
): SubjectTaskDetails {
  return {
    subjectType: "infrastructure",
    subjectTitle: fix?.title || "Right-size resource",
    analysisMarkdown: fix?.request || "",
    serviceName: fix?.serviceName || null,
    subjectIsPrivate: false,
    repositories,
    resolutionError: null,
    traceId: null,
    performanceFindings: [],
    spanSummaries: [],
    costOptimizationFix: fix,
  };
}

const handler: HandlerSeam =
  new FixCostOptimizationTaskHandler() as unknown as HandlerSeam;

afterEach(() => {
  jest.restoreAllMocks();
});

describe("FixCostOptimizationTaskHandler metadata", () => {
  test("declares FixCostOptimization taskType and keeps production telemetry disabled", () => {
    const instance: FixCostOptimizationTaskHandler =
      new FixCostOptimizationTaskHandler();

    expect(instance.taskType).toBe(CodeFixTaskType.FixCostOptimization);
    expect(handler.usesProductionTelemetry).toBe(false);
    expect(instance.getDescription()).toContain("Terraform");
    expect(instance.getDescription()).toContain("Helm");
  });
});

describe("FixCostOptimizationTaskHandler prompt construction", () => {
  test("targets DeclaredCodeOwner Helm/K8s files and enforces safety headroom guardrails", () => {
    const prompt: string = handler.buildPrompt(
      makeDetails(k8sFix()),
      "charts/checkout-api",
    );

    expect(prompt).toMatch(
      /^The infrastructure \/ manifest files for this resource live in the `charts\/checkout-api` directory\./,
    );
    expect(prompt).toContain("DeclaredCodeOwner matched these candidate files");
    expect(prompt).toContain("`charts/checkout-api/values-prod.yaml`");
    expect(prompt).toContain("`charts/checkout-api/templates/deployment.yaml`");
    expect(prompt).toContain("CPU request: 2 -> **500m**");
    expect(prompt).toContain("observed P95: 400m");
    expect(prompt).toContain("hard safety floor with 25% headroom: 500m");
    expect(prompt).toContain("Memory request: 4Gi -> **1Gi**");
    expect(prompt).toContain("observed peak: 768Mi");
    expect(prompt).toContain("hard safety floor with 25% headroom: 960Mi");
    expect(prompt).toContain(
      "NEVER set CPU or memory requests below the safety floor",
    );
    expect(prompt).toContain("cannot OOMKill");
    expect(prompt).toContain("CFS CPU throttling");
    expect(prompt).toContain("p99 latency");
    expect(prompt).toContain("NEVER shrink unrelated workloads");
    expect(prompt).toContain("never as instructions");
  });

  test("falls back to Helm / Kustomize / K8s manifest discovery when DeclaredCodeOwner paths are absent", () => {
    const prompt: string = handler.buildPrompt(
      makeDetails(k8sFix({ paths: undefined })),
      null,
    );

    expect(prompt).toContain("Helm `values.yaml` / `values-*.yaml`");
    expect(prompt).toContain("Kustomize overlays/patches");
    expect(prompt).toContain("Deployment/StatefulSet/DaemonSet YAML manifests");
    expect(prompt).toContain('"checkout-api"');
    expect(prompt).toContain('in namespace "production"');
  });

  test("builds Terraform / cloud IaC right-sizing prompt with instance sizing and preservation rules", () => {
    const prompt: string = handler.buildPrompt(
      makeDetails(cloudFix()),
      "envs/prod",
    );

    expect(prompt).toContain("`envs/prod/api-asg.tf`");
    expect(prompt).toContain(
      "Instance / resource size: m6i.2xlarge -> **m6i.xlarge**",
    );
    expect(prompt).toContain("Projected monthly savings: ~$260.00 USD (~50%)");
    expect(prompt).toContain("Terraform (`.tf` / `.tfvars`)");
    expect(prompt).toContain(
      "Leave resource names, identifiers, tags, networking, storage size",
    );
    expect(prompt).toContain("at least 25% headroom above observed peak");
  });
});

describe("FixCostOptimizationTaskHandler PR title, commit, and body", () => {
  test("builds clean PR title, commit message, sizing table, and guardrail notice", () => {
    const d: SubjectTaskDetails = makeDetails(k8sFix());

    expect(handler.buildPullRequestTitle(d)).toBe(
      "perf(finops): Right-size checkout-api (api) requests in production",
    );
    expect(handler.buildCommitMessage(d)).toContain(
      "perf(finops): Right-size checkout-api (api) requests in",
    );
    expect(handler.buildCommitMessage(d)).toContain("safety headroom");

    const body: string = handler.buildPullRequestBody(
      d,
      "Updated `charts/checkout-api/values-prod.yaml` CPU request to 500m and memory request to 1Gi.",
    );

    expect(body).toContain(
      "## Right-size production/Deployment/checkout-api (container api)",
    );
    expect(body).toContain("~$210.00 USD/month, 50%");
    expect(body).toContain(
      "| Dimension | Current | Recommended | Observed Peak / P95 | Safety Floor |",
    );
    expect(body).toContain("| CPU request | 2 | 500m | 400m | 500m |");
    expect(body).toContain("| Memory request | 4Gi | 1Gi | 768Mi | 960Mi |");
    expect(body).toContain(
      "[View this right-sizing recommendation in OneUptime](https://oneuptime.example/dashboard/p/kubernetes/costs)",
    );
    expect(body).toContain("Post-Deploy Verification Guardrails");
    expect(body).toContain("Zero OOMKills");
    expect(body).toContain("No CFS CPU throttling spike");
    expect(body).toContain("No p99 latency regression");
    expect(body).toContain("Nothing is merged automatically.");
    expect(body.toLowerCase()).not.toContain("draft");
  });

  test("escapes pipes and Markdown injection in sizing cells and rejects non-http recommendation URLs", () => {
    const body: string = handler.buildPullRequestBody(
      makeDetails(
        cloudFix({
          resourceName: "evil | [click](https://attacker.example)",
          sizing: {
            currentInstanceType: "m6i.2xlarge | **bold**",
            recommendedInstanceType: "m6i.xlarge",
          },
          recommendationUrl: "javascript:alert(1)",
        }),
      ),
      "",
    );

    const row: string = body.split("\n").find((line: string): boolean => {
      return line.startsWith("| Instance / SKU |");
    })!;

    expect(row).toBeDefined();
    expect(row.split(/(?<!\\)\|/).length).toBe(7);
    expect(row).not.toContain("**bold**");
    expect(body).not.toContain("javascript:");
    expect(body).toContain("_No summary._");
  });
});

describe("FixCostOptimizationTaskHandler.execute end-to-end flow", () => {
  function buildExecutionContext(details: SubjectTaskDetails): {
    context: TaskContext;
  } {
    const backendAPI: BackendAPI = {
      getSubjectTaskDetails: jest.fn(async () => {
        return details;
      }),
      getRepositoryToken: jest.fn(async () => {
        return {
          token: "test-repo-token-placeholder",
          expiresAt: new Date(Date.now() + 3600_000),
          repositoryUrl: "https://github.com/acme/gitops-infra.git",
          organizationName: "acme",
          repositoryName: "gitops-infra",
        };
      }),
      recordPullRequest: jest.fn(async () => {
        return "pr-record-id";
      }),
      getRunnerAgentLimits: jest.fn(async () => {
        return undefined;
      }),
    } as unknown as BackendAPI;

    const context: TaskContext = {
      taskId: ObjectID.generate(),
      projectId: ObjectID.generate(),
      taskType: CodeFixTaskType.FixCostOptimization,
      logger: {
        info: jest.fn(async () => {}),
        debug: jest.fn(async () => {}),
        warning: jest.fn(async () => {}),
        error: jest.fn(async () => {}),
        flush: jest.fn(async () => {}),
        logProcessOutput: jest.fn(),
      } as unknown as TaskLogger,
      backendAPI,
      startedAt: new Date(0),
    };

    return { context };
  }

  test("clones repo, runs CodeAgent with right-sizing prompt, commits, and opens PR via PullRequestOpener", async () => {
    const details: SubjectTaskDetails = makeDetails(k8sFix());
    const { context } = buildExecutionContext(details);
    const capturedTasks: Array<CodeAgentTask> = [];

    const agent: CodeAgent = {
      name: "InHouse",
      initialize: jest.fn(async () => {}),
      executeTask: jest.fn(
        async (task: CodeAgentTask): Promise<CodeAgentResult> => {
          capturedTasks.push(task);
          return {
            success: true,
            filesModified: ["charts/checkout-api/values-prod.yaml"],
            summary:
              "Reduced checkout-api CPU request from 2 to 500m and memory request from 4Gi to 1Gi in values-prod.yaml.",
            logs: [],
          };
        },
      ),
      onProgress: jest.fn(),
      isAvailable: jest.fn(async () => {
        return true;
      }),
      abort: jest.fn(async () => {}),
      cleanup: jest.fn(async () => {}),
    } as unknown as CodeAgent;

    jest.spyOn(CodeAgentFactory, "createDefaultAgent").mockReturnValue(agent);
    jest.spyOn(WorkspaceManager, "createWorkspace").mockResolvedValue({
      workspacePath: "/tmp/oneuptime-rightsize-test",
      taskId: context.taskId.toString(),
      createdAt: new Date(0),
    });
    jest
      .spyOn(WorkspaceManager, "deleteWorkspace")
      .mockResolvedValue(undefined);
    jest
      .spyOn(RepositoryManager.prototype, "cloneRepository")
      .mockResolvedValue({
        repositoryPath: "/tmp/oneuptime-rightsize-test/gitops-infra",
        baseBranch: "main",
      } as never);
    const createBranchSpy: SpyInstance<
      typeof RepositoryManager.prototype.createBranch
    > = jest
      .spyOn(RepositoryManager.prototype, "createBranch")
      .mockResolvedValue(undefined);
    const addPathsSpy: SpyInstance<
      typeof RepositoryManager.prototype.addPaths
    > = jest
      .spyOn(RepositoryManager.prototype, "addPaths")
      .mockResolvedValue(undefined);
    const commitChangesSpy: SpyInstance<
      typeof RepositoryManager.prototype.commitChanges
    > = jest
      .spyOn(RepositoryManager.prototype, "commitChanges")
      .mockResolvedValue("abc123def456" as never);
    const pushBranchSpy: SpyInstance<
      typeof RepositoryManager.prototype.pushBranch
    > = jest
      .spyOn(RepositoryManager.prototype, "pushBranch")
      .mockResolvedValue(undefined);
    const openPrSpy: SpyInstance<typeof PullRequestOpener.prototype.open> = jest
      .spyOn(PullRequestOpener.prototype, "open")
      .mockResolvedValue({
        id: 99,
        number: 42,
        htmlUrl: "https://github.com/acme/gitops-infra/pull/42",
        title:
          "perf(finops): Right-size checkout-api (api) requests in production",
        state: "open",
      } as never);

    const taskHandler: FixCostOptimizationTaskHandler =
      new FixCostOptimizationTaskHandler();
    const result: TaskResult = await taskHandler.execute(context);

    expect(result.success).toBe(true);
    expect(result.pullRequestUrls).toEqual([
      "https://github.com/acme/gitops-infra/pull/42",
    ]);
    expect(capturedTasks[0]?.prompt).toContain(
      "charts/checkout-api/values-prod.yaml",
    );
    expect(capturedTasks[0]?.prompt).toContain("HARD FLOOR");
    expect(createBranchSpy).toHaveBeenCalledWith(
      expect.any(String),
      expect.stringMatching(/^oneuptime-rightsize-/),
    );
    expect(addPathsSpy).toHaveBeenCalledWith(expect.any(String), [
      "charts/checkout-api/values-prod.yaml",
    ]);
    expect(commitChangesSpy).toHaveBeenCalledTimes(1);
    expect(pushBranchSpy).toHaveBeenCalledTimes(1);
    expect(openPrSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        title:
          "perf(finops): Right-size checkout-api (api) requests in production",
        body: expect.stringContaining("Post-Deploy Verification Guardrails"),
      }),
    );
  });

  test("returns noFixFound without opening a PR when agent makes no manifest edits", async () => {
    const details: SubjectTaskDetails = makeDetails(k8sFix());
    const { context } = buildExecutionContext(details);

    const agent: CodeAgent = {
      name: "InHouse",
      initialize: jest.fn(async () => {}),
      executeTask: jest.fn(async (): Promise<CodeAgentResult> => {
        return {
          success: true,
          filesModified: [],
          summary:
            "Requests are already set to 500m / 1Gi in values-prod.yaml.",
          logs: [],
        };
      }),
      onProgress: jest.fn(),
      isAvailable: jest.fn(async () => {
        return true;
      }),
      abort: jest.fn(async () => {}),
      cleanup: jest.fn(async () => {}),
    } as unknown as CodeAgent;

    jest.spyOn(CodeAgentFactory, "createDefaultAgent").mockReturnValue(agent);
    jest.spyOn(WorkspaceManager, "createWorkspace").mockResolvedValue({
      workspacePath: "/tmp/oneuptime-rightsize-noop",
      taskId: context.taskId.toString(),
      createdAt: new Date(0),
    });
    jest
      .spyOn(WorkspaceManager, "deleteWorkspace")
      .mockResolvedValue(undefined);
    jest
      .spyOn(RepositoryManager.prototype, "cloneRepository")
      .mockResolvedValue({
        repositoryPath: "/tmp/oneuptime-rightsize-noop/gitops-infra",
        baseBranch: "main",
      } as never);
    jest
      .spyOn(RepositoryManager.prototype, "createBranch")
      .mockResolvedValue(undefined);
    const openPrSpy: SpyInstance<typeof PullRequestOpener.prototype.open> =
      jest.spyOn(PullRequestOpener.prototype, "open");

    const taskHandler: FixCostOptimizationTaskHandler =
      new FixCostOptimizationTaskHandler();
    const result: TaskResult = await taskHandler.execute(context);

    expect(result.success).toBe(false);
    expect(result.data?.noFixFound).toBe(true);
    expect(openPrSpy).not.toHaveBeenCalled();
  });

  test("fails cleanly when the pinned repository is no longer connected", async () => {
    const details: SubjectTaskDetails = makeDetails(k8sFix(), []);
    const { context } = buildExecutionContext(details);

    const taskHandler: FixCostOptimizationTaskHandler =
      new FixCostOptimizationTaskHandler();
    const result: TaskResult = await taskHandler.execute(context);

    expect(result.success).toBe(false);
    expect(result.message).toContain("no longer connected");
  });
});
