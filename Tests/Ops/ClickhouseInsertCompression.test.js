"use strict";

/**
 * A compose install sends telemetry inserts to ClickHouse as they are, and
 * the Helm chart sends them as gzip (#12228, #14400).
 *
 * OneUptime compresses insert bodies itself, as
 * rust/crates/ou-db-ch/src/settings.rs (InsertCompression) reads the
 * environment:
 *
 *   - CLICKHOUSE_COMPRESSION_REQUEST=false sends every insert as it is.
 *     Both compose files default it to false for every container that talks
 *     to ClickHouse, because their ClickHouse runs on the same host and the
 *     bytes never leave the machine. config.example.env lists it empty, so
 *     the compose default applies, and an install whose CLICKHOUSE_HOST is
 *     another machine can set it to true.
 *   - Otherwise inserts go as gzip at level 1, or as
 *     CLICKHOUSE_INSERT_COMPRESSION says (zstd or none). The compose files
 *     pass that through, empty unless config.env sets it. The Helm chart
 *     sets neither variable, so its inserts go as gzip.
 *
 * ou-db-ch's tests/settings_from_env.rs holds what each environment reads
 * as and sends; this suite holds the environments the shipped files give.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const VARIABLE = "CLICKHOUSE_COMPRESSION_REQUEST";
const CODEC_VARIABLE = "CLICKHOUSE_INSERT_COMPRESSION";
const COMPOSE_DEFAULT = "${CLICKHOUSE_COMPRESSION_REQUEST:-false}";
const CODEC_PASSED_THROUGH = "${CLICKHOUSE_INSERT_COMPRESSION:-}";

const COMPOSE_FILES = [
  { file: "docker-compose.base.yml", anchor: "x-common-runtime-variables" },
  { file: "compose.quickstart.yml", anchor: "x-common-env" },
];

/*
 * The e2e runner names ClickHouse only to plant fixture rows, through the
 * loopback port its host-networked container reaches; it runs no OneUptime
 * server and sends no telemetry.
 */
const NOT_A_SERVER = ["e2e"];

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

// Every file under a directory, recursively.
function filesUnder(relativeDirectory) {
  const found = [];
  const walk = (directory) => {
    for (const entry of fs.readdirSync(path.join(REPO_ROOT, directory), {
      withFileTypes: true,
    })) {
      const relative = path.join(directory, entry.name);
      if (entry.isDirectory()) {
        walk(relative);
      } else {
        found.push(relative);
      }
    }
  };
  walk(relativeDirectory);
  return found;
}

// The OneUptime servers of a compose file that talk to ClickHouse: the services whose environment names CLICKHOUSE_HOST.
function serversTalkingToClickhouse(compose) {
  return Object.entries(compose.services || {}).filter(([name, service]) => {
    const environment = service && service.environment;
    return (
      !NOT_A_SERVER.includes(name) &&
      environment &&
      !Array.isArray(environment) &&
      Object.prototype.hasOwnProperty.call(environment, "CLICKHOUSE_HOST")
    );
  });
}

describe.each(COMPOSE_FILES)("$file", ({ file, anchor }) => {
  const compose = yaml.load(read(file));

  test(`${anchor} defaults ${VARIABLE} to false, and passes ${CODEC_VARIABLE} through`, () => {
    expect(compose[anchor][VARIABLE]).toBe(COMPOSE_DEFAULT);
    expect(compose[anchor][CODEC_VARIABLE]).toBe(CODEC_PASSED_THROUGH);
  });

  test(`every OneUptime server that talks to ClickHouse gets ${VARIABLE}=false unless config.env says otherwise`, () => {
    const services = serversTalkingToClickhouse(compose);

    // It reads something: the app at least.
    expect(
      services.map(([name]) => {
        return name;
      }),
    ).toContain("app");

    for (const [name, service] of services) {
      expect({
        service: name,
        request: service.environment[VARIABLE],
        codec: service.environment[CODEC_VARIABLE],
      }).toEqual({
        service: name,
        request: COMPOSE_DEFAULT,
        codec: CODEC_PASSED_THROUGH,
      });
    }
  });
});

