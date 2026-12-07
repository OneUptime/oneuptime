import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import CodeFixPullRequestOpener, {
  FixPullRequestRequest,
} from "../../../../../Server/Utils/AI/CodeFix/CodeFixPullRequestOpener";
import CodeFixPullRequestRecord, {
  OpenedPullRequestFields,
} from "../../../../../Server/Utils/AI/CodeFix/CodeFixPullRequestRecord";
import FixProductionVerifier, {
  FollowedFix,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerifier";
import { CodeFixAgentSource } from "../../../../../Server/Utils/AI/CodeFix/CodeFixAgentAuth";
import AIAgentTaskPullRequestService from "../../../../../Server/Services/AIAgentTaskPullRequestService";
import AIRunEventService from "../../../../../Server/Services/AIRunEventService";
import AIRunService from "../../../../../Server/Services/AIRunService";
import CodeRepositoryService from "../../../../../Server/Services/CodeRepositoryService";
import Semaphore, {
  SemaphoreMutex,
} from "../../../../../Server/Infrastructure/Semaphore";
import AIAgentTaskPullRequest from "../../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import CodeRepository from "../../../../../Models/DatabaseModels/CodeRepository";
import FixProductionBaseline from "../../../../../Types/AI/FixProductionBaseline";
import FixReproductionStatus, {
  FixReproductionEvidence,
  TestWeakeningFindingKind,
} from "../../../../../Types/AI/FixReproductionStatus";
import FixVerificationStatus from "../../../../../Types/AI/FixVerificationStatus";
import ObjectID from "../../../../../Types/ObjectID";
import { JSONObject } from "../../../../../Types/JSON";

jest.mock("../../../../../Server/Utils/Logger");

/*
 * Persisting structured Red-to-Green reproduction evidence on
 * AIAgentTaskPullRequest.productionBaseline.reproduction (existing JSONB
 * column, zero Postgres schema changes) and preserving it when post-merge
 * production verification later saves a telemetry/performance baseline.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const RUN_ID: ObjectID = ObjectID.generate();
const REPOSITORY_ID: ObjectID = ObjectID.generate();
const AGENT_ID: ObjectID = ObjectID.generate();

const VERIFIED_EVIDENCE: FixReproductionEvidence = {
  status: FixReproductionStatus.VerifiedRedToGreen,
  reproductionTestFile: "src/cart/total.test.ts",
  reproductionCommand: "npx jest src/cart/total.test.ts",
  redPhase: {
    confirmed: true,
    exitCode: 1,
    summary: "TypeError: Cannot read properties of undefined (reading 'price')",
    observedAt: "2026-12-07T15:00:00.000Z",
    ranOnBaseCode: true,
  },
  greenPhase: {
    confirmed: true,
    exitCode: 0,
    summary: "1 passed, 1 total",
    observedAt: "2026-12-07T15:01:00.000Z",
  },
  testWeakeningCheck: {
    passed: true,
    findings: [],
    summary: "Passed",
  },
};

describe("Red-to-Green reproduction evidence persistence (existing JSONB column)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("CodeFixPullRequestOpener.readRequest parses valid reproductionEvidence and drops invalid payloads", () => {
    const valid: FixPullRequestRequest = CodeFixPullRequestOpener.readRequest({
      codeRepositoryId: REPOSITORY_ID.toString(),
      headRefName: `oneuptime-fix-exception-${RUN_ID.toString().substring(0, 8)}`,
      baseRefName: "main",
      title: "fix: resolve TypeError in checkout",
      body: "## Exception Fix",
      runnerVerificationStatus: FixVerificationStatus.Passed,
      reproductionEvidence: VERIFIED_EVIDENCE as unknown as JSONObject,
    });

    expect(valid.reproductionEvidence).toEqual(VERIFIED_EVIDENCE);

    const invalid: FixPullRequestRequest = CodeFixPullRequestOpener.readRequest(
      {
        codeRepositoryId: REPOSITORY_ID.toString(),
        headRefName: `oneuptime-fix-exception-${RUN_ID.toString().substring(0, 8)}`,
        baseRefName: "main",
        title: "fix: resolve TypeError in checkout",
        body: "## Exception Fix",
        reproductionEvidence: { status: "BogusStatus" },
      },
    );

    expect(invalid.reproductionEvidence).toBeUndefined();
  });

  test("CodeFixPullRequestRecord.readFields downgrades forged VerifiedRedToGreen with test weakening to NotReproduced", () => {
    const fields: OpenedPullRequestFields = CodeFixPullRequestRecord.readFields(
      {
        codeRepositoryId: REPOSITORY_ID.toString(),
        pullRequestUrl: "https://github.com/acme/checkout/pull/88",
        pullRequestNumber: 88,
        title: "fix: resolve TypeError in checkout",
        reproductionEvidence: {
          status: FixReproductionStatus.VerifiedRedToGreen,
          reproductionTestFile: "src/cart/total.test.ts",
          redPhase: { confirmed: true, exitCode: 1, summary: "failed" },
          greenPhase: { confirmed: true, exitCode: 0, summary: "passed" },
          testWeakeningCheck: {
            passed: false,
            findings: [
              {
                kind: TestWeakeningFindingKind.SkipDirectiveAdded,
                filePath: "src/cart/total.test.ts",
                detail: "Added it.skip",
              },
            ],
          },
        },
      },
    );

    expect(fields.reproductionEvidence?.status).toBe(
      FixReproductionStatus.NotReproduced,
    );
    expect(fields.reproductionEvidence?.testWeakeningCheck?.passed).toBe(false);
  });

  describe("CodeFixPullRequestRecord.record stores reproduction inside productionBaseline JSONB", () => {
    let createdRows: Array<AIAgentTaskPullRequest>;

    beforeEach(() => {
      createdRows = [];

      const repo: CodeRepository = new CodeRepository();
      repo.id = REPOSITORY_ID;
      repo.projectId = PROJECT_ID;
      repo.organizationName = "acme";
      repo.repositoryName = "checkout";

      jest.spyOn(CodeRepositoryService, "findOneById").mockResolvedValue(repo);
      jest
        .spyOn(AIAgentTaskPullRequestService, "findOneBy")
        .mockResolvedValue(null);
      jest
        .spyOn(AIAgentTaskPullRequestService, "create")
        .mockImplementation(
          async (createBy: unknown): Promise<AIAgentTaskPullRequest> => {
            const row: AIAgentTaskPullRequest = (
              createBy as { data: AIAgentTaskPullRequest }
            ).data;
            row.id = ObjectID.generate();
            createdRows.push(row);
            return row;
          },
        );
      jest.spyOn(AIRunService, "findOneById").mockResolvedValue(null);
      jest
        .spyOn(AIRunService, "updateOneBy")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(AIRunEventService, "appendEventToRun")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(Semaphore, "lock")
        .mockResolvedValue({ id: "held" } as unknown as SemaphoreMutex);
      jest.spyOn(Semaphore, "release").mockResolvedValue(undefined as never);
    });

    test("persists VerifiedRedToGreen reproduction evidence into productionBaseline.reproduction", async () => {
      await CodeFixPullRequestRecord.record({
        aiRunId: RUN_ID,
        projectId: PROJECT_ID,
        aiAgent: {
          id: AGENT_ID,
          projectId: PROJECT_ID,
          source: CodeFixAgentSource.Runner,
        },
        fields: {
          codeRepositoryId: REPOSITORY_ID,
          pullRequestUrl: "https://github.com/acme/checkout/pull/91",
          pullRequestNumber: 91,
          title: "fix: resolve TypeError in checkout",
          reproductionEvidence: VERIFIED_EVIDENCE,
        },
      });

      expect(createdRows).toHaveLength(1);
      expect(createdRows[0]!.productionBaseline).toEqual({
        reproduction: VERIFIED_EVIDENCE,
      });
    });

    test("leaves productionBaseline undefined when no reproduction evidence is supplied", async () => {
      await CodeFixPullRequestRecord.record({
        aiRunId: RUN_ID,
        projectId: PROJECT_ID,
        aiAgent: {
          id: AGENT_ID,
          projectId: PROJECT_ID,
          source: CodeFixAgentSource.Runner,
        },
        fields: {
          codeRepositoryId: REPOSITORY_ID,
          pullRequestUrl: "https://github.com/acme/checkout/pull/92",
          pullRequestNumber: 92,
          title: "chore: improve logging",
        },
      });

      expect(createdRows).toHaveLength(1);
      expect(createdRows[0]!.productionBaseline).toBeUndefined();
    });
  });

  test("FixProductionVerifier.saveBaseline preserves pre-PR reproduction evidence alongside post-merge baseline", async () => {
    const updateSpy: jest.SpyInstance = jest
      .spyOn(AIAgentTaskPullRequestService, "updateOneById")
      .mockResolvedValue(undefined as never);

    const fix: FollowedFix = {
      id: ObjectID.generate(),
      projectId: PROJECT_ID,
      productionBaseline: {
        reproduction: VERIFIED_EVIDENCE,
      },
    } as unknown as FollowedFix;

    const performanceBaseline: FixProductionBaseline = {
      performance: {
        serviceId: ObjectID.generate().toString(),
        spanName: "GET /checkout",
        spanCount: 120,
        p99Ms: 950,
        from: "2026-12-01T00:00:00.000Z",
        to: "2026-12-07T00:00:00.000Z",
      },
    };

    await FixProductionVerifier.saveBaseline(fix, performanceBaseline);

    expect(updateSpy).toHaveBeenCalledTimes(1);
    const written: { data: { productionBaseline: FixProductionBaseline } } =
      updateSpy.mock.calls[0]![0] as {
        data: { productionBaseline: FixProductionBaseline };
      };

    expect(written.data.productionBaseline).toEqual({
      reproduction: VERIFIED_EVIDENCE,
      performance: performanceBaseline.performance,
    });
    expect(fix.productionBaseline).toEqual({
      reproduction: VERIFIED_EVIDENCE,
      performance: performanceBaseline.performance,
    });
  });
});
