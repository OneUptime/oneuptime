"use strict";

/**
 * The work of agent-log-severity-behaviour.sh, which runs the agents' log
 * severity chain in the real collector:
 *
 *   fixtures <layout> <dir> [--extra-operators]
 *                                 write the corpus (LogSeverityCorpus.js) into
 *                                 <dir> as a container runtime writes logs to
 *                                 disk, one container per case, and the cases
 *                                 to <dir>/../cases.json; with
 *                                 --extra-operators, the in-house lines the
 *                                 documented logs.extraOperators example reads
 *                                 too (ExtraLogOperatorExamples.js, #11225)
 *   operators <json|env>          that example, as the chart's --set-json takes
 *                                 it, or as the container agents' variables
 *                                 (ONEUPTIME_LOG_OPERATOR_<n>=<operator>)
 *   config <target> <source> <dir> [--min-severity]
 *                                 the collector config for one run: the
 *                                 target's own filelog receiver, exactly as it
 *                                 ships but read from the beginning, and a
 *                                 file exporter (with the chart's
 *                                 filter/telemetry for --min-severity)
 *   check <cases.json> <exported> <collector.log> [--min-severity LEVEL]
 *                                 what the collector sent, case by case:
 *                                 each record with the text its container
 *                                 wrote, at its case's level, and at the
 *                                 number the one table of level words names
 *                                 for the text it carries
 *
 * and of its --throughput run (issue #12463), which measures how fast the
 * node collector reads pod log lines at the DaemonSet's CPU limit:
 *
 *   throughput-fixtures <dir> <repeats>
 *                                 the corpus, <repeats> times over, in a few
 *                                 pod log files; prints how many records
 *   throughput-config <rendered> <dir>
 *                                 the chart's node collector's filelog
 *                                 receiver, read from the beginning, into a
 *                                 debug exporter that logs every batch:
 *                                 chain.yaml as it ships, no-chain.yaml with
 *                                 every line sent past the readers; and the
 *                                 DaemonSet's CPU limit, as docker's --cpus
 *   throughput-rate <chain|no-chain> <collector.log> <CPU microseconds>
 *                                 one run's records, lines a second and CPU
 *                                 a line, as a JSON line
 *   throughput-summary <runs>     the median of each config's runs
 *
 * Layouts: "pods" is a Kubernetes node's /var/log/pods (CRI lines, as
 * containerd writes them), "pods-docker" the same on a node that runs Docker
 * (Docker's JSON lines), "docker" Docker's json-file logs, "podman" Podman's
 * k8s-file logs.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const { CASES, PROSE } = require("./LogSeverityCorpus.js");
const {
  DOCUMENTED_EXAMPLE,
  EXTRA_OPERATOR_CASES,
} = require("./ExtraLogOperatorExamples.js");

const SEVERITY_RANK = {
  Trace: 1,
  Debug: 2,
  Information: 3,
  Warning: 4,
  Error: 5,
  Fatal: 6,
};

const MIN_SEVERITY_RANK = {
  TRACE: 1,
  DEBUG: 2,
  INFO: 3,
  WARN: 4,
  ERROR: 5,
  FATAL: 6,
};

/**
 * Every record the run writes: each case, and each line of prose on both
 * streams, and with the documented logs.extraOperators example set, the
 * in-house lines it reads.
 */
function allRecords(withExtraOperators = false) {
  return [
    ...CASES.map((entry) => {
      return {
        name: entry.name,
        stream: entry.stream,
        body: entry.body,
        severity: entry.severity,
      };
    }),
    ...PROSE.flatMap((body) => {
      return [
        {
          name: `prose on stdout: ${body}`,
          stream: "stdout",
          body,
          severity: "Information",
        },
        {
          name: `prose on stderr: ${body}`,
          stream: "stderr",
          body,
          severity: "Unspecified",
        },
      ];
    }),
    ...(withExtraOperators ? EXTRA_OPERATOR_CASES : []).map((entry) => {
      return { ...entry, name: `logs.extraOperators: ${entry.name}` };
    }),
  ];
}

/** The bytes of a line that a runtime writes at once: a longer one is written in parts. */
const PART_SIZE = {
  pods: 16 * 1024,
  "pods-docker": 16 * 1024,
  docker: 16 * 1024,
  podman: 8 * 1024,
};

