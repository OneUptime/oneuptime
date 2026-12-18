"use strict";

/**
 * OneUptime Health > Capacity > Plan (#12915) says which scale profile fits
 * what a server measured, and prints the change to it: a helm upgrade, or
 * config.env lines and npm start. It runs in the server and the browser,
 * where neither the chart nor the sizing pages are, so the few figures of the
 * profiles it needs are its own (packages/Common/Types/Capacity/
 * ScaleProfiles.ts). This holds them, and what it prints
 * (CapacityPlanChange.ts), to the chart, to both sizing pages and to Compose:
 *
 *   - its profiles are the chart's, in the chart's order, each with the
 *     ClickHouse volume and shards it gives a new install
 *     (Scripts/Install/HelmScaleProfiles.js), and so are the figures a day of
 *     telemetry is turned into disk with;
 *   - each profile is the starting tier for the largest "Up to" of its rows
 *     on both sizing pages, and runs on Docker Compose as its rows say;
 *   - the tiers it runs on Docker Compose are the scale overlay's, each with
 *     the replicas the overlay gives it, and its lines hand each its work as
 *     npm start reads the settings (Scripts/Install/ScaleTiers.js);
 *   - the helm upgrade it prints takes only options `helm upgrade` has, and
 *     what it sets renders with `helm template`: the profile runs, and
 *     ClickHouse's volume asks for the size;
 *   - the config.env lines it prints merge COMPOSE_FILE and COMPOSE_PROFILES
 *     as npm start's own suggestion does, and npm start's check finds every
 *     tier they hand work to in the project Compose renders with them.
 *
 * Doctor.test.js runs npm run doctor on the lines.
 */

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const { loadCommonModule } = require("./Utils/AgentLogSeverityConfigs");
const {
  REPO_ROOT,
  hasDockerCompose,
  renderCompose,
} = require("./Utils/ComposePorts");
const {
  PROFILE_NAMES,
  readScaleProfiles,
  quantityBytes,
} = require("../../Scripts/Install/HelmScaleProfiles");
const ScaleTiers = require("../../Scripts/Install/ScaleTiers");
const { composeFilesOf } = require("../../Scripts/Install/ComposeFiles");

const ScaleProfiles = loadCommonModule("Types/Capacity/ScaleProfiles.ts");
const CapacityPlanChange = loadCommonModule(
  "Types/Capacity/CapacityPlanChange.ts",
);

const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");
const PAGES = {
  chart: path.join(CHART, "docs", "sizing.md"),
  product: path.join(
    REPO_ROOT,
    "packages",
    "App",
    "FeatureSet",
    "Docs",
    "Content",
    "en",
    "installation",
    "sizing.md",
  ),
};
const TABLE_HEADER = "| Telemetry a day, before compression |";
const GIB = Math.pow(1024, 3);
const MEDIUM = "medium";

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;
const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;
const describeWithCompose = hasDockerCompose() ? describe : describe.skip;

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

// A sizing page's starting tiers: { upTo, profile, compose } a row.
const startingTiersOf = (file) => {
  const lines = fs.readFileSync(file, "utf8").split("\n");
  const at = lines.findIndex((line) => {
    return line.startsWith(TABLE_HEADER);
  });
  const rows = [];

  expect({ file: file, hasTable: at >= 0 }).toEqual({
    file: file,
    hasTable: true,
  });

  for (const line of lines.slice(at + 2)) {
    if (!line.startsWith("|")) {
      break;
    }

    const row = cells(line);

    rows.push({
      upTo: Number(/^Up to (\d+) GB$/.exec(row[0])[1]),
      profile: /^`([a-z]+)`$/.exec(row[2])[1],
      compose: row[6],
    });
  }

  return rows;
};

// config.env's lines as settings, a later line over an earlier one.
const settingsOf = (lines) => {
  const settings = {};

  for (const line of lines) {
    settings[line.slice(0, line.indexOf("="))] = line.slice(
      line.indexOf("=") + 1,
    );
  }

  return settings;
};

/*
 * What the app of a Docker Compose server is told, for config.env's
 * `values` in a folder holding `present`: the COMPOSE_FILE npm start hands
 * Compose (ComposeFiles.js, as WithConfig.sh), its COMPOSE_PROFILES and
 * separator, whether the scale overlay is among the files, and the tiers
 * the settings hand work to, as the app reads them (ou-admin's
 * ComposeInstallFacts::from_env, which ScaleTiers.js reads the same).
 */
