"use strict";

/**
 * IMAGE_REGISTRY in config.env: the registry every image is pulled from
 * instead of Docker Hub (#12978).
 *
 * The compose files named their images as Docker Hub does, so a server that
 * cannot reach it had to edit them, and every update then met the edits.
 * Each image is now written ${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}<name>: an
 * empty IMAGE_REGISTRY, as config.example.env ships it, renders the names as
 * before, and a registry puts every image under it, with the names
 * `air-gap.sh push` gives them there. backup.sh, restore.sh and the off-site
 * copy run their images the same way.
 *
 * The rendering needs Docker's compose plugin, no daemon: it is skipped
 * without it, unless RUN_COMPOSE_DATABASE_RUNTIME_TESTS=1 (the Ops job)
 * makes it required.
 */

const fs = require("fs");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const {
  REGISTRY_PREFIX,
  imageRegistryFindings,
  imageRegistryOf,
  inRegistry,
  namesARegistry,
  ownImageFilterArgs,
  withoutRegistryPrefix,
} = require("../../Scripts/Install/ImageRegistry");
const { configFindings } = require("../../Scripts/Install/Doctor");
const { SETTINGS } = require("../../Scripts/Install/ExportHelmValues");
const {
  REPO_ROOT,
  configExampleSettings,
  hasDockerCompose,
} = require("./Utils/ComposePorts");

const REQUIRE_DOCKER = process.env.RUN_COMPOSE_DATABASE_RUNTIME_TESTS === "1";
const describeWithCompose =
  REQUIRE_DOCKER || hasDockerCompose() ? describe : describe.skip;

// The compose files whose images npm start, npm run update and the quickstart pull.
const COMPOSE_FILES = [
  "docker-compose.yml",
  "docker-compose.base.yml",
  "docker-compose.scale.yml",
  "compose.quickstart.yml",
];

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

// [{ service, image }] of a compose file, as written.
function imagesWritten(file) {
  return Object.entries(yaml.load(read(file)).services || {})
    .filter(([, service]) => {
      return Boolean(service && service.image);
    })
    .map(([name, service]) => {
      return { service: name, image: service.image };
    });
}

/*
 * `docker compose config --images` of the full install, the scale overlay
 * and every profile, with config.example.env's settings and `env` over
 * them, sorted and each once.
 */
function renderedImages(files, env) {
  const args = ["compose", "--project-directory", REPO_ROOT];

  for (const file of files) {
    args.push("-f", path.join(REPO_ROOT, file));
  }

  const result = spawnSync("docker", args.concat(["config", "--images"]), {
    cwd: REPO_ROOT,
    env: Object.assign(
      {},
      process.env,
      Object.fromEntries(configExampleSettings()),
      { COMPOSE_PROFILES: "*" },
      env,
    ),
    encoding: "utf8",
  });

  if (result.status !== 0) {
    throw new Error(`docker compose config --images failed: ${result.stderr}`);
  }

  return [
    ...new Set(
      result.stdout.split("\n").filter((line) => {
        return line.trim() !== "";
      }),
    ),
  ].sort();
}

describe("every image the compose files name", () => {
  test.each(COMPOSE_FILES)("%s writes each under IMAGE_REGISTRY", (file) => {
    const images = imagesWritten(file);

    expect(images.length).toBeGreaterThan(0);

    for (const { service, image } of images) {
      expect({
        file,
        service,
        image: image.slice(0, REGISTRY_PREFIX.length),
      }).toEqual({
        file,
        service,
        image: REGISTRY_PREFIX,
      });
      // One prefix, in front of the name Docker Hub gives it.
      expect(withoutRegistryPrefix(image)).not.toContain("IMAGE_REGISTRY");
    }
  });

  test("the datastores' too: PostgreSQL, ClickHouse, Valkey, ClamAV and PgBouncer", () => {
    const names = COMPOSE_FILES.flatMap(imagesWritten).map(({ image }) => {
      return withoutRegistryPrefix(image).split(":")[0];
    });

    expect(names).toEqual(
      expect.arrayContaining([
        "postgres",
        "clickhouse/clickhouse-server",
        "valkey/valkey",
        "clamav/clamav",
        "edoburu/pgbouncer",
        "oneuptime/app",
        "oneuptime/probe",
        "oneuptime/runner",
        "oneuptime/nginx",
      ]),
    );
  });
});

