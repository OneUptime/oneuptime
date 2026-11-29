import { Statement } from "../../Server/Utils/AnalyticsDatabase/Statement";

/*
 * A statement as ClickHouse sees it and writes it down (issue #6419).
 *
 * readStatementValues: every parameter's value as the query computes it, by
 * its position (p3 is [3]) - hex encoded text decoded, an array of texts
 * read back from its text, pieces joined - so a test can say what a
 * statement asks for without caring how it is sent.
 *
 * echoStatement: the query with every parameter filled in, the way the
 * server's error log ("(in query: ...)") and system.query_log show it:
 *
 *   {p0:String}          'it\'s'
 *   {p1:Array(String)}   _CAST(['a', 'b'], 'Array(String)')
 *   {p2:Int32}           _CAST(5, 'Int32')
 *   {p3:Identifier}      name
 *
 * clickHouseErrorLogLine: that echo in the line ClickHouse logs for a
 * failed read, with the version that once read as the attack's address.
 *
 * echoStatementAsPlanned: the query as ClickHouse's planner prints its
 * conditions (issue #10571) - the PREWHERE lines of 24.8, the query
 * condition cache's line of 25.8 to 26.7, EXPLAIN - where every constant
 * is folded: hex encoded text it can fold is written as the text it
 * decodes to, and text kept out of the plan as its hex.
 * clickHousePlanLogLines: that echo in the lines that print it.
 *
 * echoStatementToShards: the query a Distributed table sends each shard,
 * which the shard writes down in its own system.query_log (issue #11623):
 * the same echo, every folded constant written as its text - a folded IN
 * list too, which a plan line names only by its set - and text kept out of
 * the plan as its hex.
 *
 * How Statement sends hex encoded text, which this reads back:
 *
 *   unhex({p0:String})                                   a text
 *   concat(unhex({p0_0:String}), unhex({p0_1:String}))   a long text, in pieces
 *   CAST(unhex({p1:String}), 'Array(String)')            an array of texts, as its text ['a','it\'s']
 *   CAST(concat(unhex({p1_0:String}), ...), 'Array(String)')   a long one, in pieces
 *   unhex(identity({p0:String}))                         any of these kept out of the plan:
 *                                                        each piece's hex through identity()
 *   (SELECT arrayJoin(CAST(unhex(identity({p2:String})), 'Array(String)')))
 *                                                        an IN list kept out of the plan
 *   (SELECT CAST(unhex(identity({p3:String})), 'Array(String)'))
 *                                                        an array an index reads, kept out
 */

interface Placeholder {
  start: number;
  end: number;
  name: string;
  type: string;
}

// A parameter's name: p3, a piece of a hex encoded one, p4_0, or a qualified column's half, p5_t.
const PLACEHOLDER_NAME: RegExp = /^p\d+(_[a-z0-9]+)?$/;

const UNHEX: string = "unhex(";
// The hex of a text kept out of the plan, which ClickHouse never folds.
const UNHEX_OUT_OF_PLAN: string = "unhex(identity(";
const CONCAT: string = "concat(";
const CAST: string = "CAST(";
const AS_TEXT_ARRAY: string = ", 'Array(String)')";

function findPlaceholders(query: string): Array<Placeholder> {
  const placeholders: Array<Placeholder> = [];
  let start: number = query.indexOf("{p");

  while (start !== -1) {
    const colon: number = query.indexOf(":", start);
    const close: number = query.indexOf("}", start);

    if (colon !== -1 && close !== -1 && colon < close) {
      const name: string = query.slice(start + 1, colon);
      const type: string = query.slice(colon + 1, close);

      if (PLACEHOLDER_NAME.test(name)) {
        placeholders.push({ start, end: close + 1, name, type });
      }
    }

    start = query.indexOf("{p", start + 1);
  }

  return placeholders;
}

function fromHex(hex: string): string {
  return Buffer.from(hex, "hex").toString("utf8");
}

function positionOf(name: string): number {
  const underscore: number = name.indexOf("_");

  return Number(name.slice(1, underscore === -1 ? undefined : underscore));
}

/*
 * An array of texts read back from the text Statement sends it as
 * (toArrayText): each between quotes, with only \\ and \' escaped. Anything
 * else is refused, so a change in how arrays are sent fails loudly here.
 */
