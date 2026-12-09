"use strict";

/**
 * Every image the OneUptime chart can run is one air-gap.sh lists (#12862).
 *
 * `air-gap.sh images` (HelmChart/AirGap/install.sh), and `save`, which
 * mirrors what it lists, read the images from `helm template` with the
 * reader's values. The Jobs that render only against a cluster, from what
 * lookup finds there, never show up in that render: the pre-upgrade hook that
 * grows a data volume, and the one-pass Job that applies KEDA's and
 * CloudNativePG's objects once their CRDs are served. Their image was never
 * listed, so inside an air gap the first raise of a disk size left the hook in
 * ImagePullBackOff until `helm upgrade` timed out. They run the chart's kubectl
 * image (templates/_kubectl.tpl), which air-gap.sh now lists from a render of
 * the cleanup CronJobs alone: they run the same image.
 *
 * These hold that, with the real helm and the chart in this repository:
 *   - every place a template writes an image builds it with a helper these
 *     tests know, and the Jobs that render only against a cluster take the
 *     kubectl image;
 *   - air-gap.sh lists the kubectl image whatever the values turn on or off;
 *   - with a stand-in for the image of every key image.overrides reads, and
 *     everything turned on, it lists every stand-in, the kubectl Jobs' among
 *     them, and nothing else but the operators' own images;
 *   - nothing it lists is a floating tag.
 *
 * The chart's tests/image-tags_test.yaml renders the Jobs that need a cluster
 * against a stand-in one, and holds every image to a pinned tag.
 * Tests/Ops/AirGapBundleScript.test.js runs the rest of the script.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const { REPO_ROOT } = require("./Utils/ComposePorts");

const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");
// The chart's partials, a library subchart of their own (#13471).
const PARTIALS = path.join(CHART, "charts", "oneuptime-partials");
const SCRIPT = path.join(REPO_ROOT, "HelmChart", "AirGap", "install.sh");
const VERSION = "18.4.0";

// The image of a key's stand-in: a registry that cannot exist.
function standIn(key) {
  return `registry.invalid/stand-in/${key}:1`;
}

// A tag that moves: latest, or none at all (which pulls latest).
function isFloating(reference) {
  return /:latest$/.test(reference) || /^([^@]*\/)?[^/:@]+$/.test(reference);
}

// --- Where the chart writes an image ------------------------------------------

const IMAGE_LINE = /^\s*(?:-\s+)?(?:image|imageName):\s*(.+)$/;

function templateFiles(dir) {
  return fs
    .readdirSync(dir, { withFileTypes: true })
    .flatMap((entry) => {
      const full = path.join(dir, entry.name);

      if (entry.isDirectory()) {
        return templateFiles(full);
      }

      return /\.(ya?ml|tpl)$/.test(entry.name) ? [full] : [];
    })
    .sort();
}

/*
 * Every line of the chart's own templates and its partials that writes an
 * image: its file, the define it is in (null outside one), and what it
 * writes. Template comments are left out, with their lines kept: the
 * helpers' usage notes show image lines that write nothing.
 */
function imageSites() {
  const sites = [];

  for (const full of [
    ...templateFiles(path.join(CHART, "templates")),
    ...templateFiles(path.join(PARTIALS, "templates")),
  ]) {
    const file = path.relative(CHART, full).split(path.sep).join("/");
    const text = fs
      .readFileSync(full, "utf8")
      .replace(/\{\{-?\s*\/\*[\s\S]*?\*\/\s*-?\}\}/g, (comment) => {
        return comment.replace(/[^\n]/g, "");
      });
    let define = null;

    text.split("\n").forEach((line, index) => {
      const opened = /\{\{-?\s*define\s+"([^"]+)"/.exec(line);

      if (opened) {
        define = opened[1];
      }

      const match = IMAGE_LINE.exec(line);

      if (match) {
        sites.push({
          where: `${file}:${index + 1}`,
          file,
          define,
          value: match[1].trim(),
        });
      }
    });
  }

  return sites;
}

/*
 * How a site builds its image, and the key image.overrides replaces it by:
 *   kubectl    oneuptime.kubectlImage, the chart's kubectl Jobs' image;
 *   oneuptime  oneuptime.image, one of OneUptime's images, by its name (the
 *              key is null where the name comes from the caller);
 *   keyed      oneuptime.imageReference, a datastore's or a tool's image;
 *   cnpg       the CloudNativePG cluster's postgresOperator.cnpg.imageName.
 */
