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
import ObjectID from "../../../../Types/ObjectID";
import {
  SECURITY_SCAN_WORDS,
  holdsSecurityScanWord,
} from "../../../../Utils/SecurityEvent/SecurityScanWords";
import {
  clickHousePlanLogLines,
  decodedQueryParams,
  echoStatement,
  echoStatementAsPlanned,
  echoStatementAsWritten,
  echoStatementToShards,
  isWholeStatementOutOfPlan,
  readStatementValues,
  statementAsSentBefore,
  statementUrlQuery,
} from "../../../Helpers/StatementEcho";

/*
 * KEPT OUT OF THE PLAN (issues #10571, #11622, #11623). Hex keeps a text
 * out of the query ClickHouse writes down, but ClickHouse folds unhex of a
 * constant into the text it decodes to while it plans the query, prints
 * the planned condition, constants and all - 24.8 at Trace as it moves it
 * to PREWHERE, 25.8 to 26.7 at Debug in the query condition cache's line -
 * and sends each shard of a Distributed table the query with the folded
 * text in it. A parameter marked keepOutOfPlan is decoded from identity()
 * of its hex, which is never folded:
 *
 *   {p0:String}          is sent as   unhex(identity({p0:String}))
 *   {p1:Array(String)}   is sent as   CAST(unhex(identity({p1:String})), 'Array(String)')
 *
 * so the plan, and a shard's query, hold the hex. An IN list is a set
 * built from a subquery, which the indexes prune by as by the list itself,
 * and readByIndex decodes a text or an array a bloom filter reads by a
 * scalar subquery:
 *
 *   {p2:Array(String)}   is sent as   (SELECT arrayJoin(CAST(unhex(identity({p2:String})), 'Array(String)')))
 *   {p3:Array(String)}   is sent as   (SELECT CAST(unhex(identity({p3:String})), 'Array(String)'))
 *
 * Nothing else changes: sendAsHex and the hex of a text that holds a scan
 * word stay foldable, as before.
 */

