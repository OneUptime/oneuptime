import { OutputFormat } from "../Types/CLITypes";
import { JSONValue, JSONObject, JSONArray } from "Common/Types/JSON";
import { Command, Option } from "commander";
import Table from "cli-table3";
import chalk from "chalk";

/*
 * The -o/--output option. Declared globally on the root program, and again
 * on each command that prints data so it shows up in that command's --help.
 */
export function createOutputOption(): Option {
  return new Option(
    "-o, --output <format>",
    "Output format; defaults to table on a terminal, json when piped",
  ).choices(Object.values(OutputFormat));
}

/*
 * --json: -o json in four letters fewer, for scripts and AI agents. Like
 * -o, declared on the root program and again on every command that prints,
 * so it shows in each one's --help. It wins over -o.
 */
export function createJsonOption(): Option {
  return new Option("--json", "Print JSON, the same as -o json");
}

/*
 * -q/--quiet: print only resource IDs (one per line) for Unix piping with
 * xargs, while loops, and shell scripts.
 */
export function createQuietOption(): Option {
  return new Option(
    "-q, --quiet",
    "Print only resource IDs, one per line, for Unix piping",
  );
}

/*
 * The output format a command should print in. Without
 * enablePositionalOptions, Commander lets the root program consume its
 * global -o wherever it appears on the command line, so the -o a command
 * declares for its own --help never receives a value in the real CLI.
 * optsWithGlobals() merges the command's options with its ancestors', so
 * this reads the global value there and the command's own value in
 * programs built without the global option.
 */
export function resolveOutputFormat(cmd: Command): OutputFormat {
  const options: { output?: string; json?: boolean } = cmd.optsWithGlobals<{
    output?: string;
    json?: boolean;
  }>();

  if (options.json) {
    return OutputFormat.JSON;
  }

  return detectOutputFormat(options.output);
}

/*
 * Whether a command was asked for JSON by name (--json, -o json), not only
 * given it for a pipe. A command whose answer is a sentence for people -
 * delete, login, acknowledge - prints the sentence in a pipe as in a
 * terminal, and its JSON only when asked: scripts read its exit code.
 */
export function isJsonOutputRequested(cmd: Command): boolean {
  const options: { output?: string; json?: boolean } = cmd.optsWithGlobals<{
    output?: string;
    json?: boolean;
  }>();

  return Boolean(options.json) || options.output === OutputFormat.JSON;
}

/*
 * Whether a command was asked for YAML explicitly (-o yaml).
 */
export function isYamlOutputRequested(cmd: Command): boolean {
  const options: { output?: string; json?: boolean } = cmd.optsWithGlobals<{
    output?: string;
    json?: boolean;
  }>();

  return !options.json && options.output === OutputFormat.YAML;
}

/*
 * Whether a command was explicitly asked for structured data (JSON or YAML).
 */
export function isStructuredOutputRequested(cmd: Command): boolean {
  return isJsonOutputRequested(cmd) || isYamlOutputRequested(cmd);
}

/*
 * Whether -q / --quiet was passed on the command or root program.
 */
export function isQuietRequested(cmd: Command): boolean {
  const options: { quiet?: boolean } = cmd.optsWithGlobals<{
    quiet?: boolean;
  }>();

  return Boolean(options.quiet);
}

const OUTPUT_FLAGS: ReadonlyArray<string> = ["-o", "--output"];
const OUTPUT_FLAG_WITH_VALUE: ReadonlyArray<string> = [
  "-ojson",
  "--output=json",
];

/*
 * Whether the command line asks for JSON (--json, -o json, --output=json),
 * for the error handler, which runs where no command is at hand: it then
 * prints its error as JSON too, so a script or an agent reads a failure the
 * way it reads an answer. Only when asked: a pipe alone keeps the sentence.
 */
export function isJsonRequested(
  argv: ReadonlyArray<string> = process.argv,
): boolean {
  for (let index: number = 0; index < argv.length; index++) {
    const word: string = argv[index] as string;

    if (word === "--") {
      return false;
    }

    if (word === "--json" || OUTPUT_FLAG_WITH_VALUE.includes(word)) {
      return true;
    }

    if (OUTPUT_FLAGS.includes(word) && argv[index + 1] === "json") {
      return true;
    }
  }

  return false;
}

function isColorDisabled(): boolean {
  return (
    process.env["NO_COLOR"] !== undefined || process.argv.includes("--no-color")
  );
}

function detectOutputFormat(cliFormat?: string): OutputFormat {
  if (cliFormat) {
    if (cliFormat === "json") {
      return OutputFormat.JSON;
    }
    if (cliFormat === "yaml" || cliFormat === "yml") {
      return OutputFormat.YAML;
    }
    if (cliFormat === "wide") {
      return OutputFormat.Wide;
    }
    if (cliFormat === "table") {
      return OutputFormat.Table;
    }
  }

  // If stdout is not a TTY (piped), default to JSON
  if (!process.stdout.isTTY) {
    return OutputFormat.JSON;
  }

  return OutputFormat.Table;
}

