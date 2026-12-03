"use strict";

/**
 * The kubernetes-agent chart's README gives each value the default values.yaml
 * has (#12558, #12576).
 *
 * #11688 made the chart's optional, heavier modules opt-in: aiAgent.enabled,
 * ebpf.enabled and cost.enabled are false in values.yaml (as are
 * profiling.enabled and, since #12452, hostMetrics.enabled), and profile=full
 * turns the AI agent, eBPF and cost on. The README went on saying otherwise:
 * its opening line listed eBPF traces and node metrics among what the agent
 * collects, its values tables gave aiAgent.enabled and ebpf.enabled `true` and
 * cost.enabled `auto`, and its resources table had all three pods "on by
 * default". Someone sizing an install from it planned for a privileged eBPF
 * DaemonSet and the cost pods, which a stock install does not run, someone who
 * wanted traces was not told to turn them on, and a GitOps install written
 * from the values tables got no AI agent while the README called AI
 * investigations the chart's default. Nothing compared the README with
 * values.yaml. The docs pages' values tables are held to values.yaml by
 * KubernetesAgentDocsFacts; this holds the chart's README, and the schema's
 * descriptions of the same switches. What a stock install renders is held by
 * the chart's helm-unittest suite (tests/lightweight-defaults_test.yaml).
 *
 * Every install command in the README still passes --set aiAgent.enabled=true
 * (AiInvestigationsOnByDefaultDocs holds that), so the README says the quick
 * start turns AI investigations on, not that the chart does, and its upgrade
 * notes say what a release that relied on the old defaults must set.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const CHART_DIR = path.join(REPO_ROOT, "HelmChart/Public/kubernetes-agent");

const README = fs.readFileSync(path.join(CHART_DIR, "README.md"), "utf8");
const VALUES = yaml.load(
  fs.readFileSync(path.join(CHART_DIR, "values.yaml"), "utf8"),
);
const SCHEMA = JSON.parse(
  fs.readFileSync(path.join(CHART_DIR, "values.schema.json"), "utf8"),
);

// The modules a stock install leaves out, each turned on by its own switch.
const OPT_IN_SWITCHES = [
  "aiAgent.enabled",
  "ebpf.enabled",
  "cost.enabled",
  "profiling.enabled",
  "hostMetrics.enabled",
];

/*
 * The README's aiAgent.* table names its keys without the prefix. values.yaml
 * leaves these four out on purpose (the README says why), so for them the
 * README gives the default the chart applies when they are unset.
 */
const AI_AGENT_TABLE_HEADER = "| `aiAgent.*` | Default | What it does |";
const UNSET_ON_PURPOSE = [
  "aiAgent.extraEnv",
  "aiAgent.remediation.enabled",
  "aiAgent.remediation.namespaces",
  "aiAgent.remediation.nodeOperations",
];

const NOT_IN_VALUES = Symbol("not in values.yaml");

function valueAt(values, key) {
  let node = values;
  for (const part of key.split(".")) {
    if (
      node === null ||
      typeof node !== "object" ||
      !Object.prototype.hasOwnProperty.call(node, part)
    ) {
      return NOT_IN_VALUES;
    }
    node = node[part];
  }
  return node;
}

// The ways a README table may write a scalar: `true`, `1s`, `""`, `"auto"`.
function writtenForms(value) {
  if (value === null) {
    return ["null"];
  }
  if (value === "") {
    return ['""'];
  }
  if (typeof value === "string") {
    return [value, `"${value}"`];
  }
  return [String(value)];
}

/*
 * Each row of a README table that starts with a value's key and its default,
 * | `key` | `default` | ...
 * with the key in full (the aiAgent.* table's keys get their prefix).
 */