export function readArrayText(text: string): Array<string> {
  if (!text.startsWith("[") || !text.endsWith("]")) {
    throw new Error(`Not an array's text: ${text.slice(0, 80)}`);
  }

  const values: Array<string> = [];

  if (text === "[]") {
    return values;
  }

  let index: number = 1;

  for (;;) {
    if (text[index] !== "'") {
      throw new Error(`Expected a quote at ${index} of ${text.slice(0, 80)}`);
    }

    index++;

    let value: string = "";

    for (;;) {
      const char: string | undefined = text[index];

      if (char === undefined) {
        throw new Error(`An unclosed text in ${text.slice(0, 80)}`);
      }

      if (char === "\\") {
        const escaped: string | undefined = text[index + 1];

        if (escaped !== "\\" && escaped !== "'") {
          throw new Error(`Unexpected escape \\${escaped} at ${index}`);
        }

        value += escaped;
        index += 2;
        continue;
      }

      index++;

      if (char === "'") {
        break;
      }

      value += char;
    }

    values.push(value);

    if (text[index] === ",") {
      index++;
      continue;
    }

    if (text[index] === "]" && index === text.length - 1) {
      return values;
    }

    throw new Error(`Expected , or ] at ${index} of ${text.slice(0, 80)}`);
  }
}

/*
 * One parameter as the query reads it: the span of the query that reads it
 * (a placeholder, its unhex, the concat of its pieces and the CAST around
 * them), how it is sent, and the value the query computes.
 */
interface ReadParameter {
  position: number;
  start: number;
  end: number;
  kind: "plain" | "qualified" | "hex" | "hexArray";
  value: unknown;
  // The placeholders it is sent in, in order.
  placeholders: Array<Placeholder>;
  // Hex encoded text decoded only as the query runs: never a folded constant of the plan.
  outOfPlan: boolean;
}

function readParameters(
  query: string,
  params: Record<string, unknown>,
): Array<ReadParameter> {
  const byPosition: Map<number, Array<Placeholder>> = new Map();

  for (const placeholder of findPlaceholders(query)) {
    const position: number = positionOf(placeholder.name);
    const placeholders: Array<Placeholder> = byPosition.get(position) || [];

    placeholders.push(placeholder);
    byPosition.set(position, placeholders);
  }

  const read: Array<ReadParameter> = [];

  for (const [position, placeholders] of byPosition) {
    const first: Placeholder = placeholders[0]!;
    const last: Placeholder = placeholders[placeholders.length - 1]!;
    const outOfPlan: boolean =
      query.slice(first.start - UNHEX_OUT_OF_PLAN.length, first.start) ===
      UNHEX_OUT_OF_PLAN;
    const isHex: boolean =
      outOfPlan ||
      query.slice(first.start - UNHEX.length, first.start) === UNHEX;

    if (placeholders.length === 2 && first.name === `p${position}_t`) {
      read.push({
        position,
        start: first.start,
        end: last.end,
        kind: "qualified",
        value: `${String(params[first.name])}.${String(params[last.name])}`,
        placeholders,
        outOfPlan: false,
      });
      continue;
    }

    if (!isHex) {
      for (const placeholder of placeholders) {
        read.push({
          position,
          start: placeholder.start,
          end: placeholder.end,
          kind: "plain",
          value: params[placeholder.name],
          placeholders: [placeholder],
          outOfPlan: false,
        });
      }
      continue;
    }

    /*
     * One piece is unhex(...); more are concat(unhex(...), unhex(...)).
     * Kept out of the plan, each is unhex(identity(...)).
     */
    const opening: string = outOfPlan ? UNHEX_OUT_OF_PLAN : UNHEX;
    let start: number = first.start - opening.length;
    let end: number = last.end + (outOfPlan ? "))" : ")").length;

    if (placeholders.length > 1) {
      start -= CONCAT.length;
      end += ")".length;
    }

    const text: string = fromHex(
      placeholders
        .map((placeholder: Placeholder): string => {
          return String(params[placeholder.name]);
        })
        .join(""),
    );

    const isArray: boolean =
      query.slice(start - CAST.length, start) === CAST &&
      query.startsWith(AS_TEXT_ARRAY, end);

    if (isArray) {
      read.push({
        position,
        start: start - CAST.length,
        end: end + AS_TEXT_ARRAY.length,
        kind: "hexArray",
        value: readArrayText(text),
        placeholders,
        outOfPlan,
      });
    } else {
      read.push({
        position,
        start,
        end,
        kind: "hex",
        value: text,
        placeholders,
        outOfPlan,
      });
    }
  }

  return read.sort((a: ReadParameter, b: ReadParameter): number => {
    return a.start - b.start;
  });
}