const LONG_TEXT = "item ".repeat(8000);

const STACK_TRACE = [
  "Error: no connection",
  "    at connect (db.js:12:5)",
  "    at order (shop.js:40:9)",
  "    at next (router.js:7:3)",
].join("\n");

/**
 * What a runtime writes in parts (issue #20568), beside the corpus. `beside`
 * is what the container writes to its other stream meanwhile: the two take
 * turns in its log. One that is `unended` is the last thing a program wrote,
 * with no line break after it. Each starts in a way of its own: the collector
 * takes two files with the same first 1000 bytes for one.
 */
const LONG_LINES = [
  {
    name: "a long JSON line on stdout",
    stream: "stdout",
    body: JSON.stringify({ level: "error", order: LONG_TEXT, end: "here" }),
    severity: "Error",
  },
  {
    name: "a long line on stderr",
    stream: "stderr",
    body: `[WARN] ${LONG_TEXT}and the end`,
    severity: "Warning",
  },
  {
    name: "a long line with a space where its second part starts",
    stream: "stdout",
    body: `${"[INFO] ".padEnd(16 * 1024, "x")} and the end`,
    severity: "Information",
  },
  {
    name: "a long line on stdout with a stack trace on stderr in between",
    stream: "stdout",
    body: `[WARN] on stdout: ${LONG_TEXT}and the end`,
    severity: "Warning",
    beside: { stream: "stderr", body: STACK_TRACE, severity: "Error" },
  },
  {
    name: "a stack trace on stderr with lines on stdout in between",
    stream: "stderr",
    body: STACK_TRACE,
    severity: "Error",
    beside: {
      stream: "stdout",
      body: '{\n  "level": "info",\n  "path": "/orders"\n}',
      severity: "Information",
    },
  },
  {
    name: "a line that ends in spaces",
    stream: "stdout",
    body: "[WARN] disk nearly full \t  ",
    severity: "Warning",
  },
  {
    name: "a short line without a line break",
    stream: "stderr",
    body: "[ERROR] stopped",
    severity: "Error",
    unended: true,
  },
];

/** What the runtime writes for a record, in order, each part of a line by itself. */
function partsOf(layout, { stream, body, unended }) {
  const size = PART_SIZE[layout];
  const parts = body.split("\n").flatMap((line) => {
    return Array.from(
      { length: Math.max(1, Math.ceil(line.length / size)) },
      (_unused, part) => {
        return {
          stream,
          text: line.slice(part * size, (part + 1) * size),
          isEnd: (part + 1) * size >= line.length,
        };
      },
    );
  });

  if (unended) {
    parts[parts.length - 1].isEnd = false;
  }

  return parts;
}

/** The parts of a container's two streams, as they take turns in its log. */
function takingTurns(first, second) {
  return Array.from(
    { length: Math.max(first.length, second.length) },
    (_unused, turn) => {
      return [...first.slice(turn, turn + 1), ...second.slice(turn, turn + 1)];
    },
  ).flat();
}

/** A part as its runtime writes it into the log file. */
function writtenLine(layout, { stream, text, isEnd }, time) {
  // Docker keeps each line's line break in `log`.
  return layout === "docker" || layout === "pods-docker"
    ? `${JSON.stringify({ log: isEnd ? `${text}\n` : text, stream, time })}\n`
    : `${time} ${stream} ${isEnd ? "F" : "P"} ${text}\n`;
}

/**
 * A record's text as it leaves the collector. The Docker agents send a line as
 * Docker keeps it, with its line break; elsewhere the spaces at a line's end go.
 */
function sentText(layout, { body, unended }) {
  if (layout === "docker") {
    return unended ? body : `${body}\n`;
  }

  return body
    .split("\n")
    .map((line) => {
      return line.trimEnd();
    })
    .join("\n");
}

/**
 * The hosts Podman's logs are written on: Podman writes a line's time as its
 * host's clock shows it, with the offset from UTC in numbers, on a host in
 * UTC too. Each case's container is on the next one of these.
 */
const PODMAN_HOST_OFFSETS = [
  { text: "+00:00", minutes: 0 },
  { text: "-03:30", minutes: -210 },
  { text: "+05:45", minutes: 345 },
];

/** The second that every line of the corpus is written in. */
const WRITTEN_AT = Date.UTC(2026, 10, 26, 4, 2, 18);

