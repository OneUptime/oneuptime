import { describe, expect, test } from "@jest/globals";
import {
  MAX_HEX_PARAMETER_LENGTH,
  SQL,
  Statement,
  toArrayText,
} from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../../Types/BaseDatabase/IncludesNone";
import Search from "../../../../Types/BaseDatabase/Search";
import BadDataException from "../../../../Types/Exception/BadDataException";
import ObjectID from "../../../../Types/ObjectID";
import { SECURITY_SCAN_WORDS } from "../../../../Utils/SecurityEvent/SecurityScanWords";
import {
  clickHousePlanLogLines,
  decodedQueryParams,
  echoStatement,
  echoStatementAsPlanned,
  echoStatementAsWritten,
  isWholeStatementOutOfPlan,
  readStatementValues,
  statementUrlQuery,
} from "../../../Helpers/StatementEcho";

/*
 * KEPT OUT OF THE PLAN (issue #10571). Hex keeps a text out of the query
 * ClickHouse writes down, but ClickHouse folds unhex of a constant into
 * the text it decodes to while it plans the query, and prints the planned
 * condition, constants and all: 24.8 at Trace as it moves it to PREWHERE,
 * 25.8 and 26.3 at Debug in the query condition cache's line. A parameter
 * marked keepOutOfPlan is decoded from identity() of its hex, which is
 * never folded:
 *
 *   {p0:String}          is sent as   unhex(identity({p0:String}))
 *   {p1:Array(String)}   is sent as   CAST(unhex(identity({p1:String})), 'Array(String)')
 *
 * so the plan holds the hex. IN cannot read such a value, so an IN list
 * is refused, and nothing else changes: sendAsHex and the hex of a text
 * that holds a scan word stay foldable, so IN lists and skip indexes go on
 * reading them.
 */

function hex(text: string): string {
  return Buffer.from(text, "utf8").toString("hex");
}

function wordsIn(text: string): Array<string> {
  const lower: string = text.toLowerCase();

  return SECURITY_SCAN_WORDS.filter((word: string): boolean => {
    return lower.includes(word);
  });
}

describe("Statement: keepOutOfPlan", () => {
  test("a text: unhex of identity() of a String parameter holding its hex", () => {
    const statement: Statement = SQL`SELECT count() FROM logs WHERE positionCaseInsensitive(body, ${{
      type: TableColumnType.Text,
      value: "${jndi:",
      keepOutOfPlan: true,
    }}) > 0`;

    expect(statement.query).toBe(
      "SELECT count() FROM logs WHERE positionCaseInsensitive(body, unhex(identity({p0:String}))) > 0",
    );
    expect(statement.query_params).toStrictEqual({ p0: hex("${jndi:") });
    expect(readStatementValues(statement)).toEqual(["${jndi:"]);
    expect(decodedQueryParams(statement)).toEqual({ p0: "${jndi:" });
  });

  test("a text array: one String parameter, its text's hex, read back by CAST from identity()", () => {
    const words: Array<string> = ["union select", "it's", "a\\b", "cef:"];
    const statement: Statement = SQL`SELECT count() FROM logs WHERE multiSearchAnyCaseInsensitive(body, ${{
      type: TableColumnType.ArrayText,
      value: words,
      keepOutOfPlan: true,
    }})`;

    expect(statement.query).toBe(
      "SELECT count() FROM logs WHERE multiSearchAnyCaseInsensitive(body, CAST(unhex(identity({p0:String})), 'Array(String)'))",
    );
    expect(statement.query_params).toStrictEqual({
      p0: hex(toArrayText(words)),
    });
    expect(readStatementValues(statement)).toEqual([words]);
  });

  test("a text that holds no scan word is kept out too: a scan's whole vocabulary is", () => {
    const statement: Statement = SQL`SELECT ${{
      type: TableColumnType.Text,
      value: "audit.k8s.io/",
      keepOutOfPlan: true,
    }}, ${{
      type: TableColumnType.ArrayText,
      value: ['"code":401', '"code":403'],
      keepOutOfPlan: true,
    }}`;

    expect(statement.query).toBe(
      "SELECT unhex(identity({p0:String})), CAST(unhex(identity({p1:String})), 'Array(String)')",
    );
    expect(readStatementValues(statement)).toEqual([
      "audit.k8s.io/",
      ['"code":401', '"code":403'],
    ]);
  });

  test("a search: its escaped pattern, kept out of the plan", () => {
    const statement: Statement = SQL`SELECT count() FROM logs WHERE body ILIKE ${{
      type: TableColumnType.Text,
      value: new Search("100%_${jndi:"),
      keepOutOfPlan: true,
    }}`;

    expect(statement.query).toBe(
      "SELECT count() FROM logs WHERE body ILIKE unhex(identity({p0:String}))",
    );
    expect(readStatementValues(statement)).toEqual(["%100\\%\\_${jndi:%"]);
  });

  test("the empty text is kept out as one empty piece, and the empty array stays [], which has no words", () => {
    const statement: Statement = SQL`SELECT ${{
      type: TableColumnType.Text,
      value: "",
      keepOutOfPlan: true,
    }}, ${{
      type: TableColumnType.ArrayText,
      value: [],
      keepOutOfPlan: true,
    }}`;

    expect(statement.query).toBe(
      "SELECT unhex(identity({p0:String})), {p1:Array(String)}",
    );
    expect(statement.query_params).toStrictEqual({ p0: "", p1: [] });
    expect(readStatementValues(statement)).toEqual(["", []]);
  });

  test("never changes what is not text: numbers, dates and ids are sent as always", () => {
    const projectId: ObjectID = new ObjectID(
      "0192f1a0-0000-7000-8000-000000010571",
    );
    const statement: Statement = SQL`SELECT ${{
      type: TableColumnType.Number,
      value: 5,
      keepOutOfPlan: true,
    }}, ${{
      type: TableColumnType.Date,
      value: new Date("2026-11-29T07:39:27.000Z"),
      keepOutOfPlan: true,
    }}, ${{
      type: TableColumnType.ObjectID,
      value: projectId,
      keepOutOfPlan: true,
    }}`;

    expect(statement.query).toBe(
      "SELECT {p0:Int32}, {p1:DateTime}, {p2:String}",
    );
    expect(statement.query_params["p2"]).toBe(projectId.toString());
  });

  test("an IN list is refused: ClickHouse builds IN's set while it plans the query", () => {
    for (const value of [
      new Includes(["${jndi:", "union select"]),
      new IncludesNone(["${jndi:"]),
      new Includes([1, 2]),
    ]) {
      expect(() => {
        return SQL`SELECT count() FROM logs WHERE body IN ${{
          type: TableColumnType.Text,
          value,
          keepOutOfPlan: true,
        }}`.query;
      }).toThrow(BadDataException);
    }
  });
});

