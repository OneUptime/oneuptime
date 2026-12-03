import { SQL, Statement } from "../AnalyticsDatabase/Statement";
import TableColumnType from "../../../Types/AnalyticsDatabase/TableColumnType";
import { PROFILE_FRAME_ORIGIN_RULES } from "../../../Utils/Profiles/ProfileFrames";

/*
 * THE FUNCTIONS OF A WINDOW'S HEAVIEST STACKS, COUNTED IN CLICKHOUSE (#12518).
 *
 * A function list reads the window's heaviest MAX_STACK_FETCH stacks
 * (ProfileAggregationService.buildHeaviestStacksSelect, #12258). The app
 * used to receive every one of them, count them into functions itself
 * (buildFunctionList), and keep the first `limit` (withOwnCodeLeaders):
 * tens of megabytes of JSON for 10,000 stacks of 40 frames, formatted by
 * ClickHouse and parsed by the app, for every read - the overview's
 * function list, both windows of its compare view, each service's hot spot,
 * the AI tools and the insights. This statement counts the same stacks into
 * the same functions in ClickHouse and returns only the functions the list
 * shows: the first `shown` by the list's sort, and the application's own
 * functions with the most own-code time (`leaders` of them) wherever they
 * sort. App/Tests/Telemetry/ProfileFunctionsClickhouse.test.ts proves it
 * against the app's count, and measures it.
 *
 * Every figure is the one buildFunctionList, the sort and withOwnCodeLeaders
 * give, step for step:
 *   - a frame reads as parseProfileFrame reads it: the name before the first
 *     "@", and after it the file up to the last ":" when what follows that
 *     colon is one to nine digits, the line; a frame with no "@" is a bare
 *     name. "@" and ":" are ASCII, so their byte positions split the UTF-8
 *     text where JavaScript splits it;
 *   - a function is its name and its file joined by a NUL
 *     (getProfileFunctionKey), so two that join alike are one function, as
 *     they are in the app, under the name and file it met first;
 *   - a function's self value is the value of the stacks it is the leaf of.
 *     Its total value and its samples count each stack once, however often
 *     the stack recurses through it (arrayEnumerateUniq);
 *   - a stack's value is own-code time of the function of the application's
 *     own nearest its leaf (isOwnProfileFrame, below), by that frame's type;
 *   - a function's line and type are those of the first frame of it the app
 *     met: in the heaviest stack it is in, nearest that stack's leaf;
 *   - functions are sorted by the list's sort, a tie going to the one met
 *     first (Array.prototype.sort keeps ties in the order the functions were
 *     met), and the leaders by own-code time, a tie going to the one sorted
 *     first.
 * The stacks are met heaviest first, and stacks of the same value by their
 * hash, then their frame types. The stack read sorts them so too, so it
 * keeps the same stacks at the cut and hands the app the same order.
 *
 * Sums of more than 2^53 (104 days of CPU time in nanoseconds, in one
 * function) may be added in another order than the app added them, so they
 * may differ in their last bits.
 *
 * A FRAME OF THE APPLICATION'S OWN CODE, AS getProfileFrameOrigin TELLS IT:
 * by the same lists (PROFILE_FRAME_ORIGIN_RULES), in the same steps.
 * JavaScript's trim takes off the white space in JS_TRIMMED, and its
 * toLowerCase turns two letters that are not ASCII into ASCII ones - the
 * Kelvin sign into "k", and the capital I with a dot above into "i" and a
 * combining dot - which ClickHouse's lower leaves alone. Both are turned
 * first, so a path matches the lists as it does in the app. Every other
 * letter toLowerCase changes stays outside ASCII, and every list is ASCII,
 * so it matches nothing either way.
 */

export type ProfileFunctionSort =
  | "selfValue"
  | "totalValue"
  | "sampleCount"
  | "ownValue";

export interface ProfileFunctionsStatementRequest {
  /*
   * The stacks to count: a SELECT of (stacktrace, frameTypes, totalValue,
   * sampleCount, stacktraceHash), and serviceId when byService, with no
   * SETTINGS of its own.
   */
  stacks: Statement;
  // Each service's functions apart, from its own stacks.
  byService: boolean;
  sortBy: ProfileFunctionSort;
  // How many functions the sort shows (getProfileFunctionsShown).
  shown: number;
  // How many of the own-code leaders the list holds.
  leaders: number;
}

// The largest count a statement takes (its parameters are Int32).
const LARGEST_COUNT: number = 2147483647;

/*
 * The rows a block of the statement holds (max_block_size). The stacks
 * leave the read's sort in blocks of this many, and every stack's frames
 * are read into a dozen arrays a block at a time, so a block of 8,192
 * stacks - the scans' size - held 8,192 stacks' frames in each. Measured on
 * ClickHouse 26.7, 10,000 stacks of 40 frames: the stack read alone 122 MB
 * and 277 ms; counted into functions in blocks of 8,192, 326 MB and
 * 681 ms; in blocks of 1,024, 155 MB and 334 ms. The scan is no slower: it
 * reads blocks of at most 1 MiB (preferred_block_size_bytes) either way.
 */