/** A distinct, increasing time for each line, to the nanosecond. */
function nanosOf(index, line) {
  return String(index * 1000 + line).padStart(9, "0");
}

/** The time of a line as its runtime writes it into the log file. */
function timestamp(layout, index, line) {
  const offset =
    layout === "podman"
      ? PODMAN_HOST_OFFSETS[index % PODMAN_HOST_OFFSETS.length]
      : { text: "Z", minutes: 0 };
  const second = new Date(WRITTEN_AT + offset.minutes * 60 * 1000)
    .toISOString()
    .slice(0, 19);

  return `${second}.${nanosOf(index, line)}${offset.text}`;
}

/** The same time as the collector sends it, in nanoseconds since 1970. */
function unixNano(index, line) {
  return `${WRITTEN_AT / 1000}${nanosOf(index, line)}`;
}

function hexId(index) {
  return index.toString(16).padStart(64, "0");
}

function writeFile(file, text) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, text);
}

function fixtures(layout, dir, withExtraOperators = false) {
  if (!PART_SIZE[layout]) {
    throw new Error(`unknown layout ${layout}`);
  }

  const cases = [...allRecords(withExtraOperators), ...LONG_LINES].map(
    (record, index) => {
      const isPod = layout.startsWith("pods");
      const id = isPod ? `case-${index}` : hexId(index);
      const uid = `00000000-0000-0000-0000-${index.toString(16).padStart(12, "0")}`;
      const parts = takingTurns(
        partsOf(layout, record),
        record.beside ? partsOf(layout, record.beside) : [],
      );

      writeFile(
        // /var/log/pods/<namespace>_<pod>_<uid>/<container>/<restart>.log; the
        // chart's filelog receiver reads the pod's name off the path.
        // /var/lib/docker/containers/<id>/<id>-json.log.
        // /var/lib/containers/storage/overlay-containers/<id>/userdata/ctr.log.
        isPod
          ? path.join(dir, `severity_${id}_${uid}`, "app", "0.log")
          : layout === "docker"
            ? path.join(dir, id, `${id}-json.log`)
            : path.join(dir, id, "userdata", "ctr.log"),
        parts
          .map((part, n) => {
            return writtenLine(layout, part, timestamp(layout, index, n));
          })
          .join(""),
      );

      const wanted = (entry) => {
        return {
          ...entry,
          text: sentText(layout, entry),
          times: parts.flatMap((part, n) => {
            return part.stream === entry.stream ? [unixNano(index, n)] : [];
          }),
        };
      };

      return {
        ...wanted(record),
        id,
        ...(record.beside ? { beside: wanted(record.beside) } : {}),
      };
    },
  );

  writeFile(path.join(dir, "..", "cases.json"), JSON.stringify(cases, null, 2));
}

/** The filelog receiver of a collector config, under whichever name it has. */
function fileLogReceiver(collector) {
  const name = Object.keys(collector.receivers).find((receiver) => {
    return receiver === "filelog" || receiver === "file_log";
  });

  if (!name) {
    throw new Error("the config has no filelog receiver");
  }

  return { name, receiver: collector.receivers[name] };
}

/**
 * The chart's node collector in a render: its config, and the container of
 * the DaemonSet that mounts it.
 */
function nodeCollector(source) {
  const docs = yaml.loadAll(fs.readFileSync(source, "utf8")).filter(Boolean);
  const configMap = docs.find((doc) => {
    return doc.kind === "ConfigMap" && /-daemonset$/.test(doc.metadata.name);
  });
  // The node collector: the DaemonSet that mounts that ConfigMap.
  const daemonSet = docs.find((doc) => {
    return (
      doc.kind === "DaemonSet" &&
      configMap &&
      (doc.spec.template.spec.volumes || []).some((volume) => {
        return (
          volume.configMap && volume.configMap.name === configMap.metadata.name
        );
      })
    );
  });

  if (!configMap || !daemonSet) {
    throw new Error(
      "the node collector's DaemonSet or its ConfigMap is not in the render",
    );
  }

  return {
    collector: yaml.load(configMap.data["otel-collector-config.yaml"]),
    container: daemonSet.spec.template.spec.containers[0],
  };
}

