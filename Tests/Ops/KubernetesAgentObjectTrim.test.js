"use strict";

/**
 * What the Kubernetes agent's cluster collector takes out of the Kubernetes
 * objects it sends (issue #12451).
 *
 * Every object the collector pulls goes to OneUptime whole every 5 minutes,
 * and is stored as a log and in the inventory. transform/k8s-object-trim
 * drops the two parts nothing in OneUptime reads: metadata.managedFields and
 * kubectl's last-applied-configuration annotation, off a pulled object (the
 * record's body) and off a watched one (the body's `object`), each statement
 * guarded on the map it edits.
 *
 * tests/k8s-object-trim_test.yaml in the chart pins the statements as text.
 * agent-object-trim-behaviour.sh runs them in the collector the chart pins and
 * in 0.96.0. This suite holds the script to that job: its records reach every
 * statement and every shape a statement must leave alone, what it expects is
 * the object less those two parts and nothing else, its check passes that
 * export and refuses the ones it must not, it lifts the processor from where
 * the chart runs it, and the workflow runs it.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");
const behaviour = require("./Utils/KubernetesAgentObjectTrimBehaviour");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const TEMPLATE =
  "HelmChart/Public/kubernetes-agent/templates/configmap-deployment.yaml";
const SCRIPT = "Tests/Ops/agent-object-trim-behaviour.sh";
const WORKFLOW = ".github/workflows/test.ops.yaml";

const PINNED_IMAGE = "otel/opentelemetry-collector-contrib:0.165.0";
const REUSE_VALUES_IMAGE = "otel/opentelemetry-collector-contrib:0.96.0";
const { LAST_APPLIED } = behaviour;

function readRepoFile(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

function isMap(value) {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

// The metadata a statement edits: a pulled object's own, or a watched one's.
function metadataOf(body) {
  if (!isMap(body)) {
    return [];
  }
  return [
    body.metadata,
    isMap(body.object) ? body.object.metadata : null,
  ].filter(isMap);
}

function clone(value) {
  return JSON.parse(JSON.stringify(value));
}

/*
 * The body less managedFields and kubectl's annotation, wherever the
 * statements look for them, and nothing else: what the export must hold.
 */
function lessBothParts(body) {
  const copy = clone(body);
  for (const metadata of metadataOf(copy)) {
    delete metadata.managedFields;
    if (isMap(metadata.annotations)) {
      delete metadata.annotations[LAST_APPLIED];
    }
  }
  return copy;
}

function caseNamed(start) {
  const found = behaviour.CASES.find((item) => {
    return item.name.startsWith(start);
  });
  if (!found) {
    throw new Error(`no case starts with "${start}"`);
  }
  return found;
}

// What the file exporter would hold for each case, had it come out as `body`.
function exportedRecords(bodyOf = (item) => item.expected) {
  return behaviour.CASES.map((item) => {
    return {
      name: item.name,
      attributes: {
        "event.domain": "k8s",
        "k8s.resource.name": item.resource,
        case: item.name,
        "log.file.name": "records.json",
      },
      body: bodyOf(item),
    };
  });
}

// A parsed cluster collector config with the given logs processors.
function stubCollector(processors, receivers = ["k8s_objects"]) {
  return {
    receivers: {},
    processors: {
      [behaviour.PROCESSOR]: { error_mode: "ignore", log_statements: [] },
    },
    service: {
      pipelines: {
        logs: { receivers, processors, exporters: ["otlp_http"] },
      },
    },
  };
}

