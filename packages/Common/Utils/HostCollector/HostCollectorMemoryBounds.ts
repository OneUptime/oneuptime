import yaml from "js-yaml";
import { HOST_COLLECTOR_CONFIG_MAX_BYTES } from "../../Types/HostCollector/HostCollector";
import {
  HOST_COLLECTOR_EXPORTER_BOUNDS,
  HOST_COLLECTOR_MEMORY_LIMITER,
} from "./HostCollectorDefaultConfig";

/*
 * A COLLECTOR CONFIG'S MEMORY WHILE ONEUPTIME IS AWAY, AND ONEUPTIME'S
 * LIMITS (#12486).
 *
 * Since #12446, OneUptime's default host collector config bounds what the
 * collector holds while OneUptime cannot be reached: memory_limiter first
 * in every pipeline (HOST_COLLECTOR_MEMORY_LIMITER), and an exporter that
 * holds at most 32 MiB of requests per signal and gives one up after two
 * minutes (HOST_COLLECTOR_EXPORTER_BOUNDS). A Collector Config is a copy of
 * the default as it was when the config was created, or YAML someone
 * wrote: one saved before then has no memory_limiter, and its exporter
 * keeps its own queue, 1,000 requests per signal, each retried for five
 * minutes. With OneUptime away for 15 minutes and 2,500 log lines a
 * second, such a collector held about 750 MiB, against 220 MiB with the
 * default's limits.
 *
 * checkMemoryBounds reads a config for that: a pipeline with no
 * memory_limiter among its processors, or an exporter to OneUptime
 * (otlp_http, otlphttp: the only one a config may have) in a pipeline whose
 * queue counts requests, however large each is - the exporter's own queue,
 * or one with sizer: requests. A queue counted in bytes or items, kept on
 * disk (storage) or turned off is bounded.
 *
 * addMemoryBounds writes the default's limits into the config's own text:
 * the default's memory_limiter at the top of its processors (a config with
 * a memory_limiter of its own keeps it, and its pipelines get that one),
 * the limiter's name first in each pipeline that has none, and the
 * default's retry_on_failure and sending_queue under each exporter that
 * needs them. Every other line, key and comment stays as the person wrote
 * it. The result is read back before it is offered - exactly those
 * additions, and nothing else of the config changed - or nothing is
 * offered. An exporter with a sending_queue or retry_on_failure of its own
 * is never rewritten: two sets of settings cannot be merged for someone,
 * so the page shows the default's to copy.
 *
 * React-free: the Dashboard's pages and Common's tests read it alike.
 */

export enum MemoryBoundsState {
  // Every pipeline has a memory limiter, and every exporter's queue a bound.
  Bounded = "bounded",
  /*
   * A pipeline without a memory limiter, or an exporter whose queue counts
   * requests: OneUptime's limits can be added, or shown to copy.
   */
  Unbounded = "unbounded",
  // The YAML does not read, or is no config: its editor says why.
  Unreadable = "unreadable",
}

export interface MemoryBoundsCheck {
  state: MemoryBoundsState;
  // The pipelines with no memory limiter ("metrics", "logs"), in order.
  pipelines: Array<string>;
  // The exporters whose queue has no bound, as the config names them.
  exporters: Array<string>;
}

// A memory limiter, or a named copy of one (memory_limiter/logs).
const MEMORY_LIMITER_NAME: RegExp = /^memory_limiter(?:\/.*)?$/;

// The exporters that queue what they send: the ones to OneUptime.
const QUEUEING_EXPORTER_TYPES: ReadonlyArray<string> = [
  "otlp_http",
  "otlphttp",
];

// The default's limiter's name, as HOST_COLLECTOR_MEMORY_LIMITER writes it.
const DEFAULT_LIMITER_NAME: string = "memory_limiter";

type ConfigMap = Record<string, unknown>;

function asMap(value: unknown): ConfigMap | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as ConfigMap)
    : null;
}

function asNames(value: unknown): Array<string> {
  return Array.isArray(value)
    ? value.filter((name: unknown): name is string => {
        return typeof name === "string";
      })
    : [];
}

/*
 * The config as the server's check reads it (HostCollectorConfigPolicy: the
 * core schema, a key twice refused), or null when it does not read as a
 * map. A config past what a save takes is not read.
 */
