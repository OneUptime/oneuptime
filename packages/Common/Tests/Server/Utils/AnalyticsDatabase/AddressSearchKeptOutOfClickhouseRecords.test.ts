import { ClickhouseAppInstance } from "../../../../Server/Infrastructure/ClickhouseDatabase";
import {
  SQL,
  Statement,
  isKeptOutOfPlan,
} from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import { appendAttributeFilters } from "../../../../Server/Utils/AnalyticsDatabase/AttributeFilterStatement";
import HashedAddressSearch, {
  HashedAddressTokens,
} from "../../../../Server/Utils/Telemetry/HashedAddressSearch";
import ScrubHashToken from "../../../../Server/Utils/Telemetry/ScrubHashToken";
import "../../TestingUtils/Init";
import Log from "../../../../Models/AnalyticsModels/Log";
import SecurityEvent from "../../../../Models/AnalyticsModels/SecurityEvent";
import Query from "../../../../Server/Types/AnalyticsDatabase/Query";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import EndsWith from "../../../../Types/BaseDatabase/EndsWith";
import EqualTo from "../../../../Types/BaseDatabase/EqualTo";
import Includes from "../../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../../Types/BaseDatabase/IncludesNone";
import MultiSearch from "../../../../Types/BaseDatabase/MultiSearch";
import NotContains from "../../../../Types/BaseDatabase/NotContains";
import NotEqual from "../../../../Types/BaseDatabase/NotEqual";
import NotWildcard from "../../../../Types/BaseDatabase/NotWildcard";
import Search from "../../../../Types/BaseDatabase/Search";
import StartsWith from "../../../../Types/BaseDatabase/StartsWith";
import Wildcard from "../../../../Types/BaseDatabase/Wildcard";
import { ObjectType } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { HashedAddressSignal } from "../../../../Types/Telemetry/HashedAddressSearch";
import { holdsScrubHashToken } from "../../../../Types/Telemetry/ScrubHashTokenFormat";
import {
  echoStatement,
  echoStatementToShards,
  readStatementValues,
  statementUrlQuery,
} from "../../../Helpers/StatementEcho";
import { describe, expect, test } from "@jest/globals";

/*
 * THE ADDRESS SEARCH NEVER SENDS AN ADDRESS BESIDE ITS TOKEN WHERE
 * CLICKHOUSE WRITES THEM DOWN (issue #11623), AND A SEARCH THAT HOLDS A
 * SCAN WORD KEEPS IT OUT OF THE PLAN (issue #11622).
 *
 * In a project that hashes addresses, a search for 203.0.113.7 also
 * matches the project's keyed token for it (#10418). Both were sent as
 * plain parameters of one query, so system.query_log held the address
 * beside its token - the very mapping the address vault keeps from every
 * read - for every address anyone searched, for as long as the server kept
 * its log. Now every comparison that holds a token is kept out of the plan
 * whole: hex in system.query_log and an Error line, hex in the query a
 * Distributed table sends each shard, hex in the plan lines ClickHouse
 * prints at Debug and Trace. Where an index reads it - an equality or a
 * list on an indexed column, the attribute values' bloom filter - it is a
 * set built from a subquery, or a scalar subquery, which the index still
 * prunes by; an ILIKE no index reads is decoded from identity().
 *
 * Each read below is compiled as the explorers, monitors and charts
 * compile it, and held to two things: it still compares the address and
 * its token (the same rows, App's AddressSearchClickhouse proves on a real
 * server), and none of what ClickHouse writes down holds either.
 */

const PROJECT: ObjectID = new ObjectID("0193b0a1-0000-7000-8000-00000011623a");
const ADDRESS: string = "203.0.113.7";
const TOKEN: string = ScrubHashToken.ofIpAddress({
  projectId: PROJECT,
  address: ADDRESS,
});
const TOKENS: HashedAddressTokens = new HashedAddressTokens(PROJECT);