function readmeDefaults(readme) {
  const rows = [];
  let prefix = "";
  readme.split("\n").forEach((line, index) => {
    if (line.startsWith(AI_AGENT_TABLE_HEADER)) {
      prefix = "aiAgent.";
      return;
    }
    if (!line.startsWith("|")) {
      prefix = "";
      return;
    }
    const row = /^\| `([A-Za-z0-9_.]+)` \| `([^`|]*)` \|/.exec(line);
    if (row) {
      rows.push({
        line: index + 1,
        key: row[1].startsWith(prefix) ? row[1] : `${prefix}${row[1]}`,
        written: row[2],
      });
    }
  });
  return rows;
}

// The rows whose default is not the scalar values.yaml has, and the keys compared.
function compare(rows, values) {
  const compared = [];
  const wrong = [];
  for (const row of rows) {
    const value = valueAt(values, row.key);
    if (
      value === NOT_IN_VALUES ||
      (value !== null && typeof value === "object")
    ) {
      continue;
    }
    compared.push(row.key);
    if (!writtenForms(value).includes(row.written)) {
      wrong.push(
        `README.md:${row.line}: ${row.key} is \`${row.written}\`, values.yaml has \`${writtenForms(value)[0]}\``,
      );
    }
  }
  return { compared, wrong };
}

// The README from a heading to the next heading of the same or a higher level.
function section(heading) {
  const start = README.indexOf(`\n${heading}\n`);
  expect(start).toBeGreaterThan(-1);
  const level = heading.split(" ")[0];
  const ends = [];
  for (let depth = 2; depth <= level.length; depth++) {
    const end = README.indexOf(`\n${"#".repeat(depth)} `, start + 1);
    if (end > -1) {
      ends.push(end);
    }
  }
  return README.slice(start, ends.length ? Math.min(...ends) : README.length);
}

describe("the chart README's values tables", () => {
  const rows = readmeDefaults(README);

  test("give every value the default values.yaml has", () => {
    const { compared, wrong } = compare(rows, VALUES);

    expect(wrong).toEqual([]);
    // Harness guard: the tables were read, the opt-in switches among them.
    expect(compared.length).toBeGreaterThan(60);
    expect(compared).toEqual(expect.arrayContaining(OPT_IN_SWITCHES));
    expect(compared).toContain("profile");
  });

  test("name no value values.yaml lacks, but the AI agent's ones it leaves unset on purpose", () => {
    const missing = rows
      .filter((row) => {
        return valueAt(VALUES, row.key) === NOT_IN_VALUES;
      })
      .map((row) => {
        return row.key;
      });

    expect([...new Set(missing)].sort()).toEqual(UNSET_ON_PURPOSE);
    expect(README).toContain(
      "`investigation`, `fixes`, `remediation.*` and `extraEnv` are not set in `values.yaml` on purpose",
    );
  });

  test("give each opt-in switch false, the default a stock install runs", () => {
    for (const key of OPT_IN_SWITCHES) {
      expect(valueAt(VALUES, key)).toBe(false);
      const written = rows.filter((row) => {
        return row.key === key;
      });
      expect(written.length).toBeGreaterThan(0);
      for (const row of written) {
        expect(row.written).toBe("false");
      }
    }
    expect(valueAt(VALUES, "profile")).toBe("");
  });

  test("give the AI agent's switch in both its tables", () => {
    // The aiAgent.* table and the full values reference.
    expect(
      rows.filter((row) => {
        return row.key === "aiAgent.enabled";
      }).length,
    ).toBe(2);
  });

  test("the comparison catches a default written wrong, in either kind of table", () => {
    const values = {
      ebpf: { enabled: false },
      aiAgent: { enabled: false },
      cost: { enabled: false },
    };
    const readme = [
      "| Key | Default | Description |",
      "| --- | --- | --- |",
      "| `ebpf.enabled` | `true` | Auto-capture traces. |",
      "| `cost.enabled` | `false` | Cost monitoring. |",
      "",
      AI_AGENT_TABLE_HEADER,
      "| --- | --- | --- |",
      "| `enabled` | `true` | Run the agent. |",
      "",
      "| `enabled` | `true` | A table after the AI agent's: no prefix. |",
    ].join("\n");

    const { compared, wrong } = compare(readmeDefaults(readme), values);

    expect(compared).toEqual([
      "ebpf.enabled",
      "cost.enabled",
      "aiAgent.enabled",
    ]);
    expect(wrong).toEqual([
      "README.md:3: ebpf.enabled is `true`, values.yaml has `false`",
      "README.md:8: aiAgent.enabled is `true`, values.yaml has `false`",
    ]);
  });

  test("a string default may be written bare or quoted, and an empty one only quoted", () => {
    expect(writtenForms("auto")).toEqual(["auto", '"auto"']);
    expect(writtenForms("")).toEqual(['""']);
    expect(writtenForms(false)).toEqual(["false"]);
    expect(writtenForms(100)).toEqual(["100"]);
    expect(writtenForms(null)).toEqual(["null"]);
  });
});