function howBuilt(site) {
  if (
    /^\{\{ include "oneuptime\.kubectlImage" \S+ \| quote \}\}$/.test(
      site.value,
    )
  ) {
    return { how: "kubectl", key: "kubectl" };
  }

  const oneuptime = /^\{\{ include "oneuptime\.image" \(dict (.*)\) \}\}$/.exec(
    site.value,
  );

  if (oneuptime) {
    const imageName = /"ImageName" "([^"]+)"/.exec(oneuptime[1]);
    const serviceName = /"ServiceName" "([^"]+)"/.exec(oneuptime[1]);
    const key = imageName || serviceName;

    return { how: "oneuptime", key: key ? key[1] : null };
  }

  const keyed =
    /^\{\{ include "oneuptime\.imageReference" \(dict "Values" \S+ "Key" "([^"]+)" "Default" .*\| quote \}\}$/.exec(
      site.value,
    );

  if (keyed) {
    return { how: "keyed", key: keyed[1] };
  }

  if (
    site.file === "templates/postgresql-cnpg-cluster.yaml" &&
    /^\{\{ \$cnpg\.imageName \| default "[^"]+" \| quote \}\}$/.test(site.value)
  ) {
    return { how: "cnpg", key: null };
  }

  return { how: "unknown", key: null };
}

/*
 * The Jobs that `helm template` never renders, whatever the values: they
 * render only against a cluster, from what lookup finds there.
 */
const ONLY_AGAINST_A_CLUSTER = [
  // The pre-upgrade hook that grows a data volume: one for each claim lookup
  // finds smaller than its size in the values.
  { file: "templates/storage-grow.yaml", define: null },
  // The one-pass Job that applies KEDA's and CloudNativePG's objects, once
  // lookup finds a cluster that does not serve their CRDs yet.
  {
    file: "charts/oneuptime-partials/templates/_helpers.tpl",
    define: "oneuptime.applyWhenServedJob",
  },
];

/*
 * The helpers that write an image inside the pods of the templates that call
 * them, with a name the caller gives: the services' Deployments, and the
 * wait-for-postgres init container of a runtime pod whose image is older than
 * 18.5.0, whose process exits rather than wait for its datastores (#12920).
 * They render with those Deployments, in the pod's own image.
 */
const HELPERS_OF_RENDERED_PODS = [
  "oneuptime.deployment",
  "oneuptime.postgres.runtimeWaitInitContainer",
];

describe("every place the chart writes an image is one air-gap.sh's list follows", () => {
  const sites = imageSites();

  test("each builds its image with a helper image.overrides reaches, or is the CloudNativePG cluster's", () => {
    expect(sites.length).toBeGreaterThan(20);
    expect(
      sites
        .filter((site) => {
          return howBuilt(site).how === "unknown";
        })
        .map((site) => {
          return `${site.where}: ${site.value}`;
        }),
    ).toEqual([]);
  });

  test("the Jobs that render only against a cluster take the kubectl image, which air-gap.sh lists from the cleanup CronJobs", () => {
    for (const job of [
      ...ONLY_AGAINST_A_CLUSTER,
      { file: "templates/cleanup-cron-job.yaml", define: null },
    ]) {
      const own = sites.filter((site) => {
        return site.file === job.file && site.define === job.define;
      });

      expect({ job, sites: own.length > 0 }).toEqual({ job, sites: true });
      expect(
        own
          .filter((site) => {
            return howBuilt(site).how !== "kubectl";
          })
          .map((site) => {
            return site.where;
          }),
      ).toEqual([]);
    }

    // air-gap.sh renders exactly that template, alone, with the CronJobs on.
    const script = fs.readFileSync(SCRIPT, "utf8");
    expect(script).toContain(
      '--show-only templates/cleanup-cron-job.yaml)" ||',
    );
    expect(script).toContain("--set cronJobs.cleanup.enabled=true \\");
  });

  test("no helper writes an image but those the services' Deployments render and the one-pass Job", () => {
    const helpers = new Set(
      sites
        .filter((site) => {
          return site.file.endsWith(".tpl");
        })
        .map((site) => {
          return site.define;
        }),
    );

    expect([...helpers].sort()).toEqual(
      [
        ...HELPERS_OF_RENDERED_PODS,
        ...ONLY_AGAINST_A_CLUSTER.filter((job) => {
          return job.define;
        }).map((job) => {
          return job.define;
        }),
      ].sort(),
    );
  });
});