function config(target, source, dir, withFilter) {
  let collector;
  let image = null;

  if (target === "kubernetes") {
    const node = nodeCollector(source);

    collector = node.collector;
    image = node.container.image;
  } else {
    collector = yaml.load(fs.readFileSync(source, "utf8"));
  }

  const { name, receiver } = fileLogReceiver(collector);
  const processors = {};
  const pipelineProcessors = [];

  if (withFilter) {
    if (!collector.processors["filter/telemetry"]) {
      throw new Error("the render has no filter/telemetry processor");
    }

    processors["filter/telemetry"] = collector.processors["filter/telemetry"];
    pipelineProcessors.push("filter/telemetry");
  }

  const run = {
    receivers: {
      // Exactly as it ships, but from the start of each file: the fixtures
      // are written before the collector starts.
      [name]: { ...receiver, start_at: "beginning" },
    },
    processors,
    exporters: { file: { path: "/out/logs.json" } },
    service: {
      pipelines: {
        logs: {
          receivers: [name],
          processors: pipelineProcessors,
          exporters: ["file"],
        },
      },
    },
  };

  writeFile(path.join(dir, "config.yaml"), yaml.dump(run, { lineWidth: -1 }));

  if (image) {
    writeFile(path.join(dir, "image"), image);
  }
}

/** The pod log files --throughput spreads the corpus over. */
const THROUGHPUT_FILES = 8;

/** A distinct, increasing CRI time for each line of the --throughput run. */
function throughputTime(line) {
  const second = new Date(
    Date.UTC(2026, 10, 26, 4, 2, 18) + Math.floor(line / 1e6) * 1000,
  )
    .toISOString()
    .slice(0, 19);

  return `${second}.${String((line % 1e6) * 1000).padStart(9, "0")}Z`;
}

/**
 * Every record of the corpus, `repeats` times over, in THROUGHPUT_FILES pod
 * log files of a node's /var/log/pods, as containerd writes them, each line
 * of a record on its own CRI line. Returns how many records the collector
 * must send.
 */
function throughputFixtures(dir, repeats) {
  const records = allRecords();
  const files = Array.from({ length: THROUGHPUT_FILES }, (_unused, index) => {
    const uid = `00000000-0000-0000-0000-${index.toString(16).padStart(12, "0")}`;

    return path.join(dir, `throughput_load-${index}_${uid}`, "app", "0.log");
  });
  const chunks = files.map(() => {
    return [];
  });
  let line = 0;

  for (let repeat = 0; repeat < repeats; repeat++) {
    records.forEach((record, index) => {
      const chunk = chunks[(repeat * records.length + index) % files.length];

      for (const text of record.body.split("\n")) {
        chunk.push(`${throughputTime(line)} ${record.stream} F ${text}\n`);
        line++;
      }
    });
  }

  files.forEach((file, index) => {
    writeFile(file, chunks[index].join(""));
  });

  return repeats * records.length;
}

/** A Kubernetes CPU quantity ("200m", "1", "1.5") as docker's --cpus. */
function dockerCpus(quantity) {
  const text = String(quantity);
  const cpus = text.endsWith("m")
    ? Number(text.slice(0, -1)) / 1000
    : Number(text);

  if (!(cpus > 0)) {
    throw new Error(
      `the node collector's CPU limit is not a quantity: ${text}`,
    );
  }

  return cpus;
}

/**
 * The two collectors of the --throughput run: the chart's node collector's
 * filelog receiver as it ships, read from the beginning, into a debug
 * exporter that logs how many records each batch holds; and the same with
 * every line sent from the severity router straight to the stdout fallback,
 * past every reader of the chain, so the two differ by what the readers
 * cost. With the DaemonSet's image and its CPU limit.
 */
