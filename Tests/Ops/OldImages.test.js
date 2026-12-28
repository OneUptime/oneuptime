"use strict";

/**
 * The images of earlier OneUptime releases (#12845):
 * Scripts/Install/OldImages.js.
 *
 * Each npm run update pulled a new release and left the old one's images on
 * the disk. At the weekly pace the guide asks for they filled the disk Docker
 * keeps its images on - on most servers the one PostgreSQL and ClickHouse
 * write to - and the pull that filled it ran while the old release served.
 * Before it pulls, npm run update now checks there is room for the new
 * images; once the new release is up, it removes the old ones, and npm run
 * cleanup does so whenever it is asked.
 *
 * Docker is a fake here: these tests never ask the Docker of the computer
 * they run on, let alone remove one of its images.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  OLD_IMAGES_FILE,
  ROOM_FOR_DATABASES_BYTES,
  ROOM_FOR_FILES_BYTES,
  HEADING,
  SPARED,
  isOneUptimeImage,
  roomForNewImages,
  normalizedReference,
  oldImagesOf,
  sortOldImages,
  readOldImages,
  checkBeforeUpdate,
  hasRoomToPull,
  removeOldImages,
} = require("../../Scripts/Install/OldImages");
const {
  READ_OUTSIDE_CONTAINERS,
} = require("../../Scripts/Install/ConfigSettings");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
);

const GB = 1000 * 1000 * 1000;
const DOCKER_ROOT = "/var/lib/docker";

const imageId = (digit) => {
  return `sha256:${digit.repeat(64)}`;
};

const shortId = (digit) => {
  return digit.repeat(12);
};

// An image as docker image inspect describes it.
const image = (id, size, tags, extra) => {
  return Object.assign(
    {
      Id: id,
      Size: size,
      RepoTags: tags,
      RepoDigests: [],
      Config: { Labels: {} },
    },
    extra || {},
  );
};

// The new release's app, which runs.
const APP = imageId("1");
// The old release's app: APP_TAG=release moved to the new one, so it has no tag, only its digest.
const OLD_APP = imageId("2");
// The probe of a release APP_TAG named once, before anything wrote down the images this install ran.
const OLD_PROBE = imageId("3");
// The database, which runs.
const POSTGRES = imageId("4");
// The ClickHouse an earlier release ran.
const OLD_CLICKHOUSE = imageId("5");
// The new release's nginx, pulled, whose container is not made yet.
const NGINX = imageId("6");
// A probe of another OneUptime, started with docker run, which runs here.
const THEIR_PROBE = imageId("7");
// Another project's image no container uses.
const THEIRS = imageId("8");
// The app of a second OneUptime here, pinned to an earlier release, which is down (#13083).
const STAGING_APP = imageId("9");

// This install's Compose project, as Compose names it from its folder.
const PROJECT = "oneuptime";

const IMAGES_AFTER_AN_UPDATE = {
  [APP]: image(APP, 2.5 * GB, ["oneuptime/app:release"]),
  [OLD_APP]: image(OLD_APP, 2.4 * GB, [], {
    RepoDigests: [`oneuptime/app@sha256:${"c".repeat(64)}`],
  }),
  [OLD_PROBE]: image(OLD_PROBE, 0.3 * GB, ["oneuptime/probe:17.2.0"]),
  [POSTGRES]: image(POSTGRES, 0.4 * GB, ["postgres:15"]),
  [OLD_CLICKHOUSE]: image(OLD_CLICKHOUSE, 0.6 * GB, [
    "clickhouse/clickhouse-server:25.8",
  ]),
  [NGINX]: image(NGINX, 0.1 * GB, ["oneuptime/nginx:release"]),
  [THEIR_PROBE]: image(THEIR_PROBE, 0.3 * GB, ["oneuptime/probe:16.0.0"]),
  [THEIRS]: image(THEIRS, 1 * GB, ["example/tool:2"]),
};

const CONTAINERS_AFTER_AN_UPDATE = [
  { id: "a".repeat(64), image: APP, ours: true },
  { id: "b".repeat(64), image: POSTGRES, ours: true },
  // Started with docker run: no Compose project.
  { id: "d".repeat(64), image: THEIR_PROBE, ours: false },
];

// This install's volumes and network, which Compose labels with its project.
const OWN_VOLUMES = [{ project: PROJECT }, { project: PROJECT }];
const OWN_NETWORKS = [{ project: PROJECT }];

// What docker compose config renders with config.env: the images the compose files name.
const SERVICES = {
  app: { image: "oneuptime/app:release" },
  nginx: { image: "oneuptime/nginx:release" },
  postgres: { image: "postgres:15" },
  clickhouse: { image: "clickhouse/clickhouse-server:26.7.38.18" },
};

/*
 * A Docker that answers from `given`: its containers ({ id, image, ours,
 * project }: ours are this install's, of PROJECT), images (as docker image
 * inspect describes them), volumes and networks ({ project }), the
 * services Compose renders (null: it fails) and the project name it
 * renders (null: none), where it keeps its data (null: docker info fails),
 * the space free there (null: df fails), the space free on another disk the
 * oneuptime folder is on (`freeHere`), what docker image rm refuses,
 * whether listing the projects' labels fails (`labelsFail`), and none at
 * all (`missing`). Removing an image frees its size.
 */