describe("docker-compose.scale.yml", () => {
  test(`its worker and telemetry-writer extend the app, and keep its ${VARIABLE} and ${CODEC_VARIABLE}`, () => {
    const scale = yaml.load(read("docker-compose.scale.yml"));

    for (const name of ["worker", "telemetry-writer"]) {
      expect({ name, extends: scale.services[name].extends }).toEqual({
        name,
        extends: { file: "./docker-compose.base.yml", service: "app" },
      });
    }

    expect(read("docker-compose.scale.yml")).not.toContain(VARIABLE);
    expect(read("docker-compose.scale.yml")).not.toContain(CODEC_VARIABLE);
  });
});

describe("config.example.env", () => {
  const lines = read("config.example.env").split("\n");

  test(`lists ${VARIABLE} and ${CODEC_VARIABLE} empty, so the compose files' defaults apply`, () => {
    for (const variable of [VARIABLE, CODEC_VARIABLE]) {
      expect(
        lines.filter((line) => {
          return line.startsWith(`${variable}=`);
        }),
      ).toEqual([`${variable}=`]);
    }
  });

  test("says when to set it, beside it", () => {
    const index = lines.indexOf(`${VARIABLE}=`);
    const comment = lines
      .slice(Math.max(0, index - 8), index)
      .filter((line) => {
        return line.startsWith("#");
      })
      .join(" ");

    expect(comment).toContain("CLICKHOUSE_HOST");
    expect(comment).toContain("gzip");
  });
});

describe("the Helm chart", () => {
  /*
   * files/setting-names.txt names every setting OneUptime reads, for the
   * chart's warning about an extraEnv name it does not (#12879), and
   * files/settings-not-read.txt every setting nothing reads, for its warning
   * about one the values set (#14400): they set none of them.
   */
  const settingNames = [
    path.join("HelmChart/Public/oneuptime", "files", "setting-names.txt"),
    path.join("HelmChart/Public/oneuptime", "files", "settings-not-read.txt"),
  ];
  const files = filesUnder("HelmChart/Public/oneuptime").filter((file) => {
    return /\.(ya?ml|tpl|txt)$/.test(file) && !settingNames.includes(file);
  });

  test("is read: its values and templates", () => {
    expect(files).toEqual(
      expect.arrayContaining([
        path.join("HelmChart/Public/oneuptime", "values.yaml"),
        path.join(
          "HelmChart/Public/oneuptime",
          "charts",
          "oneuptime-partials",
          "templates",
          "_helpers.tpl",
        ),
      ]),
    );
  });

  test(`sets neither ${VARIABLE} nor ${CODEC_VARIABLE}, so its inserts go as gzip`, () => {
    for (const file of files) {
      const text = read(file);
      expect({ file, sets: text.includes(VARIABLE) }).toEqual({
        file,
        sets: false,
      });
      expect({ file, sets: text.includes(CODEC_VARIABLE) }).toEqual({
        file,
        sets: false,
      });
    }
  });
});

describe("the code and registry that keep them", () => {
  const clientSource = read("rust/crates/ou-db-ch/src/client.rs");
  const settingsSource = read("rust/crates/ou-db-ch/src/settings.rs");
  const registry = read("Scripts/Install/SettingRegistry.json");

  test(`registers ${VARIABLE} and ${CODEC_VARIABLE}, and the Rust ClickHouse client reads them for its inserts`, () => {
    expect(registry).toContain(`"${VARIABLE}"`);
    expect(registry).toContain(`"${CODEC_VARIABLE}"`);
    expect(settingsSource).toContain(`"${VARIABLE}"`);
    expect(settingsSource).toContain(`"${CODEC_VARIABLE}"`);
    expect(clientSource).toContain('header("Content-Encoding", encoding)');
  });
});
