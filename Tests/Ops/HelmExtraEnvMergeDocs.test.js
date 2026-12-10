"use strict";

/**
 * The chart's configuration guide says what a service's own extraEnv,
 * extraVolumes and extraVolumeMounts do with the chart-wide lists (#13232).
 *
 * The chart merges them (oneuptime.mergeExtraEnv in templates/_helpers.tpl,
 * held by tests/extra-env-volumes-precedence_test.yaml): the entries of both
 * are kept, and the service's entry of the same name - the same mountPath,
 * for a mount - replaces the chart-wide one. The guide said each service's
 * list "Replaces the chart-wide list", "the two are not merged": an admin
 * who trusted it set a service's list to keep a chart-wide entry off one
 * pod, and the chart kept it there, without a word. This fails when the
 * guide's section says a service's list replaces the chart-wide one again,
 * or stops saying that they are merged and how.
 */

const fs = require("fs");
const path = require("path");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const CHART = "HelmChart/Public/oneuptime";
const GUIDE = `${CHART}/docs/configuration.md`;
const HEADING = "## Extra environment variables and volumes";
const RULE = "tests/extra-env-volumes-precedence_test.yaml";

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

// The text between the section's heading and the next "## " heading.
function section() {
  const lines = read(GUIDE).split("\n");
  const start = lines.indexOf(HEADING);

  expect({ heading: HEADING, found: start !== -1 }).toEqual({
    heading: HEADING,
    found: true,
  });

  const rest = lines.slice(start + 1);
  const end = rest.findIndex((line) => {
    return line.startsWith("## ");
  });

  return (end === -1 ? rest : rest.slice(0, end)).join("\n");
}

// The table row of one parameter, such as `<service>.extraEnv`.
function row(text, parameter) {
  const found = text.split("\n").find((line) => {
    return line.startsWith(`| \`${parameter}\``);
  });

  expect({ parameter, found: Boolean(found) }).toEqual({
    parameter,
    found: true,
  });

  return found;
}

describe("the configuration guide says a service's extra lists are merged with the chart-wide ones (#13232)", () => {
  test("the chart merges them: its helper and its own test say so", () => {
    expect(
      read(`${CHART}/charts/oneuptime-partials/templates/_helpers.tpl`),
    ).toContain(
      "Merge chart-wide and per-service extraEnv / extraVolumes / extraVolumeMounts.",
    );
    expect(read(`${CHART}/${RULE}`)).toContain(
      "# A service's list is MERGED with the chart-wide one",
    );
    expect(read(`${CHART}/values.yaml`)).toContain(
      "# A service that sets its own extraEnv / extraVolumes / extraVolumeMounts is\n# MERGED with the chart-wide list",
    );
  });

  test("each service's row says its entries are added, and which one replaces a chart-wide entry", () => {
    const text = section();

    expect(row(text, "<service>.extraEnv")).toContain(
      "added to the chart-wide list. One of the same `name` replaces the chart-wide entry.",
    );
    expect(row(text, "<service>.extraVolumes")).toContain(
      "added to the chart-wide list. One of the same `name` replaces the chart-wide entry.",
    );
    expect(row(text, "<service>.extraVolumeMounts")).toContain(
      "added to the chart-wide list. One at the same `mountPath` replaces the chart-wide entry.",
    );
  });

  test("the section says they are merged, that a service cannot drop a chart-wide entry, and names the chart's test as the rule", () => {
    const text = section().replace(/\s+/g, " ");

    expect(text).toContain(
      "A service's list is **merged** with the chart-wide one: the entries of both are kept.",
    );
    expect(text).toContain(
      "A service cannot drop a chart-wide entry, only replace it by name",
    );
    expect(text).toContain(RULE);
    expect(text).not.toMatch(/Replaces the chart-wide list/i);
    expect(text).not.toMatch(/not merged/i);
  });
});