function fakeDocker(given) {
  const world = {
    containers: given.containers || [],
    images: Object.assign({}, given.images || {}),
    volumes: given.volumes === undefined ? OWN_VOLUMES : given.volumes,
    networks: given.networks === undefined ? OWN_NETWORKS : given.networks,
    services: given.services === undefined ? SERVICES : given.services,
    project: given.project === undefined ? PROJECT : given.project,
    root: given.root === undefined ? DOCKER_ROOT : given.root,
    free: given.free === undefined ? 40 * GB : given.free,
    freeHere: given.freeHere,
    refuse: given.refuse || {},
    psFails: Boolean(given.psFails),
    labelsFail: Boolean(given.labelsFail),
    missing: Boolean(given.missing),
  };
  const PROJECT_LABEL_ARGS =
    '--filter label=com.docker.compose.project --format {{.Label "com.docker.compose.project"}}';
  const projectOf = (container) => {
    return container.ours ? PROJECT : container.project;
  };
  const labelsOf = (items) => {
    return world.labelsFail
      ? answer("", 1, "Cannot connect to the Docker daemon")
      : answer(
          items
            .map(projectOf)
            .filter(Boolean)
            .map((project) => {
              return `${project}\n`;
            })
            .join(""),
        );
  };
  const calls = [];
  const options = {};
  const answer = (stdout, status, stderr) => {
    return {
      status: status === undefined ? 0 : status,
      stdout: stdout || "",
      stderr: stderr || "",
    };
  };
  const hasName = (entry, prefix) => {
    return [].concat(entry.RepoTags, entry.RepoDigests).some((name) => {
      return name.indexOf(prefix) === 0;
    });
  };

  const runCommand = (command, args, extra) => {
    const line = [command].concat(args).join(" ");

    calls.push(line);
    options[line] = extra;

    if (
      command === "df" &&
      world.freeHere &&
      args[args.length - 1] !== world.root
    ) {
      return answer(
        `Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/home 101000000 60000000 ${Math.floor(world.freeHere / 1024)} 60% /home\n`,
      );
    }

    if (command === "df") {
      return world.free === null
        ? answer("", 1, `df: ${args[1]}: No such file or directory`)
        : answer(
            `Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/root 101000000 60000000 ${Math.floor(world.free / 1024)} 60% /\n`,
          );
    }

    if (world.missing) {
      return {
        status: null,
        error: Object.assign(new Error("spawnSync docker ENOENT"), {
          code: "ENOENT",
        }),
      };
    }

    if (line === "docker compose ps --all --quiet") {
      return world.psFails
        ? answer("", 1, "Cannot connect to the Docker daemon")
        : answer(
            world.containers
              .filter((container) => {
                return container.ours;
              })
              .map((container) => {
                return `${container.id}\n`;
              })
              .join(""),
          );
    }

    if (line === "docker ps --all --quiet --no-trunc") {
      return world.psFails
        ? answer("", 1, "Cannot connect to the Docker daemon")
        : answer(
            world.containers
              .map((container) => {
                return `${container.id}\n`;
              })
              .join(""),
          );
    }

    if (args[0] === "inspect" && args[2] === "{{.Image}}") {
      return answer(
        args
          .slice(3)
          .map((id) => {
            return `${
              world.containers.find((container) => {
                return container.id === id;
              }).image
            }\n`;
          })
          .join(""),
      );
    }

    if (args[0] === "image" && args[1] === "inspect") {
      const found = args.slice(2).filter((id) => {
        return world.images[id];
      });
      const gone = args.slice(2).filter((id) => {
        return !world.images[id];
      });

      return answer(
        JSON.stringify(
          found.map((id) => {
            return world.images[id];
          }),
        ),
        gone.length > 0 ? 1 : 0,
        gone.length > 0 ? `Error: No such image: ${gone[0]}` : "",
      );
    }

    if (line === "docker info --format {{.DockerRootDir}}") {
      return world.root === null
        ? answer("", 1, "Cannot connect to the Docker daemon")
        : answer(`${world.root}\n`);
    }

    if (line === "docker compose config --format json") {
      return world.services === null
        ? answer("", 1, "no configuration file provided: not found")
        : answer(
            JSON.stringify(
              Object.assign(
                world.project === null ? {} : { name: world.project },
                { services: world.services },
              ),
            ),
          );
    }

    if (line === `docker ps --all ${PROJECT_LABEL_ARGS}`) {
      return labelsOf(world.containers);
    }

    if (line === `docker volume ls ${PROJECT_LABEL_ARGS}`) {
      return labelsOf(world.volumes);
    }

    if (line === `docker network ls ${PROJECT_LABEL_ARGS}`) {
      return labelsOf(world.networks);
    }

    if (
      line ===
      "docker image ls --no-trunc --filter reference=oneuptime/* --format {{.ID}}"
    ) {
      return answer(
        Object.keys(world.images)
          .filter((id) => {
            return hasName(world.images[id], "oneuptime/");
          })
          .map((id) => {
            return `${id}\n`;
          })
          .join(""),
      );
    }

    if (args[0] === "image" && args[1] === "rm") {
      const references = args.slice(2);
      const refused = references.find((reference) => {
        return world.refuse[reference];
      });

      if (refused) {
        return answer("", 1, world.refuse[refused]);
      }

      const id = Object.keys(world.images).find((key) => {
        return (
          references.indexOf(key) !== -1 ||
          world.images[key].RepoTags.some((tag) => {
            return references.indexOf(tag) !== -1;
          })
        );
      });

      world.free += world.images[id].Size;
      delete world.images[id];

      return answer(`Deleted: ${id}\n`);
    }

    return answer("", 1, `unknown command: ${line}`);
  };

  return {
    world: world,
    calls: calls,
    options: options,
    runCommand: runCommand,
  };
}

// A folder as a Compose install has it, with `config` as config.env (null: none) and `recorded` written down.
function workspace(config, recorded) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-images-"));

  if (config !== null) {
    fs.writeFileSync(
      path.join(directory, "config.env"),
      config === undefined ? "HOST=oneuptime.example.com\n" : config,
    );
  }

  if (recorded) {
    fs.mkdirSync(path.join(directory, ".oneuptime"));
    fs.writeFileSync(
      path.join(directory, OLD_IMAGES_FILE),
      `${recorded.join("\n")}\n`,
    );
  }

  return directory;
}

const recordedIn = (directory) => {
  const file = path.join(directory, OLD_IMAGES_FILE);

  return fs.existsSync(file)
    ? fs.readFileSync(file, "utf8").trim().split("\n")
    : null;
};

