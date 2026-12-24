"use strict";

/**
 * Which pods the chart's outboundProxy reaches, as the chart says it (#13233).
 *
 * outboundProxy renders HTTPS_PROXY, HTTP_PROXY and NO_PROXY on each pod
 * whose template includes oneuptime.env.outboundProxy. The test server and
 * the e2e cron run OneUptime's code and did not include it, and the three
 * places that list the pods - the guide's "Behind an outbound proxy", the
 * value's comment in values.yaml and the helper's own comment - each named
 * a different set: the guide and values.yaml left out the ENCRYPTION_SECRET
 * rotation Job, which has it, and none named the test server or the e2e
 * cron. An admin could not tell where the proxy applies.
 *
 * This fails when a template takes the proxy and is not in POD_NAMES (add
 * it, and name it in the three lists), or when one of the lists leaves out
 * a pod that takes it. tests/outbound-proxy_test.yaml renders each pod.
 */

const fs = require("fs");
const path = require("path");

const CHART = path.resolve(
  __dirname,
  "..",
  "..",
  "HelmChart",
  "Public",
  "oneuptime",
);
const TEMPLATES = path.join(CHART, "templates");
// The chart's partials, a library subchart of their own (#13471).
const PARTIALS = path.join(CHART, "charts", "oneuptime-partials", "templates");
const HELPER = "oneuptime.env.outboundProxy";

/*
 * Each template that takes the proxy, and the words the lists name its pod
 * by. _helpers.tpl takes it in oneuptime.deployment, which renders the test
 * server alone (test-server.yaml).
 */
const POD_NAMES = {
  "app.yaml": "app",
  "worker.yaml": "worker",
  "critical-worker.yaml": "critical worker",
  "telemetry-writer.yaml": "telemetry writer",
  "ingest.yaml": "ingest",
  "nginx.yaml": "nginx",
  "home.yaml": "home",
  "_helpers.tpl": "test server",
  "migrate-job.yaml": "migrate Job",
  "rotate-encryption-secret-job.yaml": "ENCRYPTION_SECRET rotation Job",
  "e2e-cron.yml": "e2e cron",
  "global-runner.yaml": "global Runner",
  // The probe and its browser runner, in one pod.
  "_browser-runner.tpl": "probe",
};

function read(file) {
  return fs.readFileSync(file, "utf8");
}

// Every file under a templates/, by its path there: "app.yaml", "scale/auto/...".
function templateFiles(root, folder = root) {
  return fs.readdirSync(folder, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(folder, entry.name);

    return entry.isDirectory()
      ? templateFiles(root, full)
      : [path.relative(root, full)];
  });
}

// The templates and partials ("_helpers.tpl") whose text holds `text`.
function templatesHolding(text) {
  return [TEMPLATES, PARTIALS]
    .flatMap((root) => {
      return templateFiles(root).filter((file) => {
        return read(path.join(root, file)).includes(text);
      });
    })
    .sort();
}

// The text with comment markers and backticks taken out, on one line.
function plain(text) {
  return text
    .split("\n")
    .map((line) => {
      return line.replace(/^\s*#\s?/, "");
    })
    .join(" ")
    .replace(/`/g, "")
    .replace(/\s+/g, " ");
}

// The sentence of a text that lists the pods: from `start` to the first "." after `end`.
function listIn(text, start, end) {
  const from = text.indexOf(start);

  expect({ start, found: from !== -1 }).toEqual({ start, found: true });

  const to = text.indexOf(end, from);

  expect({ end, found: to !== -1 }).toEqual({ end, found: true });

  return text.slice(from, text.indexOf(".", to + end.length) + 1);
}

const LISTS = {
  "docs/configuration.md": () => {
    return listIn(
      plain(read(path.join(CHART, "docs", "configuration.md"))),
      "The chart then sets HTTPS_PROXY, HTTP_PROXY and NO_PROXY on every pod",
      "the global Runner and the probes",
    );
  },
  "values.yaml (outboundProxy)": () => {
    return listIn(
      plain(read(path.join(CHART, "values.yaml"))),
      "HTTPS_PROXY, HTTP_PROXY and NO_PROXY on every pod that runs OneUptime's code:",
      "probes.<key>.proxy of its own",
    );
  },
  "charts/oneuptime-partials/templates/_outbound-proxy.tpl": () => {
    return listIn(
      plain(read(path.join(PARTIALS, "_outbound-proxy.tpl"))),
      "every pod that runs OneUptime's code -",
      "probes.<key>.proxy of its own",
    );
  },
};

describe("the pods outboundProxy reaches (#13233)", () => {
  test("every template that takes the proxy is named here, and none named here has lost it", () => {
    expect(templatesHolding(`include "${HELPER}"`)).toEqual(
      Object.keys(POD_NAMES).sort(),
    );
  });

  test("the helper's include in _helpers.tpl is in oneuptime.deployment, which renders the test server alone", () => {
    const helpers = read(path.join(PARTIALS, "_helpers.tpl"));
    const start = helpers.indexOf('{{- define "oneuptime.deployment" }}');

    expect(start).not.toBe(-1);

    const end = helpers.indexOf(
      "{{- end }}\n",
      helpers.indexOf("restartPolicy:", start),
    );

    expect(helpers.split(`include "${HELPER}"`)).toHaveLength(2);
    expect(helpers.slice(start, end)).toContain(`include "${HELPER}"`);
    expect(templatesHolding('include "oneuptime.deployment"')).toEqual([
      "test-server.yaml",
    ]);
  });

  test.each(Object.keys(LISTS))("%s names every pod that takes it", (name) => {
    const list = LISTS[name]();
    const missing = Object.values(POD_NAMES).filter((pod) => {
      return !list.includes(pod);
    });

    expect({ list, missing }).toEqual({ list, missing: [] });
  });
});