// Every text a statement compares, decoded: lists spread.
function comparedTexts(statement: Statement): Array<string> {
  return readStatementValues(statement).flatMap(
    (value: unknown): Array<string> => {
      if (Array.isArray(value)) {
        return value.map((entry: unknown): string => {
          return String(entry);
        });
      }

      return value === undefined ? [] : [String(value)];
    },
  );
}

/*
 * What ClickHouse writes down of a statement: the query with its
 * parameters filled in (system.query_log, the Error line of a read that
 * fails), the query a Distributed table sends each shard and the plan
 * lines (echoStatementToShards), and the URL the client sends it in.
 */
function recordsOf(statement: Statement): Record<string, string> {
  return {
    "system.query_log": echoStatement(statement),
    "a shard's query, the plan lines": echoStatementToShards(statement),
    "the request URL": decodeURIComponent(statementUrlQuery(statement)),
  };
}

function expectNoneWrittenDown(
  name: string,
  statement: Statement,
  values: ReadonlyArray<string>,
): void {
  for (const [record, text] of Object.entries(recordsOf(statement))) {
    expect({
      name,
      record,
      holds: values.filter((value: string): boolean => {
        return text.includes(value);
      }),
    }).toEqual({ name, record, holds: [] });
  }
}

function expectComparesBoth(name: string, statement: Statement): void {
  const compared: Array<string> = comparedTexts(statement);

  expect({
    name,
    address: compared.some((text: string): boolean => {
      return text.includes(ADDRESS);
    }),
    token: compared.some((text: string): boolean => {
      return text.includes(TOKEN);
    }),
  }).toEqual({ name, address: true, token: true });
}

function logWhere(query: unknown): Statement {
  return new StatementGenerator<Log>({
    modelType: Log,
    database: ClickhouseAppInstance,
  }).toWhereStatement(query as Query<Log>);
}

function boundLogWhere(query: Record<string, unknown>): Statement {
  return logWhere(
    HashedAddressSearch.bindQueryWith({
      query,
      signal: HashedAddressSignal.Logs,
      tokens: TOKENS,
    }),
  );
}

// Each filter a person can put on a field that a scrub rule hashes.
const ADDRESS_FILTERS: Array<[string, () => unknown]> = [
  [
    "equals, as a bare value",
    (): unknown => {
      return ADDRESS;
    },
  ],
  [
    "equals",
    (): unknown => {
      return new EqualTo(ADDRESS);
    },
  ],
  [
    "is not",
    (): unknown => {
      return new NotEqual(ADDRESS);
    },
  ],
  [
    "is any of",
    (): unknown => {
      return new Includes([ADDRESS, "198.51.100.2"]);
    },
  ],
  [
    "is none of",
    (): unknown => {
      return new IncludesNone([ADDRESS]);
    },
  ],
  [
    "contains",
    (): unknown => {
      return new Search(ADDRESS);
    },
  ],
  [
    "does not contain",
    (): unknown => {
      return new NotContains(ADDRESS);
    },
  ],
  [
    "starts with",
    (): unknown => {
      return new StartsWith(ADDRESS);
    },
  ],
  [
    "ends with",
    (): unknown => {
      return new EndsWith(ADDRESS);
    },
  ],
  [
    "matches a glob",
    (): unknown => {
      return new Wildcard([`*${ADDRESS}*`]);
    },
  ],
  [
    "matches no glob",
    (): unknown => {
      return new NotWildcard([`*${ADDRESS}*`]);
    },
  ],
];

