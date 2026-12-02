import logger from "Common/Server/Utils/Logger";
import LlmCostBudgetService from "Common/Server/Services/LlmCostBudgetService";
import LlmBudgetSpendSource from "Common/Types/LlmObservability/LlmBudgetSpendSource";
import ClearServiceOnProviderLlmCostBudgets from "../../../FeatureSet/Workers/DataMigrations/ClearServiceOnProviderLlmCostBudgets";
import fs from "fs";
import path from "path";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * ClearServiceOnProviderLlmCostBudgets clears, once, the serviceId of every
 * provider-account LLM cost budget that still carries one - rows written
 * before LlmCostBudgetService cleared serviceId when spendSource became
 * Providers (#6557).
 *
 * Pinned here:
 *   1. it is registered in DataMigrations/Index.ts (as text - an unregistered
 *      migration never runs), once, before the two slots kept last;
 *   2. it runs one statement, which clears serviceId and nothing else, only
 *      on rows with spendSource = 'providers' and serviceId IS NOT NULL, and
 *      logs how many it cleared;
 *   3. a failing statement is not swallowed: the runner stops the chain and
 *      the migration runs again;
 *   4. rollback changes nothing.
 */

const MIGRATION_NAME: string = "ClearServiceOnProviderLlmCostBudgets";

const DATA_MIGRATIONS_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Workers/DataMigrations",
);

// The migrations as Index.ts registers them, in order.
const REGISTERED_MIGRATION: RegExp = /new ([A-Za-z0-9]+)\(\)/g;

// Runs of whitespace, so the statement reads as one line.
const WHITESPACE: RegExp = /\s+/g;

type QueryFunction = (sql: string, params?: Array<unknown>) => Promise<unknown>;

describe("ClearServiceOnProviderLlmCostBudgets", () => {
  let infoLogs: Array<string>;
  let query: Mock<QueryFunction>;

  beforeEach(() => {
    infoLogs = [];

    jest.spyOn(logger, "info").mockImplementation((message: unknown): void => {
      infoLogs.push(String(message));
      return undefined;
    });

    query = jest.fn<QueryFunction>();

    jest.spyOn(LlmCostBudgetService as any, "getRepository").mockReturnValue({
      metadata: { tableName: "LlmCostBudget" },
      manager: { query: query },
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  const statement: () => {
    sql: string;
    params: Array<unknown> | undefined;
  } = (): { sql: string; params: Array<unknown> | undefined } => {
    expect(query).toHaveBeenCalledTimes(1);
    const call: [string, (Array<unknown> | undefined)?] = query.mock.calls[0]!;
    return {
      sql: String(call[0]).replace(WHITESPACE, " ").trim(),
      params: call[1],
    };
  };

  test("is registered once, before the two slots kept last", () => {
    const index: string = fs.readFileSync(
      path.join(DATA_MIGRATIONS_DIR, "Index.ts"),
      "utf8",
    );

    expect(index).toContain(
      `import ${MIGRATION_NAME} from "./${MIGRATION_NAME}";`,
    );

    const registered: Array<string> = Array.from(
      index.matchAll(REGISTERED_MIGRATION),
    ).map((match: RegExpMatchArray): string => {
      return match[1]!;
    });

    expect(
      registered.filter((name: string): boolean => {
        return name === MIGRATION_NAME;
      }),
    ).toHaveLength(1);
    expect(registered[registered.length - 1]).toBe(
      "AddAuditLogMcpClientColumns",
    );
    expect(registered[registered.length - 2]).toBe(
      "BackfillIncidentCallTranscriptSignInAccount",
    );
    expect(registered.indexOf(MIGRATION_NAME)).toBeLessThan(
      registered.length - 2,
    );
  });

  test("has the name it is recorded under", () => {
    expect(new ClearServiceOnProviderLlmCostBudgets().name).toBe(
      MIGRATION_NAME,
    );
  });

  test("clears serviceId on Providers budgets that still have one, in one statement", async () => {
    query.mockResolvedValue([{ count: "4" }]);

    await new ClearServiceOnProviderLlmCostBudgets().migrate();

    const { sql, params } = statement();

    expect(sql).toContain(`UPDATE "LlmCostBudget"`);
    expect(sql).toContain(`SET "serviceId" = NULL`);
    expect(sql).not.toContain(`"spendSource" = NULL`);
    expect(sql).toContain(
      `WHERE "spendSource" = $1 AND "serviceId" IS NOT NULL`,
    );
    expect(sql).toContain(`COUNT(*)`);
    expect(params).toEqual([LlmBudgetSpendSource.Providers]);

    expect(infoLogs.join("\n")).toContain(
      `${MIGRATION_NAME}: cleared serviceId on 4 provider-account LLM cost budget(s).`,
    );
  });

  test("reads the count however the driver types it", async () => {
    query.mockResolvedValue([{ count: 2 }]);

    await new ClearServiceOnProviderLlmCostBudgets().migrate();

    expect(infoLogs.join("\n")).toContain(
      "cleared serviceId on 2 provider-account LLM cost budget(s).",
    );
  });

  test("nothing to clear: logs 0", async () => {
    query.mockResolvedValue([{ count: "0" }]);

    await new ClearServiceOnProviderLlmCostBudgets().migrate();

    expect(infoLogs.join("\n")).toContain(
      "cleared serviceId on 0 provider-account LLM cost budget(s).",
    );
  });

  test("an empty result reads as nothing cleared", async () => {
    query.mockResolvedValue([]);

    await new ClearServiceOnProviderLlmCostBudgets().migrate();

    expect(infoLogs.join("\n")).toContain(
      "cleared serviceId on 0 provider-account LLM cost budget(s).",
    );
  });

  test("a failing statement stops the chain rather than being swallowed", async () => {
    query.mockRejectedValue(new Error("db down"));

    await expect(
      new ClearServiceOnProviderLlmCostBudgets().migrate(),
    ).rejects.toThrow("db down");
  });

  test("rollback changes nothing", async () => {
    await new ClearServiceOnProviderLlmCostBudgets().rollback();

    expect(query).not.toHaveBeenCalled();
  });
});