function formatJson(data: JSONValue): string {
  return JSON.stringify(data, null, 2);
}

// Matches full UTC ISO-8601 timestamps such as 2026-10-14T09:12:44.000Z.
const ISO_UTC_TIMESTAMP: RegExp =
  /^(\d{4}-\d{2}-\d{2})T(\d{2}:\d{2}:\d{2})(?:\.\d+)?Z$/;

function formatIsoTimestampForTable(value: string): string {
  const match: RegExpMatchArray | null = value.match(ISO_UTC_TIMESTAMP);

  if (!match) {
    return value;
  }

  return `${match[1]} ${match[2]} UTC`;
}

function isPlainObject(val: unknown): val is JSONObject {
  return Boolean(val && typeof val === "object" && !Array.isArray(val));
}

function unwrapPrimitive(val: JSONValue | undefined): string | null {
  if (val === null || val === undefined) {
    return null;
  }

  if (typeof val === "string") {
    return formatIsoTimestampForTable(val);
  }

  if (typeof val === "number" || typeof val === "boolean") {
    return String(val);
  }

  if (
    isPlainObject(val) &&
    typeof val["_type"] === "string" &&
    "value" in val
  ) {
    const inner: JSONValue | undefined = val["value"];

    if (inner === null || inner === undefined) {
      return "";
    }

    if (typeof inner === "string") {
      return formatIsoTimestampForTable(inner);
    }

    if (typeof inner === "number" || typeof inner === "boolean") {
      return String(inner);
    }
  }

  return null;
}

/*
 * Unwrap OneUptime typed wrapper objects (`{ _type, value }`), related
 * records (`{ _id, name }` / `{ _id, title }`), and arrays of them into
 * readable display text for table output. Arbitrary plain objects stay JSON.
 */
function unwrapValueForTable(val: JSONValue): string | null {
  if (val === null || val === undefined) {
    return "";
  }

  const direct: string | null = unwrapPrimitive(val);
  if (direct !== null) {
    return direct;
  }

  if (Array.isArray(val)) {
    if (val.length === 0) {
      return "";
    }

    const parts: Array<string> = [];

    for (const entry of val) {
      const unwrapped: string | null = unwrapValueForTable(entry);
      if (unwrapped === null) {
        return null;
      }
      if (unwrapped !== "") {
        parts.push(unwrapped);
      }
    }

    return parts.join(", ");
  }

  if (isPlainObject(val)) {
    // Related record object: prefer name, then title, then _id
    if ("_id" in val) {
      const name: string | null = unwrapPrimitive(val["name"]);
      if (name) {
        return name;
      }

      const title: string | null = unwrapPrimitive(val["title"]);
      if (title) {
        return title;
      }

      const id: string | null = unwrapPrimitive(val["_id"]);
      if (id !== null) {
        return id;
      }
    }
  }

  return null;
}

function formatTable(data: JSONValue, wide: boolean): string {
  if (data === null || data === undefined || data === "") {
    return "No data returned.";
  }

  // Scalars such as a count have no columns to lay out.
  if (typeof data !== "object") {
    return String(data);
  }

  // Handle single object
  if (!Array.isArray(data)) {
    return formatSingleObject(data as JSONObject);
  }

  const items: JSONArray = data as JSONArray;
  if (items.length === 0) {
    return "No results found.";
  }

  // Get all keys from the first item
  const firstItem: JSONObject = items[0] as JSONObject;
  if (!firstItem || typeof firstItem !== "object") {
    return formatJson(data);
  }

  let columns: string[] = Object.keys(firstItem);

  // In non-wide mode, limit columns to keep the table readable
  if (!wide && columns.length > 6) {
    // Prioritize common fields
    const priority: string[] = [
      "_id",
      "name",
      "title",
      "status",
      "createdAt",
      "updatedAt",
    ];
    const prioritized: string[] = priority.filter((col: string) => {
      return columns.includes(col);
    });
    const remaining: string[] = columns.filter((col: string) => {
      return !priority.includes(col);
    });
    columns = [...prioritized, ...remaining].slice(0, 6);
  }

  const useColor: boolean = !isColorDisabled();

  const table: Table.Table = new Table({
    head: columns.map((col: string) => {
      return useColor ? chalk.cyan(col) : col;
    }),
    style: {
      head: [],
      border: [],
    },
    wordWrap: true,
  });

  for (const item of items) {
    const row: string[] = columns.map((col: string) => {
      const val: JSONValue = (item as JSONObject)[col] as JSONValue;
      return truncateValue(val);
    });
    table.push(row);
  }

  return table.toString();
}