describe("the token the address search binds is a scrub token", () => {
  test("holdsScrubHashToken finds it whole and among other text, never an address or the old 8-character form", () => {
    expect(TOKEN).toMatch(/^\[HASHED:[0-9a-f]{16}\]$/);
    expect(holdsScrubHashToken(TOKEN)).toBe(true);
    expect(holdsScrubHashToken(`Failed password from ${TOKEN} port 22`)).toBe(
      true,
    );
    expect(holdsScrubHashToken(ADDRESS)).toBe(false);
    expect(holdsScrubHashToken("[HASHED:8c87b489]")).toBe(false);
    expect(holdsScrubHashToken("[HASHED:]")).toBe(false);
  });

  test("isKeptOutOfPlan: a text that holds a token or a scan word, nothing that is not text", () => {
    expect(isKeptOutOfPlan(TOKEN)).toBe(true);
    expect(isKeptOutOfPlan(`*${TOKEN}*`)).toBe(true);
    expect(isKeptOutOfPlan("${jndi:ldap://x}")).toBe(true);
    expect(isKeptOutOfPlan(ADDRESS)).toBe(false);
    expect(isKeptOutOfPlan("GET /items")).toBe(false);
    expect(isKeptOutOfPlan(42)).toBe(false);
    expect(isKeptOutOfPlan(undefined)).toBe(false);
  });
});

describe("a list, a count, a monitor: a field's filter, bound (#11623)", () => {
  test.each(ADDRESS_FILTERS)(
    "a log's body, %s: the address and its token compared, neither written down",
    (name: string, filter: () => unknown) => {
      const statement: Statement = boundLogWhere({
        projectId: PROJECT,
        body: filter(),
      });

      expectComparesBoth(name, statement);
      expectNoneWrittenDown(name, statement, [ADDRESS, TOKEN]);
    },
  );

  test.each(ADDRESS_FILTERS)(
    "a log's attribute, %s: the address and its token compared, neither written down",
    (name: string, filter: () => unknown) => {
      const statement: Statement = boundLogWhere({
        projectId: PROJECT,
        attributes: { "client.address": filter() },
      });

      expectComparesBoth(name, statement);
      expectNoneWrittenDown(name, statement, [ADDRESS, TOKEN]);
    },
  );

  test("several filters on one attribute, each bound and each kept out", () => {
    const statement: Statement = boundLogWhere({
      projectId: PROJECT,
      attributes: {
        "client.address": [new Search(ADDRESS), new NotEqual("unknown")],
      },
    });

    expectComparesBoth("several", statement);
    expectNoneWrittenDown("several", statement, [ADDRESS, TOKEN]);
    // The filter that names no address is sent as before.
    expect(echoStatement(statement)).toContain("'unknown'");
  });

  test("where an index reads it, it is a set from a subquery; an ILIKE is decoded from identity()", () => {
    const equality: Statement = boundLogWhere({
      projectId: PROJECT,
      attributes: { "client.address": ADDRESS },
    });
    const contains: Statement = boundLogWhere({
      projectId: PROJECT,
      body: new Search(ADDRESS),
    });

    expect(equality.query).toContain(
      "] IN (SELECT arrayJoin(CAST(unhex(identity({p",
    );
    expect(contains.query).toContain(" ILIKE unhex(identity({p");
    expect(contains.query).not.toContain("SELECT");
  });

  test("control: the bound list as it was sent before #11623 writes the address beside its token", () => {
    // What the bound list compiled to before: a plain Array(String) parameter.
    const before: Statement = SQL`SELECT count() FROM LogItemV3 WHERE attributes['client.address'] IN ${{
      type: TableColumnType.Text,
      value: new Includes([ADDRESS, TOKEN]),
    }}`;

    expect(before.query).toContain("IN {p0:Array(String)}");
    expect(echoStatement(before)).toContain(`['${ADDRESS}', '${TOKEN}']`);
    // And sent hex alone (sendAsHex), each shard's query still spells the pair (#11623).
    const hexAlone: Statement = SQL`SELECT count() FROM LogItemV3 WHERE attributes['client.address'] IN ${{
      type: TableColumnType.Text,
      value: new Includes([ADDRESS, TOKEN]),
      sendAsHex: true,
    }}`;

    expect(echoStatement(hexAlone)).not.toContain(ADDRESS);
    expect(echoStatementToShards(hexAlone)).toContain(
      `['${ADDRESS}', '${TOKEN}']`,
    );
  });
});