function readConfig(configYaml: string): ConfigMap | null {
  if (
    !configYaml.trim() ||
    configYaml.length > HOST_COLLECTOR_CONFIG_MAX_BYTES
  ) {
    return null;
  }

  try {
    return asMap(
      yaml.load(configYaml, { schema: yaml.CORE_SCHEMA, json: false }),
    );
  } catch {
    return null;
  }
}

// The default's memory limiter's settings, as a config reads them.
export function getDefaultMemoryLimiter(): ConfigMap {
  return (
    asMap(
      asMap(
        readConfig(`processors:\n${HOST_COLLECTOR_MEMORY_LIMITER}\n`)?.[
          "processors"
        ],
      )?.[DEFAULT_LIMITER_NAME],
    ) || {}
  );
}

// The default exporter's retry_on_failure and sending_queue, as read.
export function getDefaultExporterBounds(): ConfigMap {
  return (
    asMap(
      asMap(
        readConfig(
          `exporters:\n  oneuptime:\n${HOST_COLLECTOR_EXPORTER_BOUNDS}\n`,
        )?.["exporters"],
      )?.["oneuptime"],
    ) || {}
  );
}

// Whether an exporter's sending_queue bounds what it holds.
function isBoundedQueue(exporter: ConfigMap | null): boolean {
  const queue: ConfigMap | null = asMap(exporter?.["sending_queue"]);

  if (!queue) {
    // The exporter's own queue: 1,000 requests, however large.
    return false;
  }

  return (
    queue["enabled"] === false ||
    queue["sizer"] === "bytes" ||
    queue["sizer"] === "items" ||
    Boolean(queue["storage"])
  );
}

export function checkMemoryBounds(
  configYaml: string | null | undefined,
): MemoryBoundsCheck {
  const config: ConfigMap | null = readConfig(configYaml || "");
  const pipelines: ConfigMap | null = asMap(
    asMap(config?.["service"])?.["pipelines"],
  );

  if (!config || !pipelines || Object.keys(pipelines).length === 0) {
    return {
      state: MemoryBoundsState.Unreadable,
      pipelines: [],
      exporters: [],
    };
  }

  const exporters: ConfigMap | null = asMap(config["exporters"]);
  const withoutLimiter: Array<string> = [];
  const unbounded: Array<string> = [];

  for (const name of Object.keys(pipelines)) {
    const pipeline: ConfigMap | null = asMap(pipelines[name]);

    if (
      !asNames(pipeline?.["processors"]).some((processor: string) => {
        return MEMORY_LIMITER_NAME.test(processor);
      })
    ) {
      withoutLimiter.push(name);
    }

    for (const exporter of asNames(pipeline?.["exporters"])) {
      const type: string = exporter.split("/")[0] || "";

      if (
        QUEUEING_EXPORTER_TYPES.includes(type) &&
        !unbounded.includes(exporter) &&
        !isBoundedQueue(asMap(exporters?.[exporter]))
      ) {
        unbounded.push(exporter);
      }
    }
  }

  return {
    state:
      withoutLimiter.length > 0 || unbounded.length > 0
        ? MemoryBoundsState.Unbounded
        : MemoryBoundsState.Bounded,
    pipelines: withoutLimiter,
    exporters: unbounded,
  };
}

// A line's indentation, in spaces; a tab is no YAML indentation.
function indentOf(line: string): number {
  return line.length - line.trimStart().length;
}

// A line that holds nothing: blank, or only a comment.
function isNothing(line: string): boolean {
  const trimmed: string = line.trim();

  return trimmed === "" || trimmed.startsWith("#");
}