const removals = (calls) => {
  return calls.filter((call) => {
    return call.startsWith("docker image rm ");
  });
};

describe("which images are OneUptime's", () => {
  test("by a oneuptime/ name, a tag or the digest an image whose tag moved keeps, or by the label OneUptime's Dockerfiles give, for an image left with no name at all", () => {
    expect(isOneUptimeImage(IMAGES_AFTER_AN_UPDATE[APP])).toBe(true);
    expect(isOneUptimeImage(IMAGES_AFTER_AN_UPDATE[OLD_APP])).toBe(true);
    expect(
      isOneUptimeImage(
        image(imageId("9"), GB, [], {
          Config: {
            Labels: { "org.opencontainers.image.vendor": "OneUptime" },
          },
        }),
      ),
    ).toBe(true);
    expect(isOneUptimeImage(IMAGES_AFTER_AN_UPDATE[POSTGRES])).toBe(false);
    expect(isOneUptimeImage(IMAGES_AFTER_AN_UPDATE[THEIRS])).toBe(false);
    expect(
      isOneUptimeImage(image(imageId("9"), GB, ["example/oneuptime/app:1"])),
    ).toBe(false);
  });

  test.each([
    "rust/Dockerfile.app",
    "rust/Dockerfile.probe",
    "rust/Dockerfile.runner",
    "packages/Nginx/Dockerfile.tpl",
  ])("the label is the one %s gives its image", (relativePath) => {
    const dockerfile = fs.readFileSync(
      path.join(REPO_ROOT, relativePath),
      "utf8",
    );

    expect(dockerfile).toContain(
      'LABEL org.opencontainers.image.vendor="OneUptime"',
    );
  });

  test("names as the compose files write them and as Docker lists them compare as one", () => {
    expect(normalizedReference("docker.io/library/postgres:15")).toBe(
      "postgres:15",
    );
    expect(normalizedReference("postgres")).toBe("postgres:latest");
    expect(normalizedReference("docker.io/oneuptime/app:release")).toBe(
      "oneuptime/app:release",
    );
    expect(normalizedReference("localhost:5000/app")).toBe(
      "localhost:5000/app:latest",
    );
    expect(normalizedReference(`postgres@sha256:${"e".repeat(64)}`)).toBe(
      `postgres@sha256:${"e".repeat(64)}`,
    );
  });
});

describe("room for the new release's images (#12845)", () => {
  const described = [
    { id: APP, size: 2.5 * GB, tags: [], oneuptime: true },
    { id: NGINX, size: 0.5 * GB, tags: [], oneuptime: true },
    { id: POSTGRES, size: 0.4 * GB, tags: [], oneuptime: false },
  ];

  test("about as much as OneUptime's own images that run take, the datastores' left out, and 2 GB for the databases besides", () => {
    expect(ROOM_FOR_DATABASES_BYTES).toBe(2 * GB);
    expect(roomForNewImages(described, 5 * GB, 0)).toEqual({
      estimate: 3 * GB,
      files: 0,
      needed: 5 * GB,
      free: 5 * GB,
      enough: true,
    });
    expect(roomForNewImages(described, 4.9 * GB, 0).enough).toBe(false);
  });

  test("the release's files count with them, where git is about to write those on the same disk (#20761)", () => {
    // Twice what one took: 192 MiB from 18.6.0 to 18.8.0.
    expect(ROOM_FOR_FILES_BYTES).toBeGreaterThan(2 * 192 * 1024 * 1024);
    expect(
      roomForNewImages(described, 5 * GB, ROOM_FOR_FILES_BYTES),
    ).toMatchObject({ needed: 5.5 * GB, enough: false });
    expect(
      roomForNewImages(described, 5.5 * GB, ROOM_FOR_FILES_BYTES).enough,
    ).toBe(true);
  });

  test("no answer when none of OneUptime's images runs, or the free space is not known", () => {
    expect(roomForNewImages(described.slice(2), GB, 0)).toBeNull();
    expect(roomForNewImages([], GB, 0)).toBeNull();
    expect(roomForNewImages(described, null, 0)).toBeNull();
  });
});