export function readStatementValues(statement: Statement): Array<unknown> {
  const values: Array<unknown> = [];

  for (const parameter of readParameters(
    statement.query,
    statement.query_params,
  )) {
    values[parameter.position] = parameter.value;
  }

  return values;
}

/*
 * A statement's parameters by name, as the query reads them: a hex encoded
 * text decoded under its own name (p3), an array of texts read back from
 * its text, and the pieces of a long one joined under their position's name
 * (p4). What a test that looks for "the parameter holding x" reads instead
 * of query_params.
 */
export function decodedQueryParams(
  statement: Statement,
): Record<string, unknown> {
  const sent: Record<string, unknown> = statement.query_params;
  // Rebuilt in the order the placeholders come, which is the parameters' order.
  const params: Record<string, unknown> = {};

  for (const parameter of readParameters(statement.query, sent)) {
    if (parameter.kind === "hex" || parameter.kind === "hexArray") {
      params[`p${parameter.position}`] = parameter.value;
      continue;
    }

    for (const placeholder of parameter.placeholders) {
      params[placeholder.name] = sent[placeholder.name];
    }
  }

  return params;
}

function quoteText(value: unknown): string {
  return `'${String(value).replace(/\\/g, "\\\\").replace(/'/g, "\\'")}'`;
}

function toLiteral(value: unknown, type: string): string {
  if (type === "Identifier") {
    return String(value);
  }

  if (Array.isArray(value)) {
    return `_CAST([${value.map(quoteText).join(", ")}], '${type}')`;
  }

  if (type === "String") {
    return quoteText(value);
  }

  if (typeof value === "number" || typeof value === "boolean") {
    return `_CAST(${String(value)}, '${type}')`;
  }

  return `_CAST(${quoteText(typeof value === "string" ? value : JSON.stringify(value))}, '${type}')`;
}

export function echoStatement(statement: Statement): string {
  return echoQuery(statement.query, statement.query_params);
}

function echoQuery(query: string, params: Record<string, unknown>): string {
  let echo: string = "";
  let from: number = 0;

  for (const placeholder of findPlaceholders(query)) {
    echo += query.slice(from, placeholder.start);
    echo += toLiteral(params[placeholder.name], placeholder.type);
    from = placeholder.end;
  }

  return echo + query.slice(from);
}

/*
 * The echo with the hex encoded parameters `decoded` picks written as the
 * text they decode to, the way a folded constant is printed; every other
 * parameter filled in as echoStatement fills it in.
 */
function echoDecoding(
  statement: Statement,
  decoded: (parameter: ReadParameter) => boolean,
): string {
  const query: string = statement.query;
  let echo: string = "";
  let from: number = 0;

  for (const parameter of readParameters(query, statement.query_params)) {
    echo += query.slice(from, parameter.start);

    if (parameter.kind === "hexArray" && decoded(parameter)) {
      echo += `_CAST([${(parameter.value as Array<string>)
        .map(quoteText)
        .join(", ")}], 'Array(String)')`;
    } else if (parameter.kind === "hex" && decoded(parameter)) {
      echo += quoteText(parameter.value);
    } else {
      echo += echoQuery(
        query.slice(parameter.start, parameter.end),
        statement.query_params,
      );
    }

    from = parameter.end;
  }

  return echo + query.slice(from);
}

/*
 * The echo as it was before hex encoding: each hex encoded parameter
 * written down as the text it decodes to. What a guard test holds the real
 * echo against, to show it would see the words if they were sent again.
 */
export function echoStatementAsWritten(statement: Statement): string {
  return echoDecoding(statement, (): boolean => {
    return true;
  });
}

/*
 * The query as ClickHouse's planner prints its conditions (issue #10571):
 * unhex and CAST of a constant are folded into the text they decode to,
 * so hex encoded text is written as that text - unless it was kept out of
 * the plan, decoded from identity(), which ClickHouse never folds: that
 * stays its hex.
 */
