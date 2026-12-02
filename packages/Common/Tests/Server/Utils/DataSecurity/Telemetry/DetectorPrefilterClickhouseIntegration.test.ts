import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import { createClient, ClickHouseClient } from "@clickhouse/client";
import {
  ClickhousePassword,
  ClickhouseUsername,
} from "../../../../../Server/EnvironmentConfig";
import {
  SQL,
  Statement,
} from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import TableColumnType from "../../../../../Types/AnalyticsDatabase/TableColumnType";
import { JSONObject } from "../../../../../Types/JSON";
import BUILT_IN_DETECTORS from "../../../../../Utils/DataSecurity/Detectors/Index";
import {
  getDataTypePrefilter,
  getDetectorPrefilter,
  MAX_PREFILTER_RE2_SIZE,
  re2ProgramSize,
  toRe2Prefilter,
} from "../../../../../Utils/DataSecurity/DetectorPrefilter";
import { SeededRandom, seededRandom } from "../../../../Helpers/SeededRandom";
import { positivesOf } from "../../../../Utils/DataSecurity/DetectorPositives";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A DATA TYPE'S PATTERNS, AS CLICKHOUSE RUNS THEM (issue #9549).
 *
 * A search for the records a telemetry finding was seen in narrows by the
 * type's detectors written for RE2 (DetectorPrefilter): match(value,
 * expression), the expression bound as a parameter. Its unit test holds
 * the expressions to RE2's syntax and runs them as JavaScript; this sends
 * them to a real ClickHouse, which parses them itself before RE2 does:
 * every built-in detector's expression, and each data type's, must compile
 * there and match every text the detector's own pattern finds a candidate
 * in - a record it missed would be a record nobody is shown.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -p 127.0.0.1:8193:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 * then TEST_CLICKHOUSE_URL=http://localhost:8193 CLICKHOUSE_PASSWORD=test npx jest <this file>.
 * The suite creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(180000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `detector_prefilter_${process.pid}_${Date.now()}`;
const random: SeededRandom = seededRandom(9549);
let client: ClickHouseClient;

interface Pair {
  dataTypeId: string;
  expression: string;
  typeExpression: string;
  text: string;
}

function pairsOfEveryDetector(): Array<Pair> {
  const pairs: Array<Pair> = [];

  for (const detector of BUILT_IN_DETECTORS) {
    for (const text of positivesOf(detector, 20, random)) {
      pairs.push({
        dataTypeId: detector.dataTypeId,
        expression: getDetectorPrefilter(detector) || "",
        typeExpression:
          getDataTypePrefilter({ dataTypeId: detector.dataTypeId }) || "",
        text,
      });
    }
  }

  return pairs;
}

async function rowsOf(query: string): Promise<Array<JSONObject>> {
  const result: { json: () => Promise<unknown> } = await client.query({
    query,
    format: "JSONEachRow",
  });

  return (await result.json()) as Array<JSONObject>;
}

integration("a data type's patterns, in a real ClickHouse", () => {
  beforeAll(async (): Promise<void> => {
    // The real ClickHouse HTTP client needs Node timers with unref().
    jest.spyOn(globalThis, "setTimeout").mockImplementation(nodeSetTimeout);
    jest.spyOn(globalThis, "clearTimeout").mockImplementation(nodeClearTimeout);

    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "This integration suite requires a local ClickHouse server.",
      );
    }

    const admin: ClickHouseClient = createClient({
      url: endpoint!,
      username: ClickhouseUsername,
      password: ClickhousePassword,
      request_timeout: 120000,
    });
    await admin.command({ query: `CREATE DATABASE ${database}` });
    await admin.close();

    client = createClient({
      url: endpoint!,
      username: ClickhouseUsername,
      password: ClickhousePassword,
      database,
      request_timeout: 120000,
    });
    await client.command({
      query:
        "CREATE TABLE pairs (dataTypeId String, expression String, typeExpression String, text String) ENGINE = Memory",
    });
  });

  afterAll(async (): Promise<void> => {
    if (client) {
      try {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      } finally {
        await client.close();
      }
    }

    jest.restoreAllMocks();
  });

  test("every built-in detector's expression, and its type's, compiles and matches every text its pattern finds a candidate in", async () => {
    const pairs: Array<Pair> = pairsOfEveryDetector();

    // Every detector is drawn from, and written for RE2.
    expect(
      new Set(
        pairs.map((pair: Pair): string => {
          return pair.dataTypeId;
        }),
      ).size,
    ).toBe(
      new Set(
        BUILT_IN_DETECTORS.map((detector: { dataTypeId: string }): string => {
          return detector.dataTypeId;
        }),
      ).size,
    );
    expect(
      pairs.filter((pair: Pair): boolean => {
        return !pair.expression || !pair.typeExpression;
      }),
    ).toEqual([]);

    await client.insert({
      table: "pairs",
      values: pairs as unknown as Array<JSONObject>,
      format: "JSONEachRow",
    });

    const missed: Array<JSONObject> = await rowsOf(
      "SELECT dataTypeId, text FROM pairs WHERE NOT match(text, expression) OR NOT match(text, typeExpression)",
    );

    expect(missed).toEqual([]);
  });

  test("an expression bound as a statement's parameter reaches match() as written", async () => {
    const card: string = getDataTypePrefilter({
      dataTypeId: "credit-card-number",
    })!;
    const statement: Statement = SQL`SELECT match(${{
      type: TableColumnType.Text,
      value: "Charge failed for 4539 1488 0343 6467 at checkout",
    }}, ${{ type: TableColumnType.Text, value: card }}) AS found, match(${{
      type: TableColumnType.Text,
      value: "Charge failed: order 4417",
    }}, ${{ type: TableColumnType.Text, value: card }}) AS missing`;
    const result: { json: () => Promise<unknown> } = await client.query({
      query: statement.query,
      query_params: statement.query_params,
      format: "JSONEachRow",
    });

    expect(await result.json()).toEqual([{ found: 1, missing: 0 }]);
  });

  /*
   * A project's own pattern can nest repeats past RE2's budget of 1000, and
   * ClickHouse quotes a pattern RE2 refuses, whole, in its Error line and in
   * system.query_log's exception (#11623). Written for RE2, it never is:
   * each compiles, kept out of the plan as the search sends it, and still
   * matches what the pattern does. The control, as written, is refused.
   */
  test("a project's pattern of nested repeats past RE2's budget compiles, and matches; as written, RE2 refuses it", async () => {
    const PATTERNS: Array<[string, string, string]> = [
      ["(\\d{3}){1,500}", "g", "account 123456 closed"],
      ["(?:(?:x{10}){10}){11}", "g", "x".repeat(1100)],
      [
        "(?:[a-z0-9_.+-]{1,64}@[a-z0-9-]{1,63}(?:\\.[a-z0-9-]{1,63}){1,8}){1,5}",
        "gi",
        "sent to Alice@Example.org",
      ],
    ];

    for (const [source, flags, text] of PATTERNS) {
      const statement: Statement = SQL`SELECT match(${{
        type: TableColumnType.Text,
        value: text,
      }}, ${{
        type: TableColumnType.Text,
        value: toRe2Prefilter(source, flags)!,
        keepOutOfPlan: true,
      }}) AS found`;
      const result: { json: () => Promise<unknown> } = await client.query({
        query: statement.query,
        query_params: statement.query_params,
        format: "JSONEachRow",
      });

      expect({ source, rows: await result.json() }).toEqual({
        source,
        rows: [{ found: 1 }],
      });

      // The control: the same nesting as written is what RE2 refuses.
      await expect(
        client.query({
          query: "SELECT match({text:String}, {pattern:String}) AS found",
          query_params: { text, pattern: source },
          format: "JSONEachRow",
        }),
      ).rejects.toThrow(/invalid repetition size|bad repetition operator/);
    }
  });

  // A counted repeat, as the writer writes one: (?:...){n}.
  const COUNTED_REPEAT: RegExp = /\)\{\d/;

  // Whether the server's RE2 compiles an expression, and matches the text with it, kept out of the plan.
  async function matchesOnServer(
    text: string,
    expression: string,
  ): Promise<Array<unknown>> {
    const statement: Statement = SQL`SELECT match(${{
      type: TableColumnType.Text,
      value: text,
    }}, ${{
      type: TableColumnType.Text,
      value: expression,
      keepOutOfPlan: true,
    }}) AS found`;
    const result: { json: () => Promise<unknown> } = await client.query({
      query: statement.query,
      query_params: statement.query_params,
      format: "JSONEachRow",
    });

    return (await result.json()) as Array<unknown>;
  }

  /*
   * RE2 compiles a counted repeat as that many copies of what it repeats,
   * and refuses a program past its memory ("pattern too large - compile
   * failed"), quoted whole in the Error line (#11623): twenty .{1000} are
   * enough, and a project's own type comes near - nine [^@\s,;:<>"'()]{1000}
   * compile, a dozen of [^@\s]{1000} do not. Written for RE2, an expression
   * past the room drops its counts, compiles and still matches; written with
   * its counts, RE2 refuses it.
   */
  test("an expression RE2 has no room for compiles without its counts, and matches; with them, RE2 refuses it", async () => {
    for (const [source, text] of [
      [`${"[a-z]{0,1000}".repeat(500)}x`, "9: x"],
      [`${".{1000}".repeat(20)}`, "y".repeat(20000)],
    ] as Array<[string, string]>) {
      const expression: string = toRe2Prefilter(source, "g")!;

      expect(re2ProgramSize(expression)).toBeLessThanOrEqual(
        MAX_PREFILTER_RE2_SIZE,
      );
      expect({
        source: source.slice(0, 40),
        rows: await matchesOnServer(text, expression),
      }).toEqual({
        source: source.slice(0, 40),
        rows: [{ found: 1 }],
      });

      // The control: written for RE2 with its counts, RE2 has no room for it.
      await expect(
        matchesOnServer(
          text,
          toRe2Prefilter(source, "g", {}, Number.POSITIVE_INFINITY)!,
        ),
      ).rejects.toThrow(/pattern too large/);
    }
  });

  /*
   * The reckoning counts high: an expression of each kind of atom it puts at
   * its limit - ASCII, folded, a negated set, the dot as written here - is
   * one the server's RE2 compiles with its counts.
   */
  test("an expression reckoned at the limit compiles, whatever it repeats", async () => {
    for (const [source, flags] of [
      ["[a-z]{1000}".repeat(200), "g"],
      ["[a-z]{1000}".repeat(11), "gi"],
      ["[^@\\s]{1000}", "g"],
      [".{1000}".repeat(3), "g"],
      ["\\d{1,1000}".repeat(100), "g"],
    ] as Array<[string, string]>) {
      const expression: string = toRe2Prefilter(source, flags)!;
      const size: number = re2ProgramSize(expression);

      // Kept with its counts, near the limit.
      expect({
        source: source.slice(0, 40),
        counted: COUNTED_REPEAT.test(expression),
        near: size > MAX_PREFILTER_RE2_SIZE / 2,
      }).toEqual({
        source: source.slice(0, 40),
        counted: true,
        near: true,
      });
      expect({
        source: source.slice(0, 40),
        rows: await matchesOnServer("x", expression),
      }).toEqual({
        source: source.slice(0, 40),
        rows: [{ found: 0 }],
      });
    }
  });
});