export const PROFILE_FUNCTIONS_MAX_BLOCK_SIZE: number = 1024;

/*
 * The characters String.prototype.trim takes off either end, as an RE2
 * class: tab, line feed, line tabulation, form feed, carriage return, space,
 * no-break space, ogham space mark, the spaces from en quad to hair space,
 * line and paragraph separators, narrow no-break space, medium mathematical
 * space, ideographic space and the byte order mark.
 */
const JS_TRIMMED: string =
  "\\t\\n\\x{000B}\\f\\r \\x{00A0}\\x{1680}\\x{2000}-\\x{200A}\\x{2028}\\x{2029}\\x{202F}\\x{205F}\\x{3000}\\x{FEFF}";

/*
 * How many functions withOwnCodeLeaders(sorted, limit) takes before the
 * leaders: Array.prototype.slice's end of Math.max(0, limit). NaN takes
 * none, a fraction is cut, Infinity takes all. The route hands the body's
 * limit on as it came, so it may be a text that reads as a number.
 */
export function getProfileFunctionsShown(limit: number): number {
  const end: number = Math.max(0, limit);

  if (Number.isNaN(end)) {
    return 0;
  }

  return Math.min(Math.trunc(end), LARGEST_COUNT);
}

// The list's sort, as ORDER BY keys: a tie goes to the function met first.
function getSortKeys(sortBy: ProfileFunctionSort): string {
  switch (sortBy) {
    case "totalValue":
      return "totalValue DESC, firstSeen ASC";
    case "sampleCount":
      return "sampleCount DESC, firstSeen ASC";
    case "ownValue":
      return "ownValue DESC, selfValue DESC, firstSeen ASC";
    default:
      return "selfValue DESC, firstSeen ASC";
  }
}

function text(value: string): { type: TableColumnType; value: string } {
  return { type: TableColumnType.Text, value };
}

function texts(values: ReadonlyArray<string>): {
  type: TableColumnType;
  value: Array<string>;
} {
  return { type: TableColumnType.ArrayText, value: [...values] };
}

// JavaScript's trim of an expression.
function trimmed(expression: string): Statement {
  return SQL`replaceRegexpAll(`
    .append(expression)
    .append(SQL`, ${text(`^[${JS_TRIMMED}]+|[${JS_TRIMMED}]+$`)}, '')`);
}

// JavaScript's toLowerCase of a trimmed expression, as far as ASCII tells.
function lowered(expression: string): Statement {
  return SQL`lower(replaceAll(replaceAll(`
    .append(trimmed(expression))
    .append(SQL`, ${text("K")}, 'k'), ${text("İ")}, ${text("i̇")}))`);
}

/*
 * Where a frame was met, as one number: its stack's place in the read
 * (heaviest first) and its own place in the stack (leaf first). The first
 * frame of a function met has the least. A stack has far fewer than 2^32
 * frames, and a read keeps 10,000 stacks, so it fits a UInt64.
 */
const MET_AT: string = "stackRank * 4294967296 + framePosition";