describe("the explorers' charts, facets and exports: a request's filters, bound (#11623)", () => {
  const SERIALIZED: Array<[string, unknown]> = [
    ["equals, as a value", ADDRESS],
    ["is any of, as a list", [ADDRESS, "198.51.100.2"]],
    ["equals", { _type: ObjectType.EqualTo, value: ADDRESS }],
    ["is not", { _type: ObjectType.NotEqual, value: ADDRESS }],
    ["is any of", { _type: ObjectType.Includes, value: [ADDRESS] }],
    ["is none of", { _type: ObjectType.IncludesNone, value: [ADDRESS] }],
    ["contains", { _type: ObjectType.Search, value: ADDRESS }],
    ["does not contain", { _type: ObjectType.NotContains, value: ADDRESS }],
    ["starts with", { _type: ObjectType.StartsWith, value: ADDRESS }],
    ["ends with", { _type: ObjectType.EndsWith, value: ADDRESS }],
    ["matches a glob", { _type: ObjectType.Wildcard, value: [`*${ADDRESS}*`] }],
    [
      "matches no glob",
      { _type: ObjectType.NotWildcard, value: [`*${ADDRESS}*`] },
    ],
  ];

  test.each(SERIALIZED)(
    "an attribute filter, %s: the address and its token compared, neither written down",
    (name: string, filter: unknown) => {
      const statement: Statement = SQL`SELECT count() FROM LogItemV3 WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: PROJECT,
      }}`;

      appendAttributeFilters({
        statement,
        attributes: HashedAddressSearch.bindSerializedAttributes(
          { "client.address": filter },
          TOKENS,
        ),
        validateKey: (): void => {},
      });

      expectComparesBoth(name, statement);
      expectNoneWrittenDown(name, statement, [ADDRESS, TOKEN]);
    },
  );

  test("an exact value is still looked up in the attribute values' bloom filter first, by a scalar subquery", () => {
    const statement: Statement = new Statement();

    appendAttributeFilters({
      statement,
      attributes: HashedAddressSearch.bindSerializedAttributes(
        { "client.address": ADDRESS },
        TOKENS,
      ),
      validateKey: (): void => {},
    });

    expect(statement.query).toContain(
      "hasAny(mapValues(attributes), (SELECT CAST(unhex(identity({p",
    );
    // And the lambda's list is a set from a subquery.
    expect(statement.query).toContain("v IN ((SELECT arrayJoin(CAST(");
  });

  test("free text, as a chart's search compiles it: both patterns kept out", () => {
    const statement: Statement = HashedAddressSearch.containsCondition({
      column: "body",
      text: `Failed password from ${ADDRESS}`,
      tokens: TOKENS,
    });

    expect(statement.query).toBe(
      "(body ILIKE unhex(identity({p0:String})) OR body ILIKE unhex(identity({p1:String})))",
    );
    expectComparesBoth("free text", statement);
    expectNoneWrittenDown("free text", statement, [ADDRESS, TOKEN]);
  });

  test("free text with no address, or in a project that hashes none, is sent as before", () => {
    for (const statement of [
      HashedAddressSearch.containsCondition({
        column: "body",
        text: "GET /items",
        tokens: TOKENS,
      }),
      HashedAddressSearch.containsCondition({
        column: "body",
        text: `GET /items from ${ADDRESS}`,
        tokens: undefined,
      }),
    ]) {
      expect(statement.query).toBe("body ILIKE {p0:String}");
    }
  });

  test("a trace chart's list of names, with the hashed form of each: a set kept out of the plan", () => {
    const statement: Statement = SQL`SELECT count() FROM SpanItemV3 WHERE name IN (${HashedAddressSearch.listParameter(
      [`GET from ${ADDRESS}`, "GET /items"],
      TOKENS,
    )})`;

    expect(statement.query).toBe(
      "SELECT count() FROM SpanItemV3 WHERE name IN ((SELECT arrayJoin(CAST(unhex(identity({p0:String})), 'Array(String)'))))",
    );
    expect(readStatementValues(statement)[0]).toEqual([
      `GET from ${ADDRESS}`,
      "GET /items",
      `GET from ${TOKEN}`,
    ]);
    expectNoneWrittenDown("names", statement, [ADDRESS, TOKEN]);
  });

  test("a list with no address in it is sent as before", () => {
    const statement: Statement = SQL`SELECT count() FROM SpanItemV3 WHERE name IN (${HashedAddressSearch.listParameter(
      ["GET /items"],
      TOKENS,
    )})`;

    expect(statement.query).toBe(
      "SELECT count() FROM SpanItemV3 WHERE name IN ({p0:Array(String)})",
    );
  });
});

