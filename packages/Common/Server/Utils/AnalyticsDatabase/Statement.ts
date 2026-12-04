import { BaseQueryParams } from "@clickhouse/client";
import { integer } from "@elastic/elasticsearch/lib/api/types";
import { RecordValue } from "../../../Models/AnalyticsModels/AnalyticsBaseModel/CommonModel";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import GreaterThan from "../../../Types/BaseDatabase/GreaterThan";
import GreaterThanOrEqual from "../../../Types/BaseDatabase/GreaterThanOrEqual";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import LessThan from "../../../Types/BaseDatabase/LessThan";
import LessThanOrEqual from "../../../Types/BaseDatabase/LessThanOrEqual";
import LessThanOrNull from "../../../Types/BaseDatabase/LessThanOrNull";
import GreaterThanOrNull from "../../../Types/BaseDatabase/GreaterThanOrNull";
import NotEqual from "../../../Types/BaseDatabase/NotEqual";
import Search from "../../../Types/BaseDatabase/Search";
import OneUptimeDate from "../../../Types/Date";
import Dictionary from "../../../Types/Dictionary";
import ObjectID from "../../../Types/ObjectID";
import { holdsSecurityScanWord } from "../../../Utils/SecurityEvent/SecurityScanWords";
import { holdsScrubHashToken } from "../../../Types/Telemetry/ScrubHashTokenFormat";
import { inspect } from "util";

/**
 * This file based on the sql-template-strings package, adapted for ClickHouse
 */

export type StatementParameter = {
  type: TableColumnType;
  value: RecordValue;
  /*
   * Send this text hex encoded whatever it holds (see "Hex encoded text"
   * below). A text that holds a security scan word is sent so anyway; this
   * is for a statement that binds a scan's whole vocabulary, words a line
   * is only read for together - the security log prefilter's "cef:" and
   * "login" - so nothing of it is left to read back.
   */
  sendAsHex?: boolean | undefined;
  /*
   * Keep this text out of the plan ClickHouse makes of the query too, and
   * so out of every line it prints about that plan, at any log level, and
   * out of the query a Distributed table sends each shard (see "Kept out
   * of the plan" below): sent hex encoded whatever it holds, as sendAsHex
   * is, and decoded only as the query runs. For the words a scan reads for
   * and the values no log may hold - a person's address or email, a
   * project's own pattern. An IN list kept out of the plan is a set
   * ClickHouse builds from a subquery, which the primary key and skip
   * indexes still prune by; any other text is one no index reads, unless
   * readByIndex says an index reads it.
   */
  keepOutOfPlan?: boolean | undefined;
  /*
   * Kept out of the plan (this implies keepOutOfPlan), a text or a text
   * array a skip index prunes by through has, hasAny or hasAll - a bloom
   * filter over an array column, or over an attribute map's values: decoded
   * by a scalar subquery, which ClickHouse runs before it reads the
   * indexes, so they still prune by it (see "Read by an index" below). For
   * = or IN on an indexed column, send an IN list kept out of the plan
   * instead: a set every index prunes by.
   */
  readByIndex?: boolean | undefined;
};