function throughputConfig(source, dir) {
  const { collector, container } = nodeCollector(source);
  const { name, receiver } = fileLogReceiver(collector);

  if (
    !receiver.operators.some((operator) => {
      return operator.id === "severity-router";
    })
  ) {
    throw new Error("the node collector reads no level: no severity-router");
  }

  const run = (operators) => {
    return {
      receivers: {
        [name]: { ...receiver, start_at: "beginning", operators },
      },
      exporters: {
        debug: {
          verbosity: "basic",
          sampling_initial: 1000000,
          sampling_thereafter: 1,
        },
      },
      service: {
        // Every batch's line: the run counts the records off them.
        telemetry: {
          logs: {
            sampling: { enabled: false, initial: 1000000, thereafter: 1 },
          },
        },
        pipelines: { logs: { receivers: [name], exporters: ["debug"] } },
      },
    };
  };
  const pastTheReaders = receiver.operators.map((operator) => {
    return operator.id === "severity-router"
      ? {
          ...operator,
          routes: [{ output: "add-fallback-severity", expr: "true" }],
        }
      : operator;
  });

  writeFile(
    path.join(dir, "chain.yaml"),
    yaml.dump(run(receiver.operators), { lineWidth: -1 }),
  );
  writeFile(
    path.join(dir, "no-chain.yaml"),
    yaml.dump(run(pastTheReaders), { lineWidth: -1 }),
  );
  writeFile(path.join(dir, "image"), container.image);
  writeFile(
    path.join(dir, "cpus"),
    String(dockerCpus(((container.resources || {}).limits || {}).cpu)),
  );
}

/**
 * One --throughput run of a config, off the collector's log: the records the
 * debug exporter counted, the lines a second from its first batch to its
 * last (the first batch's records were read before that clock starts), and
 * the CPU the collector used for each record.
 */
function throughputRate(config, log, cpuMicros) {
  const batches = fs
    .readFileSync(log, "utf8")
    .split("\n")
    .map((line) => {
      const count = /"log records": (\d+)/.exec(line);

      return count
        ? {
            at: Date.parse(line.slice(0, line.indexOf("\t"))),
            records: Number(count[1]),
          }
        : null;
    })
    .filter(Boolean);
  const records = batches.reduce((sum, batch) => {
    return sum + batch.records;
  }, 0);

  if (
    batches.length < 2 ||
    batches.some((batch) => {
      return Number.isNaN(batch.at);
    })
  ) {
    throw new Error(`${log}: too few timed batches to rate`);
  }

  const seconds = (batches[batches.length - 1].at - batches[0].at) / 1000;
  const cpu = Number(cpuMicros);

  return {
    config,
    records,
    perSecond: Math.round((records - batches[0].records) / seconds),
    cpuMicrosPerRecord: cpu > 0 ? Number((cpu / records).toFixed(1)) : null,
  };
}

function median(values) {
  const sorted = [...values].sort((a, b) => {
    return a - b;
  });
  const middle = Math.floor(sorted.length / 2);

  return sorted.length % 2
    ? sorted[middle]
    : (sorted[middle - 1] + sorted[middle]) / 2;
}

/**
 * The median of each config's runs, from the runs file (one JSON line a run,
 * with its config), and what the readers cost a line: the CPU a line with
 * them less the CPU a line without.
 */
function throughputSummary(runsFile) {
  const runs = fs
    .readFileSync(runsFile, "utf8")
    .split("\n")
    .filter(Boolean)
    .map((line) => {
      return JSON.parse(line);
    });
  const of = (config) => {
    const mine = runs.filter((run) => {
      return run.config === config;
    });
    const cpu = mine
      .map((run) => {
        return run.cpuMicrosPerRecord;
      })
      .filter((value) => {
        return value !== null;
      });

    return {
      perSecond: median(
        mine.map((run) => {
          return run.perSecond;
        }),
      ),
      cpuMicrosPerRecord: cpu.length === mine.length ? median(cpu) : null,
    };
  };
  const chain = of("chain");
  const noChain = of("no-chain");

  return {
    chain,
    noChain,
    readersCpuMicrosPerRecord:
      chain.cpuMicrosPerRecord !== null && noChain.cpuMicrosPerRecord !== null
        ? Number(
            (chain.cpuMicrosPerRecord - noChain.cpuMicrosPerRecord).toFixed(1),
          )
        : null,
  };
}

function severityOf(record) {
  const number = record.severityNumber || 0;

  if (number >= 1 && number <= 4) {
    return "Trace";
  }
  if (number >= 5 && number <= 8) {
    return "Debug";
  }
  if (number >= 9 && number <= 12) {
    return "Information";
  }
  if (number >= 13 && number <= 16) {
    return "Warning";
  }
  if (number >= 17 && number <= 20) {
    return "Error";
  }
  if (number >= 21 && number <= 24) {
    return "Fatal";
  }
  return "Unspecified";
}

