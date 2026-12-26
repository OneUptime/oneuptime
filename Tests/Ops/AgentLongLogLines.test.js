"use strict";

/**
 * What a container writes as one line is one log in OneUptime (issue #20568).
 *
 * A container runtime writes a long line into its log file in parts, and the
 * lines of stdout and stderr in the order in which they came. The agents put
 * each stream's parts together, then its stack traces, and read the level after
 * that. Tests/Ops/agent-log-severity-behaviour.sh shows it with the real
 * collector; this holds the files it reads to what the runtimes write, and in
 * the three container agents the order of the operators and the largest request.
 * The chart's own suite holds these two in the Kubernetes agent.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");

const yaml = require("js-yaml");

const {
  AGENTS,
  REPO_ROOT,
  readAgentOperators,
} = require("./Utils/AgentLogSeverityConfigs.js");
const behaviour = require("./Utils/LogSeverityBehaviour.js");

/** The bytes of telemetry that OneUptime takes in one request, unzipped. */
const LARGEST_REQUEST =
  /MAX_DECOMPRESSED_OTLP_BODY_BYTES: usize = (\d+) \* 1024 \* 1024;/.exec(
    fs.readFileSync(
      path.join(REPO_ROOT, "rust/crates/ou-telemetry/src/decompress.rs"),
      "utf8",
    ),
  )[1] *
  1024 *
  1024;

describe.each(AGENTS)("%s", (agent) => {
  const operators = readAgentOperators(agent);
  const byId = (id) => {
    return operators.find((operator) => {
      return operator.id === id;
    });
  };

  test("puts a long line together, then a stack trace, and reads the level after that", () => {
    const order = [
      "name-entry-source",
      "join-long-line",
      "recombine-multiline",
      "remove-entry-source",
      "severity-router",
    ].map((id) => {
      return operators.indexOf(byId(id));
    });

    expect(order).not.toContain(-1);
    expect(
      [...order].sort((a, b) => {
        return a - b;
      }),
    ).toEqual(order);
    expect(byId("join-long-line").combine_with).toBe("");
  });

  test("puts the lines of a container's two streams together each on its own", () => {
    expect(byId("name-entry-source")).toMatchObject({
      field: "attributes.entry_source",
      value: 'EXPR(attributes["log.file.path"] + attributes["log.iostream"])',
    });

    for (const id of ["join-long-line", "recombine-multiline"]) {
      expect(byId(id).source_identifier).toBe("attributes.entry_source");
    }

    expect(byId("remove-entry-source").field).toBe("attributes.entry_source");
  });

  test("sends many long lines at once in requests no larger than OneUptime takes", () => {
    const { exporters } = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, "agents", agent, "otel-collector-config.yaml"),
        "utf8",
      ),
    );
    const { batch } = exporters.otlphttp.sending_queue;

    expect(batch.sizer).toBe("bytes");
    expect(batch.max_size).toBeLessThan(LARGEST_REQUEST);
  });
});

describe("the log files the real collector reads", () => {
  /** What a layout writes for the container of this name, line by line. */
  const written = (layout, name) => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "long-log-lines-"));

    try {
      behaviour.fixtures(layout, path.join(dir, "logs"));

      const { id } = JSON.parse(
        fs.readFileSync(path.join(dir, "cases.json"), "utf8"),
      ).find((entry) => {
        return entry.name === name;
      });
      const file = fs
        .readdirSync(path.join(dir, "logs"), { recursive: true })
        .find((at) => {
          return at.includes(id) && at.endsWith("log");
        });

      return fs
        .readFileSync(path.join(dir, "logs", file), "utf8")
        .split("\n")
        .slice(0, -1);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  };

  test.each([
    ["pods", 16 * 1024],
    ["podman", 8 * 1024],
  ])(
    "%s: a part of a long line is marked P and the last one F",
    (layout, size) => {
      const parts = written(layout, "a long JSON line on stdout").map(
        (line) => {
          return /^\S+ stdout (?<mark>[PF]) (?<text>.*)$/.exec(line).groups;
        },
      );

      expect(parts.length).toBeGreaterThan(2);
      expect(
        parts.map(({ mark }) => {
          return mark;
        }),
      ).toEqual([...Array(parts.length - 1).fill("P"), "F"]);
      for (const { text } of parts.slice(0, -1)) {
        expect(text).toHaveLength(size);
      }
    },
  );

  test.each(["docker", "pods-docker"])(
    "%s: only the last part of a long line ends in a line break",
    (layout) => {
      const parts = written(layout, "a long JSON line on stdout").map(
        (line) => {
          return JSON.parse(line).log;
        },
      );

      expect(parts.length).toBeGreaterThan(2);
      for (const part of parts.slice(0, -1)) {
        expect(part).toHaveLength(16 * 1024);
        expect(part).not.toContain("\n");
      }
      expect(parts.at(-1).endsWith('"end":"here"}\n')).toBe(true);
    },
  );

  test("the lines of the two streams take turns", () => {
    const streams = written(
      "pods",
      "a long line on stdout with a stack trace on stderr in between",
    ).map((line) => {
      return line.split(" ")[1];
    });

    expect(streams.slice(0, 4)).toEqual([
      "stdout",
      "stderr",
      "stdout",
      "stderr",
    ]);
  });
});
