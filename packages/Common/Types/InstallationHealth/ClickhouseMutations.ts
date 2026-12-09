import { JSONObject } from "../JSON";

/*
 * CLICKHOUSE'S MUTATIONS AND MERGES, ON EVERY EDITION (#12791).
 *
 * A mutation - an ALTER TABLE ... UPDATE or DELETE, such as a retention
 * delete - that keeps failing holds up its table: ClickHouse retries it,
 * the mutations after it wait, and its parts are merged around it. OneUptime
 * Health says when one failed (ClickhouseFailedMutations) and when ClickHouse
 * refuses inserts (ClickhouseInsertBackpressure). The ClickHouse page of
 * OneUptime Health shows, on the Community Edition too, the mutations that
 * are unfinished or failed, why each failed, the statement that kills it,
 * and the merges running (GET /admin/health/clickhouse-mutations).
 *
 * A mutation's command is never read: it can hold the values of rows. Its
 * failure reason is ClickHouse's own error, with secrets masked.
 */

export interface ClickhouseMutation {
  database: string;
  table: string;
  mutationId: string;
  // Parts it still has to change.
  partsToDo: number | null;
  createdAt: string | null;
  // When it last failed, and why: null while it has not.
  failedAt: string | null;
  failReason: string | null;
}

export interface ClickhouseSetting {
  name: string;
  value: string;
}

export interface ClickhouseMutationsAnswer {
  // False while ClickHouse does not answer: nothing below was read.
  checked: boolean;
  unfinished: number | null;
  failed: number | null;
  // Unfinished or failed, oldest first: at most CLICKHOUSE_MUTATIONS_LISTED.
  mutations: Array<ClickhouseMutation>;
  activeMerges: number | null;
  // How many queries and inserts ClickHouse runs at once, and its merge pool.
  settings: Array<ClickhouseSetting>;
}

export const CLICKHOUSE_MUTATIONS_LISTED: number = 50;

export const CLICKHOUSE_INSERT_SETTINGS: ReadonlyArray<string> = [
  "background_pool_size",
  "max_concurrent_insert_queries",
  "max_concurrent_queries",
];

export const UNCHECKED_CLICKHOUSE_MUTATIONS: ClickhouseMutationsAnswer = {
  checked: false,
  unfinished: null,
  failed: null,
  mutations: [],
  activeMerges: null,
  settings: [],
};

// A ClickHouse string literal: quoted, its backslashes and quotes escaped.
export const quoteClickhouseString: (value: string) => string = (
  value: string,
): string => {
  return `'${value.replace(/\\/g, "\\\\").replace(/'/g, "\\'")}'`;
};

/*
 * The statement that kills one mutation, for the admin to run with
 * clickhouse-client: it names the mutation by its database, table and ID,
 * so it kills that one and no other.
 */
export const getKillMutationStatement: (
  mutation: Pick<ClickhouseMutation, "database" | "table" | "mutationId">,
) => string = (
  mutation: Pick<ClickhouseMutation, "database" | "table" | "mutationId">,
): string => {
  return `KILL MUTATION WHERE database = ${quoteClickhouseString(mutation.database)} AND table = ${quoteClickhouseString(mutation.table)} AND mutation_id = ${quoteClickhouseString(mutation.mutationId)};`;
};

const readString: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && value.trim() ? value : null;
};

const readCount: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  const count: number =
    typeof value === "number" ? value : Number(readString(value) ?? NaN);

  return Number.isFinite(count) && count >= 0 ? Math.floor(count) : null;
};

const isObject: (value: unknown) => value is JSONObject = (
  value: unknown,
): value is JSONObject => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

/*
 * The answer of GET /admin/health/clickhouse-mutations, read in a browser,
 * or null when it is not one. A row that is not a mutation is left out.
 */
export const parseClickhouseMutationsAnswer: (
  value: unknown,
) => ClickhouseMutationsAnswer | null = (
  value: unknown,
): ClickhouseMutationsAnswer | null => {
  if (!isObject(value) || typeof value["checked"] !== "boolean") {
    return null;
  }

  const mutations: Array<ClickhouseMutation> = [];

  for (const row of Array.isArray(value["mutations"])
    ? (value["mutations"] as Array<unknown>)
    : []) {
    if (!isObject(row)) {
      continue;
    }

    const database: string | null = readString(row["database"]);
    const table: string | null = readString(row["table"]);
    const mutationId: string | null = readString(row["mutationId"]);

    if (!database || !table || !mutationId) {
      continue;
    }

    mutations.push({
      database,
      table,
      mutationId,
      partsToDo: readCount(row["partsToDo"]),
      createdAt: readString(row["createdAt"]),
      failedAt: readString(row["failedAt"]),
      failReason: readString(row["failReason"]),
    });
  }

  const settings: Array<ClickhouseSetting> = [];

  for (const row of Array.isArray(value["settings"])
    ? (value["settings"] as Array<unknown>)
    : []) {
    if (!isObject(row)) {
      continue;
    }

    const name: string | null = readString(row["name"]);
    const settingValue: string | null = readString(row["value"]);

    if (name && settingValue !== null) {
      settings.push({ name, value: settingValue });
    }
  }

  return {
    checked: value["checked"],
    unfinished: readCount(value["unfinished"]),
    failed: readCount(value["failed"]),
    mutations,
    activeMerges: readCount(value["activeMerges"]),
    settings,
  };
};