// A key's line, its key written plain or in quotes, and what follows its colon.
const KEY_LINE: RegExp =
  /^(?:"([^"\\]*)"|'([^']*)'|([^\s#:'"-][^:#]*?))[ \t]*:(?:[ \t]+(.*)|)$/;

interface KeyLine {
  line: number;
  indent: number;
  name: string;
  // What follows the colon, trimmed: "" for a block.
  value: string;
}

function readKeyLine(
  lines: ReadonlyArray<string>,
  index: number,
): KeyLine | null {
  const line: string = lines[index] as string;
  const indent: number = indentOf(line);
  const key: RegExpExecArray | null = KEY_LINE.exec(line.slice(indent));

  if (!key) {
    return null;
  }

  return {
    line: index,
    indent: indent,
    name: (key[1] ?? key[2] ?? key[3] ?? "").trim(),
    value: (key[4] || "").trim(),
  };
}

// Whether a key's value is a block below it: nothing, or only a comment.
function isBlock(key: KeyLine): boolean {
  return key.value === "" || key.value.startsWith("#");
}

/*
 * Where a key's block ends: after its last line indented under it (a
 * comment there is its own), or an item of a sequence written at the key's
 * own indentation.
 */
function getBlockEnd(lines: ReadonlyArray<string>, key: KeyLine): number {
  let end: number = key.line + 1;

  for (let index: number = key.line + 1; index < lines.length; index++) {
    const line: string = lines[index] as string;

    if (line.trim() === "") {
      continue;
    }

    const indent: number = indentOf(line);

    if (
      indent < key.indent ||
      (indent === key.indent && !line.trimStart().startsWith("-"))
    ) {
      break;
    }

    end = index + 1;
  }

  return end;
}

// The indentation of a block's first line that holds something, or -1.
function getChildIndent(
  lines: ReadonlyArray<string>,
  from: number,
  to: number,
): number {
  for (let index: number = from; index < to; index++) {
    if (!isNothing(lines[index] as string)) {
      return indentOf(lines[index] as string);
    }
  }

  return -1;
}

// The keys of a block, at its children's indentation.
function getChildKeys(
  lines: ReadonlyArray<string>,
  parent: KeyLine,
): { keys: Array<KeyLine>; childIndent: number; end: number } {
  const end: number = getBlockEnd(lines, parent);
  const childIndent: number = getChildIndent(lines, parent.line + 1, end);
  const keys: Array<KeyLine> = [];

  for (let index: number = parent.line + 1; index < end; index++) {
    const line: string = lines[index] as string;

    if (isNothing(line) || indentOf(line) !== childIndent) {
      continue;
    }

    const key: KeyLine | null = readKeyLine(lines, index);

    if (key) {
      keys.push(key);
    }
  }

  return { keys: keys, childIndent: childIndent, end: end };
}

// The config's own key at the top (processors:, exporters:, service:).
function findTopKey(
  lines: ReadonlyArray<string>,
  name: string,
): KeyLine | null {
  for (let index: number = 0; index < lines.length; index++) {
    const line: string = lines[index] as string;

    if (isNothing(line) || indentOf(line) !== 0) {
      continue;
    }

    const key: KeyLine | null = readKeyLine(lines, index);

    if (key && key.name === name) {
      return key;
    }
  }

  return null;
}

/*
 * Text written `from` spaces in (the default's), moved to `to` spaces in:
 * each line keeps its own indentation past that.
 */
function reindent(text: string, from: number, to: number): Array<string> {
  return text.split("\n").map((line: string): string => {
    if (!line.trim()) {
      return "";
    }

    return `${" ".repeat(to)}${line.slice(from)}`;
  });
}

// Two configs' data, with their keys in any order.
function canonical(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map(canonical);
  }

  const map: ConfigMap | null = asMap(value);

  if (!map) {
    return value;
  }

  const sorted: ConfigMap = {};

  for (const key of Object.keys(map).sort()) {
    sorted[key] = canonical(map[key]);
  }

  return sorted;
}

function isSameData(a: unknown, b: unknown): boolean {
  return JSON.stringify(canonical(a)) === JSON.stringify(canonical(b));
}

interface Edit {
  // The line the new lines go before.
  at: number;
  lines: Array<string>;
}