describe("Statement: what is not kept out of the plan is sent as before", () => {
  test("sendAsHex and a text that holds a scan word stay foldable, so IN and skip indexes read them", () => {
    const statement: Statement = SQL`SELECT count() FROM logs WHERE body IN ${{
      type: TableColumnType.Text,
      value: new Includes(["${jndi:", "union select"]),
    }} AND positionCaseInsensitive(body, ${{
      type: TableColumnType.Text,
      value: "${jndi:",
    }}) > 0 AND has(${{
      type: TableColumnType.ArrayText,
      value: ["login", "4625"],
      sendAsHex: true,
    }}, body)`;

    expect(statement.query).toBe(
      "SELECT count() FROM logs WHERE body IN CAST(unhex({p0:String}), 'Array(String)') AND positionCaseInsensitive(body, unhex({p1:String})) > 0 AND has(CAST(unhex({p2:String}), 'Array(String)'), body)",
    );
    expect(statement.query).not.toContain("identity(");
    expect(isWholeStatementOutOfPlan(statement)).toBe(false);
  });

  test("a statement can hold both: each parameter is rendered its own way, in its own place", () => {
    const statement: Statement = SQL`SELECT count() FROM logs WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: new ObjectID("0192f1a0-0000-7000-8000-000000010571"),
    }} AND body IN ${{
      type: TableColumnType.Text,
      value: new Includes(["${jndi:"]),
    }} AND multiSearchAnyCaseInsensitive(body, ${{
      type: TableColumnType.ArrayText,
      value: ["${jndi:", "%24%7bjndi"],
      keepOutOfPlan: true,
    }}) AND serviceName = ${{
      type: TableColumnType.Text,
      value: "checkout-api",
    }}`;

    expect(statement.query).toBe(
      "SELECT count() FROM logs WHERE projectId = {p0:String} AND body IN CAST(unhex({p1:String}), 'Array(String)') AND multiSearchAnyCaseInsensitive(body, CAST(unhex(identity({p2:String})), 'Array(String)')) AND serviceName = {p3:String}",
    );
    expect(readStatementValues(statement)).toEqual([
      "0192f1a0-0000-7000-8000-000000010571",
      ["${jndi:"],
      ["${jndi:", "%24%7bjndi"],
      "checkout-api",
    ]);
  });
});

