import AIConversationService, {
  Service as AIConversationServiceClass,
} from "../../../../Server/Services/AIConversationService";
import AIRunService, {
  Service as AIRunServiceClass,
} from "../../../../Server/Services/AIRunService";
import {
  aiConversationPurgeableSql,
  aiRunPurgeableSql,
  getAIConversationsPurgedByAge,
  getAIRunsPurgedByAge,
} from "../../../../Server/Utils/Retention/AIHistoryRetention";
import OlderRowsPurge from "../../../../Server/Utils/Retention/OlderRowsPurge";
import {
  CLOUD_AI_HISTORY_RETENTION_IN_DAYS,
  LogRetentionKind,
} from "../../../../Types/Retention/LogRetention";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { FindOperator } from "typeorm";

/*
 * WHICH OF ONEUPTIME AI'S OLD RUNS AND CHATS THE PURGE MAY TAKE (issue
 * #12205), as Server/Utils/Retention/AIHistoryRetention words it, without a
 * database: the conditions each batch of the purge by age is narrowed by,
 * for the runs (AIRunService) and the chats (AIConversationService). What
 * they keep on Postgres, AIHistoryRetentionPurgePostgres says.
 */

const CUTOFF: Date = new Date("2026-09-01T00:00:00.000Z");

type MockBillingGlobal = typeof globalThis & {
  __aiHistoryRetentionTestBillingEnabled?: boolean;
};

// Billing as each test sets it, read when a service is built.
jest.mock("../../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };
  const mockGlobal: MockBillingGlobal = globalThis as MockBillingGlobal;
  mockGlobal.__aiHistoryRetentionTestBillingEnabled = false;

  Object.defineProperty(mocked, "IsBillingEnabled", {
    configurable: true,
    enumerable: true,
    get: (): boolean => {
      return Boolean(mockGlobal.__aiHistoryRetentionTestBillingEnabled);
    },
  });

  return mocked;
});

function setBillingEnabled(enabled: boolean): void {
  (globalThis as MockBillingGlobal).__aiHistoryRetentionTestBillingEnabled =
    enabled;
}

afterEach(() => {
  setBillingEnabled(false);
});

type Where = Record<string, FindOperator<unknown>>;

function sqlOf(
  operator: FindOperator<unknown> | undefined,
  column: string,
): string {
  return operator!.getSql!(column);
}

// The one parameter a raw condition binds, and its name.
function parameterOf(
  operator: FindOperator<unknown> | undefined,
): [string, unknown] {
  const entries: Array<[string, unknown]> = Object.entries(
    operator!.objectLiteralParameters || {},
  );

  expect(entries).toHaveLength(1);

  return entries[0]!;
}

describe("a run the purge may take", () => {
  test("is over: completed, found no fix, failed, cancelled or stale", () => {
    const where: Where = getAIRunsPurgedByAge(CUTOFF) as unknown as Where;

    expect(Object.keys(where)).toEqual(["status", "_id"]);
    expect(Object.values(where["status"]!.objectLiteralParameters!)[0]).toEqual(
      ["Completed", "NoFixFound", "Error", "Cancelled", "Stale"],
    );
  });

  test("binds the batch's cutoff, and nothing of a caller's", () => {
    const where: Where = getAIRunsPurgedByAge(CUTOFF) as unknown as Where;
    const [name, value] = parameterOf(where["_id"]);

    expect(value).toEqual(CUTOFF);
    expect(name).toMatch(/^qp[a-z]+$/);
    expect(sqlOf(where["_id"], '"AIRun"."_id"')).toContain(`:${name}`);
  });

  test("each batch binds a parameter of its own", () => {
    const first: Where = getAIRunsPurgedByAge(CUTOFF) as unknown as Where;
    const second: Where = getAIRunsPurgedByAge(CUTOFF) as unknown as Where;

    expect(parameterOf(first["_id"])[0]).not.toBe(
      parameterOf(second["_id"])[0],
    );
  });

  test("names the outer row as the statement names its table, quoted: aliased by a find, bare in a DELETE", () => {
    const where: Where = getAIRunsPurgedByAge(CUTOFF) as unknown as Where;
    const name: string = parameterOf(where["_id"])[0];

    // As a find hands it: the alias bare, which Postgres would fold to airun.
    expect(sqlOf(where["_id"], "AIRun._id")).toBe(
      `(${aiRunPurgeableSql('"AIRun"', name)})`,
    );
    expect(sqlOf(where["_id"], '"AIRun"."_id"')).toBe(
      `(${aiRunPurgeableSql('"AIRun"', name)})`,
    );
    expect(sqlOf(where["_id"], '"batch"."_id"')).toBe(
      `(${aiRunPurgeableSql('"batch"', name)})`,
    );
    expect(sqlOf(where["_id"], "_id")).toBe(
      `(${aiRunPurgeableSql('"AIRun"', name)})`,
    );
  });

  test("is in no chat, or in one no one wrote in since the cutoff", () => {
    const sql: string = aiRunPurgeableSql('"AIRun"', "cutoff");

    expect(sql).toContain(
      `("AIRun"."conversationId" IS NULL OR EXISTS (SELECT 1 FROM "AIConversation" "chat" WHERE "chat"."_id" = "AIRun"."conversationId" AND "chat"."updatedAt" < :cutoff))`,
    );
  });

  test("goes with its Code task as a whole: no turn written since the cutoff, still going, with its pull request open or its fix checked in production", () => {
    const sql: string = aiRunPurgeableSql('"AIRun"', "cutoff");

    // A task's turns: its first run, and every run that names it.
    expect(sql).toContain(
      `NOT EXISTS (SELECT 1 FROM "AIRun" "turn" WHERE ("turn"."_id" = COALESCE("AIRun"."codeTaskId", "AIRun"."_id") OR "turn"."codeTaskId" = COALESCE("AIRun"."codeTaskId", "AIRun"."_id"))`,
    );
    /*
     * Written since, not created since: a production review is asked again
     * in its own row, its createdAt the first ask's.
     */
    expect(sql).toContain(`"turn"."updatedAt" >= :cutoff`);
    expect(sql).not.toContain(`"turn"."createdAt"`);
    expect(sql).toContain(
      `"turn"."status" NOT IN ('Completed', 'NoFixFound', 'Error', 'Cancelled', 'Stale')`,
    );
    expect(sql).toContain(
      `EXISTS (SELECT 1 FROM "AIAgentTaskPullRequest" "pullRequest" WHERE "pullRequest"."aiRunId" = "turn"."_id" AND ("pullRequest"."pullRequestState" = 'open' OR "pullRequest"."productionStatus" IN ('AwaitingDeploy', 'Watching')) AND "pullRequest"."deletedAt" IS NULL)`,
    );
  });
});