export function addMemoryBounds(
  configYaml: string | null | undefined,
): string | null {
  const text: string = configYaml || "";
  const check: MemoryBoundsCheck = checkMemoryBounds(text);

  // A tab indents nothing in YAML: a config that holds one is left alone.
  if (check.state !== MemoryBoundsState.Unbounded || text.includes("\t")) {
    return null;
  }

  const config: ConfigMap | null = readConfig(text);

  if (!config) {
    return null;
  }

  const newline: string = text.includes("\r\n") ? "\r\n" : "\n";
  const lines: Array<string> = text.split(/\r?\n/);
  const edits: Array<Edit> = [];

  /*
   * The limiter the pipelines get: the config's own when it has one (the
   * plain one first), else the default's, added at the top of its
   * processors.
   */
  const ownLimiters: Array<string> = Object.keys(
    asMap(config["processors"]) || {},
  ).filter((name: string): boolean => {
    return MEMORY_LIMITER_NAME.test(name);
  });
  const limiter: string = ownLimiters.includes(DEFAULT_LIMITER_NAME)
    ? DEFAULT_LIMITER_NAME
    : ownLimiters[0] || DEFAULT_LIMITER_NAME;
  const addsLimiter: boolean =
    check.pipelines.length > 0 && ownLimiters.length === 0;

  if (addsLimiter) {
    const processors: KeyLine | null = findTopKey(lines, "processors");

    if (processors) {
      if (!isBlock(processors) && processors.value !== "{}") {
        return null;
      }

      const children: { childIndent: number } = getChildKeys(lines, processors);

      if (processors.value === "{}") {
        // "processors: {}" becomes the block the limiter goes into.
        lines[processors.line] = (lines[processors.line] as string).replace(
          /[ \t]*\{\}[ \t]*$/,
          "",
        );
      }

      edits.push({
        at: processors.line + 1,
        lines: reindent(
          HOST_COLLECTOR_MEMORY_LIMITER,
          2,
          children.childIndent > 0 ? children.childIndent : 2,
        ),
      });
    } else {
      // No processors at all: theirs go before the exporters, or the service.
      const before: KeyLine | null =
        findTopKey(lines, "exporters") || findTopKey(lines, "service");

      if (!before || config["processors"] !== undefined) {
        return null;
      }

      edits.push({
        at: before.line,
        lines: [
          "processors:",
          ...reindent(HOST_COLLECTOR_MEMORY_LIMITER, 2, 2),
          "",
        ],
      });
    }
  }

  // The limiter's name, first in each pipeline that has none.
  if (check.pipelines.length > 0) {
    const service: KeyLine | null = findTopKey(lines, "service");

    if (!service || !isBlock(service)) {
      return null;
    }

    const pipelinesKey: KeyLine | undefined = getChildKeys(
      lines,
      service,
    ).keys.find((key: KeyLine): boolean => {
      return key.name === "pipelines";
    });

    if (!pipelinesKey || !isBlock(pipelinesKey)) {
      return null;
    }

    const toAdd: Set<string> = new Set<string>(check.pipelines);

    for (const pipeline of getChildKeys(lines, pipelinesKey).keys) {
      if (!toAdd.has(pipeline.name)) {
        continue;
      }

      if (!isBlock(pipeline)) {
        return null;
      }

      const children: { keys: Array<KeyLine>; childIndent: number } =
        getChildKeys(lines, pipeline);
      const processors: KeyLine | undefined = children.keys.find(
        (key: KeyLine): boolean => {
          return key.name === "processors";
        },
      );

      if (!processors) {
        if (children.childIndent <= pipeline.indent) {
          return null;
        }

        // After its receivers, as a pipeline reads: what in, then through what.
        const receivers: KeyLine | undefined = children.keys.find(
          (key: KeyLine): boolean => {
            return key.name === "receivers";
          },
        );

        edits.push({
          at: receivers ? getBlockEnd(lines, receivers) : pipeline.line + 1,
          lines: [
            `${" ".repeat(children.childIndent)}processors: [${limiter}]`,
          ],
        });
      } else if (processors.value.startsWith("[")) {
        // processors: [a, b] -> processors: [memory_limiter, a, b]
        const line: string = lines[processors.line] as string;
        const at: number = line.indexOf("[", processors.indent) + 1;
        const rest: string = line.slice(at).replace(/^[ \t]*/, "");

        lines[processors.line] = rest.startsWith("]")
          ? `${line.slice(0, at)}${limiter}${rest}`
          : `${line.slice(0, at)}${limiter}, ${rest}`;
      } else if (processors.value === "") {
        // A list written below its key: the limiter goes before its first item.
        const end: number = getBlockEnd(lines, processors);
        let first: number = -1;

        for (let index: number = processors.line + 1; index < end; index++) {
          if (!isNothing(lines[index] as string)) {
            first = index;
            break;
          }
        }

        if (first === -1) {
          // "processors:" with nothing under it.
          lines[processors.line] =
            `${(lines[processors.line] as string).trimEnd()} [${limiter}]`;
        } else if ((lines[first] as string).trimStart().startsWith("- ")) {
          edits.push({
            at: first,
            lines: [
              `${" ".repeat(indentOf(lines[first] as string))}- ${limiter}`,
            ],
          });
        } else {
          return null;
        }
      } else {
        return null;
      }

      toAdd.delete(pipeline.name);
    }

    // Each pipeline found where the config's data says it is, or nothing.
    if (toAdd.size > 0) {
      return null;
    }
  }

  // The default's retry and queue, at the end of each exporter that needs them.
  if (check.exporters.length > 0) {
    const exportersKey: KeyLine | null = findTopKey(lines, "exporters");

    if (!exportersKey || !isBlock(exportersKey)) {
      return null;
    }

    const toAdd: Set<string> = new Set<string>(check.exporters);

    for (const exporter of getChildKeys(lines, exportersKey).keys) {
      if (!toAdd.has(exporter.name)) {
        continue;
      }

      const settings: ConfigMap | null = asMap(
        asMap(config["exporters"])?.[exporter.name],
      );

      // Settings of the person's own are never rewritten for them.
      if (
        !isBlock(exporter) ||
        !settings ||
        settings["sending_queue"] !== undefined ||
        settings["retry_on_failure"] !== undefined
      ) {
        return null;
      }

      const children: { childIndent: number; end: number } = getChildKeys(
        lines,
        exporter,
      );

      if (children.childIndent <= exporter.indent) {
        return null;
      }

      edits.push({
        at: children.end,
        lines: reindent(
          HOST_COLLECTOR_EXPORTER_BOUNDS,
          4,
          children.childIndent,
        ),
      });
      toAdd.delete(exporter.name);
    }

    if (toAdd.size > 0) {
      return null;
    }
  }

  /*
   * From the last line up, so each edit's line is where it was found; two
   * at one line keep the order they were made in.
   */
  const ordered: Array<{ edit: Edit; order: number }> = edits
    .map((edit: Edit, order: number): { edit: Edit; order: number } => {
      return { edit: edit, order: order };
    })
    .sort(
      (
        a: { edit: Edit; order: number },
        b: { edit: Edit; order: number },
      ): number => {
        return b.edit.at - a.edit.at || b.order - a.order;
      },
    );

  for (const { edit } of ordered) {
    lines.splice(edit.at, 0, ...edit.lines);
  }

  const added: string = lines.join(newline);

  return isAddedAsWritten({
    before: config,
    after: added,
    check: check,
    limiter: limiter,
    addsLimiter: addsLimiter,
  })
    ? added
    : null;
}