const appFactsOf = (values, present) => {
  const files = composeFilesOf(values, (name) => {
    return (present || []).indexOf(name) !== -1;
  });
  const separator = (values.COMPOSE_PATH_SEPARATOR || "").trim() || ":";

  return {
    composeFile: files.composeFile,
    composeProfiles: (values.COMPOSE_PROFILES || "").trim() || null,
    pathSeparator: (values.COMPOSE_PATH_SEPARATOR || "").trim() || null,
    hasScaleOverlay: (files.composeFile || "").split(separator).some((file) => {
      return file.trim().split("/").pop() === ScaleTiers.SCALE_OVERLAY;
    }),
    tiersHandedWork: ScaleTiers.tiersHandedWork(values).map((entry) => {
      return entry.tier.service;
    }),
  };
};

/*
 * What the app's environment in the project Compose renders tells it, read
 * as the app reads it (ComposeInstallFacts::from_env, #15298):
 * docker-compose.base.yml hands it ONEUPTIME_COMPOSE_FILE, _PROFILES and
 * _PATH_SEPARATOR from how npm start ran Compose, and the scale overlay sets
 * ONEUPTIME_COMPOSE_SCALE_OVERLAY to true.
 */
const toldFactsOf = (environment) => {
  const textOf = (value) => {
    return String(value === undefined || value === null ? "" : value).trim();
  };

  return {
    composeFile: textOf(environment.ONEUPTIME_COMPOSE_FILE) || null,
    composeProfiles: textOf(environment.ONEUPTIME_COMPOSE_PROFILES) || null,
    pathSeparator: textOf(environment.ONEUPTIME_COMPOSE_PATH_SEPARATOR) || null,
    hasScaleOverlay:
      textOf(environment.ONEUPTIME_COMPOSE_SCALE_OVERLAY).toLowerCase() ===
      "true",
    tiersHandedWork: ScaleTiers.tiersHandedWork(environment).map((entry) => {
      return entry.tier.service;
    }),
  };
};

const mediumServices = () => {
  return ScaleProfiles.getScaleProfile(MEDIUM).composeTiers.map((tier) => {
    return tier.service;
  });
};

describe("the capacity plan's profiles", () => {
  const { profiles, telemetryStorage } = readScaleProfiles();

  test("are the chart's, in its order, each with the ClickHouse volume and shards it gives a new install", () => {
    expect(ScaleProfiles.SCALE_PROFILE_NAMES).toEqual(PROFILE_NAMES);
    expect(
      ScaleProfiles.SCALE_PROFILES.map((profile) => {
        return {
          name: profile.name,
          clickhouseVolume: profile.clickhouseVolume,
          clickhouseShards: profile.clickhouseShards,
        };
      }),
    ).toEqual(
      PROFILE_NAMES.map((name) => {
        return {
          name: name,
          clickhouseVolume: profiles[name].persistence.clickhouse,
          clickhouseShards: Number(profiles[name].operators.altinityShards),
        };
      }),
    );
  });

  test("turn a day of telemetry into disk with the chart's figures", () => {
    expect(Object.assign({}, ScaleProfiles.TELEMETRY_STORAGE)).toEqual({
      compression: Number(telemetryStorage.compression),
      retentionDays: Number(telemetryStorage.retentionDays),
      headroom: Number(telemetryStorage.headroom),
    });
  });

  test.each(Object.keys(PAGES))(
    "are each the starting tier for the largest Up to of its rows on the %s's sizing page, and run on Docker Compose as its rows say",
    (page) => {
      const rows = startingTiersOf(PAGES[page]);
      const upTo = {};
      const compose = {};

      for (const row of rows) {
        upTo[row.profile] = Math.max(upTo[row.profile] || 0, row.upTo);
        compose[row.profile] = row.compose;

        // The plan reads a row's telemetry as the row does.
        expect({
          telemetry: row.upTo,
          profile: ScaleProfiles.getScaleProfileForTelemetry(row.upTo),
        }).toEqual({ telemetry: row.upTo, profile: row.profile });
      }

      expect(
        ScaleProfiles.SCALE_PROFILES.map((profile) => {
          const tiers = profile.composeTiers;

          return {
            name: profile.name,
            upTo: profile.telemetryUpToGbPerDay,
            compose:
              tiers === null
                ? "None"
                : tiers.length === 0
                  ? "`docker-compose.yml`"
                  : "`docker-compose.yml` and `docker-compose.scale.yml`",
          };
        }),
      ).toEqual(
        PROFILE_NAMES.map((name) => {
          return { name: name, upTo: upTo[name], compose: compose[name] };
        }),
      );
    },
  );

  test("run the scale overlay's tiers on Docker Compose, each with the replicas the overlay gives it", () => {
    const overlay = yaml.load(
      fs.readFileSync(path.join(REPO_ROOT, "docker-compose.scale.yml"), "utf8"),
    );

    expect(mediumServices()).toEqual(
      ScaleTiers.TIERS.map((tier) => {
        return tier.service;
      }),
    );

    for (const tier of ScaleProfiles.getScaleProfile(MEDIUM).composeTiers) {
      const service = overlay.services[tier.service];
      const own = ScaleTiers.TIERS.find((each) => {
        return each.service === tier.service;
      });
      const replicas = /^\$\{(\w+):-(\d+)\}$/.exec(
        String((service.deploy && service.deploy.replicas) || ""),
      );

      expect(service.profiles).toEqual([tier.service]);
      expect({ service: tier.service, setting: tier.replicasSetting }).toEqual({
        service: tier.service,
        setting: own.replicas,
      });
      expect({
        service: tier.service,
        replicas: replicas
          ? { setting: replicas[1], replicas: Number(replicas[2]) }
          : null,
      }).toEqual({
        service: tier.service,
        replicas: tier.replicasSetting
          ? { setting: tier.replicasSetting, replicas: tier.replicas }
          : null,
      });
    }
  });
});

