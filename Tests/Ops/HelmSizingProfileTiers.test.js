"use strict";

/**
 * The chart's sizing page says which services each `scale` profile runs in
 * pods of their own, as the chart renders them.
 *
 * HelmChart/Public/oneuptime/docs/sizing.md opens with a table of the
 * profiles, and three of its rows say whether a profile gives a tier its own
 * pods: the background jobs (`worker`), ClickHouse's writes
 * (`telemetryWriter`) and telemetry intake (`ingest`). The page said `small`
 * runs a telemetry writer, while the profile turns it off
 * (oneuptime.scale.config's telemetryWriterEnabled: false, #12141): an
 * operator sizing a cluster from the page made room for pods the chart never
 * starts. Nothing read the page.
 *
 * This renders the chart with each profile and holds each of those rows to
 * it: "yes" where the profile renders the tier's Deployment, "no" where it
 * renders none.
 */

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const { REPO_ROOT } = require("./Utils/ComposePorts");

const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");
const SIZING_PAGE = path.join(CHART, "docs", "sizing.md");
const RELEASE = "oneuptime";

// Each row of the page's table about a tier, by its setting, and the Deployment that tier runs.
const TIERS = [
  { setting: "worker", deployment: `${RELEASE}-worker` },
  {
    setting: "criticalWorker",
    deployment: `${RELEASE}-critical-worker`,
  },
  { setting: "telemetryWriter", deployment: `${RELEASE}-telemetry-writer` },
  { setting: "ingest", deployment: `${RELEASE}-ingest` },
];

const HELM = spawnSync("helm", ["version", "--short"], { encoding: "utf8" });
const HELM_MISSING = Boolean(HELM.error) || HELM.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "The sizing page's profiles were not rendered: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

// The cells of a markdown table row, without the outer pipes.
function cells(line) {
  return line
    .trim()
    .replace(/^\|/, "")
    .replace(/\|$/, "")
    .split("|")
    .map((cell) => {
      return cell.trim();
    });
}

// The page's table of profiles: its profiles, in column order, and its rows by their first cell.
function profileTable() {
  const lines = fs.readFileSync(SIZING_PAGE, "utf8").split("\n");
  const headerAt = lines.findIndex((line) => {
    return /^\|\s*\|\s*`small`/.test(line);
  });

  expect(headerAt).toBeGreaterThanOrEqual(0);

  const profiles = cells(lines[headerAt])
    .slice(1)
    .map((cell) => {
      return cell.replace(/`/g, "");
    });
  const rows = new Map();

  for (const line of lines.slice(headerAt + 2)) {
    if (!line.startsWith("|")) {
      break;
    }

    const [label, ...values] = cells(line);
    rows.set(label, values);
  }

  return { profiles, rows };
}

// The names of the Deployments the chart renders with this profile.
function deploymentsWith(scale) {
  const result = spawnSync(
    "helm",
    [
      "template",
      RELEASE,
      CHART,
      "--namespace",
      RELEASE,
      "--set",
      `scale=${scale}`,
    ],
    { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  );

  expect({
    status: result.status,
    error: result.status === 0 ? "" : result.stderr,
  }).toEqual({ status: 0, error: "" });

  return yaml
    .loadAll(result.stdout)
    .filter((document) => {
      return document && document.kind === "Deployment";
    })
    .map((document) => {
      return document.metadata.name;
    });
}

describeWithHelm("docs/sizing.md's profiles", () => {
  const { profiles, rows } = profileTable();

  test("the table has a column for each profile the chart takes", () => {
    expect(profiles).toEqual(["small", "medium", "large", "petabyte"]);
  });

  test.each(TIERS)(
    "its row for `$setting` says, for each profile, whether the chart runs $deployment",
    ({ setting, deployment }) => {
      const label = Array.from(rows.keys()).find((candidate) => {
        return candidate.endsWith(`(\`${setting}\`)`);
      });

      expect(label).toBeDefined();

      const said = Object.fromEntries(
        profiles.map((profile, index) => {
          return [profile, rows.get(label)[index]];
        }),
      );
      const rendered = Object.fromEntries(
        profiles.map((profile) => {
          return [
            profile,
            deploymentsWith(profile).includes(deployment) ? "yes" : "no",
          ];
        }),
      );

      expect(said).toEqual(rendered);
    },
  );
});