function formatSingleValue(val: JSONValue): string {
  if (val === null || val === undefined) {
    return "";
  }

  const unwrapped: string | null = unwrapValueForTable(val);
  if (unwrapped !== null) {
    return unwrapped;
  }

  if (typeof val === "object") {
    return JSON.stringify(val);
  }

  return String(val);
}

function formatSingleObject(obj: JSONObject): string {
  const useColor: boolean = !isColorDisabled();

  const table: Table.Table = new Table({
    style: { head: [], border: [] },
  });

  for (const [key, value] of Object.entries(obj)) {
    const label: string = useColor ? chalk.cyan(key) : key;
    table.push({ [label]: formatSingleValue(value as JSONValue) });
  }

  return table.toString();
}

function truncateValue(val: JSONValue, maxLen: number = 60): string {
  if (val === null || val === undefined) {
    return "";
  }

  const unwrapped: string | null = unwrapValueForTable(val);

  if (unwrapped !== null) {
    if (unwrapped.length > maxLen) {
      return unwrapped.substring(0, maxLen - 3) + "...";
    }
    return unwrapped;
  }

  if (typeof val === "object") {
    const str: string = JSON.stringify(val);
    if (str.length > maxLen) {
      return str.substring(0, maxLen - 3) + "...";
    }
    return str;
  }

  const str: string = String(val);
  if (str.length > maxLen) {
    return str.substring(0, maxLen - 3) + "...";
  }
  return str;
}

const YAML_AMBIGUOUS_SCALAR: RegExp =
  /^(?:true|false|yes|no|on|off|null|~|[-+]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][-+]?\d+)?|0x[0-9a-fA-F]+|0o[0-7]+|[-+]?\.inf|\.nan)$/i;