export function echoStatementAsPlanned(statement: Statement): string {
  return echoDecoding(statement, (parameter: ReadParameter): boolean => {
    return !parameter.outOfPlan;
  });
}

/*
 * The query a Distributed table sends each shard, as the shard writes it
 * down (issue #11623): every constant the initiator folded written as its
 * text, a folded IN list's elements among them; text kept out of the plan
 * as its hex.
 */
export function echoStatementToShards(statement: Statement): string {
  return echoStatementAsPlanned(statement);
}

/*
 * Every text a statement sends hex encoded, decoded, an array's each: the
 * words a scan reads for, all of them - a group's "audit.k8s.io/" as much
 * as "${jndi:".
 */
export function hexEncodedTexts(statement: Statement): Array<string> {
  const texts: Set<string> = new Set<string>();

  for (const parameter of readParameters(
    statement.query,
    statement.query_params,
  )) {
    if (parameter.kind === "hex") {
      texts.add(String(parameter.value));
    }

    if (parameter.kind === "hexArray") {
      for (const value of parameter.value as Array<string>) {
        texts.add(value);
      }
    }
  }

  return [...texts];
}

/*
 * A text as ClickHouse prints a constant of it - in a query it writes down
 * with its parameters filled in, and in a folded condition it prints of
 * the plan: between quotes, a quote and a backslash escaped. What a test
 * looks for, rather than the bare text: a short id like 4697 can turn up
 * inside hex by chance, its quoted literal never does.
 */
export function clickHouseLiteral(text: string): string {
  return quoteText(text);
}

// A subquery a parameter kept out of the plan is read through: a set, or a scalar.
const SET_SUBQUERY: string = "(SELECT arrayJoin(";
const SET_SUBQUERY_END: string = "))";
const SCALAR_SUBQUERY: string = "(SELECT ";
const SCALAR_SUBQUERY_END: string = ")";

/*
 * A statement as it was sent before its values were kept out of ClickHouse's
 * records (issues #11622, #11623): every parameter kept out of the plan -
 * through identity(), a set from a subquery, a scalar subquery - sent as
 * Statement sent it then: as written, or, for a text that holds a scan
 * word, hex the planner folds (#6419, #10571). What a real-server test runs
 * beside the statement as sent now, to show both read the same rows - and
 * that the one before wrote the values down.
 */
export function statementAsSentBefore(
  statement: Statement,
  holdsScanWord: (text: string) => boolean,
): Statement {
  const query: string = statement.query;
  const sent: Record<string, unknown> = statement.query_params;
  const params: Record<string, unknown> = {};
  let before: string = "";
  let from: number = 0;

  for (const parameter of readParameters(query, sent)) {
    if (!parameter.outOfPlan) {
      before += query.slice(from, parameter.start);
      before += query.slice(parameter.start, parameter.end);
      from = parameter.end;

      for (const placeholder of parameter.placeholders) {
        params[placeholder.name] = sent[placeholder.name];
      }

      continue;
    }

    let start: number = parameter.start;
    let end: number = parameter.end;

    // The subquery around it, if any: the whole of it is what was a parameter.
    if (
      query.slice(start - SET_SUBQUERY.length, start) === SET_SUBQUERY &&
      query.startsWith(SET_SUBQUERY_END, end)
    ) {
      start -= SET_SUBQUERY.length;
      end += SET_SUBQUERY_END.length;
    } else if (
      query.slice(start - SCALAR_SUBQUERY.length, start) === SCALAR_SUBQUERY &&
      query.startsWith(SCALAR_SUBQUERY_END, end)
    ) {
      start -= SCALAR_SUBQUERY.length;
      end += SCALAR_SUBQUERY_END.length;
    }

    const name: string = `p${parameter.position}`;
    const isArray: boolean = parameter.kind === "hexArray";
    const texts: Array<string> = isArray
      ? (parameter.value as Array<string>)
      : [String(parameter.value)];
    const asHex: boolean = texts.some(holdsScanWord);

    before += query.slice(from, start);

    if (asHex) {
      const text: string = isArray
        ? `[${texts.map(quoteText).join(",")}]`
        : String(parameter.value);

      before += isArray
        ? `CAST(unhex({${name}:String}), 'Array(String)')`
        : `unhex({${name}:String})`;
      params[name] = Buffer.from(text, "utf8").toString("hex");
    } else {
      before += isArray ? `{${name}:Array(String)}` : `{${name}:String}`;
      params[name] = parameter.value;
    }

    from = end;
  }

  before += query.slice(from);

  return { query: before, query_params: params } as unknown as Statement;
}