describe("npm run update's check before it fetches the release (#12845, #20761)", () => {
  const running = {
    images: {
      [OLD_APP]: image(OLD_APP, 2.4 * GB, ["oneuptime/app:release"]),
      [NGINX]: image(NGINX, 0.1 * GB, ["oneuptime/nginx:release"]),
      [POSTGRES]: image(POSTGRES, 0.4 * GB, ["postgres:15"]),
    },
    containers: [
      { id: "a".repeat(64), image: OLD_APP, ours: true },
      { id: "c".repeat(64), image: NGINX, ours: true },
      { id: "b".repeat(64), image: POSTGRES, ours: true },
      { id: "d".repeat(64), image: THEIR_PROBE, ours: false },
    ],
  };

  const check = (directory, docker, env) => {
    const lines = [];
    const goesOn = checkBeforeUpdate({
      cwd: directory,
      env: env || {},
      log: (line) => {
        lines.push(line);
      },
      runCommand: docker.runCommand,
    });

    return { goesOn: goesOn, lines: lines };
  };

  test("with too little room, it stops before anything changes, and says how much to free and how", () => {
    const directory = workspace();
    const docker = fakeDocker(Object.assign({ free: 4 * GB }, running));

    try {
      const result = check(directory, docker);

      expect(result.goesOn).toBe(false);
      expect(result.lines).toEqual([
        "  ✗ Only 4 GB is free at /var/lib/docker, where Docker keeps its images. The new release's images take about 2.5 GB, as the ones that run now do, its files 0.5 GB, and the databases need 2 GB besides while they download: free up 1 GB, then run npm run update again. npm run cleanup removes the images of earlier releases that no container uses. Nothing was updated or restarted, and the checkout is where it was.",
        "    To update anyway: ONEUPTIME_SKIP_DISK_CHECK=true npm run update",
      ]);
      expect(docker.calls).toContain("df -Pk -- /var/lib/docker");
      expect(recordedIn(directory)).toBeNull();
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("the files need room where the checkout is, on a disk of its own too", () => {
    const directory = workspace();

    try {
      const full = check(
        directory,
        fakeDocker(
          Object.assign({ free: 4.6 * GB, freeHere: 0.2 * GB }, running),
        ),
      );

      // The images have room: the files are not on Docker's disk.
      expect(full.goesOn).toBe(false);
      expect(full.lines).toEqual([
        `  ✗ Only 0.2 GB is free at ${directory}, where this checkout is, and a release's files take about 0.5 GB: free up that much, then run npm run update again. Nothing was updated or restarted, and the checkout is where it was.`,
        "    To update anyway: ONEUPTIME_SKIP_DISK_CHECK=true npm run update",
      ]);

      const roomy = check(
        directory,
        fakeDocker(
          Object.assign({ free: 4.6 * GB, freeHere: 0.6 * GB }, running),
        ),
      );

      expect(roomy).toEqual({ goesOn: true, lines: [] });

      // Nothing runs, and Docker says nothing: the files still need theirs.
      expect(
        check(directory, fakeDocker({ psFails: true, freeHere: 0.2 * GB }))
          .goesOn,
      ).toBe(false);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("with room, it goes on in silence, and writes down the images this install runs, to the ones written down before", () => {
    const directory = workspace(undefined, [OLD_CLICKHOUSE]);
    const docker = fakeDocker(Object.assign({ free: 40 * GB }, running));

    try {
      const result = check(directory, docker);

      expect(result.goesOn).toBe(true);
      expect(result.lines).toEqual([]);
      expect(recordedIn(directory)).toEqual([
        OLD_CLICKHOUSE,
        OLD_APP,
        NGINX,
        POSTGRES,
      ]);
      // This install's containers only: not the other project's.
      expect(recordedIn(directory)).not.toContain(THEIR_PROBE);
      expect(docker.calls.slice(0, 3)).toEqual([
        "docker compose ps --all --quiet",
        `docker inspect --format {{.Image}} ${"a".repeat(64)} ${"c".repeat(64)} ${"b".repeat(64)}`,
        `docker image inspect ${OLD_APP} ${NGINX} ${POSTGRES}`,
      ]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test.each([
    ["in the shell", { ONEUPTIME_SKIP_DISK_CHECK: "true" }, ""],
    ["in config.env", {}, "ONEUPTIME_SKIP_DISK_CHECK=true\n"],
  ])(
    "ONEUPTIME_SKIP_DISK_CHECK=true %s goes on with too little room, and still writes the images down",
    (_where, env, config) => {
      const directory = workspace(`HOST=oneuptime.example.com\n${config}`);
      const docker = fakeDocker(Object.assign({ free: 1 * GB }, running));

      try {
        const result = check(directory, docker, env);

        expect(result.goesOn).toBe(true);
        expect(result.lines).toEqual([]);
        expect(docker.calls).not.toContain("df -Pk -- /var/lib/docker");
        expect(recordedIn(directory)).toEqual([OLD_APP, NGINX, POSTGRES]);
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    },
  );

  test("the setting is one the update reads outside the containers", () => {
    expect(READ_OUTSIDE_CONTAINERS).toEqual(
      expect.arrayContaining([
        "ONEUPTIME_SKIP_DISK_CHECK",
        "ONEUPTIME_KEEP_OLD_IMAGES",
      ]),
    );
  });

  test.each([
    ["Docker is not installed", { missing: true }],
    ["Docker does not answer", { psFails: true }],
  ])(
    "%s: it goes on in silence, as npm start says what is wrong with Docker, and writes nothing down",
    (_case, given) => {
      const directory = workspace();
      const docker = fakeDocker(
        Object.assign({ free: 1 * GB }, running, given),
      );

      try {
        const result = check(directory, docker);

        expect(result.goesOn).toBe(true);
        expect(result.lines).toEqual([]);
        expect(recordedIn(directory)).toBeNull();
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    },
  );

  test("nothing of this install runs: nothing to estimate the images from, so it asks for the files' room alone", () => {
    const directory = workspace();
    const docker = fakeDocker({
      free: 1 * GB,
      images: running.images,
      containers: [{ id: "d".repeat(64), image: THEIR_PROBE, ours: false }],
    });

    try {
      const result = check(directory, docker);

      expect(result.goesOn).toBe(true);
      expect(result.lines).toEqual([]);
      expect(docker.calls).toEqual([
        "docker compose ps --all --quiet",
        `df -Pk -- ${directory}`,
      ]);
      expect(recordedIn(directory)).toBeNull();
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test.each([
    ["Docker does not say where it keeps its data", { root: null }],
    [
      "the disk cannot be read, as with Docker Desktop's virtual machine",
      { free: null },
    ],
  ])("%s: it goes on, and still writes the images down", (_case, given) => {
    const directory = workspace();
    const docker = fakeDocker(Object.assign({}, running, given));

    try {
      const result = check(directory, docker);

      expect(result.goesOn).toBe(true);
      expect(result.lines).toEqual([]);
      expect(recordedIn(directory)).toEqual([OLD_APP, NGINX, POSTGRES]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});

describe("another look just before the pull, as the backup since the first took room (#20761)", () => {
  const running = {
    images: { [OLD_APP]: image(OLD_APP, 2.5 * GB, ["oneuptime/app:release"]) },
    containers: [{ id: "a".repeat(64), image: OLD_APP, ours: true }],
  };
  const look = (given, env = {}) => {
    const directory = workspace();
    const lines = [];

    try {
      return {
        goesOn: hasRoomToPull({
          cwd: directory,
          env: env,
          log: (line) => {
            lines.push(line);
          },
          runCommand: fakeDocker(Object.assign({}, running, given)).runCommand,
          command: "npm run upgrade",
          stands: "OneUptime 18.8.0 still runs as it was.",
        }),
        lines: lines,
      };
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  };

  test("the files are here by then, so the images' room is enough", () => {
    expect(look({ free: 4.6 * GB })).toEqual({ goesOn: true, lines: [] });
  });

  test("without it, it says how much to free, and where that leaves things", () => {
    expect(look({ free: 3 * GB })).toEqual({
      goesOn: false,
      lines: [
        "  ✗ Only 3 GB is free at /var/lib/docker, where Docker keeps its images. The new release's images take about 2.5 GB, as the ones that run now do, and the databases need 2 GB besides while they download: free up 1.5 GB, then run npm run upgrade again. npm run cleanup removes the images of earlier releases that no container uses. OneUptime 18.8.0 still runs as it was.",
        "    To update anyway: ONEUPTIME_SKIP_DISK_CHECK=true npm run upgrade",
      ],
    });
  });

  test.each([
    ["the check is skipped", {}, { ONEUPTIME_SKIP_DISK_CHECK: "true" }],
    ["Docker does not answer", { psFails: true }, {}],
    ["the disk is not known", { free: null }, {}],
  ])("%s: it goes on in silence", (_case, given, env) => {
    expect(look(Object.assign({ free: 1 * GB }, given), env)).toEqual({
      goesOn: true,
      lines: [],
    });
  });
});

describe("removing the images of earlier releases (#12845)", () => {
  const remove = (directory, docker, given) => {
    const lines = [];
    const result = removeOldImages({
      cwd: directory,
      env: (given && given.env) || {},
      argv: (given && given.argv) || [],
      log: (line) => {
        lines.push(line);
      },
      runCommand: docker.runCommand,
    });

    return { result: result, lines: lines };
  };

  const afterAnUpdate = (extra) => {
    return fakeDocker(
      Object.assign(
        {
          free: 10 * GB,
          images: IMAGES_AFTER_AN_UPDATE,
          containers: CONTAINERS_AFTER_AN_UPDATE,
        },
        extra || {},
      ),
    );
  };

  test("those no container uses and the compose files do not name go: the ones left with no tag, and the tagged ones this install ran; the space they freed is said", () => {
    const directory = workspace(undefined, [OLD_APP, POSTGRES, OLD_CLICKHOUSE]);
    const docker = afterAnUpdate();

    try {
      const { result, lines } = remove(directory, docker);

      expect(lines).toEqual([
        "",
        HEADING,
        `  ✓ Removed 2 images no container uses, which freed 3 GB: ${shortId("2")} and clickhouse/clickhouse-server:25.8.`,
        "  ! Kept oneuptime/probe:17.2.0, which no container uses but which is not known to be this installation's, so another installation on this server may still need it.",
        "    Once nothing needs it: docker image rm oneuptime/probe:17.2.0",
      ]);
      // By its ID an image with no tag, by its tags one with them.
      expect(removals(docker.calls)).toEqual([
        `docker image rm ${OLD_APP}`,
        "docker image rm clickhouse/clickhouse-server:25.8",
      ]);
      expect(result.failed).toEqual([]);
      expect(
        result.spared.map((spared) => {
          return [spared.image.id, spared.reason];
        }),
      ).toEqual([[OLD_PROBE, SPARED.notThisInstalls]]);
      // What runs, what the compose files name, the tagged one nothing wrote down, another OneUptime's and another project's image stay.
      expect(Object.keys(docker.world.images).sort()).toEqual(
        [APP, OLD_PROBE, POSTGRES, NGINX, THEIR_PROBE, THEIRS].sort(),
      );
      // Only what is still there stays written down.
      expect(recordedIn(directory)).toEqual([POSTGRES]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("never forced, never a volume, never a prune of the whole server", () => {
    const directory = workspace(undefined, [OLD_APP, POSTGRES, OLD_CLICKHOUSE]);
    const docker = afterAnUpdate();

    try {
      remove(directory, docker);

      // The projects' volumes and networks are listed, never changed.
      expect(docker.calls).toContain(
        'docker volume ls --filter label=com.docker.compose.project --format {{.Label "com.docker.compose.project"}}',
      );

      for (const call of docker.calls) {
        expect(call).not.toMatch(/(^| )(-f|--force|prune)( |$)/);
        expect(call).not.toMatch(/^docker (volume|network) (?!ls )/);
      }
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("Docker is asked in the oneuptime folder, with config.env's settings, as npm start asks it", () => {
    const directory = workspace(
      "HOST=oneuptime.example.com\nCOMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml\n",
    );
    const docker = afterAnUpdate();

    try {
      remove(directory, docker);

      const asked = docker.options["docker compose config --format json"];

      expect(asked.cwd).toBe(directory);
      expect(asked.env.COMPOSE_FILE).toBe(
        "docker-compose.yml:docker-compose.scale.yml",
      );
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  /*
   * With COMPOSE_FILE set, Compose reads docker-compose.override.yml only
   * when it is named, and WithConfig.sh names it (ComposeFiles.js). Read
   * without it, an image only the override names was no image of this
   * install's, and went once no container used it (#13083).
   */
  test("with the low-RAM overlay on, docker-compose.override.yml is read too, as npm start reads it", () => {
    const directory = workspace(
      "HOST=oneuptime.example.com\nONEUPTIME_COMPOSE_OVERLAY=low-ram\n",
      [OLD_APP],
    );
    const docker = afterAnUpdate();

    fs.writeFileSync(
      path.join(directory, "docker-compose.override.yml"),
      "services: {}\n",
    );

    try {
      remove(directory, docker);
      checkBeforeUpdate({
        cwd: directory,
        env: {},
        log: () => {},
        runCommand: docker.runCommand,
      });

      for (const line of [
        "docker compose config --format json",
        "docker compose ps --all --quiet",
      ]) {
        expect(docker.options[line].env.COMPOSE_FILE).toBe(
          "docker-compose.yml:docker-compose.low-ram.yml:docker-compose.override.yml",
        );
      }
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("one Docker refuses is said, with Docker's reason, and stays written down for the next try; the others go", () => {
    const directory = workspace(undefined, [OLD_APP, POSTGRES, OLD_CLICKHOUSE]);
    const docker = afterAnUpdate({
      refuse: {
        "clickhouse/clickhouse-server:25.8": `Error response from daemon: conflict: unable to delete ${shortId("5")} (cannot be forced) - image has dependent child images`,
      },
    });

    try {
      const { result, lines } = remove(directory, docker);

      expect(lines.slice(2, 4)).toEqual([
        `  ✓ Removed the image no container uses, which freed 2.4 GB: ${shortId("2")}.`,
        `  ! Could not remove clickhouse/clickhouse-server:25.8: Error response from daemon: conflict: unable to delete ${shortId("5")} (cannot be forced) - image has dependent child images. npm run cleanup tries again.`,
      ]);
      expect(result.failed.length).toBe(1);
      expect(recordedIn(directory)).toEqual([POSTGRES, OLD_CLICKHOUSE]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("none to remove: said in a line, without asking the disk; an image written down that is gone is no longer written down", () => {
    const directory = workspace(undefined, [imageId("9")]);
    const docker = fakeDocker({
      images: {
        [APP]: IMAGES_AFTER_AN_UPDATE[APP],
        [POSTGRES]: IMAGES_AFTER_AN_UPDATE[POSTGRES],
      },
      containers: CONTAINERS_AFTER_AN_UPDATE.slice(0, 2),
    });

    try {
      const { result, lines } = remove(directory, docker);

      expect(lines).toEqual(["", HEADING, "  ✓ None to remove."]);
      expect(result.removed).toEqual([]);
      expect(removals(docker.calls)).toEqual([]);
      expect(docker.calls).not.toContain("df -Pk /var/lib/docker");
      expect(recordedIn(directory)).toBeNull();
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test.each([
    [
      "the compose files cannot be rendered",
      { services: null },
      "  ! None was removed, as Docker did not say which images the compose files name. npm run cleanup tries again.",
    ],
    [
      "Docker does not say what its containers run",
      { psFails: true },
      "  ! None was removed, as Docker did not say which images the containers use. npm run cleanup tries again.",
    ],
    [
      "Docker is not installed",
      { missing: true },
      "  ! None was removed, as Docker did not say which images the compose files name. npm run cleanup tries again.",
    ],
  ])(
    "%s: none is removed, as one could be in use, and what is written down stays",
    (_case, given, said) => {
      const directory = workspace(undefined, [OLD_APP]);
      const docker = afterAnUpdate(given);

      try {
        const { lines } = remove(directory, docker);

        expect(lines).toEqual(["", HEADING, said]);
        expect(removals(docker.calls)).toEqual([]);
        expect(recordedIn(directory)).toEqual([OLD_APP]);
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    },
  );

  test.each([
    [
      "npm run update -- --keep-old-images",
      ["--after-update", "--keep-old-images"],
      {},
      "",
      "--keep-old-images",
    ],
    [
      "ONEUPTIME_KEEP_OLD_IMAGES=true in the shell",
      ["--after-update"],
      { ONEUPTIME_KEEP_OLD_IMAGES: "true" },
      "",
      "ONEUPTIME_KEEP_OLD_IMAGES=true",
    ],
    [
      "ONEUPTIME_KEEP_OLD_IMAGES=true in config.env",
      ["--after-update"],
      {},
      "ONEUPTIME_KEEP_OLD_IMAGES=true\n",
      "ONEUPTIME_KEEP_OLD_IMAGES=true",
    ],
  ])(
    "after an update, %s keeps them, without asking Docker",
    (_case, argv, env, config, why) => {
      const directory = workspace(`HOST=oneuptime.example.com\n${config}`, [
        OLD_APP,
      ]);
      const docker = afterAnUpdate();

      try {
        const { result, lines } = remove(directory, docker, {
          argv: argv,
          env: env,
        });

        expect(result.kept).toBe(true);
        expect(lines).toEqual([
          "",
          HEADING,
          `  ✓ Kept them, as ${why} says. npm run cleanup removes the ones no container uses.`,
        ]);
        expect(docker.calls).toEqual([]);
        expect(readOldImages(directory, fs)).toEqual([OLD_APP]);
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    },
  );

  test("npm run cleanup is asked for: it removes them whatever ONEUPTIME_KEEP_OLD_IMAGES says", () => {
    const directory = workspace(
      "HOST=oneuptime.example.com\nONEUPTIME_KEEP_OLD_IMAGES=true\n",
      [OLD_APP],
    );
    const docker = afterAnUpdate();

    try {
      const { result } = remove(directory, docker, {
        env: { ONEUPTIME_KEEP_OLD_IMAGES: "true" },
      });

      expect(result.kept).toBe(false);
      expect(removals(docker.calls)).toContain(`docker image rm ${OLD_APP}`);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("an image of an earlier release whose digest is all Docker lists it by is found even when nothing wrote it down", () => {
    const directory = workspace();
    const docker = afterAnUpdate();

    try {
      remove(directory, docker);

      expect(removals(docker.calls)).toEqual([`docker image rm ${OLD_APP}`]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("pure: in use or named by the compose files, an image stays", () => {
    const images = [
      { id: APP, size: 0, tags: ["oneuptime/app:release"], oneuptime: true },
      {
        id: NGINX,
        size: 0,
        tags: ["oneuptime/nginx:release"],
        oneuptime: true,
      },
      { id: OLD_APP, size: 0, tags: [], oneuptime: true },
      {
        id: POSTGRES,
        size: 0,
        tags: ["docker.io/library/postgres:15"],
        oneuptime: false,
      },
    ];

    expect(
      oldImagesOf(
        images,
        [APP],
        ["oneuptime/nginx:release", "postgres:15"],
      ).map((old) => {
        return old.id;
      }),
    ).toEqual([OLD_APP]);
  });

  /*
   * A second OneUptime on this server - a staging copy, or one APP_TAG pins
   * to another release - has no container while it is down. Its images went
   * with the old ones, and its next start had to download them again, or
   * could not start at all with no route to Docker Hub (#13083).
   */
  describe("an image another installation may still need stays (#13083)", () => {
    const STAGING_VOLUMES = [{ project: "staging" }, { project: "staging" }];

    // The staging copy, pinned to 17.2.0 and stopped with docker compose down: its volumes are all Docker shows of it.
    const withStaging = (extra) => {
      return afterAnUpdate(
        Object.assign(
          {
            images: Object.assign({}, IMAGES_AFTER_AN_UPDATE, {
              [STAGING_APP]: image(STAGING_APP, 2.4 * GB, [
                "oneuptime/app:17.2.0",
              ]),
            }),
            volumes: OWN_VOLUMES.concat(STAGING_VOLUMES),
          },
          extra || {},
        ),
      );
    };

    test("a tagged image of another release that no container uses and this install never ran stays, and is said, with the command that removes it", () => {
      const directory = workspace(undefined, [OLD_APP, POSTGRES]);
      const docker = withStaging();

      try {
        const { result, lines } = remove(directory, docker);

        expect(lines).toEqual([
          "",
          HEADING,
          `  ✓ Removed the image no container uses, which freed 2.4 GB: ${shortId("2")}.`,
          "  ! Kept oneuptime/probe:17.2.0 and oneuptime/app:17.2.0, which no container uses but which are not known to be this installation's, so another installation on this server may still need them.",
          "    Once nothing needs them: docker image rm oneuptime/probe:17.2.0 oneuptime/app:17.2.0",
        ]);
        expect(removals(docker.calls)).toEqual([`docker image rm ${OLD_APP}`]);
        expect(docker.world.images[STAGING_APP]).toBeDefined();
        expect(
          result.spared.map((spared) => {
            return spared.reason;
          }),
        ).toEqual([SPARED.notThisInstalls, SPARED.notThisInstalls]);
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    });

    test("a tagged image this install ran stays while Docker shows another Compose project here, and goes once it shows none", () => {
      const directory = workspace(undefined, [
        OLD_APP,
        POSTGRES,
        OLD_CLICKHOUSE,
      ]);
      const docker = withStaging();

      try {
        const { lines } = remove(directory, docker);

        expect(lines.slice(2)).toEqual([
          `  ✓ Removed the image no container uses, which freed 2.4 GB: ${shortId("2")}.`,
          "  ! Kept oneuptime/probe:17.2.0 and oneuptime/app:17.2.0, which no container uses but which are not known to be this installation's, so another installation on this server may still need them.",
          "  ! Kept clickhouse/clickhouse-server:25.8, which no container uses but which the Compose project staging on this server may still need.",
          "    Once nothing needs them: docker image rm oneuptime/probe:17.2.0 oneuptime/app:17.2.0 clickhouse/clickhouse-server:25.8",
        ]);
        // Still written down, for the next try.
        expect(recordedIn(directory)).toEqual([POSTGRES, OLD_CLICKHOUSE]);

        // The staging copy is gone, its volumes with it.
        docker.world.volumes = OWN_VOLUMES;
        remove(directory, docker);

        expect(removals(docker.calls)).toEqual([
          `docker image rm ${OLD_APP}`,
          "docker image rm clickhouse/clickhouse-server:25.8",
        ]);
        expect(recordedIn(directory)).toEqual([POSTGRES]);
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    });

    test.each([
      [
        "a container, running or stopped",
        {
          containers: CONTAINERS_AFTER_AN_UPDATE.concat([
            { id: "e".repeat(64), image: THEIRS, project: "tools" },
          ]),
        },
        "the Compose project tools",
      ],
      [
        "volumes left by docker compose down",
        { volumes: OWN_VOLUMES.concat([{ project: "tools" }]) },
        "the Compose project tools",
      ],
      [
        "a network",
        { networks: OWN_NETWORKS.concat([{ project: "tools" }]) },
        "the Compose project tools",
      ],
      [
        "two projects",
        {
          volumes: OWN_VOLUMES.concat(STAGING_VOLUMES),
          networks: OWN_NETWORKS.concat([{ project: "tools" }]),
        },
        "the Compose projects staging and tools",
      ],
    ])(
      "another project shows by %s: a tagged image this install ran stays",
      (_case, given, projects) => {
        const directory = workspace(undefined, [OLD_APP, OLD_CLICKHOUSE]);
        const docker = afterAnUpdate(given);

        try {
          const { lines } = remove(directory, docker);

          expect(lines).toContain(
            `  ! Kept clickhouse/clickhouse-server:25.8, which no container uses but which ${projects} on this server may still need.`,
          );
          expect(removals(docker.calls)).toEqual([
            `docker image rm ${OLD_APP}`,
          ]);
        } finally {
          fs.rmSync(directory, { recursive: true, force: true });
        }
      },
    );

    test.each([
      ["Docker does not list the projects' labels", { labelsFail: true }],
      ["Compose does not name this install's project", { project: null }],
    ])(
      "%s: a tagged image this install ran stays, and is said",
      (_case, given) => {
        const directory = workspace(undefined, [OLD_APP, OLD_CLICKHOUSE]);
        const docker = afterAnUpdate(given);

        try {
          const { result, lines } = remove(directory, docker);

          expect(lines).toContain(
            "  ! Kept clickhouse/clickhouse-server:25.8, which no container uses, as Docker did not say which other Compose projects on this server may need it. npm run cleanup tries again.",
          );
          expect(removals(docker.calls)).toEqual([
            `docker image rm ${OLD_APP}`,
          ]);
          expect(
            result.spared.map((spared) => {
              return spared.reason;
            }),
          ).toContain(SPARED.projectsUnknown);
        } finally {
          fs.rmSync(directory, { recursive: true, force: true });
        }
      },
    );

    test("Docker is asked which projects are here only when a tagged image this install ran could go", () => {
      const directory = workspace(undefined, [OLD_APP, POSTGRES]);
      const docker = afterAnUpdate();

      try {
        remove(directory, docker);

        expect(
          docker.calls.filter((call) => {
            return call.indexOf("label=com.docker.compose.project") !== -1;
          }),
        ).toEqual([]);
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    });

    test("pure: no tag goes; a tag goes only when this install ran it and no other project shows", () => {
      const untagged = { id: OLD_APP, size: 0, tags: [], oneuptime: true };
      const ran = {
        id: OLD_CLICKHOUSE,
        size: 0,
        tags: ["clickhouse/clickhouse-server:25.8"],
        oneuptime: false,
      };
      const notRun = {
        id: STAGING_APP,
        size: 0,
        tags: ["oneuptime/app:17.2.0"],
        oneuptime: true,
      };
      const reasonsOf = (sorted) => {
        return {
          remove: sorted.remove.map((image) => {
            return image.id;
          }),
          spare: sorted.spare.map((spared) => {
            return [spared.image.id, spared.reason];
          }),
        };
      };
      const old = [untagged, ran, notRun];
      const recorded = [OLD_APP, OLD_CLICKHOUSE];

      expect(reasonsOf(sortOldImages(old, recorded, []))).toEqual({
        remove: [OLD_APP, OLD_CLICKHOUSE],
        spare: [[STAGING_APP, SPARED.notThisInstalls]],
      });
      expect(reasonsOf(sortOldImages(old, recorded, ["staging"]))).toEqual({
        remove: [OLD_APP],
        spare: [
          [OLD_CLICKHOUSE, SPARED.otherProjects],
          [STAGING_APP, SPARED.notThisInstalls],
        ],
      });
      expect(reasonsOf(sortOldImages(old, recorded, null))).toEqual({
        remove: [OLD_APP],
        spare: [
          [OLD_CLICKHOUSE, SPARED.projectsUnknown],
          [STAGING_APP, SPARED.notThisInstalls],
        ],
      });
    });
  });
});

/*
 * Where npm run update checks the disk, and that npm run rollback does not:
 * NpmUpdate.test.js and NpmRollback.test.js.
 */
describe("npm run update, npm run rollback and npm run cleanup (#12845)", () => {
  test("the update and the rollback end with the removal, once the release they start is up; npm run cleanup runs it alone", () => {
    for (const name of ["update", "rollback"]) {
      const steps = ROOT_PACKAGE.scripts[name].split(" && ");

      expect(steps.slice(-2)).toEqual([
        "npm run start",
        "node ./Scripts/Install/OldImages.js --after-update",
      ]);
    }

    expect(ROOT_PACKAGE.scripts.cleanup).toBe(
      "node ./Scripts/Install/OldImages.js",
    );
  });

  test("run as a script, it never fails the update that is up: with no Docker at all it says so and exits 0", () => {
    const directory = workspace();
    const emptyPath = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-nopath-"),
    );

    try {
      const ran = spawnSync(
        process.execPath,
        [
          path.join(REPO_ROOT, "Scripts", "Install", "OldImages.js"),
          "--after-update",
        ],
        {
          cwd: directory,
          env: { PATH: emptyPath, HOME: directory },
          encoding: "utf8",
        },
      );

      expect(ran.status).toBe(0);
      expect(ran.stdout).toBe(
        `\n${HEADING}\n  ! None was removed, as Docker did not say which images the compose files name. npm run cleanup tries again.\n`,
      );
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
      fs.rmSync(emptyPath, { recursive: true, force: true });
    }
  });
});

describe("the Docker Compose guide (#12845)", () => {
  const DOCS = path.join(
    REPO_ROOT,
    "packages",
    "App",
    "FeatureSet",
    "Docs",
    "Content",
  );
  const LANGUAGES = fs.readdirSync(DOCS).filter((language) => {
    return fs.existsSync(
      path.join(DOCS, language, "installation", "docker-compose.md"),
    );
  });
  const updateSectionOf = (language) => {
    const guide = fs.readFileSync(
      path.join(DOCS, language, "installation", "docker-compose.md"),
      "utf8",
    );
    const start = guide.indexOf(
      "```bash\ngit checkout release\nnpm run update\n```",
    );

    return guide.slice(start, guide.indexOf("\n## ", start));
  };

  test("is read in every docs language", () => {
    expect(LANGUAGES.length).toBe(17);
  });

  test.each(LANGUAGES)(
    "%s: the update section says what the update checks, removes and keeps, with the commands that do it",
    (language) => {
      const section = updateSectionOf(language);

      for (const code of [
        "`ONEUPTIME_SKIP_DISK_CHECK=true npm run update`",
        "`npm run update -- --keep-old-images`",
        "`ONEUPTIME_KEEP_OLD_IMAGES=true`",
        "`npm run cleanup`",
        // What removes an image kept for another installation (#13083).
        "`docker image rm`",
      ]) {
        expect({ language, code, said: section.includes(code) }).toEqual({
          language,
          code,
          said: true,
        });
      }
    },
  );

  test("in English, with the numbers the update goes by", () => {
    const section = updateSectionOf("en");

    expect(ROOM_FOR_DATABASES_BYTES).toBe(2 * GB);
    expect(section).toContain(
      "about as much as the OneUptime images that run now take, and 2 GB for the databases besides.",
    );
    expect(section).toContain(
      "Once the new release is up, it removes the images of earlier releases that no container uses",
    );
    expect(section).toContain(
      "never an image a container uses, and never a volume.",
    );
    // #13083: what it keeps for another installation, and says.
    expect(section).toContain(
      "It removes only OneUptime's images left with no tag and the ones this installation ran,",
    );
    expect(section).toContain(
      "An image with a tag stays while another installation on the server may still need it, such as a stopped staging copy: it is named, with the `docker image rm` that removes it once nothing needs it.",
    );
  });
});
