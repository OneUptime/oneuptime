"use strict";

/**
 * Only the gateway Service (templates/nginx.yaml) asks MetalLB for an address
 * pool, and no Service in the chart renders an empty `metadata.annotations`
 * key (#13021).
 *
 * `oneuptime.service` in `charts/oneuptime-partials/templates/_helpers.tpl`
 * used to carry a dead `{{- if $.IsMetalLbEnabled }}` branch behind an
 * argument no template passed, which left an empty `annotations:` key on every
 * internal Service (app, worker, critical-worker, telemetry-writer, ingest,
 * home, probes, global-runner and test-server). `templates/nginx.yaml` also
 * wrote `annotations:` unconditionally even when neither MetalLB, GKE NEG nor
 * `nginx.service.annotations` produced one.
 *
 * These tests render the whole chart with every optional Service enabled —
 * by default, with `metalLb.ipAddressPool.enabled: true`, and with deprecated
 * `metalLb.enabled: true` — and hold every Service the chart renders (including
 * any template added later) to:
 *   1. only `ou-nginx` (`templates/nginx.yaml`) carries MetalLB annotations
 *      when MetalLB is enabled, and none carries them when MetalLB is off;
 *   2. no Service renders a null or empty `metadata.annotations` key;
 *   3. no template or partial references the dead `IsMetalLbEnabled` argument.
 *
 * `HelmChart/Public/oneuptime/tests/metallb_test.yaml` holds each individual
 * template to the same behavior.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");

const HELM = spawnSync("helm", ["version", "--short"], { encoding: "utf8" });
const HELM_MISSING = Boolean(HELM.error) || HELM.status !== 0;
const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

const METALLB_ANNOTATION_PREFIXES = ["metallb.io/", "metallb.universe.tf/"];

const ALL_SERVICE_OPT_INS = {
  worker: { enabled: true },
  criticalWorker: { enabled: true },
  telemetryWriter: { enabled: true },
  ingest: { enabled: true },
  home: { enabled: true },
  testServer: { enabled: true },
  keda: { enabled: true },
  globalRunner: { enabled: true, keda: { enabled: true } },
  pgbouncer: { enabled: true },
  clamav: { enabled: true },
  sipVoiceGateway: { enabled: true },
  vllm: { enabled: true },
  metrics: { prometheus: { enabled: true } },
};

const EXPECTED_ONEUPTIME_SERVICES = [
  "ou-app",
  "ou-worker",
  "ou-critical-worker",
  "ou-telemetry-writer",
  "ou-ingest",
  "ou-home",
  "ou-probe-one",
  "ou-global-runner",
  "ou-test-server",
];

function filesUnder(dir) {
  const found = [];
  const walk = (current) => {
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else {
        found.push(full);
      }
    }
  };
  walk(dir);
  return found.sort();
}

function renderChartServices(values) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "service-metallb-"));
  const file = path.join(dir, "values.json");

  try {
    fs.writeFileSync(file, JSON.stringify(values));

    const result = spawnSync(
      "helm",
      ["template", "ou", CHART, "--namespace", "oneuptime", "--values", file],
      { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
    );

    expect({
      status: result.status,
      error: result.status === 0 ? "" : result.stderr,
    }).toEqual({ status: 0, error: "" });

    let currentSource = "";
    const services = [];

    for (const chunk of result.stdout.split(/^---$/m)) {
      const source = /^# Source: (\S+)$/m.exec(chunk);
      if (source) {
        currentSource = source[1];
      }
      const document = yaml.load(chunk);
      if (
        document &&
        document.kind === "Service" &&
        currentSource.startsWith("oneuptime/templates/")
      ) {
        services.push({ source: currentSource, document });
      }
    }

    return services;
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

function metalLbAnnotationsOf(service) {
  const annotations = service.metadata && service.metadata.annotations;
  if (!annotations || typeof annotations !== "object") {
    return [];
  }
  return Object.keys(annotations).filter((key) => {
    return METALLB_ANNOTATION_PREFIXES.some((prefix) => {
      return key.startsWith(prefix);
    });
  });
}

function servicesWithEmptyAnnotations(services) {
  return services
    .filter(({ document }) => {
      const metadata = document.metadata || {};
      if (!Object.prototype.hasOwnProperty.call(metadata, "annotations")) {
        return false;
      }
      const annotations = metadata.annotations;
      return (
        annotations === null ||
        annotations === undefined ||
        (typeof annotations === "object" &&
          Object.keys(annotations).length === 0)
      );
    })
    .map(({ source, document }) => {
      return `${source} (${document.metadata && document.metadata.name})`;
    });
}

describe("oneuptime.service MetalLB and annotations hygiene (#13021)", () => {
  test("no template or partial references the removed IsMetalLbEnabled argument", () => {
    const templateFiles = [
      ...filesUnder(path.join(CHART, "templates")),
      ...filesUnder(
        path.join(CHART, "charts", "oneuptime-partials", "templates"),
      ),
    ];

    const matches = templateFiles
      .filter((file) => {
        return fs.readFileSync(file, "utf8").includes("IsMetalLbEnabled");
      })
      .map((file) => {
        return path.relative(REPO_ROOT, file);
      });

    expect(matches).toEqual([]);
  });
});

describeWithHelm(
  "every rendered Service in the oneuptime chart (#13021)",
  () => {
    test("carries no MetalLB annotations and no empty annotations key when MetalLB is off", () => {
      const services = renderChartServices(ALL_SERVICE_OPT_INS);
      const names = services.map(({ document }) => {
        return document.metadata.name;
      });

      for (const expectedName of [...EXPECTED_ONEUPTIME_SERVICES, "ou-nginx"]) {
        expect(names).toContain(expectedName);
      }

      const withMetalLb = services
        .filter(({ document }) => {
          return metalLbAnnotationsOf(document).length > 0;
        })
        .map(({ document }) => {
          return document.metadata.name;
        });

      expect(withMetalLb).toEqual([]);
      expect(servicesWithEmptyAnnotations(services)).toEqual([]);
    });

    test("annotates only the gateway Service (ou-nginx) when metalLb.ipAddressPool.enabled is true", () => {
      const services = renderChartServices({
        ...ALL_SERVICE_OPT_INS,
        metalLb: {
          ipAddressPool: {
            enabled: true,
            addresses: ["192.0.2.10/32"],
          },
        },
      });

      const names = services.map(({ document }) => {
        return document.metadata.name;
      });
      for (const expectedName of [...EXPECTED_ONEUPTIME_SERVICES, "ou-nginx"]) {
        expect(names).toContain(expectedName);
      }

      const withMetalLb = services
        .filter(({ document }) => {
          return metalLbAnnotationsOf(document).length > 0;
        })
        .map(({ source, document }) => {
          return {
            source,
            name: document.metadata.name,
            annotations: document.metadata.annotations,
          };
        });

      expect(withMetalLb).toEqual([
        {
          source: "oneuptime/templates/nginx.yaml",
          name: "ou-nginx",
          annotations: {
            "metallb.io/address-pool": "ou-metallb-address-pool",
            "metallb.universe.tf/address-pool": "ou-metallb-address-pool",
          },
        },
      ]);
      expect(servicesWithEmptyAnnotations(services)).toEqual([]);
    });

    test("annotates only the gateway Service (ou-nginx) when deprecated metalLb.enabled is true", () => {
      const services = renderChartServices({
        ...ALL_SERVICE_OPT_INS,
        metalLb: {
          enabled: true,
          ipAddressPool: {
            addresses: ["192.0.2.10/32"],
          },
        },
      });

      const withMetalLb = services
        .filter(({ document }) => {
          return metalLbAnnotationsOf(document).length > 0;
        })
        .map(({ source, document }) => {
          return {
            source,
            name: document.metadata.name,
            annotations: document.metadata.annotations,
          };
        });

      expect(withMetalLb).toEqual([
        {
          source: "oneuptime/templates/nginx.yaml",
          name: "ou-nginx",
          annotations: {
            "metallb.io/address-pool": "ou-metallb-address-pool",
            "metallb.universe.tf/address-pool": "ou-metallb-address-pool",
          },
        },
      ]);
      expect(servicesWithEmptyAnnotations(services)).toEqual([]);
    });
  },
);
