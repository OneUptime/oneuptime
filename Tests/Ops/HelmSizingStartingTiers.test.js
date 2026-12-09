"use strict";

/**
 * Both sizing pages give the same starting tiers, and each tier is what the
 * chart's scale profiles run (#12917).
 *
 * The product docs' Sizing & Capacity Planning page gave Small, Medium and
 * Large tiers of its own - ClickHouse on 200 GB, 1-3 TB and 5-15 TB - that
 * named no scale profile, while the profiles give ClickHouse 50Gi, 200Gi,
 * 1Ti and 4Ti: a cluster sized from the page got volumes no profile makes,
 * and no word of which profile to set. Both pages (the product's, and the
 * chart's docs/sizing.md) now hold one table, by the telemetry a day and the
 * days it is kept, and this holds each of its rows to the chart:
 *
 *   - its profile is one the chart has, and each profile has a row with the
 *     ClickHouse volume it gives;
 *   - a volume marked "the profile's" is the one the profile gives a new
 *     install (templates/_scale-profiles.tpl, read with
 *     Scripts/Install/HelmScaleProfiles.js), and one to set is bigger;
 *   - the ClickHouse volume, on each of the profile's shards from large up,
 *     holds the row's telemetry for its days by the pages' formula and the
 *     chart's numbers (oneuptime.scale.telemetryStorage), and one to set is
 *     not more than half again what that needs;
 *   - the requests are what `helm template` renders for the profile: each
 *     Deployment and StatefulSet at its replicas, or its autoscaler's least;
 *   - the Docker Compose files are there: the scale overlay where the
 *     profile runs the telemetry writer and the critical workers apart, as
 *     the overlay's tiers do, and none where it splits off telemetry intake
 *     as well, which one server does not;
 *   - and the two pages' tables are the same, each page links to the other,
 *     and neither says old telemetry cannot go to object storage: the chart
 *     moves it to a bucket (cold tiering, docs/databases.md).
 *
 * scale: auto chooses medium from oneuptime.scale.autoThresholds, so this
 * also holds those thresholds to what medium's pods request. And the chart's
 * README gives each profile a footprint, the cluster it is meant for: it
 * gave large 128 GiB of memory while large's pods request 147 GiB, so this
 * holds each footprint to the profile's requests as well.
 */

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const { REPO_ROOT } = require("./Utils/ComposePorts");
const {
  PROFILE_NAMES,
  readScaleProfiles,
  quantityBytes,
  quantityMillicores,
  clickhouseBytesFor,
} = require("../../Scripts/Install/HelmScaleProfiles");

const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");
const CHART_PAGE = path.join(CHART, "docs", "sizing.md");
const PRODUCT_PAGE = path.join(
  REPO_ROOT,
  "packages",
  "App",
  "FeatureSet",
  "Docs",
  "Content",
  "en",
  "installation",
  "sizing.md",
);
const CHART_PAGE_URL =
  "https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/sizing.md";
const PRODUCT_PAGE_URL = "https://oneuptime.com/docs/installation/sizing";
const COLD_TIERING_URL =
  "https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering";

const COLUMNS = [
  "Telemetry a day, before compression",
  "Kept for",
  "`scale`",
  "ClickHouse volume",
  "PostgreSQL volume",
  "Pods request, at least",
  "Docker Compose",
];
const GIB = Math.pow(1024, 3);

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "Starting tiers' requests unchecked: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

const cells = (line) => {
  return line
    .trim()
    .replace(/^\|/, "")
    .replace(/\|$/, "")
    .split("|")
    .map((cell) => {
      return cell.trim();
    });
};

// A page's table of starting tiers, by the cells of each line, header first.
const tableOf = (file) => {
  const lines = fs.readFileSync(file, "utf8").split("\n");
  const at = lines.findIndex((line) => {
    return line.startsWith(`| ${COLUMNS[0]} |`);
  });

  if (at < 0) {
    return [];
  }

  const table = [cells(lines[at])];

  for (const line of lines.slice(at + 2)) {
    if (!line.startsWith("|")) {
      break;
    }

    table.push(cells(line));
  }

  return table;
};

