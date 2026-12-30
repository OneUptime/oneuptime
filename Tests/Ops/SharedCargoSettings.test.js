"use strict";

/**
 * .cargo/config.toml holds Cargo's settings for both Rust workspaces, rust/ and
 * ee/Rust/: Cargo reads it from the folder it runs in and from every folder
 * above. An image has only what its Dockerfile copies, so one that builds the
 * server or the agent copies it beside rust/ first. Without it the build works
 * all the same, and the program only holds on to its memory for longer than it
 * should (JEMALLOC_SYS_WITH_MALLOC_CONF).
 */

const { spawnSync } = require("child_process");
const fs = require("fs");
const path = require("path");

const yaml = require("js-yaml");

const { parseCopy } = require("./Utils/DockerfileContext");
const {
  ancestry,
  gitEnvironment,
  instructions,
  parseStages,
} = require("./Utils/DockerfileTemplate");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
// The Community server, the Enterprise one by its Dockerfile's argument, and
// the agent: the programs that allocate with jemalloc.
const BUILDS_ONE =
  /\bcargo build\b.* (--bin (oneuptime|"?\$\{ENTERPRISE_BIN\}"?)|-p oneuptime-agent)( |$)/;

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

/*
 * Each stage of a Dockerfile that builds one of them, with where it and the
 * stages it is built from have put each folder of the repository by then.
 */
function buildsOf(dockerfile) {
  const stages = parseStages(dockerfile);
  return stages.flatMap((stage) => {
    const steps = ancestry(stages, stage.name)
      .reverse()
      .flatMap((one) => {
        return instructions(one.body).map((step) => {
          return { step, isOwn: one === stage };
        });
      });
    const build = steps.findIndex(({ step, isOwn }) => {
      return isOwn && BUILDS_ONE.test(step);
    });
    let folder = "/";
    const copied = {};
    for (const { step } of steps.slice(0, Math.max(build, 0))) {
      const moved = /^WORKDIR (\S+)$/i.exec(step);
      const copy = parseCopy(step);
      if (moved) {
        folder = path.posix.resolve(folder, moved[1]);
      } else if (copy && copy.from === undefined) {
        for (const source of copy.sources) {
          copied[path.posix.join(source, ".")] = path.posix.resolve(
            folder,
            copy.destination,
          );
        }
      }
    }
    return build === -1 ? [] : [{ stage: stage.name, copied }];
  });
}

const dockerfiles = spawnSync("git", ["ls-files", "*Dockerfile*"], {
  cwd: REPO_ROOT,
  env: gitEnvironment(),
  encoding: "utf8",
})
  .stdout.split("\n")
  .filter((file) => {
    return /Dockerfile(\.[\w-]+)?$/.test(file);
  });

test("the images that build the server or the agent are found", () => {
  const found = dockerfiles.flatMap((file) => {
    return buildsOf(read(file)).map(({ stage }) => {
      return `${file}: ${stage}`;
    });
  });
  expect(found).toEqual([
    "rust/Dockerfile.app: binary",
    "rust/Dockerfile.app: enterprise-binary",
    "rust/Dockerfile.oneuptime-agent: builder",
    "rust/Dockerfile.probe: builder",
    "rust/Dockerfile.resource-ai-agent: builder",
  ]);
});

test("they copy Cargo's settings beside rust/ before they build it", () => {
  for (const file of dockerfiles) {
    for (const { stage, copied } of buildsOf(read(file))) {
      expect({ file, stage, settings: copied[".cargo"] }).toEqual({
        file,
        stage,
        settings: path.posix.join(copied.rust, "..", ".cargo"),
      });
    }
  }
});

test("a change of them is tested like one of rust/", () => {
  const { on } = yaml.load(read(".github/workflows/rust.yml"));
  expect(on.pull_request.paths).toContain(".cargo/**");
});

test("the settings say what the allocator does with its memory", () => {
  expect(read(".cargo/config.toml")).toMatch(
    /^JEMALLOC_SYS_WITH_MALLOC_CONF = "dirty_decay_ms:1000,thp:never"$/m,
  );
});

/*
 * The release builds the agent's packages with musl-gcc, which is the
 * distribution's GCC with musl's files: without this, the allocator does not
 * compile for arm64, and only the release would say so.
 */
test("the static arm64 programs do without the atomics of libgcc, which need glibc", () => {
  expect(read(".cargo/config.toml")).toMatch(
    /^CFLAGS_aarch64_unknown_linux_musl = "-mno-outline-atomics"$/m,
  );
});