// --- air-gap.sh, with the real helm ---------------------------------------------

const HELM = spawnSync("helm", ["version", "--short"], { encoding: "utf8" });
const HELM_MISSING = Boolean(HELM.error) || HELM.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "air-gap.sh's list of the chart's images was not checked: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

const scratchDirs = [];

afterAll(() => {
  for (const dir of scratchDirs) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

function valuesFile(values) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "air-gap-images-"));
  scratchDirs.push(dir);
  const file = path.join(dir, "values.json");
  fs.writeFileSync(file, JSON.stringify(values));
  return file;
}

// What `air-gap.sh images` lists for this chart, at VERSION, with these values.
function airGapImages(values, extraArgs = []) {
  const result = spawnSync(
    "bash",
    [
      SCRIPT,
      "images",
      "--version",
      VERSION,
      "--chart",
      CHART,
      "--values",
      valuesFile(values),
      ...extraArgs,
    ],
    { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  );

  expect({
    status: result.status,
    error: result.status === 0 ? "" : result.stderr,
  }).toEqual({ status: 0, error: "" });

  return result.stdout.split("\n").filter((line) => {
    return line !== "";
  });
}

/*
 * The images the chart's own templates and its operators' subcharts render,
 * with these values: by `# Source:`, as `helm template` writes them.
 */
function renderedImages(values) {
  const result = spawnSync(
    "helm",
    [
      "template",
      "oneuptime",
      CHART,
      "--namespace",
      "oneuptime",
      "--set",
      `image.tag=${VERSION}`,
      "--values",
      valuesFile(values),
    ],
    { encoding: "utf8", maxBuffer: 128 * 1024 * 1024 },
  );

  expect({
    status: result.status,
    error: result.status === 0 ? "" : result.stderr,
  }).toEqual({ status: 0, error: "" });

  const own = new Set();
  const operators = new Set();

  for (const text of result.stdout.split(/^---$/m)) {
    const source = (/^# Source: oneuptime\/(\S+)/m.exec(text) || [])[1];

    if (!source) {
      continue;
    }

    for (const line of text.split("\n")) {
      const match = IMAGE_LINE.exec(line);

      if (match) {
        const reference = match[1].trim().replace(/["']/g, "");
        (source.startsWith("charts/") ? operators : own).add(reference);
      }
    }
  }

  return { own, operators };
}

// Everything the chart can run, but the cleanup CronJobs, the moves and Argo CD's Jobs.
const EVERYTHING = {
  worker: { enabled: true, keda: { enabled: true } },
  telemetryWriter: { enabled: true },
  ingest: { enabled: true },
  home: { enabled: true },
  testServer: { enabled: true },
  pgbouncer: { enabled: true },
  clamav: { enabled: true },
  sipVoiceGateway: { enabled: true },
  vllm: { enabled: true },
  keda: { enabled: true },
  cronJobs: { cleanup: { enabled: false }, e2e: { enabled: true } },
  encryptionSecretRotation: {
    runJob: true,
    previousSecret: { existingSecret: { name: "previous-encryption" } },
  },
};

// The same on the operators: CloudNativePG, Altinity's ClickHouse operator and its Keeper.
const EVERYTHING_ON_THE_OPERATORS = {
  ...EVERYTHING,
  highAvailability: true,
  postgresOperator: { cnpg: { enabled: true } },
  clickhouseOperator: { altinity: { enabled: true } },
};

// The keys values.yaml documents for image.overrides.
function documentedKeys() {
  const values = fs.readFileSync(path.join(CHART, "values.yaml"), "utf8");
  const list =
    /## Image references that replace the ones this chart builds, by image:\n([\s\S]*?)\. Each is/.exec(
      values,
    );

  expect(list).not.toBeNull();

  return list[1]
    .replace(/##/g, " ")
    .split(",")
    .map((key) => {
      return key.trim();
    });
}

describeWithHelm("air-gap.sh lists every image the chart can run", () => {
  const runner = `docker.io/oneuptime/runner:${VERSION}`;

  test("lists the kubectl Jobs' image, the release's Runner, with the cleanup CronJobs off as they are by default", () => {
    const listed = airGapImages({});

    expect(listed).toContain(runner);
    expect(
      listed.filter((reference) => {
        return /kubectl/.test(reference);
      }),
    ).toEqual([]);
  });

  test("lists it with the global Runner and the scheduled doctor off too, where nothing else runs that image", () => {
    // The scheduled doctor's CronJob runs the Runner image too (#12820).
    const values = {
      globalRunner: { enabled: false },
      doctor: { schedule: { enabled: false } },
    };

    expect([...renderedImages(values).own]).not.toContain(runner);
    expect(airGapImages(values)).toContain(runner);
  });

  test("lists the Enterprise Edition's Runner for an enterprise bundle", () => {
    expect(
      airGapImages({ globalRunner: { enabled: false } }, [
        "--edition",
        "enterprise",
      ]),
    ).toContain(`docker.io/oneuptime/runner:enterprise-${VERSION}`);
  });

  test("lists image.overrides.kubectl where it replaces that image", () => {
    const kubectl = "registry.example.com/tools/kubectl:v1.36.7";
    const listed = airGapImages({
      globalRunner: { enabled: false },
      doctor: { schedule: { enabled: false } },
      image: { overrides: { kubectl } },
    });

    expect(listed).toContain(kubectl);
    expect(listed).not.toContain(runner);
  });

  test("with a stand-in for every key's image and everything on, lists every stand-in and nothing else but the operators' images", () => {
    const keys = new Set(documentedKeys());

    for (const site of imageSites()) {
      const { key } = howBuilt(site);

      if (key) {
        keys.add(key);
      }
    }

    // OneUptime's images named by their callers: the services' Deployments.
    for (const values of [EVERYTHING, EVERYTHING_ON_THE_OPERATORS]) {
      for (const reference of renderedImages(values).own) {
        const name = /^docker\.io\/oneuptime\/([a-z-]+):/.exec(reference);

        if (name) {
          keys.add(name[1]);
        }
      }
    }

    expect([...keys]).toEqual(expect.arrayContaining(["kubectl", "runner"]));

    const overrides = {};

    for (const key of keys) {
      overrides[key] = standIn(key);
    }

    const cnpgImage = standIn("cloudnative-pg-postgresql");
    const listedAnywhere = new Set();

    for (const profile of [EVERYTHING, EVERYTHING_ON_THE_OPERATORS]) {
      const values = {
        ...profile,
        image: { overrides },
        postgresOperator: {
          cnpg: {
            ...((profile.postgresOperator || {}).cnpg || {}),
            imageName: cnpgImage,
          },
        },
      };
      const listed = airGapImages(values);
      const operators = [...renderedImages(values).operators].sort();

      // The kubectl Jobs' image, which no render of these values shows.
      expect([...renderedImages(values).own]).not.toContain(standIn("kubectl"));
      expect(listed).toContain(standIn("kubectl"));
      // Nothing escapes the keys: what is not a stand-in is an operator's.
      expect(
        listed.filter((reference) => {
          return !reference.startsWith("registry.invalid/stand-in/");
        }),
      ).toEqual(operators);

      for (const reference of listed) {
        listedAnywhere.add(reference);
      }
    }

    expect(
      [...keys, "cloudnative-pg-postgresql"]
        .map(standIn)
        .filter((reference) => {
          return !listedAnywhere.has(reference);
        }),
    ).toEqual([]);
  });

  test("nothing it lists is a floating tag, with the chart's defaults or with everything on", () => {
    const profiles = [
      {},
      { ...EVERYTHING, cronJobs: { cleanup: { enabled: true } } },
      EVERYTHING_ON_THE_OPERATORS,
      {
        ...EVERYTHING_ON_THE_OPERATORS,
        postgresOperator: {
          cnpg: {
            enabled: true,
            migrateFrom: "standalone",
            migrateStep: "cutover",
          },
        },
        clickhouseOperator: {
          altinity: {
            enabled: true,
            migrateFrom: "standalone",
            migrateStep: "cutover",
          },
        },
      },
      { ...EVERYTHING, gitops: "argocd" },
    ];

    for (const values of profiles) {
      const listed = airGapImages(values);

      expect(listed.length).toBeGreaterThan(5);
      expect(listed.filter(isFloating)).toEqual([]);
    }
  });

  test("the Altinity operator's CRD hook is listed with the operator, at the tag values.yaml pins", () => {
    const pinned = yaml.load(
      fs.readFileSync(path.join(CHART, "values.yaml"), "utf8"),
    )["altinity-clickhouse-operator"].crdHook.image;

    expect(isFloating(`${pinned.repository}:${pinned.tag}`)).toBe(false);
    expect(airGapImages(EVERYTHING_ON_THE_OPERATORS)).toContain(
      `${pinned.repository}:${pinned.tag}`,
    );
  });

  test("lists sip-voice-gateway, clamav, and clickhouse images for a sovereign air-gapped profile with cold tiering and ClamAV private mirror", () => {
    const listed = airGapImages({
      sipVoiceGateway: { enabled: true },
      clamav: {
        enabled: true,
        privateMirror: "https://clamav-mirror.internal.gov",
      },
      clickhouse: {
        tieredStorage: {
          enabled: true,
          type: "s3",
          s3: {
            endpoint: "https://ceph-rgw.internal.local/clickhouse/",
            useEnvironmentCredentials: false,
            existingSecret: { name: "clickhouse-s3-creds" },
          },
        },
      },
      ssl: {
        trustedCaBundle: {
          existingConfigMap: "internal-root-ca",
        },
      },
      enterpriseLicense: {
        offlineToken: {
          existingSecret: { name: "offline-license-secret" },
        },
      },
    });

    expect(
      listed.some((ref) => {
        return ref.startsWith("oneuptime/sip-voice-gateway:");
      }),
    ).toBe(true);
    expect(listed).toContain("clamav/clamav:1.4");
    expect(
      listed.some((ref) => {
        return ref.startsWith("clickhouse/clickhouse-server:");
      }),
    ).toBe(true);
    expect(listed.filter(isFloating)).toEqual([]);
  });
});

// --- What the kubectl Jobs' image has to carry -----------------------------------

describe("the kubectl Jobs' image, the release's Runner, runs their scripts", () => {
  const dockerfile = fs.readFileSync(
    path.join(REPO_ROOT, "packages", "Runner", "Dockerfile.tpl"),
    "utf8",
  );
  const stages = dockerfile.split(/^FROM /m).slice(1);

  test("the stage the shipped image is built from installs bash and kubectl, and the image runs as node", () => {
    const base = stages.find((stage) => {
      return / AS base$/.test(stage.split("\n")[0]);
    });
    const shipped = stages[stages.length - 1];

    expect(base).toMatch(
      /apt-get install -y --no-install-recommends \\\n\s+bash /,
    );
    expect(base).toContain(
      "install -o root -g root -m 0755 /tmp/kubectl /usr/local/bin/kubectl",
    );
    expect(shipped.split("\n")[0].trim()).toBe("base");
    expect(shipped).toMatch(/^USER node$/m);
  });

  test("each kubectl Job runs its script with bash, as the Runner's node user under a platform preset", () => {
    const kubectlSites = imageSites().filter((site) => {
      return howBuilt(site).how === "kubectl";
    });

    expect(kubectlSites.length).toBeGreaterThanOrEqual(7);

    for (const site of kubectlSites) {
      const lines = fs
        .readFileSync(path.join(CHART, site.file), "utf8")
        .split("\n");
      const after = lines.slice(Number(site.where.split(":").pop()));
      const command = after.findIndex((line) => {
        return /^\s*command:\s*$/.test(line);
      });

      expect({ site: site.where, shell: after[command + 1].trim() }).toEqual({
        site: site.where,
        shell: "- /bin/bash",
      });
    }

    // The user oneuptime.securityContext.users gives the kubectl Jobs.
    const kubectlUser = /\nkubectl:\n((?: {2}.*\n)+)/.exec(
      fs.readFileSync(
        path.join(PARTIALS, "templates", "_security-context.tpl"),
        "utf8",
      ),
    );

    expect(kubectlUser).not.toBeNull();
    expect(yaml.load(kubectlUser[1])).toEqual({
      runAsUser: 1000,
      runAsGroup: 1000,
      fsGroup: 1000,
    });
  });
});