describe("a search with no address, or in a project that hashes none, is the query it was, byte for byte", () => {
  test.each(ADDRESS_FILTERS)(
    "%s: unbound, nothing is kept out of the plan",
    (_name: string, filter: () => unknown) => {
      for (const statement of [
        logWhere({ projectId: PROJECT, body: filter() }),
        logWhere({
          projectId: PROJECT,
          attributes: { "client.address": filter() },
        }),
      ]) {
        expect(statement.query).not.toContain("identity(");
        expect(statement.query).not.toContain("unhex(");
      }
    },
  );
});

describe("a search that holds a scan word keeps it out of the plan, and still prunes where an index reads it (#11622)", () => {
  const securityEventWhere: (query: unknown) => Statement = (
    query: unknown,
  ): Statement => {
    return new StatementGenerator<SecurityEvent>({
      modelType: SecurityEvent,
      database: ClickhouseAppInstance,
    }).toWhereStatement(query as Query<SecurityEvent>);
  };

  const SCAN_WORD_SEARCHES: Array<[string, () => Statement, string]> = [
    [
      "the Logs explorer's search for ${jndi:",
      (): Statement => {
        return logWhere({
          projectId: PROJECT,
          body: new Search("${jndi:ldap://"),
        });
      },
      " ILIKE unhex(identity({p",
    ],
    [
      "a search across fields",
      (): Statement => {
        return logWhere({
          projectId: PROJECT,
          _multiFieldSearch: new MultiSearch({
            fields: ["body", "severityText"],
            value: "../../etc/passwd",
          }),
        });
      },
      " ILIKE unhex(identity({p",
    ],
    [
      "an attribute that equals one",
      (): Statement => {
        return logWhere({
          projectId: PROJECT,
          attributes: { "url.path": new EqualTo("../../etc/passwd") },
        });
      },
      "] IN (SELECT arrayJoin(CAST(unhex(identity({p",
    ],
    [
      "an event's address equal to the metadata address",
      (): Statement => {
        return securityEventWhere({
          projectId: PROJECT,
          principalIp: "169.254.169.254",
        });
      },
      " IN (SELECT arrayJoin(CAST(unhex(identity({p",
    ],
    [
      "an event naming the metadata address among its observables",
      (): Statement => {
        return securityEventWhere({
          projectId: PROJECT,
          observables: new Includes(["169.254.169.254"]),
        });
      },
      "hasAny({p2:Identifier}, (SELECT CAST(unhex(identity({p",
    ],
    [
      "an event whose resource does not hold one",
      (): Statement => {
        return securityEventWhere({
          projectId: PROJECT,
          targetResource: new NotContains("${jndi:"),
        });
      },
      " ILIKE unhex(identity({p",
    ],
  ];

  test.each(SCAN_WORD_SEARCHES)(
    "%s",
    (_name: string, read: () => Statement, form: string) => {
      const statement: Statement = read();

      expect(statement.query).toContain(form);

      for (const [record, text] of Object.entries(recordsOf(statement))) {
        expect({
          record,
          holds: ["${jndi:", "../../", "169.254.169.254", "/etc/passwd"].filter(
            (word: string): boolean => {
              return text.includes(word);
            },
          ),
        }).toEqual({ record, holds: [] });
      }
    },
  );
});