/*
 * HEX ENCODED TEXT. A text parameter that holds a word the security scans
 * look for - an attack string, the start of an SSH sign-in, a
 * prompt-injection phrase (Utils/SecurityEvent/SecurityScanWords.ts) - is
 * sent hex encoded, and ClickHouse decodes it:
 *
 *   {p0:String}          is sent as   unhex({p0:String})
 *   {p1:Array(String)}   is sent as   CAST(unhex({p1:String}), 'Array(String)')
 *
 * ClickHouse writes down a query with its parameters filled in: in the
 * error it logs when the query fails, and in system.query_log. Sent as
 * they are, a scan's words make its own query read as the attack it looks
 * for, and the scan finds that line in the logs it reads (issue #6419).
 * Hex reads as nothing, and the query finds the same rows: unhex and CAST
 * of a constant are constants, so a skip index still prunes, and IN, has
 * and multiSearchAny still take it, with either analyzer. (arrayMap over
 * the elements would not do: the older analyzer takes no arrayMap where IN
 * needs a constant.)
 *
 * AN ARRAY IS ONE PARAMETER, however many elements it holds: the hex of
 * the array as ClickHouse writes one, ['a','it\'s'] (toArrayText), which
 * the CAST reads back byte for byte. Each parameter is a field of the
 * request's URL, and ClickHouse 26.7 refuses a request of more than 1,000
 * fields (http_max_fields): sent one parameter per element, the log
 * scan's read took 992 of them for its words alone, and read nothing
 * (issue #10520).
 *
 * A LONG VALUE IS SENT IN PIECES. ClickHouse refuses a field longer than
 * 128 KiB (http_max_field_value_size), and hex is twice the text: hex
 * longer than MAX_HEX_PARAMETER_LENGTH is cut into pieces of that length,
 * each its own parameter, joined back before anything reads it:
 *
 *   concat(unhex({p0_0:String}), unhex({p0_1:String}))
 *   CAST(concat(unhex({p1_0:String}), unhex({p1_1:String})), 'Array(String)')
 *
 * KEPT OUT OF THE PLAN. Hex keeps a text out of the query ClickHouse
 * writes down, not out of the plan it makes of that query: unhex and CAST
 * of a constant are folded into the text they decode to, and the planner
 * prints a condition with its constants in it - ClickHouse 24.8 at Trace
 * as it moves one to PREWHERE ("Condition ... moved to PREWHERE", "PREWHERE
 * condition was split into ... steps"), 25.8 to 26.7 at Debug in the
 * query condition cache's line (26.7 skips the cache only for a top-K
 * read), every version in EXPLAIN. So a scan's words reached
 * system.text_log and the server's log after all (issue #10571). A
 * parameter marked keepOutOfPlan is decoded from a value ClickHouse never
 * folds:
 *
 *   {p0:String}          is sent as   unhex(identity({p0:String}))
 *   {p1:Array(String)}   is sent as   CAST(unhex(identity({p1:String})), 'Array(String)')
 *
 * identity() is never constant folded, so the plan, and every line about
 * it, holds the hex; the text is decoded as each block is read, still one
 * constant to the function that reads it. multiSearchAny, position, LIKE,
 * match, has and = read it as they read the folded text, with either
 * analyzer. No skip index or primary key prunes by it. The log scan's read
 * plans about 5 ms longer for it, and reads the same rows and bytes
 * (measured on ClickHouse 24.8, 25.8, 26.3 and 26.7).
 *
 * A SHARD'S RECORD OF THE QUERY (issue #11623). A Distributed table sends
 * each shard its own query, which the shard writes down in its
 * system.query_log, and in its server log at Debug - and at Error when it
 * fails. Under the analyzer every ClickHouse since 24.3 runs by default,
 * that query holds each folded constant as the text it decoded to: hex
 * kept a value out of the query written down where it was sent, not out of
 * the one every other shard wrote down. A value kept out of the plan is
 * still its hex there. (A single server reads its own shard without
 * sending it a query.)
 *
 * AN IN LIST KEPT OUT OF THE PLAN. IN builds its set while the query is
 * planned and refuses a value decoded only as it runs; a set built from a
 * subquery it takes:
 *
 *   {p0:Array(String)}   is sent as   (SELECT arrayJoin(CAST(unhex(identity({p0:String})), 'Array(String)')))
 *
 * ClickHouse runs the subquery before it reads the indexes
 * (use_index_for_in_with_subqueries), so the primary key and every bloom
 * filter prune by it as by the list itself - the same rows and bytes read,
 * on 24.8, 25.8, 26.3 and 26.7, through a Distributed table too. `x IN
 * (<it>)`, the caller's own parentheses around it, reads the same. A folded
 * list is never spelled in a plan line (ClickHouse names its set), but it is
 * in a shard's query, and in EXPLAIN.
 *
 * READ BY AN INDEX. has, hasAny and hasAll take no set, and a bloom filter
 * over an array prunes by their argument only while it is a constant. A
 * text or an array marked readByIndex is decoded by a scalar subquery
 * instead:
 *
 *   {p1:Array(String)}   is sent as   (SELECT CAST(unhex(identity({p1:String})), 'Array(String)'))
 *
 * which ClickHouse runs, as a constant, before it reads the indexes: it
 * prunes wherever the folded array did, and is written down as its hex
 * under the default analyzer. (The older analyzer, which a server can still
 * be set to run, spells its result in 24.8's PREWHERE line at Trace.)
 */