/**
 * The exported records, keyed by the case id each one's resource carries.
 *
 * The file exporter writes one JSON line per batch, and a long line reaches
 * the file in pieces: read while the collector runs, the last line can be
 * unfinished. Only finished lines are read, so the count taken while waiting
 * never chokes on one; a finished line that is not JSON still throws.
 */
function exported(file) {
  const byId = new Map();
  const text = fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "";
  const finished = text.slice(0, text.lastIndexOf("\n") + 1);

  for (const line of finished.split("\n").filter(Boolean)) {
    for (const resourceLogs of JSON.parse(line).resourceLogs || []) {
      const attributes = new Map(
        (resourceLogs.resource.attributes || []).map((attribute) => {
          return [attribute.key, attribute.value.stringValue];
        }),
      );
      const id =
        attributes.get("k8s.pod.name") || attributes.get("container.id");

      for (const scopeLogs of resourceLogs.scopeLogs || []) {
        for (const record of scopeLogs.logRecords || []) {
          if (!byId.has(id)) {
            byId.set(id, []);
          }

          byId.get(id).push(record);
        }
      }
    }
  }

  return byId;
}

/** Whether a record below this threshold is dropped by the chart's filter. */
function keptBy(minSeverity, severity) {
  if (!minSeverity || severity === "Unspecified") {
    return true;
  }

  return SEVERITY_RANK[severity] >= MIN_SEVERITY_RANK[minSeverity];
}

/** An exported record's attribute of this name, a text. */
function attributeOf(record, name) {
  const found = (record.attributes || []).find((attribute) => {
    return attribute.key === name;
  });

  return found && found.value.stringValue;
}

function check(casesFile, exportedFile, collectorLog, minSeverity) {
  // Loaded here rather than at the top: it transpiles Common's table, and
  // `count` runs once a second while the script waits for the collector.
  const { namedNumber } = require("./LogSeverityTable.js");
  const cases = JSON.parse(fs.readFileSync(casesFile, "utf8")).flatMap(
    ({ beside, ...entry }) => {
      return beside
        ? [
            entry,
            {
              ...beside,
              id: entry.id,
              name: `${entry.name} (${beside.stream})`,
            },
          ]
        : [entry];
    },
  );
  const got = exported(exportedFile);
  const failures = [];
  let kept = 0;

  for (const entry of cases) {
    const records = (got.get(entry.id) || []).filter((record) => {
      return attributeOf(record, "log.iostream") === entry.stream;
    });
    const shouldKeep = keptBy(minSeverity, entry.severity);

    if (!shouldKeep) {
      if (records.length > 0) {
        failures.push(
          `${entry.name}: kept as ${severityOf(records[0])}, should have been dropped (${entry.severity})`,
        );
      }
      continue;
    }

    if (records.length !== 1) {
      failures.push(`${entry.name}: ${records.length} records, wanted 1`);
      continue;
    }

    kept++;

    const record = records[0];

    // A record of several lines has the time of its first line, or of its
    // last on the older collector.
    if (!entry.times.includes(String(record.timeUnixNano))) {
      failures.push(
        `${entry.name}: its time is ${record.timeUnixNano || "not read"}, and it was written at ${entry.times[0]}`,
      );
      continue;
    }

    const severity = severityOf(record);
    const text = record.body && record.body.stringValue;
    const scratch = ["severity_text", "entry_source"].find((name) => {
      return attributeOf(record, name) !== undefined;
    });

    if (text !== entry.text) {
      failures.push(
        `${entry.name}: it is not the text the container wrote: ${JSON.stringify(text).slice(0, 200)}`,
      );
    } else if (severity !== entry.severity) {
      failures.push(
        `${entry.name}: ${severity} (${record.severityText || "no text"}), wanted ${entry.severity}`,
      );
    } else if (severity === "Unspecified" && record.severityText) {
      failures.push(
        `${entry.name}: no severity, but the text "${record.severityText}"`,
      );
    } else if (scratch) {
      failures.push(
        `${entry.name}: still carries the scratch ${scratch} attribute`,
      );
    } else if (
      record.severityText &&
      record.severityNumber !== namedNumber(record.severityText)
    ) {
      // The text is the one the chain lifted; ingest stores the same word at
      // the one table's number, and so must the agent (issue #11228).
      failures.push(
        `${entry.name}: "${record.severityText}" left at ${record.severityNumber}, the one table stores it at ${namedNumber(record.severityText)}`,
      );
    }
  }

  // An operator that fails logs an error for the record and sends it on
  // unread (a time in another form than its layout, a route admitting what
  // its parser cannot parse, a remove of a field that is not there). None may.
  const chainErrors = fs
    .readFileSync(collectorLog, "utf8")
    .split("\n")
    .filter((line) => {
      return (
        /Failed to process entry|severity|recombine|regex pattern does not match|field does not exist/.test(
          line,
        ) && /error/i.test(line)
      );
    });

  const failedCases = failures.length;

  for (const line of chainErrors.slice(0, 5)) {
    failures.push(`the collector logged: ${line.slice(0, 300)}`);
  }

  for (const failure of failures.slice(0, 60)) {
    console.log(`    FAILED ${failure}`);
  }

  if (failures.length > 60) {
    console.log(`    ... and ${failures.length - 60} more`);
  }

  console.log(
    `    ${cases.length - failedCases} of ${cases.length} cases as they should be; ${kept} records kept`,
  );

  return failures.length === 0;
}