// What the address search binds: an address a person typed, and the project's keyed token for it.
const ADDRESS: string = "203.0.113.7";
const TOKEN: string = "[HASHED:3f9a1c0be27d4e5a]";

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

  test("an IN list is a set ClickHouse builds from a subquery, which the indexes still prune by (#11623)", () => {
    const statement: Statement = SQL`SELECT count() FROM logs WHERE attributes['client.address'] IN ${{
      type: TableColumnType.Text,
      value: new Includes([ADDRESS, TOKEN]),
      keepOutOfPlan: true,
    }} AND body NOT IN ${{
      type: TableColumnType.Text,
      value: new IncludesNone(["${jndi:", "alice@example.org"]),
      keepOutOfPlan: true,
    }}`;

    expect(statement.query).toBe(
      "SELECT count() FROM logs WHERE attributes['client.address'] IN (SELECT arrayJoin(CAST(unhex(identity({p0:String})), 'Array(String)'))) AND body NOT IN (SELECT arrayJoin(CAST(unhex(identity({p1:String})), 'Array(String)')))",
    );
    expect(statement.query_params).toStrictEqual({
      p0: hex(toArrayText([ADDRESS, TOKEN])),
      p1: hex(toArrayText(["${jndi:", "alice@example.org"])),
    });
    expect(readStatementValues(statement)).toEqual([
      [ADDRESS, TOKEN],
      ["${jndi:", "alice@example.org"],
    ]);
    expect(isWholeStatementOutOfPlan(statement)).toBe(true);
  });

  test("a list in the caller's own parentheses reads the same: IN ((SELECT ...))", () => {
    const statement: Statement = SQL`SELECT count() FROM flows WHERE srcIp IN (${{
      type: TableColumnType.Text,
      value: new Includes([ADDRESS]),
      keepOutOfPlan: true,
    }})`;

    expect(statement.query).toBe(
      "SELECT count() FROM flows WHERE srcIp IN ((SELECT arrayJoin(CAST(unhex(identity({p0:String})), 'Array(String)'))))",
    );
    expect(readStatementValues(statement)).toEqual([[ADDRESS]]);
  });

  test("an empty list is sent as always, an empty array - it holds nothing - and a list of numbers or ids too", () => {
    const statement: Statement = SQL`SELECT ${{
      type: TableColumnType.Text,
      value: new Includes([]),
      keepOutOfPlan: true,
    }}, ${{
      type: TableColumnType.Number,
      value: new Includes([1, 2]),
      keepOutOfPlan: true,
    }}, ${{
      type: TableColumnType.ObjectID,
      value: new Includes([
        new ObjectID("0192f1a0-0000-7000-8000-000000011623"),
      ]),
      keepOutOfPlan: true,
    }}`;

    // An empty list was always typed as numbers: [] has no element to say otherwise.
    expect(statement.query).toBe(
      "SELECT {p0:Array(Int32)}, {p1:Array(Int32)}, {p2:Array(String)}",
    );
    expect(statement.query_params).toStrictEqual({
      p0: [],
      p1: [1, 2],
      p2: ["0192f1a0-0000-7000-8000-000000011623"],
    });
  });

  test("a long list goes in pieces, each through identity(), joined before the CAST reads it", () => {
    const addresses: Array<string> = Array.from(
      { length: 9000 },
      (_value: unknown, index: number): string => {
        return `198.51.${Math.floor(index / 256) % 256}.${index % 256}`;
      },
    );
    const statement: Statement = SQL`SELECT count() FROM logs WHERE attributes['client.address'] IN ${{
      type: TableColumnType.Text,
      value: new Includes(addresses),
      keepOutOfPlan: true,
    }}`;
    const pieces: number = Math.ceil(
      (Buffer.byteLength(toArrayText(addresses), "utf8") * 2) /
        MAX_HEX_PARAMETER_LENGTH,
    );

    expect(pieces).toBeGreaterThan(1);
    expect(statement.query).toBe(
      `SELECT count() FROM logs WHERE attributes['client.address'] IN (SELECT arrayJoin(CAST(concat(${Array.from(
        { length: pieces },
        (_value: unknown, index: number): string => {
          return `unhex(identity({p0_${index}:String}))`;
        },
      ).join(", ")}), 'Array(String)')))`,
    );
    expect(readStatementValues(statement)).toEqual([addresses]);
  });
});

describe("Statement: readByIndex", () => {
  test("an array a bloom filter reads through hasAny is decoded by a scalar subquery", () => {
    const statement: Statement = SQL`SELECT count() FROM spans WHERE hasAny(mapValues(attributes), ${{
      type: TableColumnType.ArrayText,
      value: [ADDRESS, "alice@example.org"],
      readByIndex: true,
    }})`;

    expect(statement.query).toBe(
      "SELECT count() FROM spans WHERE hasAny(mapValues(attributes), (SELECT CAST(unhex(identity({p0:String})), 'Array(String)')))",
    );
    expect(statement.query_params).toStrictEqual({
      p0: hex(toArrayText([ADDRESS, "alice@example.org"])),
    });
    expect(readStatementValues(statement)).toEqual([
      [ADDRESS, "alice@example.org"],
    ]);
    expect(isWholeStatementOutOfPlan(statement)).toBe(true);
  });

  test("a text a bloom filter reads through has, decoded by a scalar subquery: kept out of the plan with no scan word in it", () => {
    const statement: Statement = SQL`SELECT count() FROM spans WHERE has(mapValues(attributes), ${{
      type: TableColumnType.Text,
      value: "alice@example.org",
      readByIndex: true,
    }})`;

    expect(statement.query).toBe(
      "SELECT count() FROM spans WHERE has(mapValues(attributes), (SELECT unhex(identity({p0:String}))))",
    );
    expect(readStatementValues(statement)).toEqual(["alice@example.org"]);
  });

  test("an IN list it marks is the same set as keepOutOfPlan's, and the empty array, numbers and dates are sent as always", () => {
    const statement: Statement = SQL`SELECT ${{
      type: TableColumnType.Text,
      value: new Includes([ADDRESS]),
      readByIndex: true,
    }}, ${{
      type: TableColumnType.ArrayText,
      value: [],
      readByIndex: true,
    }}, ${{
      type: TableColumnType.Number,
      value: 7,
      readByIndex: true,
    }}, ${{
      type: TableColumnType.Date,
      value: new Date("2026-11-29T07:39:27.000Z"),
      readByIndex: true,
    }}`;

    expect(statement.query).toBe(
      "SELECT (SELECT arrayJoin(CAST(unhex(identity({p0:String})), 'Array(String)'))), {p1:Array(String)}, {p2:Int32}, {p3:DateTime}",
    );
  });
});