describe("the chart README's prose", () => {
  test("says a stock install collects metrics, events and logs, and what turns on the rest", () => {
    const opening = README.split("\n").find((line) => {
      return line.startsWith("Collects ");
    });

    expect(opening).toMatch(
      /^Collects cluster metrics, events and pod logs from your Kubernetes cluster/,
    );
    for (const flag of [
      "--set ebpf.enabled=true",
      "--set cost.enabled=true",
      "--set hostMetrics.enabled=true",
      "--set profiling.enabled=true",
      "--set profile=full",
    ]) {
      expect(opening).toContain(`\`${flag}\``);
    }
  });

  test("has no opt-in module's pod on by default in the resources table", () => {
    const table = section("### Defaults");
    for (const component of [
      "| Kubernetes AI agent (Deployment) |",
      "| eBPF auto-instrumentation (DaemonSet) |",
      "| Cost allocation poller (Deployment) |",
      "| Continuous profiler (DaemonSet) |",
    ]) {
      const row = table.split("\n").find((line) => {
        return line.startsWith(component);
      });
      expect(row).toBeDefined();
      expect(row).not.toMatch(/on by default/);
      expect(row).toMatch(/opt-in/);
    }
  });

  test("calls eBPF off by default, and shows the command that turns it on", () => {
    expect(README).toContain(
      "### eBPF auto-instrumentation (`ebpf.*`) — off by default\n",
    );
    expect(README).not.toContain("`ebpf.enabled` is also true (the default)");
    const ebpf = section(
      "### eBPF auto-instrumentation (`ebpf.*`) — off by default",
    );
    expect(ebpf).toContain("--set ebpf.enabled=true\n```");
    expect(ebpf).not.toContain("--set ebpf.enabled=false\n```");
  });

  test("says the quick start turns AI investigations on, not the chart", () => {
    for (const claim of [
      "AI investigations are on by default",
      "the chart's default, spelled out above",
      "**It is on by default, and read-only.**",
      "`aiAgent.enabled` (default on)",
      "runs the [Kubernetes AI agent](#kubernetes-ai-agent-ai-investigations-and-fixes) by default",
    ]) {
      expect(README).not.toContain(claim);
    }
    expect(README).toContain("**The quick start turns on AI investigations.**");
    expect(README).toContain(
      "The chart leaves the AI agent off unless `aiAgent.enabled` is set",
    );
    expect(README).toContain(
      "**It is off unless `aiAgent.enabled` is set, and read-only.**",
    );
  });

  test("tells an upgrade that takes the chart's defaults what to set to keep the AI agent, eBPF and cost", () => {
    const upgrading = section("## Upgrading");
    const note = upgrading.split("\n").find((line) => {
      return line.startsWith(
        "> **The Kubernetes AI agent, eBPF auto-instrumentation and cost monitoring now run only when you turn them on.**",
      );
    });

    expect(note).toBeDefined();
    for (const setting of [
      "must set `aiAgent.enabled: true`",
      "`ebpf.enabled: true`",
      "`cost.enabled: auto`",
      "`--reset-then-reuse-values`",
      "`--set aiAgent.enabled=true`",
      "`profile=full`",
    ]) {
      expect(note).toContain(setting);
    }
  });
});

describe("the schema's descriptions of the opt-in switches", () => {
  test.each([["aiAgent"], ["ebpf"], ["cost"]])(
    "%s.enabled gives false as its default",
    (module) => {
      const description =
        SCHEMA.properties[module].properties.enabled.description;

      expect(description).toMatch(/default:? false|false \(the default\)/i);
      expect(description).not.toMatch(
        /default:? true|auto \(the default\)|on by default/i,
      );
    },
  );

  test.each([["aiAgent"], ["cost"]])(
    "%s, the module, is not on by default",
    (module) => {
      expect(SCHEMA.properties[module].description).not.toMatch(
        /on by default/i,
      );
    },
  );

  test("the deprecated aiAccess.enabled does not call the AI agent on by default", () => {
    expect(
      SCHEMA.properties.aiAccess.properties.enabled.description,
    ).not.toMatch(/on by default/i);
  });
});
