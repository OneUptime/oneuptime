import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { FindOperator } from "typeorm";
import { mockRouter } from "./Helpers";
import AIRun from "../../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../../Models/DatabaseModels/CodeRepository";
import CodeTaskAPI from "../../../Server/API/CodeTaskAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import AIRunService from "../../../Server/Services/AIRunService";
import CodeRepositoryService from "../../../Server/Services/CodeRepositoryService";
import AIRunOutputReadFilter, {
  AI_RUN_DATA_SECURITY_ISSUE_KEY,
  AI_RUN_TASK_KEY,
  DATA_SECURITY_FIX_TASK_TYPES,
} from "../../../Server/Utils/AI/AIRunOutputReadFilter";
import CodeTaskAccess, {
  CODE_TASK_NOT_FOUND_MESSAGE,
} from "../../../Server/Utils/AI/CodeTask/CodeTaskAccess";
import CodeTaskFixRetry from "../../../Server/Utils/AI/CodeTask/CodeTaskFixRetry";
import CodeTaskGate from "../../../Server/Utils/AI/CodeTask/CodeTaskGate";
import CodeTaskListQuery, {
  CodeTaskListStatement,
} from "../../../Server/Utils/AI/CodeTask/CodeTaskListQuery";
import CodeTaskPresenter from "../../../Server/Utils/AI/CodeTask/CodeTaskPresenter";
import CodeTaskTryAgain from "../../../Server/Utils/AI/CodeTask/CodeTaskTryAgain";
import CodeHostAccess from "../../../Server/Utils/CodeRepository/CodeHost/CodeHostAccess";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import AIRunStatus from "../../../Types/AI/AIRunStatus";
import AIRunType from "../../../Types/AI/AIRunType";
import CodeFixTaskType from "../../../Types/AI/CodeFixTaskType";
import { CodeTaskListFilter, CodeTaskState } from "../../../Types/AI/CodeTask";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import CodeRepositoryType from "../../../Types/CodeRepository/CodeRepositoryType";
import NotFoundException from "../../../Types/Exception/NotFoundException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import PositiveNumber from "../../../Types/PositiveNumber";
import UserType from "../../../Types/UserType";

/*
 * DATA SECURITY FIX TASKS IN CODE ARE READ ONLY BY DATA SECURITY ISSUE
 * READERS (#10456).
 *
 * Fix with AI on a Data Security issue (single-issue, group infrastructure
 * fix, or service telemetry-leak fix) starts a Code task whose request
 * describes the issue. A Project Member or Viewer who may read the
 * repository cannot read DataSecurityIssue, and must not read those tasks
 * through /code-task/get, /code-task/list (unfiltered or filtered/searched)
 * or /code-task/summaries.
 */

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return { sendJsonObjectResponse: jest.fn() };
});

const PROJECT_ID: ObjectID = new ObjectID(
  "10456000-1111-4111-8111-111111111111",
);
const REPOSITORY_ID: ObjectID = new ObjectID(
  "10456000-2222-4222-8222-222222222222",
);
const TASK_ID: ObjectID = new ObjectID("10456000-3333-4333-8333-333333333333");
const ISSUE_ID: ObjectID = new ObjectID("10456000-4444-4444-8444-444444444444");
const USER_ID: ObjectID = new ObjectID("10456000-5555-4555-8555-555555555555");
const LABEL_A: ObjectID = new ObjectID("10456000-7777-4777-8777-777777777771");
const LABEL_SECRET: ObjectID = new ObjectID(
  "10456000-7777-4777-8777-777777777772",
);

interface RoleRow {
  permission: Permission;
  labelIds?: Array<ObjectID> | undefined;
  isBlockPermission?: boolean | undefined;
}

function propsFor(rows: Array<RoleRow>): DatabaseCommonInteractionProps {
  return {
    userId: USER_ID,
    userType: UserType.User,
    tenantId: PROJECT_ID,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: rows.map((row: RoleRow): UserPermission => {
          return {
            _type: "UserPermission",
            permission: row.permission,
            labelIds: row.labelIds || [],
            isBlockPermission: row.isBlockPermission === true,
          } as UserPermission;
        }),
      },
    },
  };
}

function makeRepository(): CodeRepository {
  const repo: CodeRepository = new CodeRepository(REPOSITORY_ID);
  repo.projectId = PROJECT_ID;
  repo.name = "infra-terraform";
  repo.organizationName = "acme";
  repo.repositoryName = "infra-terraform";
  repo.mainBranchName = "main";
  repo.repositoryHostedAt = CodeRepositoryType.GitHub;

  return repo;
}