describe("statementAsSentBefore: a statement as it was sent before its values were kept out", () => {
  test("every form kept out of the plan is the parameter it was: plain, or a scan word's folded hex", () => {
    const statement: Statement = SQL`SELECT count() FROM logs WHERE attributes['client.address'] IN ${{
      type: TableColumnType.Text,
      value: new Includes([ADDRESS, TOKEN]),
      keepOutOfPlan: true,
    }} AND body ILIKE ${{
      type: TableColumnType.Text,
      value: "%alice@example.org%",
      keepOutOfPlan: true,
    }} AND hasAny(mapValues(attributes), ${{
      type: TableColumnType.ArrayText,
      value: ["alice@example.org"],
      readByIndex: true,
    }}) AND body ILIKE ${{
      type: TableColumnType.Text,
      value: "%${jndi:%",
      keepOutOfPlan: true,
    }} AND severityText = ${{ type: TableColumnType.Text, value: "Error" }}`;
    const before: Statement = statementAsSentBefore(
      statement,
      holdsSecurityScanWord,
    );

    expect(before.query).toBe(
      "SELECT count() FROM logs WHERE attributes['client.address'] IN {p0:Array(String)} AND body ILIKE {p1:String} AND hasAny(mapValues(attributes), {p2:Array(String)}) AND body ILIKE unhex({p3:String}) AND severityText = {p4:String}",
    );
    expect(before.query_params).toEqual({
      p0: [ADDRESS, TOKEN],
      p1: "%alice@example.org%",
      p2: ["alice@example.org"],
      p3: hex("%${jndi:%"),
      p4: "Error",
    });
    // As before: the address beside its token, in what ClickHouse writes down.
    expect(echoStatement(before)).toContain(`['${ADDRESS}', '${TOKEN}']`);
    expect(echoStatement(statement)).not.toContain(ADDRESS);
  });
});

describe("Statement: what a Distributed table sends each shard (#11623)", () => {
  function addressRead(keepOutOfPlan: boolean): Statement {
    return SQL`SELECT count() FROM logs WHERE attributes['client.address'] IN ${{
      type: TableColumnType.Text,
      value: new Includes([ADDRESS, TOKEN]),
      sendAsHex: true,
      keepOutOfPlan,
    }} AND positionCaseInsensitive(body, ${{
      type: TableColumnType.Text,
      value: TOKEN,
      sendAsHex: true,
      keepOutOfPlan,
    }}) > 0 AND hasAny(mapValues(attributes), ${{
      type: TableColumnType.ArrayText,
      value: [ADDRESS, TOKEN],
      sendAsHex: true,
      readByIndex: keepOutOfPlan,
    }})`;
  }

  test("kept out of the plan, a shard's query holds the hex of every value, and no value", () => {
    const toShards: string = echoStatementToShards(addressRead(true));

    for (const value of [ADDRESS, TOKEN]) {
      expect(toShards).not.toContain(value);
    }

    expect(toShards).toContain(hex(toArrayText([ADDRESS, TOKEN])));
  });

  test("control: sent as hex alone, each shard's query spells the address beside its token", () => {
    const statement: Statement = addressRead(false);
    const toShards: string = echoStatementToShards(statement);

    // What the server it was sent to writes down holds hex only.
    expect(echoStatement(statement)).not.toContain(ADDRESS);
    expect(echoStatement(statement)).not.toContain(TOKEN);
    // What every other shard writes down holds the pair.
    expect(toShards).toContain(`['${ADDRESS}', '${TOKEN}']`);
    expect(toShards).toContain(`'${TOKEN}'`);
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