describe("a chat the purge may take", () => {
  test("no one wrote in since the cutoff, and its runs are gone", () => {
    const where: Where = getAIConversationsPurgedByAge(
      CUTOFF,
    ) as unknown as Where;

    expect(Object.keys(where)).toEqual(["updatedAt", "_id"]);
    expect(sqlOf(where["updatedAt"], "updated")).toMatch(
      /^\(updated < :\w+\)$/,
    );
    expect(Object.values(where["updatedAt"]!.objectLiteralParameters!)).toEqual(
      [CUTOFF],
    );
    expect(sqlOf(where["_id"], "AIConversation._id")).toBe(
      `(NOT EXISTS (SELECT 1 FROM "AIRun" "turn" WHERE "turn"."conversationId" = "AIConversation"."_id"))`,
    );
    expect(sqlOf(where["_id"], '"AIConversation"."_id"')).toBe(
      `(${aiConversationPurgeableSql('"AIConversation"')})`,
    );
    expect(sqlOf(where["_id"], "_id")).toBe(
      `(${aiConversationPurgeableSql('"AIConversation"')})`,
    );
  });
});

describe("the services", () => {
  test("keep OneUptime AI's runs and chats as long as the server keeps AI history, by createdAt", () => {
    for (const service of [AIRunService, AIConversationService]) {
      expect(service.serverLogRetention).toEqual({
        kind: LogRetentionKind.AIHistory,
        columnName: "createdAt",
      });
    }
  });

  test("narrow each batch of the purge to what may go, by the cutoff they are told", () => {
    const runs: Where = AIRunService.getRowsPurgedByAge(
      CUTOFF,
    ) as unknown as Where;
    const chats: Where = AIConversationService.getRowsPurgedByAge(
      CUTOFF,
    ) as unknown as Where;

    expect(Object.keys(runs)).toEqual(["status", "_id"]);
    expect(parameterOf(runs["_id"])[1]).toEqual(CUTOFF);
    expect(Object.keys(chats)).toEqual(["updatedAt", "_id"]);
    expect(Object.values(chats["updatedAt"]!.objectLiteralParameters!)).toEqual(
      [CUTOFF],
    );
  });

  test("set no window of their own where billing is off: the server's length decides, and Forever keeps every one", () => {
    setBillingEnabled(false);

    for (const service of [
      new AIRunServiceClass(),
      new AIConversationServiceClass(),
    ]) {
      expect(service.hardDeleteItemsOlderThanDays).toBe(0);
      expect(OlderRowsPurge.isPurged(service)).toBe(false);
      expect(
        OlderRowsPurge.getWindow(service, {
          [LogRetentionKind.AIHistory]: 180,
        }),
      ).toEqual({ columnName: "createdAt", days: 180 });
      expect(
        OlderRowsPurge.getWindow(service, {
          [LogRetentionKind.AIHistory]: 0,
        }),
      ).toBeNull();
      // Another kind's length is not theirs.
      expect(
        OlderRowsPurge.getWindow(service, {
          [LogRetentionKind.RunLogs]: 90,
        }),
      ).toBeNull();
    }
  });

  test("on OneUptime Cloud, keep 90 days by createdAt, whatever a server length says", () => {
    setBillingEnabled(true);

    for (const service of [
      new AIRunServiceClass(),
      new AIConversationServiceClass(),
    ]) {
      expect(OlderRowsPurge.isPurged(service)).toBe(true);
      expect(
        OlderRowsPurge.getWindow(service, {
          [LogRetentionKind.AIHistory]: 1095,
        }),
      ).toEqual({
        columnName: "createdAt",
        days: CLOUD_AI_HISTORY_RETENTION_IN_DAYS,
      });
    }
  });
});