function makeDataSecurityTask(overrides: Partial<AIRun> = {}): AIRun {
  const run: AIRun = new AIRun(TASK_ID);
  run.projectId = PROJECT_ID;
  run.runType = AIRunType.CodeFix;
  run.status = AIRunStatus.Completed;
  run.codeRepositoryId = REPOSITORY_ID;
  run.codeFixTaskType = CodeFixTaskType.CodeRequest;
  run.triggeredByDataSecurityIssueId = ISSUE_ID;
  run.title = "Restrict public access on prod-pii-warehouse";
  Object.assign(run, overrides);

  return run;
}

interface ExtractedRaw {
  sql: string;
  parameters: Record<string, unknown>;
}

function extractRaw(value: unknown): ExtractedRaw | null {
  if (!(value instanceof FindOperator)) {
    return null;
  }

  if (value.type === "raw") {
    return {
      sql: (value.getSql as (alias: string) => string)("COLUMN"),
      parameters: (value.objectLiteralParameters || {}) as Record<
        string,
        unknown
      >,
    };
  }

  if (value.type === "and" && Array.isArray(value.value)) {
    for (const part of value.value) {
      const inner: ExtractedRaw | null = extractRaw(part);

      if (inner) {
        return inner;
      }
    }
  }

  return null;
}

/*
 * Evaluates whether a Data Security filter attached to
 * `triggeredByDataSecurityIssueId` would admit or exclude a given Data
 * Security task row for a caller with no Data Security read access.
 */
function hasNoAccessDataSecurityFilter(
  query: Record<string, unknown>,
): boolean {
  const raw: ExtractedRaw | null = extractRaw(
    query[AI_RUN_DATA_SECURITY_ISSUE_KEY],
  );

  if (!raw) {
    return false;
  }

  return (
    raw.sql.includes("COLUMN IS NULL") &&
    raw.sql.includes('"codeFixTaskType" NOT IN') &&
    raw.sql.includes('FROM "DataSecurityIssue"') &&
    raw.sql.includes('"codeFixTaskId"') &&
    Object.values(raw.parameters).some((param: unknown): boolean => {
      return (
        Array.isArray(param) &&
        DATA_SECURITY_FIX_TASK_TYPES.every((t: CodeFixTaskType): boolean => {
          return param.includes(t);
        })
      );
    })
  );
}

new CodeTaskAPI();