type RenderedParameter =
  | { kind: "qualified"; column: QualifiedColumn }
  | {
      kind: "plain";
      dataType: string;
      parameter: StatementParameter | string;
    }
  /*
   * A text: its hex, in one piece or more; decoded only as the query runs
   * when out of the plan, by a scalar subquery when an index reads it.
   */
  | {
      kind: "hex";
      pieces: Array<string>;
      outOfPlan: boolean;
      readByIndex: boolean;
    }
  // An array of texts: the hex of its text (toArrayText), in one piece or more.
  | {
      kind: "hexArray";
      pieces: Array<string>;
      outOfPlan: boolean;
      readByIndex: boolean;
    }
  // An IN list kept out of the plan: the hex of its texts, a set built from a subquery.
  | { kind: "hexSet"; pieces: Array<string> };

/*
 * The longest a hex encoded parameter is sent: under the 128 KiB ClickHouse
 * takes of one field (http_max_field_value_size), with room to spare. Hex is
 * never URL-encoded, so a piece takes exactly this in the URL. Even, so every
 * piece is whole bytes.
 */
export const MAX_HEX_PARAMETER_LENGTH: number = 100 * 1024;

function isText(value: unknown): value is string {
  return typeof value === "string";
}

/*
 * Whether a value a filter compares must stay out of every record
 * ClickHouse keeps, whatever compares it: a text that holds a word the
 * security scans look for (#10571, #11622), or a scrub rule's keyed token -
 * which the address search sends beside the address it stands for, the
 * very pair the address vault keeps (#10418, #11623). The statement
 * generator and the aggregation filters keep such a value out of the plan:
 * a set from a subquery where an index reads it, identity() where none
 * does. Anything that is not text is never one.
 */
export function isKeptOutOfPlan(value: unknown): boolean {
  return (
    isText(value) &&
    (holdsSecurityScanWord(value) || holdsScrubHashToken(value))
  );
}

// Whether any of a filter's values must stay out of ClickHouse's records (isKeptOutOfPlan).
export function anyKeptOutOfPlan(values: ReadonlyArray<unknown>): boolean {
  return values.some(isKeptOutOfPlan);
}

/*
 * An IN list of values no record ClickHouse keeps may hold - a person's
 * addresses or emails, a case's observables - kept out of the plan: a set
 * built from a subquery, which the primary key and every bloom filter
 * prune by as by the list itself (see "An IN list kept out of the plan"
 * below). `x IN ${keptOutList(values)}`, or `x IN (${...})`.
 */
export function keptOutList(values: ReadonlyArray<string>): StatementParameter {
  return {
    type: TableColumnType.Text,
    value: new Includes([...values]),
    keepOutOfPlan: true,
  };
}

// A non-empty array of texts, as an array of strings; else null.
function toTexts(value: unknown): Array<string> | null {
  if (!Array.isArray(value) || value.length === 0) {
    return null;
  }

  const texts: Array<string> = [];

  for (const item of value as Array<unknown>) {
    if (!isText(item)) {
      return null;
    }

    texts.push(item);
  }

  return texts;
}

/*
 * An array of texts as ClickHouse writes one, which CAST(... AS
 * Array(String)) reads back: each text between quotes, a quote and a
 * backslash in it escaped, and every other character as it is.
 */