describe("the records agent-object-trim-behaviour.sh sends", () => {
  test("reach every statement: managedFields and kubectl's annotation, on a pulled object and on a watched one", () => {
    const reached = new Set();
    for (const item of behaviour.CASES) {
      if (!isMap(item.body)) {
        continue;
      }
      const watched = isMap(item.body.object);
      const metadata = watched ? item.body.object.metadata : item.body.metadata;
      if (!isMap(metadata)) {
        continue;
      }
      const where = watched ? "watched" : "pulled";
      if (metadata.managedFields) {
        reached.add(`${where} managedFields`);
      }
      if (isMap(metadata.annotations) && metadata.annotations[LAST_APPLIED]) {
        reached.add(`${where} last-applied`);
      }
    }

    expect([...reached].sort()).toEqual([
      "pulled last-applied",
      "pulled managedFields",
      "watched last-applied",
      "watched managedFields",
    ]);
  });

  test("include every shape a statement must leave alone", () => {
    const bodies = behaviour.CASES.map((item) => {
      return item.body;
    });

    // An object with no annotations, one with others only, one with neither part.
    expect(
      bodies.some((body) => {
        return (
          isMap(body?.metadata) &&
          body.metadata.managedFields &&
          !("annotations" in body.metadata)
        );
      }),
    ).toBe(true);
    expect(
      bodies.some((body) => {
        return (
          isMap(body?.metadata?.annotations) &&
          Object.keys(body.metadata.annotations).length > 0 &&
          !(LAST_APPLIED in body.metadata.annotations)
        );
      }),
    ).toBe(true);
    expect(
      bodies.some((body) => {
        return (
          isMap(body?.metadata) &&
          !body.metadata.managedFields &&
          !body.metadata.annotations
        );
      }),
    ).toBe(true);
    // And text where a statement looks for a map, at every level.
    expect(typeof caseNamed("a body that is text").body).toBe("string");
    expect(
      typeof caseNamed("a body whose metadata is text").body.metadata,
    ).toBe("string");
    expect(
      typeof caseNamed("a body whose annotations are text").body.metadata
        .annotations,
    ).toBe("string");
    expect(
      typeof caseNamed("a watch event whose object is text").body.object,
    ).toBe("string");
  });

  test("expect each object less managedFields and kubectl's annotation, and nothing else", () => {
    for (const item of behaviour.CASES) {
      expect({ name: item.name, expected: item.expected }).toEqual({
        name: item.name,
        expected: lessBothParts(item.body),
      });
    }
  });

  test("keep what sits beside them: other annotations, a pod template's own, the watch event's type, an emptied annotations map", () => {
    const deployment = caseNamed("a pulled Deployment").expected;
    expect(deployment.metadata.annotations).toEqual({
      "deployment.kubernetes.io/revision": "3",
    });
    expect(deployment.spec.template.metadata.annotations).toEqual({
      "kubectl.kubernetes.io/restartedAt": "2026-12-01T10:00:00Z",
    });
    expect(caseNamed("a watched Event").expected.type).toBe("ADDED");
    expect(
      caseNamed("a pulled ClusterRole").expected.metadata.annotations,
    ).toEqual({});
    expect(
      caseNamed("a watched RoleBinding").expected.object.metadata.annotations,
    ).toEqual({ "rbac.authorization.kubernetes.io/autoupdate": "true" });
  });

  test("go out as the receiver builds them: the body an OTLP value, the kind as k8s.resource.name", () => {
    const records = behaviour.payload().resourceLogs[0].scopeLogs[0].logRecords;

    expect(records).toHaveLength(behaviour.CASES.length);
    records.forEach((record, index) => {
      const item = behaviour.CASES[index];
      expect(behaviour.plainValue(record.body)).toEqual(item.body);
      expect(record.attributes).toEqual([
        { key: "event.domain", value: { stringValue: "k8s" } },
        { key: "k8s.resource.name", value: { stringValue: item.resource } },
        { key: "case", value: { stringValue: item.name } },
      ]);
    });
  });

  test("an OTLP value reads back as the JSON it was made from, an empty map or list as the exporter writes it", () => {
    const value = {
      text: "a",
      count: 3,
      ratio: 0.5,
      ready: true,
      list: [1, "two", { three: 3 }],
      nested: { empty: {} },
    };

    expect(behaviour.plainValue(behaviour.anyValue(value))).toEqual(value);
    expect(behaviour.plainValue({ kvlistValue: {} })).toEqual({});
    expect(behaviour.plainValue({ arrayValue: {} })).toEqual([]);
    expect(behaviour.canonical({ b: 1, a: [{ d: 2, c: 3 }] })).toBe(
      behaviour.canonical({ a: [{ c: 3, d: 2 }], b: 1 }),
    );
  });
});

