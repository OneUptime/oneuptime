import AIRun from "../../../../Models/DatabaseModels/AIRun";
import AIRunService from "../../../../Server/Services/AIRunService";
import GitHubRunReply, {
  gitHubRunAwaitingReportSql,
  gitHubTaskTypeSql,
} from "../../../../Server/Utils/CodeRepository/GitHub/GitHubRunReply";
import AIRunType from "../../../../Types/AI/AIRunType";
import CodeFixTaskType, {
  CodeFixTaskTypeHelper,
} from "../../../../Types/AI/CodeFixTaskType";
import CodeFixTaskContext, {
  GitHubTaskContext,
} from "../../../../Types/AI/CodeFixTaskContext";
import GitHubCommandType from "../../../../Types/CodeRepository/GitHubCommand";
import ObjectID from "../../../../Types/ObjectID";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { FindOperator } from "typeorm";

/*
 * THE GITHUB RUNS STILL OWED AN ANSWER (#12369).
 *
 * AIAgent:ReportGitHubRunOutcomes reads, every minute, the GitHub runs that
 * finished in the last day. It used to read the first 100, in no order, and
 * skip the answered ones in code: past 100 GitHub runs a day, the 100 could
 * all be answered ones, and a new run was never answered.
 * GitHubRunReply.findRunsAwaitingReport asks for the unanswered ones only,
 * in SQL, the longest waiting first. Here, the read it asks AIRunService for;
 * GitHubRunsAwaitingReportPostgres runs it on Postgres.
 */

type FindBy = Parameters<typeof AIRunService.findBy>[0];

function sqlOf(condition: unknown, column: string): string {
  expect(condition).toBeInstanceOf(FindOperator);

  const operator: FindOperator<unknown> = condition as FindOperator<unknown>;

  expect(operator.type).toBe("raw");

  return operator.getSql!(column);
}

describe("GitHubRunReply.findRunsAwaitingReport", () => {
  let findBy: SpyInstance<typeof AIRunService.findBy>;

  async function readOnce(limit: number): Promise<FindBy> {
    findBy = jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);

    await GitHubRunReply.findRunsAwaitingReport({
      since: new Date("2026-12-02T12:00:00.000Z"),
      limit: limit,
    });

    expect(findBy).toHaveBeenCalledTimes(1);

    return findBy.mock.calls[0]![0];
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("asks for the GitHub runs whose context has no answer yet, in SQL", async () => {
    const read: FindBy = await readOnce(100);
    const query: Record<string, unknown> = read.query as Record<
      string,
      unknown
    >;

    expect(query["runType"]).toBe(AIRunType.CodeFix);
    expect(sqlOf(query["codeFixTaskType"], `"AIRun"."codeFixTaskType"`)).toBe(
      `("AIRun"."codeFixTaskType" IN ('GitHubIssueFix', 'GitHubPullRequestRevision', 'GitHubPullRequestReview'))`,
    );
    expect(sqlOf(query["taskContext"], `"AIRun"."taskContext"`)).toBe(
      `(("AIRun"."taskContext" -> 'github') IS NOT NULL AND ("AIRun"."taskContext" #>> '{github,reportedToGitHubAt}') IS NULL)`,
    );
    expect(query["status"]).toBeDefined();
    expect(query["completedAt"]).toBeDefined();
  });

  test("the longest waiting first, a batch at a time, with what the reply needs", async () => {
    const read: FindBy = await readOnce(7);

    expect(read.sort).toEqual({ completedAt: SortOrder.Ascending });
    expect(read.limit).toBe(7);
    expect(read.skip).toBe(0);
    expect(read.select).toEqual({
      _id: true,
      projectId: true,
      status: true,
      errorMessage: true,
      taskContext: true,
    });
    expect(read.props).toEqual({ isRoot: true });
  });

  test("hands back what AIRunService found", async () => {
    const run: AIRun = new AIRun();
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([run]);

    expect(
      await GitHubRunReply.findRunsAwaitingReport({
        since: new Date(),
        limit: 100,
      }),
    ).toEqual([run]);
  });

  test("the task types in the SQL are every GitHub task type, and only those", () => {
    const sql: string = gitHubTaskTypeSql("c");

    for (const taskType of Object.values(CodeFixTaskType)) {
      expect(sql.includes(`'${taskType}'`)).toBe(
        CodeFixTaskTypeHelper.isGitHubTaskType(taskType),
      );
    }
  });

  test("the key the SQL reads is the one markReported and markUnreportable write", async () => {
    expect(gitHubRunAwaitingReportSql("c")).toBe(
      `(c -> 'github') IS NOT NULL AND (c #>> '{github,reportedToGitHubAt}') IS NULL`,
    );

    // updateOneById answers with the number of rows it touched.
    const updateOneById: SpyInstance<typeof AIRunService.updateOneById> = jest
      .spyOn(AIRunService, "updateOneById")
      .mockResolvedValue(1);
    const github: GitHubTaskContext = {
      codeRepositoryId: ObjectID.generate().toString(),
      installationId: "4242",
      organizationName: "acme",
      repositoryName: "api",
      commandType: GitHubCommandType.Implement,
      instruction: "fix the flaky retry",
      issueNumber: 7,
    };

    await GitHubRunReply.markReported({
      aiRunId: ObjectID.generate(),
      taskContext: { github },
      github,
    });
    await GitHubRunReply.markUnreportable({
      aiRunId: ObjectID.generate(),
      taskContext: undefined,
    });

    expect(updateOneById).toHaveBeenCalledTimes(2);

    for (const [update] of updateOneById.mock.calls) {
      const written: CodeFixTaskContext = (
        update.data as { taskContext: CodeFixTaskContext }
      ).taskContext;

      expect(typeof written.github?.reportedToGitHubAt).toBe("string");
    }
  });
});