describeWithHelm("the helm upgrade the plan prints", () => {
  const help = spawnSync("helm", ["upgrade", "--help"], {
    encoding: "utf8",
  }).stdout;

  // The 20 GB a day kept 15 days of a small install: what its data settles at.
  const settles = ((20 * GIB) / 3) * (15 + 1);
  const grown = CapacityPlanChange.getVolumeSizeFor({
    bytes: 1.5 * settles,
    aboveBytes: quantityBytes("50Gi"),
  });

  const COMMANDS = [
    [
      "to medium, with room for half again as much as the data settles at",
      {
        release: "oneuptime",
        namespace: "oneuptime",
        chartVersion: "9.1.0",
        scale: MEDIUM,
        clickhouseVolume: {
          setting: CapacityPlanChange.CLICKHOUSE_VOLUME_SETTING,
          size: grown,
        },
      },
    ],
    [
      "to small, from the chart's stock defaults",
      {
        release: "ou",
        namespace: "monitoring",
        chartVersion: "9.1.0",
        scale: "small",
        clickhouseVolume: null,
      },
    ],
    [
      "ClickHouse's volume alone",
      {
        release: "oneuptime",
        namespace: "oneuptime",
        chartVersion: "9.1.0",
        scale: null,
        clickhouseVolume: {
          setting: CapacityPlanChange.CLICKHOUSE_VOLUME_SETTING,
          size: "130Gi",
        },
      },
    ],
    [
      "to petabyte, on the Altinity operator",
      {
        release: "oneuptime",
        namespace: "oneuptime",
        chartVersion: "9.1.0",
        scale: "petabyte",
        clickhouseVolume: {
          setting: CapacityPlanChange.ALTINITY_CLICKHOUSE_VOLUME_SETTING,
          size: "4400Gi",
        },
      },
    ],
  ];

  test("gives a volume grown for the data's steady state room for half again as much", () => {
    expect(grown).toBe("170Gi");
    expect(
      quantityBytes(grown) * CapacityPlanChange.VOLUME_FILE_SYSTEM_SHARE,
    ).toBeGreaterThanOrEqual(1.5 * settles);
  });

  test.each(COMMANDS)(
    "%s: takes only options helm upgrade has, and renders with helm template",
    (_name, change) => {
      const command = CapacityPlanChange.getHelmUpgradeCommand(change);
      const words = command.replace(/ \\\n {2}/g, " ").split(" ");

      expect(words.slice(0, 4)).toEqual([
        "helm",
        "upgrade",
        change.release,
        CapacityPlanChange.HELM_CHART_REFERENCE,
      ]);

      const sets = [];
      const options = {};

      for (let at = 4; at < words.length; at++) {
        const word = words[at];

        expect({ word: word, isOption: word.startsWith("--") }).toEqual({
          word: word,
          isOption: true,
        });
        expect({
          option: word,
          known: new RegExp(`\\s${word}[\\s=]`).test(help),
        }).toEqual({ option: word, known: true });

        if (word === "--reset-then-reuse-values") {
          options[word] = true;
        } else if (word === "--set") {
          sets.push(words[++at]);
        } else {
          options[word] = words[++at];
        }
      }

      expect(options).toEqual({
        "--namespace": change.namespace,
        "--version": change.chartVersion,
        "--reset-then-reuse-values": true,
      });

      const altinity =
        change.clickhouseVolume &&
        change.clickhouseVolume.setting ===
          CapacityPlanChange.ALTINITY_CLICKHOUSE_VOLUME_SETTING;
      const args = ["template", change.release, CHART];

      args.push("--namespace", change.namespace);

      // The release runs on the Altinity operator already: --reset-then-reuse-values keeps it.
      if (altinity) {
        args.push("--set", "clickhouseOperator.altinity.enabled=true");
      }

      for (const set of sets) {
        args.push("--set", set);
      }

      const result = spawnSync("helm", args, {
        encoding: "utf8",
        maxBuffer: 256 * 1024 * 1024,
      });

      expect({ status: result.status, stderr: result.stderr }).toEqual({
        status: 0,
        stderr: "",
      });

      const objects = yaml.loadAll(result.stdout).filter(Boolean);
      const app = objects.find((object) => {
        return (
          object.kind === "Deployment" &&
          object.metadata.name === `${change.release}-app`
        );
      });
      const env = {};

      for (const variable of app.spec.template.spec.containers[0].env) {
        env[variable.name] = variable.value;
      }

      // The profile runs, and the app is told so.
      expect(env.ONEUPTIME_SCALE_PROFILE).toBe(change.scale || "none");

      if (!change.clickhouseVolume) {
        return;
      }

      // ClickHouse's volume asks for the size, and the app is told it.
      expect({
        setting: env.ONEUPTIME_CLICKHOUSE_VOLUME_SETTING,
        size: env.ONEUPTIME_CLICKHOUSE_VOLUME_SIZE,
      }).toEqual(change.clickhouseVolume);

      const claims = altinity
        ? objects
            .filter((object) => {
              return object.kind === "ClickHouseInstallation";
            })
            .map((object) => {
              return object.spec.templates.volumeClaimTemplates[0];
            })
        : objects
            .filter((object) => {
              return (
                object.kind === "StatefulSet" &&
                object.metadata.name.startsWith(`${change.release}-clickhouse`)
              );
            })
            .map((object) => {
              return object.spec.volumeClaimTemplates[0];
            });

      expect(claims.length).toBeGreaterThan(0);

      for (const claim of claims) {
        expect(claim.spec.resources.requests.storage).toBe(
          change.clickhouseVolume.size,
        );
      }
    },
  );
});