describe("the check agent-object-trim-behaviour.sh makes", () => {
  test("passes the export the statements make, whatever order a map's keys come out in", () => {
    const reordered = exportedRecords((item) => {
      return JSON.parse(behaviour.canonical(item.expected));
    }).reverse();

    expect(behaviour.problemsWith(exportedRecords())).toEqual([]);
    expect(behaviour.problemsWith(reordered)).toEqual([]);
  });

  test("refuses an export that kept managedFields or kubectl's annotation", () => {
    const keptManagedFields = exportedRecords((item) => {
      return item.name.startsWith("a pulled Pod") ? item.body : item.expected;
    });
    const keptAnnotation = exportedRecords((item) => {
      if (!item.name.startsWith("a watched RoleBinding")) {
        return item.expected;
      }
      const body = clone(item.expected);
      body.object.metadata.annotations[LAST_APPLIED] = "{}";
      return body;
    });

    expect(behaviour.problemsWith(keptManagedFields)).toEqual([
      expect.stringMatching(/^a pulled Pod with no annotations: .*came out as/),
    ]);
    expect(behaviour.problemsWith(keptAnnotation)).toEqual([
      expect.stringMatching(/^a watched RoleBinding: .*came out as/),
    ]);
  });

  test("refuses an export that took more: another annotation, or an emptied map dropped", () => {
    const tookAnnotation = exportedRecords((item) => {
      return item.name.startsWith("a pulled Node")
        ? {
            ...item.expected,
            metadata: { ...item.expected.metadata, annotations: {} },
          }
        : item.expected;
    });
    const droppedEmptyMap = exportedRecords((item) => {
      if (!item.name.startsWith("a pulled ClusterRole")) {
        return item.expected;
      }
      const body = clone(item.expected);
      delete body.metadata.annotations;
      return body;
    });

    expect(behaviour.problemsWith(tookAnnotation)).toHaveLength(1);
    expect(behaviour.problemsWith(droppedEmptyMap)).toHaveLength(1);
  });

  test("refuses a record dropped, sent twice, sent that nobody sent, or with its attributes changed", () => {
    const records = exportedRecords();
    const dropped = records.slice(1);
    const twice = [...records, records[0]];
    const stranger = [
      ...records,
      { ...records[0], name: "a record nobody sent" },
    ];
    const changed = records.map((record, index) => {
      return index === 2
        ? {
            ...record,
            attributes: { ...record.attributes, "k8s.resource.name": "pods" },
          }
        : record;
    });

    expect(behaviour.problemsWith(dropped)).toEqual([
      `${behaviour.CASES[0].name}: came out 0 times`,
    ]);
    expect(behaviour.problemsWith(twice)).toEqual([
      `${behaviour.CASES[0].name}: came out 2 times`,
    ]);
    expect(behaviour.problemsWith(stranger)).toEqual([
      "a record nobody sent came out: a record nobody sent",
    ]);
    expect(behaviour.problemsWith(changed)).toEqual([
      expect.stringMatching(/its attributes came out as/),
    ]);
  });

  test("reads the file exporter's lines, not the one still being written", () => {
    const dir = fs.mkdtempSync(
      path.join(require("os").tmpdir(), "object-trim-"),
    );
    const file = path.join(dir, "logs.json");
    const line = JSON.stringify(behaviour.payload());
    try {
      fs.writeFileSync(file, `${line}\n${line.slice(0, 40)}`);
      expect(behaviour.readExported(file)).toHaveLength(behaviour.CASES.length);
      expect(behaviour.readExported(path.join(dir, "missing.json"))).toEqual(
        [],
      );
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("the collector agent-object-trim-behaviour.sh runs", () => {
  test("runs the chart's processor alone, on records read from a file", () => {
    const collector = stubCollector([
      "memory_limiter",
      behaviour.PROCESSOR,
      "k8s_attributes",
      "batch",
    ]);
    const config = behaviour.behaviourConfig(collector, PINNED_IMAGE);

    expect(config.processors).toEqual({
      [behaviour.PROCESSOR]: collector.processors[behaviour.PROCESSOR],
    });
    expect(config.service.pipelines.logs).toEqual({
      receivers: ["otlpjsonfile"],
      processors: [behaviour.PROCESSOR],
      exporters: ["file"],
    });
    // After the Route key's redaction on OpenShift, and on 0.96.0's names.
    expect(() => {
      behaviour.behaviourConfig(
        stubCollector(
          [
            "memory_limiter",
            "transform/openshift-route-tls",
            behaviour.PROCESSOR,
            "k8sattributes",
          ],
          ["k8sobjects"],
        ),
        REUSE_VALUES_IMAGE,
      );
    }).not.toThrow();
  });

  test("refuses a chart that runs it late, or not at all, or on another receiver", () => {
    const exit = jest.spyOn(process, "exit").mockImplementation((code) => {
      throw new Error(`exit ${code}`);
    });
    const error = jest.spyOn(console, "error").mockImplementation(() => {});
    try {
      for (const processors of [
        ["memory_limiter", "k8s_attributes", behaviour.PROCESSOR, "batch"],
        ["memory_limiter", "batch"],
        [behaviour.PROCESSOR, "memory_limiter", "batch"],
      ]) {
        expect(() => {
          behaviour.behaviourConfig(stubCollector(processors), PINNED_IMAGE);
        }).toThrow("exit 1");
      }
      // The receiver's old type on the pin, its new one on 0.96.0.
      const pipeline = ["memory_limiter", behaviour.PROCESSOR, "batch"];
      expect(() => {
        behaviour.behaviourConfig(
          stubCollector(pipeline, ["k8sobjects"]),
          PINNED_IMAGE,
        );
      }).toThrow("exit 1");
      expect(() => {
        behaviour.behaviourConfig(stubCollector(pipeline), REUSE_VALUES_IMAGE);
      }).toThrow("exit 1");
    } finally {
      exit.mockRestore();
      error.mockRestore();
    }
  });

  test("is the one the chart defines, in the cluster collector's logs pipeline", () => {
    const template = readRepoFile(TEMPLATE);

    expect(template).toContain(`      ${behaviour.PROCESSOR}:\n`);
    expect(template).toContain(`            - ${behaviour.PROCESSOR}\n`);
  });
});

describe("agent-object-trim-behaviour.sh", () => {
  test("lifts the processor from the chart's default render, and runs it on the collector the chart pins and on 0.96.0", () => {
    const script = readRepoFile(SCRIPT);
    const render = script.substring(
      script.indexOf("helm template behaviour"),
      script.indexOf('>"${dir}/rendered.yaml"'),
    );

    expect(render).toContain("--set clusterName=behaviour-test");
    // No override that would leave the processor out or move it.
    expect(render).not.toMatch(/resourceSpecs|preset|filters/);
    expect(script).toContain(
      'node "${HELPER}" config "${dir}/rendered.yaml" "${dir}"',
    );
    expect(script).toContain("\nrun_case pinned\n");
    expect(script).toContain(
      "\nrun_case reuse-values --set image.tag=0.96.0\n",
    );
    // And fails on anything the processor logs.
    expect(script).toContain("grep -F 'k8s-object-trim'");
  });

  test("in the Ops Config Test workflow, after the volume series test", () => {
    const workflow = yaml.load(readRepoFile(WORKFLOW));
    const runs = workflow.jobs.test.steps
      .map((step) => {
        return step.run;
      })
      .filter(Boolean);

    const volumeSeries = runs.indexOf(
      "bash Tests/Ops/agent-volume-series-behaviour.sh",
    );
    expect(volumeSeries).toBeGreaterThan(-1);
    expect(runs.indexOf(`bash ${SCRIPT}`)).toBe(volumeSeries + 1);
  });

  test("and the README says what it checks", () => {
    const readme = readRepoFile("Tests/Ops/README.md");

    expect(readme).toContain("### `agent-object-trim-behaviour.sh`");
    expect(readme).toContain("### `KubernetesAgentObjectTrim.test.js`");
  });
});