describe("the images the scripts run themselves", () => {
  test("backup.sh and restore.sh run PostgreSQL's tools from the registry too", () => {
    for (const script of ["backup.sh", "restore.sh"]) {
      const code = read(script);
      // Each line that runs psql, pg_dump or pg_restore, which names the image.
      const runs = code.split("\n").filter((line) => {
        return (
          /\/usr\/bin\/(?:psql|pg_dump|pg_restore)\b/.test(line) &&
          !/^\s*#/.test(line)
        );
      });

      // The image of the PostgreSQL docker-compose.base.yml runs (#12893), under the registry.
      expect(code).toContain(
        'POSTGRES_IMAGE="${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}postgres:${POSTGRES_VERSION:-15}"',
      );
      expect({ script, count: runs.length > 0 }).toEqual({
        script,
        count: true,
      });

      for (const line of runs) {
        expect({ script, line: line.trim() }).toEqual({
          script,
          line: expect.stringMatching(/^"\$POSTGRES_IMAGE" \/usr\/bin\//),
        });
      }
    }
  });

  test("the restore check starts its scratch PostgreSQL from the registry too", () => {
    const uses = read("Scripts/Install/BackupVerify.sh")
      .split("\n")
      .filter((line) => {
        return line.includes("$BACKUP_VERIFY_IMAGE") && !/^\s*#/.test(line);
      });

    expect(uses.length).toBeGreaterThan(1);

    for (const line of uses) {
      expect(line).toContain(
        "${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}$BACKUP_VERIFY_IMAGE",
      );
    }
  });

  test("the off-site copy runs rclone and openssl from the registry too", () => {
    const offsite = read("Scripts/Install/BackupOffsite.sh");

    expect(offsite).toContain(
      '"${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}$BACKUP_OFFSITE_IMAGE" --config=/dev/null "$@"',
    );
    expect(offsite).toContain(
      '"${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}$BACKUP_OFFSITE_OPENSSL_IMAGE" openssl enc',
    );
  });
});

describeWithCompose("docker compose config --images", () => {
  const FULL_INSTALL = ["docker-compose.yml", "docker-compose.scale.yml"];

  test("with IMAGE_REGISTRY empty, as config.example.env ships it, lists the names the compose files give, unchanged", () => {
    const written = [
      ...new Set(
        [
          "docker-compose.base.yml",
          "docker-compose.yml",
          "docker-compose.scale.yml",
        ]
          .flatMap(imagesWritten)
          .map(({ image }) => {
            // PostgreSQL's default: config.example.env sets no POSTGRES_VERSION (#12893).
            return withoutRegistryPrefix(image)
              .replace("${APP_TAG}", "release")
              .replace("${POSTGRES_VERSION:-15}", "15");
          }),
      ),
    ].sort();

    expect(renderedImages(FULL_INSTALL, {})).toEqual(written);
    expect(renderedImages(FULL_INSTALL, { IMAGE_REGISTRY: undefined })).toEqual(
      written,
    );
    expect(written).toContain("oneuptime/app:release");
    expect(written).toContain("postgres:15");
  });

  test.each(["registry.example.com", "registry.example.com:5000/oneuptime"])(
    "with IMAGE_REGISTRY=%s, lists every image under it",
    (registry) => {
      const plain = renderedImages(FULL_INSTALL, {});
      const moved = renderedImages(FULL_INSTALL, { IMAGE_REGISTRY: registry });

      expect(moved).toEqual(
        plain
          .map((image) => {
            return `${registry}/${image}`;
          })
          .sort(),
      );
    },
  );

  test("the quickstart's images too", () => {
    const moved = renderedImages(["compose.quickstart.yml"], {
      IMAGE_REGISTRY: "registry.example.com",
    });

    expect(moved.length).toBeGreaterThan(5);

    for (const image of moved) {
      expect(image.startsWith("registry.example.com/")).toBe(true);
    }
  });
});

describe("what npm start and npm run doctor say of IMAGE_REGISTRY", () => {
  const settingsOf = (value) => {
    return new Map([["IMAGE_REGISTRY", value]]);
  };

  test.each([
    "",
    "  ",
    "registry.example.com",
    "registry.example.com:5000",
    "registry.example.com:5000/oneuptime/mirror",
    "localhost:5000",
    "[2001:db8::1]:5000",
    "Harbor/oneuptime",
    "docker.io/mycompany",
  ])("%j: nothing", (value) => {
    expect(imageRegistryFindings(settingsOf(value))).toEqual([]);
  });

  test.each([
    [
      "https://registry.example.com/",
      "IMAGE_REGISTRY in config.env is https://registry.example.com/. Write the registry alone, without https://, as images name it: IMAGE_REGISTRY=registry.example.com.",
    ],
    [
      "registry.example.com/",
      "IMAGE_REGISTRY in config.env ends with a /, which would put two in front of every image's name. Write it without: IMAGE_REGISTRY=registry.example.com.",
    ],
    [
      "registry.example.com/OneUptime",
      "IMAGE_REGISTRY in config.env is registry.example.com/OneUptime, which no image's name can start with.",
    ],
    [
      "registry example.com",
      "IMAGE_REGISTRY in config.env is registry example.com, which no image's name can start with.",
    ],
  ])("%j stops the start: %s", (value, message) => {
    const findings = imageRegistryFindings(settingsOf(value));

    expect(findings).toHaveLength(1);
    expect(findings[0].id).toBe("image-registry-invalid");
    expect(findings[0].level).toBe("stop");
    expect(findings[0].message).toContain(message);
  });

  test("a first part Docker reads as a Docker Hub account is worth a warning, with the line to write", () => {
    expect(imageRegistryFindings(settingsOf("harbor"))).toEqual([
      {
        id: "image-registry-docker-hub-account",
        level: "warn",
        message:
          "IMAGE_REGISTRY in config.env is harbor, which Docker reads as an account on Docker Hub, not as a registry: the images would come from docker.io/harbor/. Write the registry's full name, such as IMAGE_REGISTRY=harbor.example.com, or its port (harbor:5000); for a Docker Hub account, write docker.io/harbor.",
      },
    ]);
    expect(namesARegistry("harbor.example.com")).toBe(true);
    expect(namesARegistry("localhost")).toBe(true);
    expect(namesARegistry("harbor")).toBe(false);
  });

  test("the doctor says the same, with the same id", () => {
    const settings = new Map([
      ["HOST", "oneuptime.example.com"],
      ["IMAGE_REGISTRY", "https://registry.example.com"],
    ]);
    const found = configFindings(settings, {}).filter((finding) => {
      return finding.id === "image-registry-invalid";
    });

    expect(found).toHaveLength(1);
    expect(found[0].level).toBe("fix");
    expect(found[0].message).toContain("IMAGE_REGISTRY=registry.example.com");
  });
});

describe("the helpers the install scripts share", () => {
  test("read config.env's value, trimmed", () => {
    expect(
      imageRegistryOf(new Map([["IMAGE_REGISTRY", " r.example.com "]])),
    ).toBe("r.example.com");
    expect(imageRegistryOf(new Map())).toBe("");
    expect(imageRegistryOf({ IMAGE_REGISTRY: "r.example.com" })).toBe(
      "r.example.com",
    );
  });

  test("name an image under the registry, or as it is", () => {
    expect(inRegistry("postgres:15", "r.example.com")).toBe(
      "r.example.com/postgres:15",
    );
    expect(inRegistry("postgres:15", "")).toBe("postgres:15");
    expect(
      withoutRegistryPrefix(
        "${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}oneuptime/app:${APP_TAG}",
      ),
    ).toBe("oneuptime/app:${APP_TAG}");
  });

  test("find OneUptime's own images under Docker Hub's names, and under the registry's", () => {
    expect(ownImageFilterArgs(new Map())).toEqual([
      "--filter",
      "reference=oneuptime/*",
    ]);
    expect(
      ownImageFilterArgs(new Map([["IMAGE_REGISTRY", "r.example.com:5000"]])),
    ).toEqual([
      "--filter",
      "reference=oneuptime/*",
      "--filter",
      "reference=r.example.com:5000/oneuptime/*",
    ]);
  });

  test("npm run export-helm-values carries it to the chart's global.imageRegistry, which reads it the same way", () => {
    expect(SETTINGS.IMAGE_REGISTRY).toEqual({ path: "global.imageRegistry" });
  });
});