describe("the config.env lines the plan prints", () => {
  const STATES = [
    ["a stock config.env", {}, []],
    ["one that runs ClamAV", { COMPOSE_PROFILES: "clamav" }, []],
    [
      "one that names a file of its own, with an override in the folder",
      { COMPOSE_FILE: "docker-compose.yml:docker-compose.ports.yml" },
      ["docker-compose.override.yml"],
    ],
    [
      "one with its own separator",
      {
        COMPOSE_PATH_SEPARATOR: ";",
        COMPOSE_FILE: "docker-compose.yml;docker-compose.ports.yml",
      },
      [],
    ],
    [
      "one that runs the overlay and its workers already",
      {
        COMPOSE_FILE: "docker-compose.yml:docker-compose.scale.yml",
        COMPOSE_PROFILES: "worker",
        DISABLE_QUEUE_WORKERS: "true",
      },
      [],
    ],
    [
      "one on the low-RAM overlay",
      { ONEUPTIME_COMPOSE_OVERLAY: "low-ram" },
      [],
    ],
  ];

  test.each(STATES)(
    "%s: merge COMPOSE_FILE and COMPOSE_PROFILES as npm start's own suggestion does, and hand each of medium's tiers its work",
    (_name, values, present) => {
      const facts = appFactsOf(values, present);
      const lines = CapacityPlanChange.getComposeLines({
        compose: facts,
        profile: MEDIUM,
      });
      const after = Object.assign({}, values, settingsOf(lines));

      expect(
        lines.filter((line) => {
          return /^COMPOSE_(?:FILE|PROFILES)=/.test(line);
        }),
      ).toEqual(
        ScaleTiers.composeSettingsFor(
          values,
          mediumServices().filter((service) => {
            return facts.tiersHandedWork.indexOf(service) === -1;
          }),
        ),
      );

      // A line never names an override: npm start adds the one in the folder.
      expect(lines.join("\n")).not.toContain("override");
      expect(
        ScaleTiers.tiersHandedWork(after)
          .map((entry) => {
            return entry.tier.service;
          })
          .sort(),
      ).toEqual(mediumServices().sort());
    },
  );

  test("give each tier the overlay's replicas, and keep a tier's that runs", () => {
    expect(
      CapacityPlanChange.getComposeLines({
        compose: CapacityPlanChange.STOCK_COMPOSE_INSTALL,
        profile: MEDIUM,
      }),
    ).toEqual([
      "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml",
      "COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer",
      "DISABLE_QUEUE_WORKERS=true",
      "WORKER_REPLICAS=2",
      "WORKER_QUEUES=-critical",
      "CRITICAL_WORKER_REPLICAS=2",
      "TELEMETRY_WRITER_URL=http://telemetry-writer:3002",
      "TELEMETRY_WRITER_REPLICAS=2",
      "DATABASE_HOST=pgbouncer",
      "DATABASE_PORT=6432",
    ]);

    // Workers config.env hands work to already keep their replicas.
    expect(
      CapacityPlanChange.getComposeLines({
        compose: Object.assign({}, CapacityPlanChange.STOCK_COMPOSE_INSTALL, {
          composeFile: "docker-compose.yml:docker-compose.scale.yml",
          composeProfiles: "worker",
          hasScaleOverlay: true,
          tiersHandedWork: ["worker"],
        }),
        profile: MEDIUM,
      }),
    ).toEqual([
      "COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer",
      "WORKER_QUEUES=-critical",
      "CRITICAL_WORKER_REPLICAS=2",
      "TELEMETRY_WRITER_URL=http://telemetry-writer:3002",
      "TELEMETRY_WRITER_REPLICAS=2",
      "DATABASE_HOST=pgbouncer",
      "DATABASE_PORT=6432",
    ]);
  });

  // The files a config.env names, by its separator.
  const filesOf = (values) => {
    const separator = (values.COMPOSE_PATH_SEPARATOR || "").trim() || ":";

    return (
      composeFilesOf(values, () => {
        return false;
      }).composeFile || ""
    )
      .split(separator)
      .filter(Boolean);
  };

  describeWithCompose("with Compose", () => {
    // The states whose files are in the repository: Compose renders them here.
    test.each(
      STATES.filter((state) => {
        return filesOf(state[1]).every((file) => {
          return fs.existsSync(path.join(REPO_ROOT, file));
        });
      }),
    )(
      "%s: npm start's check finds every tier the lines hand work to in the project Compose renders with them",
      (_name, values) => {
        const lines = CapacityPlanChange.getComposeLines({
          compose: appFactsOf(values, []),
          profile: MEDIUM,
        });
        const after = Object.assign({}, values, settingsOf(lines));
        const files = filesOf(after);

        expect(files).toContain(ScaleTiers.SCALE_OVERLAY);

        const findings = ScaleTiers.startFindings(
          after,
          renderCompose(files, after),
        );

        expect(
          findings.filter((finding) => {
            return finding.level !== "ok";
          }),
        ).toEqual([]);
        expect(findings).toContainEqual({
          level: "ok",
          message:
            "The worker, critical-worker, telemetry-writer and pgbouncer services that config.env hands work to start with OneUptime.",
        });
      },
    );

    // The app of the project Compose renders for config.env's `values`, run as npm start runs it.
    const appEnvironmentOf = (values) => {
      const composeFile = composeFilesOf(values, () => {
        return false;
      }).composeFile;
      const files = filesOf(values);
      // WithConfig.sh exports the COMPOSE_FILE it hands Compose.
      const project = renderCompose(
        files.length > 0 ? files : ["docker-compose.yml"],
        Object.assign({}, values, { COMPOSE_FILE: composeFile || undefined }),
      );

      return project.services.app.environment;
    };

    test.each(
      STATES.filter((state) => {
        return filesOf(state[1]).every((file) => {
          return fs.existsSync(path.join(REPO_ROOT, file));
        });
      }),
    )(
      "%s: the app is told how npm start ran Compose, and once the lines run, the plan finds medium and prints no change",
      (_name, values) => {
        const before = toldFactsOf(appEnvironmentOf(values));

        expect(before).toEqual(appFactsOf(values, []));

        const lines = CapacityPlanChange.getComposeLines({
          compose: before,
          profile: MEDIUM,
        });
        const after = Object.assign({}, values, settingsOf(lines));
        const told = toldFactsOf(appEnvironmentOf(after));

        expect(told).toEqual(appFactsOf(after, []));
        expect(told.hasScaleOverlay).toBe(true);
        expect(told.tiersHandedWork.sort()).toEqual(mediumServices().sort());
        expect(
          CapacityPlanChange.getComposeLines({
            compose: told,
            profile: MEDIUM,
          }),
        ).toEqual([]);
      },
    );
  });
});