const YAML_NEEDS_QUOTING: RegExp =
  /(?:^[\s-?:,[\]{}#&*!|>'"%@`]|[\s]$|:\s|:#|\s#)/;

function hasYamlControlChar(value: string, allowNewline: boolean): boolean {
  for (let i: number = 0; i < value.length; i++) {
    const code: number = value.charCodeAt(i);
    if (allowNewline && (code === 0x0a || code === 0x09)) {
      continue;
    }
    if (code < 0x20 || code === 0x7f) {
      return true;
    }
  }
  return false;
}

const YAML_SAFE_KEY: RegExp = /^[A-Za-z_][A-Za-z0-9_.-]*$/;

function formatYamlKey(key: string): string {
  if (YAML_SAFE_KEY.test(key) && !YAML_AMBIGUOUS_SCALAR.test(key)) {
    return key;
  }
  return JSON.stringify(key);
}

function formatYamlString(value: string, indent: number): string {
  if (value === "") {
    return '""';
  }

  // Use a YAML block scalar for clean multi-line strings without control chars.
  if (value.includes("\n") && !hasYamlControlChar(value, true)) {
    const chomp: string = value.endsWith("\n") ? "|" : "|-";
    const pad: string = " ".repeat(indent + 2);
    const body: string = (value.endsWith("\n") ? value.slice(0, -1) : value)
      .split("\n")
      .map((line: string): string => {
        return line.length > 0 ? `${pad}${line}` : "";
      })
      .join("\n");
    return `${chomp}\n${body}`;
  }

  if (
    YAML_AMBIGUOUS_SCALAR.test(value) ||
    YAML_NEEDS_QUOTING.test(value) ||
    hasYamlControlChar(value, false) ||
    value.includes("\n")
  ) {
    return JSON.stringify(value);
  }

  return value;
}

function serializeYamlNode(val: JSONValue, indent: number): string {
  if (val === null || val === undefined) {
    return "null";
  }

  if (typeof val === "boolean") {
    return val ? "true" : "false";
  }

  if (typeof val === "number") {
    return Number.isFinite(val) ? String(val) : "null";
  }

  if (typeof val === "string") {
    return formatYamlString(val, indent);
  }

  const pad: string = " ".repeat(indent);

  if (Array.isArray(val)) {
    if (val.length === 0) {
      return "[]";
    }

    return val
      .map((item: JSONValue): string => {
        if (isPlainObject(item)) {
          const entries: Array<[string, JSONValue]> = Object.entries(
            item,
          ).filter((entry: [string, JSONValue]): boolean => {
            return entry[1] !== undefined;
          });

          if (entries.length === 0) {
            return `${pad}- {}`;
          }

          const lines: Array<string> = entries.map(
            ([k, v]: [string, JSONValue], idx: number): string => {
              const prefix: string = idx === 0 ? `${pad}- ` : `${pad}  `;
              const keyText: string = formatYamlKey(k);
              const isNonEmptyCollection: boolean =
                (Array.isArray(v) && v.length > 0) ||
                (isPlainObject(v) &&
                  Object.values(v).some((child: JSONValue): boolean => {
                    return child !== undefined;
                  }));

              if (isNonEmptyCollection) {
                return `${prefix}${keyText}:\n${serializeYamlNode(v, indent + 4)}`;
              }

              return `${prefix}${keyText}: ${serializeYamlNode(v, indent + 2)}`;
            },
          );

          return lines.join("\n");
        }

        if (Array.isArray(item) && item.length > 0) {
          return `${pad}-\n${serializeYamlNode(item, indent + 2)}`;
        }

        return `${pad}- ${serializeYamlNode(item, indent + 2)}`;
      })
      .join("\n");
  }

  const entries: Array<[string, JSONValue]> = Object.entries(
    val as JSONObject,
  ).filter((entry: [string, JSONValue]): boolean => {
    return entry[1] !== undefined;
  });

  if (entries.length === 0) {
    return "{}";
  }

  return entries
    .map(([k, v]: [string, JSONValue]): string => {
      const keyText: string = formatYamlKey(k);
      const isNonEmptyCollection: boolean =
        (Array.isArray(v) && v.length > 0) ||
        (isPlainObject(v) &&
          Object.values(v).some((child: JSONValue): boolean => {
            return child !== undefined;
          }));

      if (isNonEmptyCollection) {
        return `${pad}${keyText}:\n${serializeYamlNode(v, indent + 2)}`;
      }

      return `${pad}${keyText}: ${serializeYamlNode(v, indent)}`;
    })
    .join("\n");
}

export function formatYaml(data: JSONValue): string {
  return serializeYamlNode(data, 0);
}

function extractQuietId(item: JSONValue): string {
  if (item === null || item === undefined) {
    return "";
  }

  if (typeof item !== "object") {
    return String(item);
  }

  if (isPlainObject(item)) {
    for (const key of ["_id", "id", "name"]) {
      const raw: JSONValue | undefined = item[key];
      if (raw === undefined || raw === null) {
        continue;
      }
      if (typeof raw === "string") {
        return raw;
      }
      if (
        isPlainObject(raw) &&
        typeof raw["value"] === "string" &&
        raw["value"]
      ) {
        return raw["value"];
      }
    }
  }

  return "";
}

/*
 * Format output for `-q` / `--quiet`: newline-delimited resource IDs for
 * Unix piping (e.g. `oneuptime incident list -q | xargs -n1 ...`).
 */
export function formatQuiet(data: JSONValue): string {
  if (data === null || data === undefined) {
    return "";
  }

  if (Array.isArray(data)) {
    return data
      .map(extractQuietId)
      .filter((id: string): boolean => {
        return id.length > 0;
      })
      .join("\n");
  }

  return extractQuietId(data);
}

export function formatOutput(data: JSONValue, format?: string): string {
  const outputFormat: OutputFormat = detectOutputFormat(format);

  switch (outputFormat) {
    case OutputFormat.JSON:
      return formatJson(data);
    case OutputFormat.YAML:
      return formatYaml(data);
    case OutputFormat.Wide:
      return formatTable(data, true);
    case OutputFormat.Table:
    default:
      return formatTable(data, false);
  }
}

export function printSuccess(message: string): void {
  const useColor: boolean = !isColorDisabled();
  if (useColor) {
    // eslint-disable-next-line no-console
    console.log(chalk.green(message));
  } else {
    // eslint-disable-next-line no-console
    console.log(message);
  }
}

export function printError(message: string): void {
  const useColor: boolean = !isColorDisabled();
  if (useColor) {
    // eslint-disable-next-line no-console
    console.error(chalk.red(message));
  } else {
    // eslint-disable-next-line no-console
    console.error(message);
  }
}

/*
 * What to do about an error, on the line after it: on standard error, like
 * the error, so standard output holds only answers.
 */
export function printHint(message: string): void {
  const useColor: boolean = !isColorDisabled();
  if (useColor) {
    // eslint-disable-next-line no-console
    console.error(chalk.yellow(message));
  } else {
    // eslint-disable-next-line no-console
    console.error(message);
  }
}

export function printWarning(message: string): void {
  const useColor: boolean = !isColorDisabled();
  if (useColor) {
    // eslint-disable-next-line no-console
    console.error(chalk.yellow(message));
  } else {
    // eslint-disable-next-line no-console
    console.error(message);
  }
}

export function printInfo(message: string): void {
  const useColor: boolean = !isColorDisabled();
  if (useColor) {
    // eslint-disable-next-line no-console
    console.log(chalk.blue(message));
  } else {
    // eslint-disable-next-line no-console
    console.log(message);
  }
}
