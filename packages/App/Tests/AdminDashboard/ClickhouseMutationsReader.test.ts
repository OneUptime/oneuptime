import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { getClickhouseMutations } from "../../API/AdminHealthClickhouseMutations";
import { ClickhouseAppInstance } from "Common/Server/Infrastructure/ClickhouseDatabase";
import logger from "Common/Server/Utils/Logger";
import {
  ClickhouseMutationsAnswer,
  UNCHECKED_CLICKHOUSE_MUTATIONS,
} from "Common/Types/InstallationHealth/ClickhouseMutations";
import { JSONObject } from "Common/Types/JSON";
import {
  MESSAGE_WITH_A_SECRET,
  MESSAGE_WITH_A_SECRET_SCRUBBED,
} from "./MessageWithASecret";

/*
 * What the ClickHouse page's "Mutations and merges" card reads (#12791):
 * the unfinished and failed mutations from system.mutations, why each
 * failed with secrets masked, the merges running and the settings that
 * bound inserts. Never a mutation's command, which can hold the values of
 * rows. ClickHouse here is a stand-in that answers each query by the table
 * it reads.
 */

type Answer = Array<JSONObject> | Error;

// The column that holds a mutation's statement, and with it values of rows.
const COMMAND_COLUMN: RegExp = /\bcommand\b/i;

interface StandIn {
  queries: Array<string>;
}

function standIn(answers: {
  summary?: Answer;
  mutations?: Answer;
  merges?: Answer;
  settings?: Answer;
}): StandIn {
  const queries: Array<string> = [];

  const answerFor: (sql: string) => Answer = (sql: string): Answer => {
    if (sql.includes("system.server_settings")) {
      return answers.settings || [];
    }

    if (sql.includes("system.merges")) {
      return answers.merges || [{ merges: 0 }];
    }

    if (sql.includes("countIf")) {
      return answers.summary || [{ unfinished: 0, failed: 0 }];
    }

    return answers.mutations || [];
  };

  jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue({
    query: async (options: {
      query: string;
    }): Promise<{ json: () => Promise<JSONObject> }> => {
      queries.push(options.query);

      const answer: Answer = answerFor(options.query);

      if (answer instanceof Error) {
        throw answer;
      }

      return {
        json: async (): Promise<JSONObject> => {
          return { data: answer };
        },
      };
    },
  } as unknown as ReturnType<typeof ClickhouseAppInstance.getDataSource>);

  return { queries };
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the mutations and merges ClickHouse has", () => {
  test("lists each unfinished or failed mutation, why it failed with secrets masked, the merges and the settings", async () => {
    jest.spyOn(logger, "debug").mockImplementation((): void => {});
    standIn({
      summary: [{ unfinished: "2", failed: "1" }],
      mutations: [
        {
          database: "oneuptime",
          table: "LogItemV2",
          mutation_id: "mutation_7.txt",
          parts_to_do: "12",
          create_time: "2026-12-04 08:00:00",
          latest_fail_time: "2026-12-04 09:00:00",
          latest_fail_reason:
            "Code: 1000. Poco::Exception: http://default:hunter2@backup:8123 refused",
        },
        {
          database: "oneuptime",
          table: "SpanItemV2",
          mutation_id: "mutation_8.txt",
          parts_to_do: 3,
          create_time: "2026-12-04 08:30:00",
          // ClickHouse's "never": the epoch.
          latest_fail_time: "1970-01-01 00:00:00",
          latest_fail_reason: "",
        },
      ],
      merges: [{ merges: "4" }],
      settings: [{ name: "background_pool_size", value: 16 }],
    });

    const answer: ClickhouseMutationsAnswer = await getClickhouseMutations();

    expect(answer.checked).toBe(true);
    expect(answer.unfinished).toBe(2);
    expect(answer.failed).toBe(1);
    expect(answer.activeMerges).toBe(4);
    expect(answer.settings).toEqual([
      { name: "background_pool_size", value: "16" },
    ]);
    expect(answer.mutations).toHaveLength(2);
    expect(answer.mutations[0]).toEqual({
      database: "oneuptime",
      table: "LogItemV2",
      mutationId: "mutation_7.txt",
      partsToDo: 12,
      createdAt: expect.stringMatching(/^2026-12-04T/),
      failedAt: expect.stringMatching(/^2026-12-04T/),
      failReason: expect.stringContaining("***REDACTED***"),
    });
    expect(answer.mutations[0]?.failReason).not.toContain("hunter2");
    expect(answer.mutations[1]).toEqual(
      expect.objectContaining({
        mutationId: "mutation_8.txt",
        partsToDo: 3,
        failedAt: null,
        failReason: null,
      }),
    );
  });

  test("says why a mutation failed in words, the word after a keyword too, with the secret out (#13393)", async () => {
    jest.spyOn(logger, "debug").mockImplementation((): void => {});
    standIn({
      summary: [{ unfinished: "1", failed: "1" }],
      mutations: [
        {
          database: "oneuptime",
          table: "LogItemV2",
          mutation_id: "mutation_7.txt",
          parts_to_do: "12",
          create_time: "2026-12-04 08:00:00",
          latest_fail_time: "2026-12-04 09:00:00",
          latest_fail_reason: MESSAGE_WITH_A_SECRET,
        },
      ],
    });

    const answer: ClickhouseMutationsAnswer = await getClickhouseMutations();

    expect(answer.mutations[0]?.failReason).toBe(
      MESSAGE_WITH_A_SECRET_SCRUBBED,
    );
  });

  test("never reads a mutation's command, and bounds each query's time", async () => {
    jest.spyOn(logger, "debug").mockImplementation((): void => {});
    const { queries } = standIn({});

    await getClickhouseMutations();

    expect(queries.length).toBeGreaterThanOrEqual(3);

    for (const sql of queries) {
      expect({ sql, readsCommand: COMMAND_COLUMN.test(sql) }).toEqual({
        sql,
        readsCommand: false,
      });
      expect(sql).toContain("max_execution_time");
    }
  });

  test("an older ClickHouse without system.server_settings still lists the mutations", async () => {
    jest.spyOn(logger, "debug").mockImplementation((): void => {});
    standIn({
      summary: [{ unfinished: 1, failed: 0 }],
      mutations: [
        {
          database: "oneuptime",
          table: "LogItemV2",
          mutation_id: "mutation_9.txt",
          parts_to_do: 1,
          create_time: "2026-12-04 08:00:00",
          latest_fail_time: "1970-01-01 00:00:00",
          latest_fail_reason: "",
        },
      ],
      settings: new Error("Table system.server_settings does not exist"),
    });

    const answer: ClickhouseMutationsAnswer = await getClickhouseMutations();

    expect(answer.checked).toBe(true);
    expect(answer.mutations).toHaveLength(1);
    expect(answer.settings).toEqual([]);
  });

  test("says it could not check when ClickHouse is not connected, or does not answer", async () => {
    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue(null);

    expect(await getClickhouseMutations()).toEqual(
      UNCHECKED_CLICKHOUSE_MUTATIONS,
    );

    jest.restoreAllMocks();
    jest.spyOn(logger, "error").mockImplementation((): void => {});
    standIn({ summary: new Error("Timeout exceeded: elapsed 10 seconds") });

    expect(await getClickhouseMutations()).toEqual(
      UNCHECKED_CLICKHOUSE_MUTATIONS,
    );
  });
});