export function buildProfileFunctionsStatement(
  request: ProfileFunctionsStatementRequest,
): Statement {
  const service: string = request.byService ? "serviceId, " : "";
  const partition: string = request.byService ? "PARTITION BY serviceId " : "";
  const sortKeys: string = getSortKeys(request.sortBy);

  /*
   * From the inside out: each stack's place in the read; each stack's
   * frames read into names, files, lines, types and keys, each key's first
   * frame in the stack, and the stack's frame of the application's own
   * nearest its leaf; then every frame, grouped by function; then the
   * functions the list shows.
   *
   * A function's name and file are cut from its key (name, NUL, file) at
   * the length of the name of its first frame met: every frame of the
   * function joins to that key, so they are that frame's name and file.
   * Its aggregation states are numbers and short texts, a few hundred bytes
   * a function in every thread.
   */
  const statement: Statement = SQL`
    SELECT
      `;

  statement.append(`${service}functionName,
      fileName,
      lineNumber,
      frameType,
      selfValue,
      totalValue,
      sampleCount,
      ownValue,
      sortRank,
      ownRank,
      keptStacks
    FROM (
      SELECT
        ${service}argMin(frameNameLength, ${MET_AT}) AS nameLength,
        substring(functionKey, 1, nameLength) AS functionName,
        substring(functionKey, nameLength + 2) AS fileName,
        argMin(frameLineNumber, ${MET_AT}) AS lineNumber,
        argMin(frameKind, ${MET_AT}) AS frameType,
        sumIf(stackValue, framePosition = 1) AS selfValue,
        sumIf(stackValue, functionOccurrence = 1) AS totalValue,
        sumIf(stackSamples, functionOccurrence = 1) AS sampleCount,
        sumIf(stackValue, framePosition = ownPosition) AS ownValue,
        min(${MET_AT}) AS firstSeen,
        any(stackCount) AS keptStacks,
        row_number() OVER (${partition}ORDER BY ${sortKeys}) AS sortRank,
        row_number() OVER (${partition}ORDER BY ownValue DESC, ${sortKeys}) AS ownRank
      FROM (
        SELECT
          ${service}stackRank,
          stackValue,
          stackSamples,
          stackCount,
          arrayMap(frame -> substringIndex(frame, '@', 1), stacktrace) AS functionNames,
          arrayMap((frame, name) -> substring(frame, length(name) + 2), stacktrace, functionNames) AS locations,
          arrayMap(location -> replaceRegexpOne(location, ':[0-9]{1,9}$', ''), locations) AS fileNames,
          arrayMap((location, file) -> toUInt32OrZero(substring(location, length(file) + 2)), locations, fileNames) AS lineNumbers,
          arrayResize(frameTypes, length(stacktrace), '') AS kinds,
          arrayMap((name, file) -> concat(name, '\\0', file), functionNames, fileNames) AS functionKeys,
          arrayMap(name -> length(name), functionNames) AS nameLengths,
          arrayEnumerateUniq(functionKeys) AS occurrences,
          arrayMap(file -> replaceAll(`);

  statement.append(lowered("file"));
  statement.append(SQL`, ${text("\\")}, '/'), fileNames) AS lowerFiles,
          arrayMap(name -> `);
  statement.append(trimmed("name"));
  statement.append(`, functionNames) AS trimmedNames,
          arrayMap(kind -> `);
  statement.append(lowered("kind"));
  /*
   * A frame of the application's own, nearest the leaf. A list is matched
   * with multiSearchAny and multiSearchFirstPosition: a lambda inside this
   * one (arrayExists(prefix -> startsWith(lowerFile, prefix), ...)) would
   * copy each frame's file once for every prefix, 628 MB to check 10,000
   * stacks of 40 frames against the runtime's 17, where these hold 6 MB.
   */
  statement.append(`, kinds) AS lowerKinds,
          indexOf(arrayMap((lowerFile, trimmedName, lowerKind) ->
            lowerKind != 'kernel'
            AND if(
              lowerFile != '',
              NOT multiSearchAny(lowerFile, `);
  statement.append(
    SQL`${texts(PROFILE_FRAME_ORIGIN_RULES.dependencyPathMarkers)})
                AND multiSearchFirstPosition(lowerFile, ${texts(PROFILE_FRAME_ORIGIN_RULES.runtimePathPrefixes)}) != 1
                AND multiSearchFirstPosition(lowerFile, ${texts(PROFILE_FRAME_ORIGIN_RULES.nativePathPrefixes)}) != 1
                AND NOT endsWith(lowerFile, '.so')
                AND position(lowerFile, '.so.') = 0,
              trimmedName != ''
                AND multiSearchFirstPosition(trimmedName, ${texts(PROFILE_FRAME_ORIGIN_RULES.runtimeFunctionPrefixes)}) != 1
                AND NOT startsWith(trimmedName, '0x')
                AND NOT has(${texts(PROFILE_FRAME_ORIGIN_RULES.nativeFrameTypes)}, lowerKind)
            ), lowerFiles, trimmedNames, lowerKinds), 1) AS ownPosition
        FROM (
          SELECT
            `,
  );
  statement.append(`${service}stacktrace,
            frameTypes,
            totalValue AS stackValue,
            sampleCount AS stackSamples,
            row_number() OVER (${partition}ORDER BY totalValue DESC, stacktraceHash ASC, frameTypes ASC) AS stackRank,
            count() OVER (${partition.trim()}) AS stackCount
          FROM (`);
  statement.append(request.stacks);
  statement.append(`)
        )
      )
      ARRAY JOIN
        functionKeys AS functionKey,
        nameLengths AS frameNameLength,
        lineNumbers AS frameLineNumber,
        kinds AS frameKind,
        occurrences AS functionOccurrence,
        arrayEnumerate(functionKeys) AS framePosition
      GROUP BY ${service}functionKey
    )
    WHERE sortRank <= `);
  statement.append(
    SQL`${{
      type: TableColumnType.Number,
      value: getProfileFunctionsShown(request.shown),
    }} OR (ownValue > 0 AND ownRank <= ${{
      type: TableColumnType.Number,
      value: getProfileFunctionsShown(request.leaders),
    }})`,
  );
  statement.append(`
    ORDER BY ${service}sortRank`);

  return statement;
}