describe("Data Security fix tasks through /code-task/get and /code-task/list (#10456)", () => {
  let activeProps: DatabaseCommonInteractionProps;
  let storedTask: AIRun | null;
  let findOneBySpy: ReturnType<typeof jest.spyOn>;
  let findBySpy: ReturnType<typeof jest.spyOn>;
  let countBySpy: ReturnType<typeof jest.spyOn>;

  async function invoke(
    path: string,
    input: { params?: Record<string, string>; body?: JSONObject } = {},
  ): Promise<{ sent: JSONObject | null; error: unknown }> {
    const sendJson: jest.Mock = Response.sendJsonObjectResponse as jest.Mock;
    sendJson.mockClear();

    let caught: unknown = null;
    const req: ExpressRequest = {
      params: input.params || {},
      body: input.body || {},
      headers: {},
      query: {},
    } as unknown as ExpressRequest;
    const res: ExpressResponse = {} as ExpressResponse;
    const next: NextFunction = (err?: unknown): void => {
      caught = err;
    };

    await mockRouter.match("post", path).handlerFunction(req, res, next);

    const sent: JSONObject | null =
      sendJson.mock.calls.length > 0
        ? (sendJson.mock.calls[0]![2] as JSONObject)
        : null;

    return { sent, error: caught };
  }

  beforeEach(() => {
    activeProps = propsFor([{ permission: Permission.ProjectMember }]);
    storedTask = makeDataSecurityTask();

    jest
      .spyOn(UserMiddleware, "getUserMiddleware")
      .mockImplementation(
        async (
          _req: ExpressRequest,
          _res: ExpressResponse,
          next: NextFunction,
        ): Promise<void> => {
          next();
        },
      );
    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockImplementation(async () => {
        return activeProps;
      });
    jest
      .spyOn(CodeRepositoryService, "findOneBy")
      .mockResolvedValue(makeRepository());
    jest.spyOn(CodeTaskAccess, "canAskInRepository").mockResolvedValue(false);
    jest.spyOn(CodeTaskGate, "getBlocker").mockResolvedValue(null);
    jest
      .spyOn(CodeHostAccess, "getConnectionSummaries")
      .mockResolvedValue(new Map());
    jest.spyOn(CodeTaskPresenter, "getConversation").mockResolvedValue({
      task: { id: TASK_ID.toString(), state: CodeTaskState.Done } as never,
      turns: [],
    });
    jest.spyOn(CodeTaskPresenter, "summarize").mockResolvedValue([]);
    jest
      .spyOn(CodeTaskTryAgain, "markWhoMayTryAgain")
      .mockResolvedValue(undefined);

    /*
     * Simulates Postgres evaluating the Data Security filter on the stored
     * Data Security task row: when the query includes the no-access Data
     * Security filter, the Data Security task is excluded.
     */
    findOneBySpy = jest
      .spyOn(AIRunService, "findOneBy")
      .mockImplementation(async (args: { query: Record<string, unknown> }) => {
        if (!storedTask) {
          return null;
        }

        if (hasNoAccessDataSecurityFilter(args.query)) {
          return null;
        }

        return storedTask;
      });

    findBySpy = jest
      .spyOn(AIRunService, "findBy")
      .mockImplementation(async (args: { query: Record<string, unknown> }) => {
        if (!storedTask || hasNoAccessDataSecurityFilter(args.query)) {
          return [];
        }

        return [storedTask];
      });

    countBySpy = jest
      .spyOn(AIRunService, "countBy")
      .mockImplementation(async (args: { query: Record<string, unknown> }) => {
        if (!storedTask || hasNoAccessDataSecurityFilter(args.query)) {
          return new PositiveNumber(0);
        }

        return new PositiveNumber(1);
      });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  const UNAUTHORIZED_ROLES: Array<{
    name: string;
    rows: Array<RoleRow>;
  }> = [
    {
      name: "Project Member",
      rows: [{ permission: Permission.ProjectMember }],
    },
    {
      name: "Viewer",
      rows: [{ permission: Permission.Viewer }],
    },
    {
      name: "Custom role with ReadCodeRepository only",
      rows: [{ permission: Permission.ReadCodeRepository }],
    },
    {
      name: "Project Admin with a team block on ReadDataSecurityIssue",
      rows: [
        { permission: Permission.ProjectAdmin },
        {
          permission: Permission.ReadDataSecurityIssue,
          isBlockPermission: true,
        },
      ],
    },
  ];

  test.each(UNAUTHORIZED_ROLES)(
    "$name cannot read a Data Security fix task through /code-task/get/:taskId or /code-task/list",
    async (role: { name: string; rows: Array<RoleRow> }) => {
      activeProps = propsFor(role.rows);

      // /code-task/get/:taskId returns 404 (not found), hiding the task.
      const getResult: { sent: JSONObject | null; error: unknown } =
        await invoke("/code-task/get/:taskId", {
          params: { taskId: TASK_ID.toString() },
        });

      expect(getResult.error).toBeInstanceOf(NotFoundException);
      expect((getResult.error as Error).message).toBe(
        CODE_TASK_NOT_FOUND_MESSAGE,
      );
      expect(getResult.sent).toBeNull();

      const getQuery: Record<string, unknown> = (
        findOneBySpy.mock.calls[0]![0] as { query: Record<string, unknown> }
      ).query;
      expect(hasNoAccessDataSecurityFilter(getQuery)).toBe(true);
      // Reply turns are also guarded via codeTaskId -> parent task.
      const taskKeySql: string = extractRaw(getQuery[AI_RUN_TASK_KEY])!.sql;
      expect(taskKeySql).toContain(
        `"${AI_RUN_DATA_SECURITY_ISSUE_KEY}" IS NULL`,
      );
      expect(taskKeySql).toContain('FROM "DataSecurityIssue"');

      // /code-task/list (unfiltered) excludes Data Security fix tasks in both page & count.
      const listResult: { sent: JSONObject | null; error: unknown } =
        await invoke("/code-task/list", {
          body: { repositoryId: REPOSITORY_ID.toString() },
        });

      expect(listResult.error).toBeNull();
      expect(listResult.sent).toMatchObject({ tasks: [], totalCount: 0 });

      const listQuery: Record<string, unknown> = (
        findBySpy.mock.calls[0]![0] as { query: Record<string, unknown> }
      ).query;
      const countQuery: Record<string, unknown> = (
        countBySpy.mock.calls[0]![0] as { query: Record<string, unknown> }
      ).query;
      expect(hasNoAccessDataSecurityFilter(listQuery)).toBe(true);
      expect(hasNoAccessDataSecurityFilter(countQuery)).toBe(true);

      // /code-task/list SQL path (filtered / searched via CodeTaskListQuery) also excludes them.
      const pageSql: CodeTaskListStatement = CodeTaskListQuery.getPageStatement(
        {
          projectId: PROJECT_ID,
          reader: activeProps,
          repositoryIds: [REPOSITORY_ID],
          includeWithoutRepository: false,
          isProductionReviews: false,
          filter: CodeTaskListFilter.Done,
          search: "warehouse",
          limit: 20,
          skip: 0,
        },
      );
      expect(pageSql.sql).not.toMatch(/(?<!:):(?:\.\.\.)?[A-Za-z]/);
      expect(pageSql.sql).toContain(
        `"AIRun"."${AI_RUN_DATA_SECURITY_ISSUE_KEY}" IS NULL`,
      );
      expect(pageSql.sql).toContain(`"AIRun"."codeFixTaskType" NOT IN`);
      expect(pageSql.sql).toContain('FROM "DataSecurityIssue"');
      expect(pageSql.parameters).toContain(
        CodeFixTaskType.FixInfrastructureCode,
      );
      expect(pageSql.parameters).toContain(
        CodeFixTaskType.FixSensitiveDataInTelemetry,
      );
    },
  );

  const AUTHORIZED_ROLES: Array<{
    name: string;
    rows: Array<RoleRow>;
  }> = [
    {
      name: "Project Owner",
      rows: [{ permission: Permission.ProjectOwner }],
    },
    {
      name: "Project Admin",
      rows: [{ permission: Permission.ProjectAdmin }],
    },
    {
      name: "Security Admin + ReadCodeRepository",
      rows: [
        { permission: Permission.SecurityAdmin },
        { permission: Permission.ReadCodeRepository },
      ],
    },
    {
      name: "Security Member + ReadCodeRepository",
      rows: [
        { permission: Permission.SecurityMember },
        { permission: Permission.ReadCodeRepository },
      ],
    },
    {
      name: "Security Viewer + ReadCodeRepository",
      rows: [
        { permission: Permission.SecurityViewer },
        { permission: Permission.ReadCodeRepository },
      ],
    },
    {
      name: "Custom role with ReadDataSecurityIssue + ReadCodeRepository",
      rows: [
        { permission: Permission.ReadDataSecurityIssue },
        { permission: Permission.ReadCodeRepository },
      ],
    },
  ];

  test.each(AUTHORIZED_ROLES)(
    "$name can read a Data Security fix task through /code-task/get/:taskId and /code-task/list",
    async (role: { name: string; rows: Array<RoleRow> }) => {
      activeProps = propsFor(role.rows);

      const getResult: { sent: JSONObject | null; error: unknown } =
        await invoke("/code-task/get/:taskId", {
          params: { taskId: TASK_ID.toString() },
        });

      expect(getResult.error).toBeNull();
      expect(getResult.sent).not.toBeNull();
      const getQuery: Record<string, unknown> = (
        findOneBySpy.mock.calls[0]![0] as { query: Record<string, unknown> }
      ).query;
      expect(getQuery[AI_RUN_DATA_SECURITY_ISSUE_KEY]).toBeUndefined();

      const listResult: { sent: JSONObject | null; error: unknown } =
        await invoke("/code-task/list", {
          body: { repositoryId: REPOSITORY_ID.toString() },
        });

      expect(listResult.error).toBeNull();
      expect(listResult.sent).toMatchObject({ totalCount: 1 });
      const listQuery: Record<string, unknown> = (
        findBySpy.mock.calls[0]![0] as { query: Record<string, unknown> }
      ).query;
      expect(listQuery[AI_RUN_DATA_SECURITY_ISSUE_KEY]).toBeUndefined();
    },
  );

  test("label-scoped ReadDataSecurityIssue narrows Data Security fix tasks to readable store labels across triggeredByDataSecurityIssueId, taskContext and codeFixTaskId", () => {
    const labelScopedProps: DatabaseCommonInteractionProps = propsFor([
      {
        permission: Permission.ReadDataSecurityIssue,
        labelIds: [LABEL_A],
      },
      { permission: Permission.ReadCodeRepository },
    ]);

    const query: Record<string, unknown> = AIRunOutputReadFilter.applyToRunRow(
      {},
      labelScopedProps,
    );
    const raw: ExtractedRaw | null = extractRaw(
      query[AI_RUN_DATA_SECURITY_ISSUE_KEY],
    );

    expect(raw).not.toBeNull();
    expect(raw!.sql).toContain('FROM "DataSecurityIssue"');
    expect(raw!.sql).toContain('FROM "DataStoreLabel"');
    expect(raw!.sql).toContain("infrastructureFix");
    expect(raw!.sql).toContain("telemetryLeakFix");
    expect(raw!.sql).toContain('"codeFixTaskId"');
    expect(Object.values(raw!.parameters)).toContainEqual([LABEL_A.toString()]);

    // Positional SQL conversion binds all parameters with no leftover named tokens.
    const params: Array<unknown> = [PROJECT_ID.toString()];
    const sql: string | null = AIRunOutputReadFilter.getRunAboutSql({
      alias: "AIRun",
      props: labelScopedProps,
      parameters: params,
    });
    expect(sql).not.toBeNull();
    expect(sql).not.toMatch(/:(?:\.\.\.)?[A-Za-z]/);
    expect(params).toContain(LABEL_A.toString());
  });

  test("Project Admin with a label-scoped block on ReadDataSecurityIssue narrows out tasks for blocked store labels", () => {
    const blockedLabelProps: DatabaseCommonInteractionProps = propsFor([
      { permission: Permission.ProjectAdmin },
      {
        permission: Permission.ReadDataSecurityIssue,
        labelIds: [LABEL_SECRET],
        isBlockPermission: true,
      },
    ]);

    const query: Record<string, unknown> = AIRunOutputReadFilter.applyToRunRow(
      {},
      blockedLabelProps,
    );
    const raw: ExtractedRaw | null = extractRaw(
      query[AI_RUN_DATA_SECURITY_ISSUE_KEY],
    );

    expect(raw).not.toBeNull();
    expect(raw!.sql).toContain('NOT EXISTS (SELECT 1 FROM "DataStoreLabel"');
    expect(Object.values(raw!.parameters)).toContainEqual([
      LABEL_SECRET.toString(),
    ]);
  });

  test("/code-task/summaries and getReadableRunsRaw enforce Data Security issue read access too", async () => {
    activeProps = propsFor([{ permission: Permission.ProjectMember }]);

    const summariesResult: { sent: JSONObject | null; error: unknown } =
      await invoke("/code-task/summaries", {
        body: { taskIds: [TASK_ID.toString()] },
      });

    expect(summariesResult.error).toBeNull();
    expect(summariesResult.sent).toEqual({ tasks: [] });
    const summaryQuery: Record<string, unknown> = (
      findBySpy.mock.calls[0]![0] as { query: Record<string, unknown> }
    ).query;
    expect(hasNoAccessDataSecurityFilter(summaryQuery)).toBe(true);

    // Pull requests and Runner jobs read via getReadableRunsRaw also enforce it.
    const readableRunsRaw: ExtractedRaw | null = extractRaw(
      AIRunOutputReadFilter.getReadableRunsRaw(activeProps),
    );
    expect(readableRunsRaw).not.toBeNull();
    expect(readableRunsRaw!.sql).toContain(
      `"${AI_RUN_DATA_SECURITY_ISSUE_KEY}" IS NULL`,
    );
    expect(readableRunsRaw!.sql).toContain('FROM "DataSecurityIssue"');
  });

  test("CodeTaskFixRetry.newTurn preserves triggeredByDataSecurityIssueId on retried turns", () => {
    const original: AIRun = makeDataSecurityTask({
      codeFixTaskType: CodeFixTaskType.FixInfrastructureCode,
    });
    const retry: AIRun = CodeTaskFixRetry.newTurn({
      projectId: PROJECT_ID,
      task: original,
      turn: original,
      userId: USER_ID,
      taskType: CodeFixTaskType.FixInfrastructureCode,
    });

    expect(retry.triggeredByDataSecurityIssueId?.toString()).toBe(
      ISSUE_ID.toString(),
    );
  });
});