export function toArrayText(texts: ReadonlyArray<string>): string {
  return `[${texts
    .map((text: string): string => {
      return `'${text.replace(/\\/g, "\\\\").replace(/'/g, "\\'")}'`;
    })
    .join(",")}]`;
}

// A text's UTF-8 as hex, in pieces of at most MAX_HEX_PARAMETER_LENGTH.
function toHexPieces(text: string): Array<string> {
  const hex: string = Buffer.from(text, "utf8").toString("hex");
  const pieces: Array<string> = [];

  for (
    let start: number = 0;
    start < hex.length;
    start += MAX_HEX_PARAMETER_LENGTH
  ) {
    pieces.push(hex.slice(start, start + MAX_HEX_PARAMETER_LENGTH));
  }

  // The empty text is one piece, empty.
  return pieces.length > 0 ? pieces : [""];
}

/*
 * Escape LIKE/ILIKE metacharacters so a user-supplied value matches
 * literally. Without this, "svc_" matches svcX (a false positive) and a
 * value containing "%" silently corrupts the whole pattern — the worst
 * possible failure mode for a security-events filter. ClickHouse honors
 * backslash escapes inside (I)LIKE patterns; backslash itself must be
 * escaped first.
 */
export function escapeIlikePattern(value: string): string {
  return value.replace(/\\/g, "\\\\").replace(/%/g, "\\%").replace(/_/g, "\\_");
}

/**
 * A table-qualified column reference (`table.column`) bound as TWO
 * Identifier parameters. ClickHouse treats a dotted string bound as a
 * single Identifier parameter as one quoted identifier (`` `t.col` ``),
 * so the qualifier and the column must be bound separately.
 *
 * Qualification exists so a WHERE built by
 * StatementGenerator.toWhereStatement can reference the real table
 * column even when the surrounding SELECT aliases an expression to the
 * same name — ClickHouse substitutes SELECT aliases into same-level
 * unqualified WHERE references (an aggregate alias there is an
 * ILLEGAL_AGGREGATION error; any other alias silently changes the
 * filter), while qualified references always resolve to the table
 * column.
 */
export class QualifiedColumn {
  public constructor(
    public readonly tableAlias: string,
    public readonly column: string,
  ) {}
}

export class Statement implements BaseQueryParams {
  public constructor(
    private strings: string[] = [""],
    private values: Array<StatementParameter | string | QualifiedColumn> = [],
  ) {}

  public get query(): string {
    const rendered: Array<RenderedParameter> = this.renderParameters();

    let query: string = this.strings.reduce(
      (prev: string, curr: string, i: integer) => {
        return prev + Statement.toPlaceholder(rendered[i - 1]!, i - 1) + curr;
      },
    );

    // dedent lines
    query = query.trimEnd();
    const minIndent: number =
      query.match(/\n( *)/g)?.reduce((minIndent: number, indent: string) => {
        return Math.min(minIndent, indent.length - 1);
      }, Infinity) ?? 0;
    query = query.replace(new RegExp(`\n {${minIndent}}`, "g"), "\n");
    query = query.trimStart();

    return query;
  }

  public get query_params(): Record<string, unknown> {
    const returnObject: Record<string, unknown> = {};

    this.renderParameters().forEach(
      (rendered: RenderedParameter, index: number): void => {
        switch (rendered.kind) {
          case "qualified":
            returnObject[`p${index}_t`] = rendered.column.tableAlias;
            returnObject[`p${index}_c`] = rendered.column.column;
            return;
          case "hex":
          case "hexArray":
          case "hexSet":
            if (rendered.pieces.length === 1) {
              returnObject[`p${index}`] = rendered.pieces[0];
              return;
            }

            rendered.pieces.forEach((piece: string, position: number): void => {
              returnObject[`p${index}_${position}`] = piece;
            });
            return;
          default:
            returnObject[`p${index}`] = this.serializseValue(
              rendered.parameter,
            );
        }
      },
    );

    return returnObject;
  }

  /*
   * How each parameter is written into the query and sent - decided in one
   * place, so the query and its parameters always agree.
   */
  private renderParameters(): Array<RenderedParameter> {
    return this.values.map(
      (
        parameter: StatementParameter | string | QualifiedColumn,
      ): RenderedParameter => {
        return this.renderParameter(parameter);
      },
    );
  }

  private renderParameter(
    parameter: StatementParameter | string | QualifiedColumn,
  ): RenderedParameter {
    if (parameter instanceof QualifiedColumn) {
      return { kind: "qualified", column: parameter };
    }

    if (typeof parameter === "string") {
      return { kind: "plain", dataType: "Identifier", parameter };
    }

    const dataType: string = Statement.toColumnType(parameter);
    const readByIndex: boolean = Boolean(parameter.readByIndex);
    const outOfPlan: boolean = Boolean(parameter.keepOutOfPlan) || readByIndex;
    const isList: boolean =
      parameter.value instanceof Includes ||
      parameter.value instanceof IncludesNone;

    // Only text is ever hex encoded: never an identifier, an id, a number or a date.
    if (
      (parameter.type === TableColumnType.Text ||
        parameter.type === TableColumnType.ArrayText) &&
      (dataType === "String" || dataType === "Array(String)")
    ) {
      const serialized: RecordValue | Array<RecordValue> =
        this.serializseValue(parameter);
      const alwaysHex: boolean = Boolean(parameter.sendAsHex) || outOfPlan;

      if (
        dataType === "String" &&
        isText(serialized) &&
        (alwaysHex || holdsSecurityScanWord(serialized))
      ) {
        return {
          kind: "hex",
          pieces: toHexPieces(serialized),
          outOfPlan,
          readByIndex,
        };
      }

      const texts: Array<string> | null =
        dataType === "Array(String)" ? toTexts(serialized) : null;

      // IN builds its set while the query is planned: kept out, from a subquery it runs then.
      if (texts && isList && outOfPlan) {
        return { kind: "hexSet", pieces: toHexPieces(toArrayText(texts)) };
      }

      if (texts && (alwaysHex || texts.some(holdsSecurityScanWord))) {
        return {
          kind: "hexArray",
          pieces: toHexPieces(toArrayText(texts)),
          outOfPlan,
          readByIndex,
        };
      }
    }

    return { kind: "plain", dataType, parameter };
  }

  private static toPlaceholder(
    rendered: RenderedParameter,
    index: number,
  ): string {
    switch (rendered.kind) {
      case "qualified":
        return `{p${index}_t:Identifier}.{p${index}_c:Identifier}`;
      case "hex": {
        const text: string = Statement.toUnhex(
          rendered.pieces,
          index,
          rendered.outOfPlan,
        );

        return rendered.readByIndex ? `(SELECT ${text})` : text;
      }
      case "hexArray": {
        const array: string = `CAST(${Statement.toUnhex(rendered.pieces, index, rendered.outOfPlan)}, 'Array(String)')`;

        return rendered.readByIndex ? `(SELECT ${array})` : array;
      }
      case "hexSet":
        return `(SELECT arrayJoin(CAST(${Statement.toUnhex(rendered.pieces, index, true)}, 'Array(String)')))`;
      default:
        return `{p${index}:${rendered.dataType}}`;
    }
  }

  /*
   * The text hex pieces decode to: one piece's unhex, or the pieces'
   * joined. Kept out of the plan, each piece's hex goes through identity(),
   * which ClickHouse never folds.
   */
  private static toUnhex(
    pieces: Array<string>,
    index: number,
    outOfPlan: boolean,
  ): string {
    const unhex: (name: string) => string = (name: string): string => {
      return outOfPlan
        ? `unhex(identity({${name}:String}))`
        : `unhex({${name}:String})`;
    };

    if (pieces.length === 1) {
      return unhex(`p${index}`);
    }

    return `concat(${pieces
      .map((_piece: string, position: number): string => {
        return unhex(`p${index}_${position}`);
      })
      .join(", ")})`;
  }

  public serializseValue(
    v: StatementParameter | string,
  ): RecordValue | Array<RecordValue> {
    let finalValue: RecordValue | Array<RecordValue> = v as RecordValue;

    // if of type date, convert to database date

    if (typeof v === "string") {
      finalValue = v;
    } else if (Array.isArray(v.value)) {
      const tempArr: Array<RecordValue> = [];

      for (const val of v.value) {
        tempArr.push(
          this.serializseValue({
            type: v.type,
            value: val,
          }) as RecordValue,
        );
      }

      finalValue = tempArr;
    } else if (v.value instanceof ObjectID) {
      finalValue = v.value.toString();
    } else if (v.value instanceof Search) {
      finalValue = `%${escapeIlikePattern(v.value.toString())}%`;
    } else if (
      v.value instanceof LessThan ||
      v.value instanceof LessThanOrEqual ||
      v.value instanceof GreaterThan ||
      v.value instanceof GreaterThanOrEqual ||
      v.value instanceof LessThanOrNull ||
      v.value instanceof GreaterThanOrNull ||
      v.value instanceof NotEqual
    ) {
      finalValue = v.value.value;
    } else if (v.value instanceof Includes || v.value instanceof IncludesNone) {
      if (
        v.type === TableColumnType.Text ||
        v.type === TableColumnType.ObjectID
      ) {
        finalValue = v.value.values.map((val: string | ObjectID | number) => {
          return `${val.toString()}`;
        });
      } else {
        finalValue = v.value.values;
      }
    } else if (v.value instanceof Date) {
      if (typeof v !== "string" && v.type === TableColumnType.DateTime64) {
        finalValue = OneUptimeDate.toClickhouseDateTime64(v.value);
      } else {
        finalValue = OneUptimeDate.toClickhouseDateTime(v.value);
      }
    } else {
      finalValue = v.value;
    }

    // serialize to date (only for string values that need parsing, not already processed Date objects)

    if (
      typeof v !== "string" &&
      v.type === TableColumnType.Date &&
      !(v.value instanceof Date)
    ) {
      finalValue = OneUptimeDate.fromString(finalValue as string);
      finalValue = OneUptimeDate.toClickhouseDateTime(finalValue);
    }

    if (
      typeof v !== "string" &&
      v.type === TableColumnType.DateTime64 &&
      !(v.value instanceof Date)
    ) {
      finalValue = OneUptimeDate.fromString(finalValue as string);
      finalValue = OneUptimeDate.toClickhouseDateTime64(finalValue);
    }

    return finalValue;
  }

  /**
   * Append an escaped SQL fragment. If you pass a raw String
   * it is appended as trusted SQL!
   */
  public append(statement: Statement | string): Statement {
    if (statement instanceof Statement) {
      this.strings[this.strings.length - 1]! += statement.strings[0];
      this.strings.push(...statement.strings.slice(1));
      this.values.push(...statement.values);
    } else {
      this.strings[this.strings.length - 1] += statement;
    }
    return this;
  }

  // custom inspect for logging
  public [Symbol.for("nodejs.util.inspect.custom")](): string {
    return `Statement ${inspect({
      query: this.query,
      query_params: this.query_params,
    })}`;
  }

  /*
   * What a log line shows of a statement (the logger serializes through
   * toJSON): the query and parameters as they are sent, hex encoded text
   * and all - never the values a scan's words are in.
   */
  public toJSON(): { query: string; query_params: Record<string, unknown> } {
    return {
      query: this.query,
      query_params: this.query_params,
    };
  }

  private static toColumnType(
    statementParam: StatementParameter | string,
  ): string {
    /*
     * ensure we have a mapping for all types (a missing mapping will
     * be a compile error)
     */
    const columnTypes: Dictionary<string> = {
      [TableColumnType.Text]: "String",
      [TableColumnType.ObjectID]: "String",
      [TableColumnType.Boolean]: "Bool",
      [TableColumnType.Number]: "Int32",
      [TableColumnType.Decimal]: "Double",
      [TableColumnType.Date]: "DateTime",
      [TableColumnType.DateTime64]: "DateTime64(9)",
      [TableColumnType.JSON]: "JSON",
      [TableColumnType.ArrayNumber]: "Array(Int32)",
      [TableColumnType.ArrayText]: "Array(String)",
      [TableColumnType.LongNumber]: "Int128",
      [TableColumnType.BigNumber]: "Int64",
      [TableColumnType.UInt64]: "UInt64",
    };

    if (
      (statementParam as StatementParameter).value instanceof Includes ||
      (statementParam as StatementParameter).value instanceof IncludesNone
    ) {
      const includesValues: Array<string | number | ObjectID> = (
        (statementParam as StatementParameter).value as Includes | IncludesNone
      ).values as Array<string | number | ObjectID>;

      const isNumberArray: boolean = includesValues.every(
        (v: string | number | ObjectID) => {
          return typeof v === "number";
        },
      );

      if (isNumberArray) {
        return "Array(Int32)";
      }

      return "Array(String)";
    }

    return columnTypes[(statementParam as StatementParameter).type] || "String";
  }
}

// Letters, digits and _, not starting with a digit: no quote, space or operator.
const BARE_IDENTIFIER: RegExp = /^[A-Za-z_][A-Za-z0-9_]*$/;

/*
 * A name written into a statement as it is, rather than bound as an
 * Identifier parameter: an alias, which ClickHouse 24.8 cannot read bound -
 * `AS {p0:Identifier}` is a syntax error there, where 26.7 reads it (#12724).
 * Only a bare identifier is written; anything else is refused, so nothing
 * written so can be read as more than a name.
 */
export function bareIdentifier(name: string): string {
  if (!BARE_IDENTIFIER.test(name)) {
    throw new Error(
      `${JSON.stringify(name)} is not a bare identifier: letters, digits and _, not starting with a digit.`,
    );
  }

  return name;
}

/**
 * ClickHouse SQL template literal tag.
 *
 * String substitution values are interpereted as Identifiers (e.g. table or column names),
 * QualifiedColumn values compile to `table.column` identifier pairs,
 * other substitution values must be StatementParameters. An alias is not
 * one of them: ClickHouse 24.8 cannot read `AS {p0:Identifier}`, so an alias
 * is appended as text, through bareIdentifier (#12724).
 */
export function SQL(
  strings: TemplateStringsArray,
  ...values: Array<StatementParameter | string | QualifiedColumn>
): Statement {
  return new Statement(strings.slice(0), values.slice(0));
}