describe("Statement: a value kept out of the plan, longer than one parameter holds", () => {
  test("a text in pieces: each piece's hex through identity(), joined by concat", () => {
    const text: string = `\${jndi:${"a".repeat(MAX_HEX_PARAMETER_LENGTH / 2)}`;
    const statement: Statement = SQL`SELECT ${{
      type: TableColumnType.Text,
      value: text,
      keepOutOfPlan: true,
    }}`;

    expect(statement.query).toBe(
      "SELECT concat(unhex(identity({p0_0:String})), unhex(identity({p0_1:String})))",
    );

    for (const value of Object.values(statement.query_params)) {
      expect(String(value).length).toBeLessThanOrEqual(
        MAX_HEX_PARAMETER_LENGTH,
      );
      expect(String(value).length % 2).toBe(0);
    }

    expect(readStatementValues(statement)).toEqual([text]);
    expect(decodedQueryParams(statement)).toEqual({ p0: text });
  });

  test("an array in pieces, joined before the CAST reads it, a character cut between two made whole", () => {
    const words: Array<string> = Array.from(
      { length: 9000 },
      (_value: unknown, index: number): string => {
        return `\${jndi:ldap://例え.example/${index}`;
      },
    );
    const statement: Statement = SQL`SELECT multiSearchAnyCaseInsensitive(body, ${{
      type: TableColumnType.ArrayText,
      value: words,
      keepOutOfPlan: true,
    }})`;
    const pieces: number = Math.ceil(
      (Buffer.byteLength(toArrayText(words), "utf8") * 2) /
        MAX_HEX_PARAMETER_LENGTH,
    );

    expect(pieces).toBeGreaterThan(2);
    expect(statement.query).toBe(
      `SELECT multiSearchAnyCaseInsensitive(body, CAST(concat(${Array.from(
        { length: pieces },
        (_value: unknown, index: number): string => {
          return `unhex(identity({p0_${index}:String}))`;
        },
      ).join(", ")}), 'Array(String)'))`,
    );
    expect(readStatementValues(statement)).toEqual([words]);
  });
});

describe("Statement: what ClickHouse prints of the plan", () => {
  function scanCondition(keepOutOfPlan: boolean): Statement {
    return SQL`SELECT _id FROM logs WHERE (multiSearchAnyCaseInsensitive(body, ${{
      type: TableColumnType.ArrayText,
      value: ["failed password", "${jndi:", "%24%7bjndi", "union select"],
      sendAsHex: true,
      keepOutOfPlan,
    }}) OR positionCaseInsensitive(body, ${{
      type: TableColumnType.Text,
      value: "audit.k8s.io/",
      sendAsHex: true,
      keepOutOfPlan,
    }}) > 0)`;
  }

  test("kept out of the plan, the planned condition holds the hex and no word", () => {
    const statement: Statement = scanCondition(true);
    const planned: string = echoStatementAsPlanned(statement);

    expect(isWholeStatementOutOfPlan(statement)).toBe(true);
    expect(planned).toContain("unhex(identity('");
    expect(planned).toContain(hex("audit.k8s.io/"));
    expect(wordsIn(planned)).toEqual([]);
    expect(planned).not.toContain("audit.k8s.io/");

    for (const line of clickHousePlanLogLines(planned)) {
      expect(wordsIn(line)).toEqual([]);
    }
  });

  test("control: folded, as sendAsHex alone sends it, the planned condition spells every word", () => {
    const statement: Statement = scanCondition(false);
    const planned: string = echoStatementAsPlanned(statement);

    // What ClickHouse writes down of the query is hex either way.
    expect(wordsIn(echoStatement(statement))).toEqual([]);
    expect(wordsIn(statementUrlQuery(statement))).toEqual([]);
    // What it prints of the plan is not.
    expect(wordsIn(planned)).toEqual(
      expect.arrayContaining([
        "failed password",
        "${jndi:",
        "%24%7bjndi",
        "union select",
      ]),
    );
    expect(planned).toContain("'audit.k8s.io/'");
    expect(planned).toBe(echoStatementAsWritten(statement));
  });

  test("what ClickHouse writes down of the query, and the URL it is sent in, hold no word either way", () => {
    for (const keepOutOfPlan of [true, false]) {
      const statement: Statement = scanCondition(keepOutOfPlan);

      expect(wordsIn(echoStatement(statement))).toEqual([]);
      expect(wordsIn(statement.query)).toEqual([]);
      expect(wordsIn(decodeURIComponent(statementUrlQuery(statement)))).toEqual(
        [],
      );
    }
  });
});