/*
 * Whether `after` is the config with the default's limits added where
 * `check` found them missing, and nothing else of its data changed.
 */
function isAddedAsWritten(data: {
  before: ConfigMap;
  after: string;
  check: MemoryBoundsCheck;
  limiter: string;
  addsLimiter: boolean;
}): boolean {
  const after: ConfigMap | null = readConfig(data.after);

  if (!after) {
    return false;
  }

  const expected: ConfigMap = JSON.parse(
    JSON.stringify(data.before),
  ) as ConfigMap;

  if (data.addsLimiter) {
    expected["processors"] = {
      ...(asMap(expected["processors"]) || {}),
      [data.limiter]: getDefaultMemoryLimiter(),
    };
  }

  const pipelines: ConfigMap | null = asMap(
    asMap(expected["service"])?.["pipelines"],
  );

  for (const name of data.check.pipelines) {
    const pipeline: ConfigMap | null = asMap(pipelines?.[name]);

    if (!pipelines || !pipeline) {
      return false;
    }

    pipelines[name] = {
      ...pipeline,
      processors: [data.limiter, ...asNames(pipeline["processors"])],
    };
  }

  const exporters: ConfigMap | null = asMap(expected["exporters"]);

  for (const name of data.check.exporters) {
    if (!exporters || !asMap(exporters[name])) {
      return false;
    }

    exporters[name] = {
      ...(asMap(exporters[name]) as ConfigMap),
      ...getDefaultExporterBounds(),
    };
  }

  return isSameData(expected, after);
}