/*
 * The texts a statement reads through a scalar subquery so a bloom filter
 * can prune by them (Statement's readByIndex), an array's each: what
 * ClickHouse's older analyzer - which inlines a scalar subquery's result -
 * spells in 24.8's PREWHERE line at Trace.
 */
export function readByIndexTexts(statement: Statement): Array<string> {
  const query: string = statement.query;
  const texts: Set<string> = new Set<string>();

  for (const parameter of readParameters(query, statement.query_params)) {
    const isScalarSubquery: boolean =
      parameter.outOfPlan &&
      query.slice(parameter.start - SCALAR_SUBQUERY.length, parameter.start) ===
        SCALAR_SUBQUERY &&
      query.startsWith(SCALAR_SUBQUERY_END, parameter.end);

    if (!isScalarSubquery) {
      continue;
    }

    const values: Array<unknown> = Array.isArray(parameter.value)
      ? (parameter.value as Array<unknown>)
      : [parameter.value];

    for (const value of values) {
      texts.add(String(value));
    }
  }

  return [...texts];
}

// Whether every hex encoded parameter of a statement is kept out of its plan.
export function isWholeStatementOutOfPlan(statement: Statement): boolean {
  return readParameters(statement.query, statement.query_params)
    .filter((parameter: ReadParameter): boolean => {
      return parameter.kind === "hex" || parameter.kind === "hexArray";
    })
    .every((parameter: ReadParameter): boolean => {
      return parameter.outOfPlan;
    });
}

/*
 * The lines ClickHouse prints a planned condition in, as its servers write
 * them (captured from clickhouse/clickhouse-server 24.8.14.39, 25.8.33.6
 * and 26.3.74.3), with `condition` as the condition planned.
 */
export function clickHousePlanLogLines(condition: string): Array<string> {
  return [
    `2026.11.29 07:39:27.827482 [ 84 ] {exp10571-main-1-ok-0-915f1727} <Trace> QueryPlanOptimizePrewhere: Condition ${condition} moved to PREWHERE`,
    `2026.11.29 07:39:27.834617 [ 84 ] {exp10571-main-1-ok-0-915f1727} <Trace> MergeTreeSelectProcessor: PREWHERE condition was split into 4 steps: "${condition}"`,
    `2026.11.29 07:40:52.975925 [ 89 ] {exp10571-main-1-ok-0-db6f891f} <Debug> oneuptime.LogItemV3 (fd47df30-de28-469c-b0f9-823b12685bcd) (SelectExecutor): Query condition cache has dropped 0/2 granules for PREWHERE condition ${condition}.`,
  ];
}

// ClickHouse's own version, as the customer's line carried it.
export const CLICKHOUSE_VERSION: string = "26.7.38.18";

/*
 * The line ClickHouse 26.7 logs for a read stopped part-way, as its server
 * writes it (captured from clickhouse/clickhouse-server:26.7), with
 * `query` as the text it ran.
 */
export function clickHouseErrorLogLine(query: string): string {
  return `2026.11.09 13:04:23.240838 [ 87 ] {fe9cb701-f25d-4f87-b54d-c190941a9c60} <Error> executeQuery: Code: 158. DB::Exception: Limit for rows or bytes to read exceeded, max rows: 1.00, current rows: 200.00 thousand: While executing MergeTreeSelect(pool: ReadPool, algorithm: Thread). (TOO_MANY_ROWS) (version ${CLICKHOUSE_VERSION} (official build)) (from 10.20.0.15:42742) (query 1, line 1) (in query: ${query}), Stack trace (when copying this message, always include the lines below):`;
}

// The query string the ClickHouse client sends a statement's parameters in.
export function statementUrlQuery(statement: Statement): string {
  const search: URLSearchParams = new URLSearchParams();

  for (const [name, value] of Object.entries(statement.query_params)) {
    search.set(
      `param_${name}`,
      Array.isArray(value)
        ? `[${value.map(quoteText).join(",")}]`
        : String(value),
    );
  }

  return search.toString();
}