const CHART_TABLE = tableOf(CHART_PAGE);
const ROWS = CHART_TABLE.slice(1);

// A cell as the pattern reads it, failing with the cell when it does not.
const read = (pattern, cell, what) => {
  const match = pattern.exec(cell);

  expect({ what: what, cell: cell, read: Boolean(match) }).toEqual({
    what: what,
    cell: cell,
    read: true,
  });

  return match;
};

const tierOf = (row) => {
  const clickhouse = read(
    /^(\d+(?:Gi|Ti))(?: on each of (\d+) shards)?(, the profile's)?$/,
    row[3],
    "ClickHouse volume",
  );
  const postgres = read(
    /^(\d+(?:Gi|Ti))(, the profile's)?$/,
    row[4],
    "PostgreSQL volume",
  );
  const requests = read(/^(\d+\.\d) CPUs, (\d+\.\d) GiB$/, row[5], "requests");

  return {
    gbPerDay: Number(read(/^Up to (\d+) GB$/, row[0], "telemetry")[1]),
    daysKept: Number(read(/^(\d+) days$/, row[1], "days kept")[1]),
    profile: read(/^`([a-z]+)`$/, row[2], "profile")[1],
    clickhouse: {
      size: clickhouse[1],
      shards: clickhouse[2] ? Number(clickhouse[2]) : 1,
      profiles: Boolean(clickhouse[3]),
    },
    postgres: { size: postgres[1], profiles: Boolean(postgres[2]) },
    requests: { cpu: requests[1], memory: requests[2] },
    compose:
      row[6] === "None"
        ? []
        : row[6].split(" and ").map((file) => {
            return read(/^`([^`]+)`$/, file, "Compose file")[1];
          }),
  };
};

describe("the starting tiers", () => {
  const { profiles, telemetryStorage } = readScaleProfiles();

  test("are one table, the same on the chart's sizing page and the product's", () => {
    expect(CHART_TABLE[0]).toEqual(COLUMNS);
    expect(ROWS.length).toBeGreaterThan(0);
    expect(tableOf(PRODUCT_PAGE)).toEqual(CHART_TABLE);
  });

  test("give each profile a row with the ClickHouse volume it gives", () => {
    const own = ROWS.map(tierOf)
      .filter((tier) => {
        return tier.clickhouse.profiles;
      })
      .map((tier) => {
        return tier.profile;
      });

    expect(own).toEqual(PROFILE_NAMES);
  });

  test.each(ROWS.map((row) => [row.join(" | "), row]))(
    "%s: the profile's volumes, room for the telemetry, and the Compose files",
    (_name, row) => {
      const tier = tierOf(row);
      const profile = profiles[tier.profile];

      expect({ profile: tier.profile, known: Boolean(profile) }).toEqual({
        profile: tier.profile,
        known: true,
      });

      // A volume the profile gives, or a bigger one to set.
      const own = profile.persistence;

      if (tier.clickhouse.profiles) {
        expect(tier.clickhouse.size).toBe(own.clickhouse);
      } else {
        expect(quantityBytes(tier.clickhouse.size)).toBeGreaterThan(
          quantityBytes(own.clickhouse),
        );
      }

      if (tier.postgres.profiles) {
        expect(tier.postgres.size).toBe(own.postgresql);
      } else {
        expect(quantityBytes(tier.postgres.size)).toBeGreaterThan(
          quantityBytes(own.postgresql),
        );
      }

      // Spread over the profile's shards, which the operator runs from large up.
      const shards = profile.operators.altinityShards;

      expect(tier.clickhouse.shards).toBe(shards);

      // Room for the telemetry, and, for a size to set, not much more.
      const needs = clickhouseBytesFor(
        tier.gbPerDay,
        tier.daysKept,
        telemetryStorage,
      );
      const holds = quantityBytes(tier.clickhouse.size) * shards;

      expect(holds).toBeGreaterThanOrEqual(needs);

      if (!tier.clickhouse.profiles) {
        expect(holds).toBeLessThanOrEqual(needs * 1.5);
      }

      // Docker Compose: one server, with the scale overlay where the profile
      // runs the telemetry writer and the critical workers in containers of
      // their own, as the overlay's tiers do, and nothing past that.
      const compose = profile.ingestEnabled
        ? []
        : profile.telemetryWriterEnabled
          ? ["docker-compose.yml", "docker-compose.scale.yml"]
          : ["docker-compose.yml"];

      expect(tier.compose).toEqual(compose);

      for (const file of tier.compose) {
        expect({
          file: file,
          there: fs.existsSync(path.join(REPO_ROOT, file)),
        }).toEqual({
          file: file,
          there: true,
        });
      }
    },
  );

  test("each page links to the other, and neither says old telemetry cannot go to object storage", () => {
    const chartPage = fs.readFileSync(CHART_PAGE, "utf8");
    const productPage = fs.readFileSync(PRODUCT_PAGE, "utf8");

    expect(chartPage).toContain(`(${PRODUCT_PAGE_URL})`);
    expect(productPage).toContain(`(${CHART_PAGE_URL})`);
    expect(productPage).toContain(`(${COLD_TIERING_URL})`);

    for (const page of [chartPage, productPage]) {
      expect(page).not.toMatch(
        /(?:not|never|cannot)\W+(?:\w+\W+){0,3}(?:move|archive)[^.]*object storage/i,
      );
    }
  });
});

const rendered = {};

/*
 * What a profile's pods request at their fewest, as helm template renders the
 * chart with it: each Deployment and StatefulSet at its replicas, or, where
 * an autoscaler sets them, its least. In CPUs and GiB, and whether it runs
 * the queue Valkey. `sets`: more --set values, such as
 * valkey.queue.enabled=false.
 */
const requestsOf = (scale, sets) => {
  const key = [scale].concat(sets || []).join(" ");

  if (rendered[key]) {
    return rendered[key];
  }

  const result = spawnSync(
    "helm",
    [
      "template",
      "ou",
      CHART,
      "--namespace",
      "oneuptime",
      "--set",
      `scale=${scale}`,
    ].concat(
      (sets || []).flatMap((set) => {
        return ["--set", set];
      }),
    ),
    { encoding: "utf8", maxBuffer: 256 * 1024 * 1024 },
  );

  if (result.status !== 0) {
    throw new Error(`helm template failed: ${result.stderr}`);
  }

  const objects = yaml.loadAll(result.stdout).filter(Boolean);
  const least = {};
  let cpu = 0;
  let memory = 0;

  for (const object of objects) {
    if (object.kind === "HorizontalPodAutoscaler") {
      least[object.spec.scaleTargetRef.name] = object.spec.minReplicas;
    }
  }

  for (const object of objects) {
    if (object.kind !== "Deployment" && object.kind !== "StatefulSet") {
      continue;
    }

    const pods =
      object.spec.replicas !== undefined
        ? object.spec.replicas
        : least[object.metadata.name];

    expect({ workload: object.metadata.name, pods: typeof pods }).toEqual({
      workload: object.metadata.name,
      pods: "number",
    });

    for (const container of object.spec.template.spec.containers) {
      const requests = (container.resources || {}).requests || {};

      cpu += pods * (requests.cpu ? quantityMillicores(requests.cpu) : 0);
      memory += pods * (requests.memory ? quantityBytes(requests.memory) : 0);
    }
  }

  rendered[key] = {
    cpu: cpu / 1000,
    memory: memory / GIB,
    queueValkey: objects.some((object) => {
      return (
        object.kind === "StatefulSet" &&
        object.metadata.name === "ou-valkey-queue"
      );
    }),
  };

  return rendered[key];
};

/*
 * A page's paragraph that begins with `opening`, its lines joined, as the
 * chart's page wraps them and the product's does not.
 */
const paragraphOf = (file, opening) => {
  return fs
    .readFileSync(file, "utf8")
    .split(/\n\s*\n/)
    .map((paragraph) => {
      return paragraph.trim().replace(/\s*\n\s*/g, " ");
    })
    .find((paragraph) => {
      return paragraph.startsWith(opening);
    });
};

// The paragraph under the table on the requests of an install without the queue Valkey.
const WITHOUT_QUEUE_VALKEY = "These are a new install's requests";

describeWithHelm("the starting tiers' requests", () => {
  const named = Array.from(
    new Set(
      ROWS.map((row) => {
        return row[2].replace(/`/g, "");
      }),
    ),
  );

  test.each(named)("are what helm template renders for %s", (scale) => {
    const requests = requestsOf(scale);

    for (const row of ROWS.filter((each) => {
      return each[2] === `\`${scale}\``;
    })) {
      expect({ row: row.join(" | "), requests: tierOf(row).requests }).toEqual({
        row: row.join(" | "),
        requests: {
          cpu: requests.cpu.toFixed(1),
          memory: requests.memory.toFixed(1),
        },
      });
    }
  });

  test("leave room under what scale: auto needs of a cluster to choose medium", () => {
    const { autoThresholds } = readScaleProfiles();
    const requests = requestsOf("medium");

    expect(requests.cpu * 1000).toBeLessThan(
      quantityMillicores(autoThresholds.medium.cpu),
    );
    expect(requests.memory * GIB).toBeLessThan(
      quantityBytes(autoThresholds.medium.memory),
    );
  });

  /*
   * #13077: helm template renders a new install, which gets the queue Valkey
   * from medium up, and helm upgrade to the profile adds none to an install
   * that runs without one (oneuptime.valkeyQueue): on large and petabyte a
   * whole pod of 16 or 32 GiB. The paragraph under the table says so, with
   * what such an install requests, rendered with valkey.queue.enabled=false.
   */
  test("say they are a new install's, and what an install without the queue Valkey requests", () => {
    const chartParagraph = paragraphOf(CHART_PAGE, WITHOUT_QUEUE_VALKEY);
    const productParagraph = paragraphOf(PRODUCT_PAGE, WITHOUT_QUEUE_VALKEY);

    expect({ chart: Boolean(chartParagraph) }).toEqual({ chart: true });
    expect(productParagraph).toBe(chartParagraph);

    const given = {};
    const figure = /(\d+\.\d) CPUs, (\d+\.\d) GiB on `([a-z]+)`/g;
    let match = figure.exec(chartParagraph);

    while (match) {
      given[match[3]] = { cpu: match[1], memory: match[2] };
      match = figure.exec(chartParagraph);
    }

    const expected = {};

    for (const scale of PROFILE_NAMES) {
      if (requestsOf(scale).queueValkey) {
        const without = requestsOf(scale, ["valkey.queue.enabled=false"]);

        expect({ scale: scale, queueValkey: without.queueValkey }).toEqual({
          scale: scale,
          queueValkey: false,
        });
        expected[scale] = {
          cpu: without.cpu.toFixed(1),
          memory: without.memory.toFixed(1),
        };
      }
    }

    expect(Object.keys(expected).length).toBeGreaterThan(0);
    expect(given).toEqual(expected);
  }, 240000);

  test.each(PROFILE_NAMES)(
    "fit in the footprint the chart's README gives %s",
    (scale) => {
      const row = fs
        .readFileSync(path.join(CHART, "README.md"), "utf8")
        .split("\n")
        .find((line) => {
          return line.startsWith(`| \`${scale}\` |`);
        });
      // "~4-6 vCPU / 8-12 GiB RAM" or "~16+ vCPU / 32+ GiB RAM": the least.
      const footprint = read(
        /^~(\d+)(?:-\d+|\+) vCPU \/ (\d+)(?:-\d+|\+) GiB RAM$/,
        row ? cells(row)[1] : "",
        `${scale}'s footprint`,
      );
      const requests = requestsOf(scale);

      expect(requests.cpu).toBeLessThanOrEqual(Number(footprint[1]));
      expect(requests.memory).toBeLessThanOrEqual(Number(footprint[2]));
    },
  );
});
