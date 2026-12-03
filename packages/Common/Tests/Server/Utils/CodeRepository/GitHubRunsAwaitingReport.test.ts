import AIRun from "../../../../Models/DatabaseModels/AIRun";
import AIRunService from "../../../../Server/Services/AIRunService";
import GitHubRunReply, {
  gitHubRunAwaitingReportSql,
  gitHubRunReportDueSql,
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
 * in SQL, the longest waiting first. A run GitHub could not take the answer
 * of is held back until its next try (#12613), and the read waits for it.
 * Here, the read it asks AIRunService for; GitHubRunsAwaitingReportPostgres
 * runs it on Postgres.
 */

type FindBy = Parameters<typeof AIRunService.findBy>[0];

function sqlOf(condition: unknown, column: string): string {
  expect(condition).toBeInstanceOf(FindOperator);

  const operator: FindOperator<unknown> = condition as FindOperator<unknown>;

  expect(operator.type).toBe("raw");

  return operator.getSql!(column);
}

// The one bound parameter a raw condition carries: its name and its value.
function parameterOf(condition: unknown): { name: string; value: unknown } {
  const parameters: Record<string, unknown> = (
    condition as FindOperator<unknown>
  ).objectLiteralParameters as Record<string, unknown>;
  const names: Array<string> = Object.keys(parameters || {});

  expect(names).toHaveLength(1);

  return { name: names[0]!, value: parameters[names[0]!] };
}

describe("GitHubRunReply.findRunsAwaitingReport", () => {
  const NOW: Date = new Date("2026-12-03T12:00:00.000Z");
  let findBy: SpyInstance<typeof AIRunService.findBy>;

  async function readOnce(limit: number): Promise<FindBy> {
    findBy = jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);

    await GitHubRunReply.findRunsAwaitingReport({
      since: new Date("2026-12-02T12:00:00.000Z"),
      limit: limit,
      now: NOW,
    });

    expect(findBy).toHaveBeenCalledTimes(1);

    return findBy.mock.calls[0]![0];
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("asks for the GitHub runs whose context has no answer yet and whose next try is due, in SQL", async () => {
    const read: FindBy = await readOnce(100);
    const query: Record<string, unknown> = read.query as Record<
      string,
      unknown
    >;

    expect(query["runType"]).toBe(AIRunType.CodeFix);
    expect(sqlOf(query["codeFixTaskType"], `"AIRun"."codeFixTaskType"`)).toBe(
      `("AIRun"."codeFixTaskType" IN ('GitHubIssueFix', 'GitHubPullRequestRevision', 'GitHubPullRequestReview'))`,
    );

    // Due at the tick's own time, sent as a parameter.
    const now: { name: string; value: unknown } = parameterOf(
      query["taskContext"],
    );

    expect(now.value).toBe("2026-12-03T12:00:00.000Z");
    expect(sqlOf(query["taskContext"], `"AIRun"."taskContext"`)).toBe(
      `((("AIRun"."taskContext" -> 'github') IS NOT NULL AND ("AIRun"."taskContext" #>> '{github,reportedToGitHubAt}') IS NULL) AND (("AIRun"."taskContext" #>> '{github,nextOutcomeReportAt}') IS NULL OR ("AIRun"."taskContext" #>> '{github,nextOutcomeReportAt}') COLLATE "C" <= :${now.name}))`,
    );
    expect(query["status"]).toBeDefined();
    expect(query["completedAt"]).toBeDefined();
  });

  test("with no time given, a try is due at the time of the read", async () => {
    findBy = jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);
    const before: number = Date.now();

    await GitHubRunReply.findRunsAwaitingReport({
      since: new Date("2026-12-02T12:00:00.000Z"),
      limit: 100,
    });

    const query: Record<string, unknown> = findBy.mock.calls[0]![0]
      .query as Record<string, unknown>;
    const sent: number = Date.parse(
      parameterOf(query["taskContext"]).value as string,
    );

    expect(sent).toBeGreaterThanOrEqual(before);
    expect(sent).toBeLessThanOrEqual(Date.now());
  });

  test("the due condition reads the key deferReport writes, as toISOString writes it", async () => {
    expect(gitHubRunReportDueSql("c", "now")).toBe(
      `(c #>> '{github,nextOutcomeReportAt}') IS NULL OR (c #>> '{github,nextOutcomeReportAt}') COLLATE "C" <= :now`,
    );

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

    const nextAt: Date = await GitHubRunReply.deferReport({
      aiRunId: ObjectID.generate(),
      taskContext: { github },
      github,
      now: NOW,
    });

    const written: GitHubTaskContext = (
      updateOneById.mock.calls[0]![0].data as {
        taskContext: CodeFixTaskContext;
      }
    ).taskContext.github!;

    expect(written.nextOutcomeReportAt).toBe(nextAt.toISOString());
    expect(written.nextOutcomeReportAt).toBe("2026-12-03T12:02:00.000Z");
    expect(written.outcomeReportAttempts).toBe(1);
    // Still owed its answer: the partial index keeps it.
    expect(written.reportedToGitHubAt).toBeUndefined();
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
