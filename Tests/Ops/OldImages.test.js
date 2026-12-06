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
  HEADING,
  isOneUptimeImage,
  roomForNewImages,
  normalizedReference,
  oldImagesOf,
  readOldImages,
  checkBeforeUpdate,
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
// The probe of a release APP_TAG named once.
const OLD_PROBE = imageId("3");
// The database, which runs.
const POSTGRES = imageId("4");
// The ClickHouse an earlier release ran.
const OLD_CLICKHOUSE = imageId("5");
// The new release's nginx, pulled, whose container is not made yet.
const NGINX = imageId("6");
// A second OneUptime on this server, whose probe runs.
const THEIR_PROBE = imageId("7");
// Another project's image no container uses.
const THEIRS = imageId("8");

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
  { id: "d".repeat(64), image: THEIR_PROBE, ours: false },
];

// What docker compose config renders with config.env: the images the compose files name.
const SERVICES = {
  app: { image: "oneuptime/app:release" },
  nginx: { image: "oneuptime/nginx:release" },
  postgres: { image: "postgres:15" },
  clickhouse: { image: "clickhouse/clickhouse-server:26.7.38.18" },
};

/*
 * A Docker that answers from `given`: its containers ({ id, image, ours }),
 * images (as docker image inspect describes them), the services Compose
 * renders (null: it fails), where it keeps its data (null: docker info
 * fails), the space free there (null: df fails), what docker image rm
 * refuses, and none at all (`missing`). Removing an image frees its size.
 */
function fakeDocker(given) {
  const world = {
    containers: given.containers || [],
    images: Object.assign({}, given.images || {}),
    services: given.services === undefined ? SERVICES : given.services,
    root: given.root === undefined ? DOCKER_ROOT : given.root,
    free: given.free === undefined ? 40 * GB : given.free,
    refuse: given.refuse || {},
    psFails: Boolean(given.psFails),
    missing: Boolean(given.missing),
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
        : answer(JSON.stringify({ services: world.services }));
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

  test.each(["App", "Probe", "Runner", "Nginx"])(
    "the label is the one packages/%s/Dockerfile.tpl gives its image",
    (name) => {
      const dockerfile = fs.readFileSync(
        path.join(REPO_ROOT, "packages", name, "Dockerfile.tpl"),
        "utf8",
      );

      expect(dockerfile).toContain(
        'LABEL org.opencontainers.image.vendor="OneUptime"',
      );
    },
  );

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
    expect(roomForNewImages(described, 5 * GB)).toEqual({
      estimate: 3 * GB,
      needed: 5 * GB,
      free: 5 * GB,
      enough: true,
    });
    expect(roomForNewImages(described, 4.9 * GB).enough).toBe(false);
  });

  test("no answer when none of OneUptime's images runs, or the free space is not known", () => {
    expect(roomForNewImages(described.slice(2), GB)).toBeNull();
    expect(roomForNewImages([], GB)).toBeNull();
    expect(roomForNewImages(described, null)).toBeNull();
  });
});

describe("npm run update's check before it pulls (#12845)", () => {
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
        "  ✗ Only 4 GB is free at /var/lib/docker, where Docker keeps its images. The new release's images take about 2.5 GB, as the ones that run now do, and the databases need 2 GB besides while they download: free up 0.5 GB, then run npm run update again. npm run cleanup removes the images of earlier releases that no container uses. Nothing was updated or restarted, and the checkout is where it was.",
        "    To update anyway: ONEUPTIME_SKIP_DISK_CHECK=true npm run update",
      ]);
      expect(docker.calls).toContain("df -Pk /var/lib/docker");
      expect(recordedIn(directory)).toBeNull();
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
        expect(docker.calls).not.toContain("df -Pk /var/lib/docker");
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

  test("nothing of this install runs: nothing to estimate from, so it goes on without asking the disk", () => {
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
      expect(docker.calls).toEqual(["docker compose ps --all --quiet"]);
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

  test("those written down and OneUptime's own that no container uses and the compose files do not name go, and the space they freed is said", () => {
    const directory = workspace(undefined, [OLD_APP, POSTGRES, OLD_CLICKHOUSE]);
    const docker = afterAnUpdate();

    try {
      const { result, lines } = remove(directory, docker);

      expect(lines).toEqual([
        "",
        HEADING,
        `  ✓ Removed 3 images no container uses, which freed 3.3 GB: ${shortId("2")}, clickhouse/clickhouse-server:25.8 and oneuptime/probe:17.2.0.`,
      ]);
      // By its ID an image with no tag, by its tags one with them.
      expect(removals(docker.calls)).toEqual([
        `docker image rm ${OLD_APP}`,
        "docker image rm clickhouse/clickhouse-server:25.8",
        "docker image rm oneuptime/probe:17.2.0",
      ]);
      expect(result.failed).toEqual([]);
      // What runs, what the compose files name, another OneUptime's and another project's image stay.
      expect(Object.keys(docker.world.images).sort()).toEqual(
        [APP, POSTGRES, NGINX, THEIR_PROBE, THEIRS].sort(),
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

      for (const call of docker.calls) {
        expect(call).not.toMatch(/(^| )(-f|--force|prune|volume)( |$)/);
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

  test("one Docker refuses is said, with Docker's reason, and stays written down for the next try; the others go", () => {
    const directory = workspace(undefined, [OLD_APP, POSTGRES, OLD_CLICKHOUSE]);
    const docker = afterAnUpdate({
      refuse: {
        "clickhouse/clickhouse-server:25.8": `Error response from daemon: conflict: unable to delete ${shortId("5")} (cannot be forced) - image has dependent child images`,
      },
    });

    try {
      const { result, lines } = remove(directory, docker);

      expect(lines.slice(2)).toEqual([
        `  ✓ Removed 2 images no container uses, which freed 2.7 GB: ${shortId("2")} and oneuptime/probe:17.2.0.`,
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

      expect(removals(docker.calls)).toEqual([
        `docker image rm ${OLD_APP}`,
        "docker image rm oneuptime/probe:17.2.0",
      ]);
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
  });
});