function main(argv) {
  const [command, ...args] = argv;
  const withFilter = args.includes("--min-severity");
  const positional = args.filter((arg) => {
    return !arg.startsWith("--");
  });

  if (command === "fixtures") {
    fixtures(positional[0], positional[1], args.includes("--extra-operators"));
    return 0;
  }

  if (command === "operators") {
    if (positional[0] === "json") {
      console.log(JSON.stringify(DOCUMENTED_EXAMPLE));
    } else if (positional[0] === "env") {
      // One operator a variable, in the agents' five slots.
      if (DOCUMENTED_EXAMPLE.length > 5) {
        throw new Error(
          "the example has more operators than the agents have slots",
        );
      }
      DOCUMENTED_EXAMPLE.forEach((operator, index) => {
        console.log(
          `ONEUPTIME_LOG_OPERATOR_${index + 1}=${JSON.stringify(operator)}`,
        );
      });
    } else {
      throw new Error(`operators takes json or env, not ${positional[0]}`);
    }
    return 0;
  }

  if (command === "config") {
    config(positional[0], positional[1], positional[2], withFilter);
    return 0;
  }

  if (command === "count") {
    const got = exported(positional[0]);
    let count = 0;

    for (const records of got.values()) {
      count += records.length;
    }

    console.log(count);
    return 0;
  }

  if (command === "check") {
    const minIndex = args.indexOf("--min-severity");
    const minSeverity = minIndex === -1 ? "" : args[minIndex + 1];

    return check(positional[0], positional[1], positional[2], minSeverity)
      ? 0
      : 1;
  }

  if (command === "throughput-fixtures") {
    console.log(throughputFixtures(positional[0], Number(positional[1])));
    return 0;
  }

  if (command === "throughput-config") {
    throughputConfig(positional[0], positional[1]);
    return 0;
  }

  if (command === "throughput-rate") {
    console.log(
      JSON.stringify(
        throughputRate(positional[0], positional[1], positional[2]),
      ),
    );
    return 0;
  }

  if (command === "throughput-summary") {
    const { chain, noChain, readersCpuMicrosPerRecord } = throughputSummary(
      positional[0],
    );
    const cpu = (run) => {
      return run.cpuMicrosPerRecord === null
        ? "CPU not read"
        : `${run.cpuMicrosPerRecord} µs of CPU a line`;
    };

    console.log(
      `    with the chain:   ${chain.perSecond} lines/s, ${cpu(chain)}`,
    );
    console.log(
      `    past its readers: ${noChain.perSecond} lines/s, ${cpu(noChain)}`,
    );
    if (readersCpuMicrosPerRecord !== null) {
      console.log(
        `    the readers cost ${readersCpuMicrosPerRecord} µs of CPU a line`,
      );
    }
    return 0;
  }

  throw new Error(`unknown command ${command}`);
}

if (require.main === module) {
  process.exit(main(process.argv.slice(2)));
}

module.exports = {
  LONG_LINES,
  THROUGHPUT_FILES,
  allRecords,
  check,
  config,
  dockerCpus,
  exported,
  fixtures,
  keptBy,
  severityOf,
  throughputConfig,
  throughputFixtures,
  throughputRate,
  throughputSummary,
};
