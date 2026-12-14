"use strict";

/**
 * What keeps OneUptime's container images free of the dependency
 * vulnerabilities scanners reported in September 2026, pinned for every
 * Dockerfile.tpl in the repository.
 *
 * Scanned then (trivy and grype, the published `release` tags), almost none of
 * the findings came from our own dependencies - `npm audit` over every lockfile
 * was clean. They came from what the images carry around them:
 *
 *  - npm's bundled dependencies (tar, undici, brace-expansion, ip-address),
 *    nine CVEs in every Node image. Every Node image now runs
 *    Scripts/Docker/UpdateNpmCli.js, before any install, in the stage that
 *    ships (UpdateNpmCli.test.js covers the script itself).
 *  - The full Debian node images (buildpack-deps) under the Runner and E2E:
 *    compilers, kernel headers and ~70 -dev libraries, thousands of CVEs.
 *    No image may start FROM a full Debian node image.
 *  - Build toolchains left in production images: linux-libc-dev alone was
 *    ~1,900 CVEs in the Probe. A production image that installs a compiler
 *    must remove it after the last step that needs it.
 *  - Unused software: nginx modules nothing loads (tiff via libgd), a second
 *    set of Playwright browsers plus WebKit's libraries in E2E, an aedes
 *    example whose package.json is named like a malware package.
 *  - A stale collector pin in the Docker and Podman agents.
 *
 * Every check here reads the templates the way they are rendered for a real
 * build (DockerfileTemplate.render, both environments), and comments and
 * continuation lines are folded first (instructions()), so a check can never
 * be satisfied by prose.
 *
 * It also holds the images to shipping no tests, which ClamAV found in them in
 * November 2026 (see "the images that ship carry no tests" below).
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const yaml = require("js-yaml");
const { spawnSync } = require("child_process");

const {
  render,
  parseStages,
  ancestry,
  instructions,
  findTemplates,
} = require("./Utils/DockerfileTemplate");
const { parseCopy } = require("./Utils/DockerfileContext");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

function readJson(relativePath) {
  return JSON.parse(read(relativePath));
}

// The App's web frontends: each is bundled in the build, and served from its bundle.
const WEB_FRONTENDS = [
  "Accounts",
  "Dashboard",
  "AdminDashboard",
  "StatusPage",
  "PublicDashboard",
];

const TEMPLATES = findTemplates(REPO_ROOT);
const ENVIRONMENTS = ["production", "development"];

function renderTemplate(template, environment) {
  return render(read(template), environment, {
    fileExists: (relativePath) => {
      return fs.existsSync(path.join(REPO_ROOT, relativePath));
    },
  });
}

/** Every stage of a rendered template, with its instructions. */
function stagesOf(template, environment) {
  return parseStages(renderTemplate(template, environment)).map((stage) => {
    return { ...stage, instructions: instructions(stage.body) };
  });
}

/**
 * The stages a build of this template ships: the last stage, and for the App
 * its two edition targets. Each is returned with its ancestry, nearest first;
 * an unnamed last stage built FROM a stage (the Nginx image's, FROM base)
 * has that stage's ancestry after it.
 */
function shippedStages(stages) {
  const targets = stages.filter((stage) => {
    return stage.name === "community" || stage.name === "enterprise";
  });
  const finals = targets.length > 0 ? targets : [stages[stages.length - 1]];
  return finals.map((stage) => {
    return stage.name
      ? ancestry(stages, stage.name)
      : [stage, ...ancestry(stages, stage.from)];
  });
}

const NODE_IMAGE = /(^|\/)node:/;

// A stage that has Node: FROM a node image, or a copy of the node binary and
// global node_modules out of one (the Nginx image).
function stageHasNode(stage, stages) {
  if (NODE_IMAGE.test(stage.from)) {
    return true;
  }
  const parent = stages.find((candidate) => {
    return candidate.name === stage.from;
  });
  if (parent && stageHasNode(parent, stages)) {
    return true;
  }
  return stage.instructions.some((line) => {
    return /^COPY --from=\S+ \/usr\/local\/lib\/node_modules /.test(line);
  });
}

function nodeTemplates() {
  return TEMPLATES.filter((template) => {
    const stages = stagesOf(template, "production");
    return shippedStages(stages).some((chain) => {
      return stageHasNode(chain[0], stages);
    });
  });
}

const UPDATE_COPY =
  "COPY ./Scripts/Docker/UpdateNpmCli.js /tmp/UpdateNpmCli.js";
const UPDATE_RUN = "RUN node /tmp/UpdateNpmCli.js && rm /tmp/UpdateNpmCli.js";
// Anything that installs packages with npm (or runs a package bin through
// npx) - the npm doing that must already be the updated one.
const NPM_INSTALLS = /\bnpm (ci|install|i|update|rebuild)\b|(^|[\s;&|])npx\s/;
// `npm install -g npm@...`, in any spelling: the bundled snapshot install.
const NPM_SELF_INSTALL =
  /\bnpm\s+(install|i|update|up)\b[^&|;]*\s(-g|--global)\b[^&|;]*\bnpm(@\S*)?(\s|$)/;

describe("which templates build Node images", () => {
  test("detection finds exactly the Node images the repository builds", () => {
    // If this fails because an image was added or removed, update the list:
    // it exists so a detection bug cannot make every check below vacuous.
    expect(nodeTemplates()).toEqual([
      "Tests/Dockerfile.tpl",
      "agents/KubernetesAIAgent/Dockerfile.tpl",
      "agents/KubernetesCostAgent/Dockerfile.tpl",
      "agents/KubernetesLogTailer/Dockerfile.tpl",
      "agents/ResourceAIAgent/Dockerfile.tpl",
      "packages/App/Dockerfile.tpl",
      "packages/BrowserRunner/Dockerfile.tpl",
      "packages/E2E/Dockerfile.tpl",
      "packages/Nginx/Dockerfile.tpl",
      "packages/Probe/Dockerfile.tpl",
      "packages/Runner/Dockerfile.tpl",
      "packages/SipVoiceGateway/Dockerfile.tpl",
      "packages/TestServer/Dockerfile.tpl",
    ]);
  });

  test("and the collector-based agent images and Rust Home image are not among them", () => {
    for (const template of [
      "agents/DockerAgent/Dockerfile.tpl",
      "agents/PodmanAgent/Dockerfile.tpl",
      "packages/Home/Dockerfile.tpl",
    ]) {
      expect(TEMPLATES).toContain(template);
      expect(nodeTemplates()).not.toContain(template);
    }
  });
});

describe("every Node image updates npm with Scripts/Docker/UpdateNpmCli.js", () => {
  const cases = [];
  for (const template of nodeTemplates()) {
    for (const environment of ENVIRONMENTS) {
      cases.push([template, environment]);
    }
  }

  test.each(cases)(
    "%s (%s): never installs npm's bundled snapshot with npm install -g npm",
    (template, environment) => {
      for (const stage of stagesOf(template, environment)) {
        const offenders = stage.instructions.filter((line) => {
          return NPM_SELF_INSTALL.test(line);
        });
        expect({ stage: stage.name, offenders }).toEqual({
          stage: stage.name,
          offenders: [],
        });
      }
    },
  );

  test.each(cases)(
    "%s (%s): the stage that ships runs the update, before anything it installs",
    (template, environment) => {
      const stages = stagesOf(template, environment);

      for (const chain of shippedStages(stages)) {
        // The oldest stage of the chain that has npm is where the update must
        // be: every stage built from it inherits the updated npm, and no stage
        // before it has an npm to install anything with.
        const withNode = [...chain].reverse().find((stage) => {
          return stageHasNode(stage, stages);
        });
        expect(withNode).toBeDefined();

        const lines = withNode.instructions;
        const copyIndex = lines.indexOf(UPDATE_COPY);
        const runIndex = lines.indexOf(UPDATE_RUN);
        expect({ copyIndex: copyIndex >= 0, runIndex }).toEqual({
          copyIndex: true,
          runIndex: copyIndex + 1,
        });
        expect(
          lines.filter((line) => {
            return line === UPDATE_RUN;
          }),
        ).toHaveLength(1);

        // Nothing is installed with npm before the update.
        const firstInstall = lines.findIndex((line) => {
          return line !== UPDATE_RUN && NPM_INSTALLS.test(line);
        });
        if (firstInstall !== -1) {
          expect(firstInstall).toBeGreaterThan(runIndex);
        }
        const nodeCopy = lines.findIndex((line) => {
          return /^COPY --from=\S+ \/usr\/local\/lib\/node_modules /.test(line);
        });
        if (nodeCopy !== -1) {
          // A copied-in npm (Nginx) is updated after it arrives.
          expect(runIndex).toBeGreaterThan(nodeCopy);
        }
      }
    },
  );

  test("the COPY source exists and is the script UpdateNpmCli.test.js covers", () => {
    const script = path.join(REPO_ROOT, "Scripts", "Docker", "UpdateNpmCli.js");
    expect(fs.existsSync(script)).toBe(true);
    expect(typeof require(script).updateNpmCli).toBe("function");
  });
});

/*
 * A .dockerignore pattern as a regular expression for a path or any of its
 * parent directories: `*` is any run of characters but `/`, `?` one of them,
 * and `**` any number of directories. Character classes are not supported,
 * and no line of the file uses one.
 */
function dockerignorePatternExpression(pattern) {
  let source = "";
  for (let index = 0; index < pattern.length; index++) {
    const character = pattern[index];
    if (character === "*" && pattern[index + 1] === "*") {
      source += ".*";
      index++;
    } else if (character === "*") {
      source += "[^/]*";
    } else if (character === "?") {
      source += "[^/]";
    } else {
      source += character.replace(/[.+^${}()|[\]\\]/g, "\\$&");
    }
  }
  return new RegExp(`^${source}(/.*)?$`);
}

/*
 * .dockerignore semantics: a pattern matches a path or any of its parent
 * directories, `!` re-includes, and the last matching line wins. Enough for
 * the lines these tests decide; the real Docker check is in
 * UpdateNpmCli.test.js.
 */
function dockerignored(relativePath) {
  let ignored = false;
  for (const raw of read(".dockerignore").split("\n")) {
    const line = raw.trim();
    if (line === "" || line.startsWith("#")) {
      continue;
    }
    const negated = line.startsWith("!");
    const pattern = (negated ? line.slice(1) : line).replace(/^\/+|\/+$/g, "");
    if (/\[/.test(pattern)) {
      continue;
    }
    if (dockerignorePatternExpression(pattern).test(relativePath)) {
      ignored = !negated;
    }
  }
  return ignored;
}

describe(".dockerignore", () => {
  test("lets the npm update script into every build context", () => {
    expect(dockerignored("Scripts/Docker/UpdateNpmCli.js")).toBe(false);
  });

  test("still keeps the rest of Scripts/ out of it", () => {
    expect(dockerignored("Scripts/Security/ValidateNpmAudit.js")).toBe(true);
    expect(dockerignored("Scripts/Docker/Other.js")).toBe(true);
    expect(dockerignored("Scripts")).toBe(true);
  });

  /*
   * `npm run compile` in a package writes tsc's output to its build folder,
   * and the images copy their packages whole: an image built from a
   * checkout where a package was compiled carried that output, its compiled
   * tests included (#12561).
   */
  test("keeps every package's compile output out, and the package itself in", () => {
    const packages = fs
      .readdirSync(path.join(REPO_ROOT, "packages"), { withFileTypes: true })
      .filter((entry) => {
        return (
          entry.isDirectory() &&
          fs.existsSync(
            path.join(REPO_ROOT, "packages", entry.name, "tsconfig.json"),
          )
        );
      })
      .map((entry) => {
        return entry.name;
      });

    expect(packages).toEqual(expect.arrayContaining(["Common", "Probe"]));

    for (const name of packages) {
      const tsconfig = read(`packages/${name}/tsconfig.json`);
      const outDir = /"outDir"\s*:\s*"(?:\.\/)?([^"]+)"/.exec(tsconfig);

      // Where its compile writes, if it writes (the mobile app's does not):
      // a build folder of its own.
      if (outDir) {
        expect({ name, outDir: outDir[1] }).toEqual({
          name,
          outDir: "build/dist",
        });
      }
      expect({
        name,
        compiled: dockerignored(`packages/${name}/build/dist/Index.js`),
        buildFolder: dockerignored(`packages/${name}/build`),
        packageJson: dockerignored(`packages/${name}/package.json`),
      }).toEqual({
        name,
        compiled: true,
        buildFolder: true,
        packageJson: false,
      });
    }
  });

  /*
   * The pictures Common/UI shows are in its Images folder
   * (packages/Common/Tests/UI/ImagesInUseGuard.test.ts holds each to being
   * used). The others are its components' screenshots, which only the README
   * beside them shows. Every image that copies packages/Common carried those
   * 11 pictures, 1.8 MB, until .dockerignore left them out (#12658).
   */
  describe("Common/UI's component screenshots (#12658)", () => {
    const PICTURE = /\.(png|jpe?g|gif|webp|avif|bmp|ico|svg|mp4|webm|mov)$/i;
    const UI = "packages/Common/UI";
    const NAMED_SCREENSHOT = /[\w@~./-]*\bScreenshots\/[\w@./-]*\w/g;

    function gitFiles(args) {
      const result = spawnSync("git", args, {
        cwd: REPO_ROOT,
        encoding: "utf8",
        maxBuffer: 256 * 1024 * 1024,
      });

      // git grep exits 1 when nothing matches.
      if (result.status !== 0 && !(args[0] === "grep" && result.status === 1)) {
        throw new Error(`git ${args[0]} failed: ${result.stderr}`);
      }

      return result.stdout.split("\0").filter(Boolean);
    }

    /*
     * The file a source names by a path through a Screenshots folder: from
     * the source's folder when the path starts "./" or "../", through
     * Common/UI when it has "Common/UI/" in it, none otherwise (a URL such as
     * the Dashboard manifest's).
     */
    function resolveNamed(source, named) {
      if (named.startsWith("./") || named.startsWith("../")) {
        return path.posix.join(path.posix.dirname(source), named);
      }

      const at = named.lastIndexOf("Common/UI/");

      return at === -1
        ? null
        : `${UI}/${named.slice(at + "Common/UI/".length)}`;
    }

    test("stay out of every image, as does any other picture under Common/UI outside its Images folder", () => {
      const pictures = gitFiles(["ls-files", "-z", "--", UI]).filter((file) => {
        return PICTURE.test(file) && !file.startsWith(`${UI}/Images/`);
      });

      expect(pictures).toEqual(
        expect.arrayContaining([
          `${UI}/Components/KeyboardShortcut/Screenshots/keyboard-shortcuts-dialog.png`,
          `${UI}/Components/Pagination/Screenshots/pagination-dark.png`,
        ]),
      );
      expect(
        pictures.filter((file) => {
          return !dockerignored(file);
        }),
      ).toEqual([]);
    });

    test("go whole, the README beside them too, and the components and Common/UI's images stay", () => {
      expect(dockerignored(`${UI}/Components/Pagination/Screenshots`)).toBe(
        true,
      );
      expect(
        dockerignored(`${UI}/Components/Pagination/Screenshots/README.md`),
      ).toBe(true);

      for (const kept of [
        UI,
        `${UI}/Components/Pagination/Pagination.tsx`,
        `${UI}/Components/KeyboardShortcut/KeyboardShortcut.tsx`,
        `${UI}/Images/logo-sm.svg`,
        // Not Common/UI's: the Dashboard's web app manifest lists these for a browser's install prompt.
        "packages/App/FeatureSet/Dashboard/public/assets/img/Screenshots/Desktop/monitors.png",
      ]) {
        expect({ kept, ignored: dockerignored(kept) }).toEqual({
          kept,
          ignored: false,
        });
      }
    });

    test("are named by nothing an image runs or serves, the E2E image's specs included", () => {
      // Every text file but the READMEs and the unit tests, which no image serves or runs: the docs the App serves too.
      const sources = gitFiles([
        "grep",
        "-l",
        "-z",
        "-I",
        "-e",
        "Screenshots/",
        "--",
        ":(exclude)*README.md",
        ":(exclude)*.test.*",
      ]);
      const named = sources.flatMap((source) => {
        return [...read(source).matchAll(NAMED_SCREENSHOT)]
          .map((match) => {
            return resolveNamed(source, match[0]);
          })
          .filter((file) => {
            return file !== null && dockerignored(file);
          })
          .map((file) => {
            return `${source} names ${file}`;
          });
      });

      expect(named).toEqual([]);
      // The search finds a file that names a Screenshots folder.
      expect(sources).toContain(
        "packages/App/FeatureSet/Dashboard/public/manifest.json",
      );
      // And a component naming its screenshot would be found.
      expect(
        resolveNamed(
          `${UI}/Components/Pagination/Pagination.tsx`,
          "./Screenshots/pagination-dark.png",
        ),
      ).toBe(`${UI}/Components/Pagination/Screenshots/pagination-dark.png`);
      expect(
        dockerignored(
          resolveNamed(
            "packages/App/FeatureSet/Dashboard/src/Index.tsx",
            "Common/UI/Components/Pagination/Screenshots/pagination-dark.png",
          ),
        ),
      ).toBe(true);
    });
  });
});

// node:<version>[-<variant>] - only these variants are allowed.
const ALLOWED_NODE_VARIANT = /^node:[\d.]+-(alpine[\d.]*|slim|[a-z]+-slim)$/;

describe("no image starts FROM a full Debian node image", () => {
  const froms = [];
  for (const template of TEMPLATES) {
    for (const environment of ENVIRONMENTS) {
      for (const stage of stagesOf(template, environment)) {
        if (NODE_IMAGE.test(stage.from)) {
          froms.push([template, environment, stage.from]);
        }
      }
    }
  }

  test("there are node base images to check", () => {
    expect(froms.length).toBeGreaterThan(10);
  });

  test.each(froms)("%s (%s): %s is alpine or slim", (template, env, from) => {
    const image = from.split("/").pop();
    expect(image).toMatch(ALLOWED_NODE_VARIANT);
  });

  test("the pattern rejects the full images this replaced", () => {
    for (const full of ["node:26", "node:26-bookworm", "node:26-trixie"]) {
      expect(full).not.toMatch(ALLOWED_NODE_VARIANT);
    }
    for (const slim of [
      "node:26-alpine3.24",
      "node:26-bookworm-slim",
      "node:26-trixie-slim",
      "node:26-slim",
    ]) {
      expect(slim).toMatch(ALLOWED_NODE_VARIANT);
    }
  });
});

// apt-get install / apk add lines, and what they install.
function installedPackagesIn(line) {
  const apt = /\bapt-get install\b([^&|;]*)/g;
  const apk = /\bapk add\b([^&|;]*)/g;
  const found = [];
  for (const pattern of [apt, apk]) {
    for (const match of line.matchAll(pattern)) {
      found.push(
        ...match[1]
          .trim()
          .split(/\s+/)
          .filter((word) => {
            return word && !word.startsWith("-") && !word.startsWith("\\");
          }),
      );
    }
  }
  return found;
}

const COMPILERS = ["g++", "gcc", "build-essential"];

describe("production images do not ship a build toolchain", () => {
  const cases = TEMPLATES.map((template) => {
    return [template];
  });

  test.each(cases)("%s", (template) => {
    const stages = stagesOf(template, "production");
    for (const chain of shippedStages(stages)) {
      // Walk the whole chain, oldest stage first, as one instruction list.
      const lines = [...chain].reverse().flatMap((stage) => {
        return stage.instructions;
      });

      const installsCompiler = lines.findIndex((line) => {
        return installedPackagesIn(line).some((name) => {
          return COMPILERS.includes(name);
        });
      });
      if (installsCompiler === -1) {
        continue;
      }

      // Alpine images install it as the .gyp virtual package; Debian ones
      // purge it by name.
      const removal = lines.findIndex((line, index) => {
        return (
          index > installsCompiler &&
          (/\bapk del\b[^&|;]*\.gyp\b/.test(line) ||
            /\bapt-get (purge|remove)\b[^&|;]*\sg\+\+(\s|$)/.test(line))
        );
      });
      expect({ template, removed: removal !== -1 }).toEqual({
        template,
        removed: true,
      });

      // ...after the last step that could still need it. An install with
      // --ignore-scripts compiles nothing.
      const lastBuildStep = lines.reduce((last, line, index) => {
        const builds =
          /\b(npm (ci|install|rebuild)|npx playwright install|node-gyp|gcc )/.test(
            line,
          ) &&
          !/--ignore-scripts/.test(line) &&
          !/\bapt-get (purge|remove)\b/.test(line);
        return builds ? index : last;
      }, -1);
      expect(lastBuildStep).toBeGreaterThanOrEqual(0);
      expect({
        template,
        removalAfterLastBuildStep: removal >= lastBuildStep,
      }).toEqual({ template, removalAfterLastBuildStep: true });
    }
  });

  test("the Debian purges use --auto-remove, which is what takes the kernel headers and binutils", () => {
    /*
     * The Runner's and the Probe's production images never have the
     * toolchain (only their build stages, which do not ship, install it): the
     * Runner's development image is the one that purges, and the Probe's
     * keeps it (below).
     */
    for (const [template, environment] of [
      ["packages/Runner/Dockerfile.tpl", "development"],
      ["packages/E2E/Dockerfile.tpl", "production"],
    ]) {
      const lines = stagesOf(template, environment).flatMap((stage) => {
        return stage.instructions;
      });
      const purges = lines.filter((line) => {
        return /\bapt-get purge\b/.test(line);
      });
      const toolchainPurges = purges.filter((line) => {
        return /\bapt-get purge\b[^&|;]*\sg\+\+(\s|$)/.test(line);
      });
      expect({ template, toolchainPurges: toolchainPurges.length }).toEqual({
        template,
        toolchainPurges: 1,
      });
      for (const purge of purges) {
        expect(purge).toMatch(/apt-get purge -y --auto-remove /);
      }
    }
  });

  test("the Probe development image keeps its toolchain (Start.dev.sh rebuilds native modules)", () => {
    const development = stagesOf("packages/Probe/Dockerfile.tpl", "development")
      .flatMap((stage) => {
        return stage.instructions;
      })
      .join("\n");
    expect(development).not.toMatch(/apt-get purge\b[^&|;\n]*\sg\+\+(\s|$)/m);
    expect(development).toMatch(/apt-get install\b[^&|;\n]*\sg\+\+\s/m);
    expect(read("packages/Probe/Start.dev.sh")).toMatch(/npm (ci|install)/);
  });
});

describe("tini is started from where the image's package manager installs it", () => {
  const cases = [];
  for (const template of TEMPLATES) {
    const lines = stagesOf(template, "production").flatMap((stage) => {
      return stage.instructions;
    });
    const entrypoint = lines.find((line) => {
      return /^ENTRYPOINT .*tini/.test(line);
    });
    if (entrypoint) {
      cases.push([template, lines, entrypoint]);
    }
  }

  test("there are tini images to check", () => {
    expect(cases.length).toBeGreaterThanOrEqual(4);
  });

  test.each(cases)("%s", (template, lines, entrypoint) => {
    const viaApk = lines.some((line) => {
      return (
        /\bapk add\b/.test(line) && installedPackagesIn(line).includes("tini")
      );
    });
    const viaApt = lines.some((line) => {
      return (
        /\bapt-get install\b/.test(line) &&
        installedPackagesIn(line).includes("tini")
      );
    });
    expect(viaApk !== viaApt).toBe(true);
    expect(entrypoint).toBe(
      `ENTRYPOINT ["${viaApk ? "/sbin/tini" : "/usr/bin/tini"}", "--"]`,
    );
  });
});

describe("Runner", () => {
  const stages = stagesOf("packages/Runner/Dockerfile.tpl", "production");
  const lines = stages.flatMap((stage) => {
    return stage.instructions;
  });
  const final = stages[stages.length - 1];
  const base = stages.find((stage) => {
    return stage.name === "base";
  });
  const build = stages.find((stage) => {
    return stage.name === "build";
  });

  test("has a base stage, a build stage, and an image that starts from the base", () => {
    expect(base).toBeDefined();
    expect(build).toBeDefined();
    expect(build.from).toBe("base");
    expect(final.from).toBe("base");
    expect(final.name).not.toBe("build");
  });

  test("the toolchain for native modules is installed in the build stage only, never in a stage the image starts from", () => {
    const installsToolchain = (stage) => {
      return stage.instructions.some((line) => {
        return installedPackagesIn(line).some((name) => {
          return COMPILERS.includes(name);
        });
      });
    };
    expect(installsToolchain(build)).toBe(true);
    expect(installsToolchain(base)).toBe(false);
    expect(installsToolchain(final)).toBe(false);
    // ...and before any npm install of the build stage.
    const install = build.instructions.findIndex((line) => {
      return installedPackagesIn(line).includes("g++");
    });
    const firstNpm = build.instructions.findIndex((line) => {
      return NPM_INSTALLS.test(line);
    });
    expect(install).toBeGreaterThanOrEqual(0);
    expect(install).toBeLessThan(firstNpm);
  });

  /*
   * Installing Common in the image that ships put 810 MB of packages and
   * Common's 181 MB of tests in it, for a Runner that loads a fraction of
   * them: 1.6 GB unpacked, a 474 MB download. The build stage installs,
   * type-checks and prunes, Common's packages and the modules of its source
   * the Runner never loads (--source); the image copies /usr/src out of it
   * and installs nothing (PruneUnreachablePackages.test.js covers the prune,
   * and RunnerImageRuntime.test.js starts the image and has it run steps).
   */
  describe("ships only what the Runner runs", () => {
    const PRUNE_COPY =
      "COPY ./Scripts/Docker/PruneUnreachablePackages.js /tmp/PruneUnreachablePackages.js";
    const PRUNE_RUN =
      "RUN node /tmp/PruneUnreachablePackages.js --entry /usr/src/app/Index.ts --entry /usr/src/Common/Server/Utils/TsNode/PrecompiledSourceMaps.js --package /usr/src/Common --source /usr/src/Common && npm prune --omit=dev --offline --no-audit --no-fund && node -e \"for (const name of ['ts-node', 'typescript']) for (const from of ['/usr/src/app', '/usr/src/Common']) { let found = ''; try { found = require.resolve(name, { paths: [from] }); } catch {} if (found) throw new Error(found + ' is still installed, and the image runs JavaScript'); }\" && rm -rf /tmp/PruneUnreachablePackages.js /usr/src/Common/Tests /usr/src/app/build /usr/src/app/Tests";
    const PRECOMPILE =
      "RUN node /usr/src/Common/Server/Utils/TsNode/Precompile.js --project /usr/src/app/tsconfig.json --root /usr/src/app --root /usr/src/Common";

    function indexOf(stageLines, line) {
      const index = stageLines.indexOf(line);
      expect({ line, found: index !== -1 }).toEqual({ line, found: true });
      return index;
    }

    test("the image installs nothing with npm, and takes only /usr/src and the JavaScript sandbox from the build stage", () => {
      expect(
        final.instructions.filter((line) => {
          return NPM_INSTALLS.test(line);
        }),
      ).toEqual([]);
      expect(
        final.instructions.filter((line) => {
          return /^COPY/.test(line);
        }),
      ).toEqual([
        "COPY --from=build /usr/src /usr/src",
        "COPY --from=build /usr/lib/oneuptime-runner /usr/lib/oneuptime-runner",
      ]);
    });

    /*
     * A global Runner runs each JavaScript step in a process of its own, as a
     * user of its own and off the network (packages/Runner/Utils/
     * JavaScriptSandbox): the build stage compiles the launcher, which
     * switches the step's process to that user, the no-network filter, which
     * sets a seccomp filter that keeps it off every socket, and bundles the
     * worker it runs; the image owns the launcher as root, setuid, runnable
     * by the node group alone, the no-network filter as root, runnable by
     * all, never setuid, and runs all three once.
     * RunnerJavaScriptSandboxImage.test.ts in the Runner holds the flags and
     * the source; RunnerImageRuntime.test.js has the built image run a step
     * as its own user and off the network.
     */
    test("the build stage compiles the JavaScript sandbox's launcher, its no-network filter and bundles its worker; the image owns, sets and runs them as root", () => {
      const compile = build.instructions.find((line) => {
        return line.includes(
          "-o /usr/lib/oneuptime-runner/javascript-sandbox /usr/src/app/Utils/JavaScriptSandbox/Native/javascript-sandbox.c",
        );
      });
      expect(compile).toBeDefined();
      expect(compile).toContain("gcc -O2 -Wall -Wextra -Werror");
      expect(compile).toContain(
        "-o /usr/lib/oneuptime-runner/javascript-sandbox-no-network /usr/src/app/Utils/JavaScriptSandbox/Native/javascript-sandbox-no-network.c",
      );
      expect(compile).toContain(
        "--outfile=/usr/lib/oneuptime-runner/javascript-sandbox-worker.js",
      );
      // Bundled before the prune, which may remove what the bundle holds.
      expect(build.instructions.indexOf(compile)).toBeLessThan(
        build.instructions.length - 1,
      );

      const setUp = final.instructions.find((line) => {
        return line.includes(
          "chmod 4750 /usr/lib/oneuptime-runner/javascript-sandbox",
        );
      });
      expect(setUp).toBeDefined();
      expect(setUp).toContain(
        "chown root:node /usr/lib/oneuptime-runner/javascript-sandbox",
      );
      // The no-network filter: root's, runnable by all, never setuid.
      expect(setUp).toContain(
        "chmod 0755 /usr/lib/oneuptime-runner/javascript-sandbox-no-network",
      );
      expect(setUp).toContain(
        "{ /usr/lib/oneuptime-runner/javascript-sandbox 2>/dev/null; test $? -eq 64; }",
      );
      expect(setUp).toContain(
        "{ /usr/lib/oneuptime-runner/javascript-sandbox-no-network check; test $? -eq 0; }",
      );
      expect(setUp).toContain(
        "node --no-node-snapshot /usr/lib/oneuptime-runner/javascript-sandbox-worker.js 3>/dev/null 4>/dev/null; test $? -eq 2; }",
      );
      // Never setuid: the no-network filter needs no privilege.
      expect(setUp).not.toMatch(
        /chmod [0-7]*[4567][0-7][0-7][0-7] \/usr\/lib\/oneuptime-runner\/javascript-sandbox-no-network/,
      );
      // Set as root, before the image becomes the node user's.
      expect(final.instructions.indexOf(setUp)).toBeLessThan(
        final.instructions.indexOf("USER node"),
      );
    });

    test("the build stage installs Common and the Runner, type-checks, then prunes both", () => {
      const stageLines = build.instructions;
      const commonInstall = indexOf(
        stageLines,
        "RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline",
      );
      expect(stageLines[commonInstall - 2]).toBe("WORKDIR /usr/src/Common");
      const runnerInstall = stageLines.indexOf(
        "RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline",
        commonInstall + 1,
      );
      expect(runnerInstall).toBeGreaterThan(commonInstall);
      expect(stageLines.slice(commonInstall, runnerInstall)).toContain(
        "COPY ./packages/Common /usr/src/Common",
      );
      const typeCheck = indexOf(stageLines, "RUN npm run compile");
      const compile = indexOf(stageLines, PRECOMPILE);
      const copy = indexOf(stageLines, PRUNE_COPY);
      const prune = indexOf(stageLines, PRUNE_RUN);
      expect(runnerInstall).toBeLessThan(typeCheck);
      // The source is the node user's, as it was when this stage shipped.
      expect(stageLines.slice(runnerInstall, typeCheck)).toContain(
        "COPY --chown=1000:1000 ./packages/Runner /usr/src/app",
      );
      // The JavaScript is compiled once the types are checked, with the
      // TypeScript and ts-node the prune then takes away.
      expect(typeCheck).toBeLessThan(compile);
      // The prune comes last: the development packages the type-check
      // read (@types, typescript's peers) go with it.
      expect(compile).toBeLessThan(copy);
      expect(prune).toBe(copy + 1);
      expect(prune).toBe(stageLines.length - 1);
    });

    test("the prune walks the TypeScript of the file the Runner's start command runs, from the folder it is copied to", () => {
      const runnerPackage = readJson("packages/Runner/package.json");
      expect(runnerPackage.scripts.start).toMatch(
        /exec node --no-node-snapshot --require Common\/Server\/Utils\/TsNode\/PrecompiledSourceMaps\.js Index\.js$/,
      );
      expect(
        fs.existsSync(path.join(REPO_ROOT, "packages/Runner/Index.ts")),
      ).toBe(true);
      expect(runnerPackage.dependencies.Common).toBe("file:../Common");
      // The image runs JavaScript: ts-node is a development package, and
      // goes with the prune.
      expect(runnerPackage.dependencies["ts-node"]).toBeUndefined();
      expect(runnerPackage.devDependencies["ts-node"]).toBeDefined();
      expect(final.instructions).toContain("WORKDIR /usr/src/app");
      expect(final.instructions).toContain("USER node");
      expect(final.instructions[final.instructions.length - 1]).toMatch(
        /exec node --no-node-snapshot --require Common\/Server\/Utils\/TsNode\/PrecompiledSourceMaps\.js Index\.js"\s*\]$/,
      );
    });

    test("the development image is the base stage with everything installed where it runs", () => {
      const development = stagesOf(
        "packages/Runner/Dockerfile.tpl",
        "development",
      );
      expect(development).toHaveLength(1);
      expect(development[0].name).toBe("base");
      const developmentLines = development[0].instructions;
      expect(
        developmentLines.filter((line) => {
          return NPM_INSTALLS.test(line);
        }),
      ).toHaveLength(2);
      expect(developmentLines[developmentLines.length - 1]).toBe(
        'CMD [ "npm", "run", "dev" ]',
      );
    });
  });

  test("installs the command-line tools the full node image used to provide", () => {
    const installed = lines.flatMap(installedPackagesIn);
    for (const tool of [
      "bash",
      "ca-certificates",
      "curl",
      "git",
      "tini",
      "wget",
      "openssh-client",
      "procps",
      "unzip",
      "xz-utils",
      "bzip2",
    ]) {
      expect(installed).toContain(tool);
    }
  });

  test("updates the CA store only once ca-certificates is installed", () => {
    const install = lines.findIndex((line) => {
      return installedPackagesIn(line).includes("ca-certificates");
    });
    const update = lines.findIndex((line) => {
      return /\bupdate-ca-certificates\b/.test(line);
    });
    expect(install).toBeGreaterThanOrEqual(0);
    expect(update).toBeGreaterThanOrEqual(install);
    // The slim image has no update-ca-certificates until then.
    expect(
      lines.slice(0, install).some((line) => {
        return /\bupdate-ca-certificates\b/.test(line);
      }),
    ).toBe(false);
  });
});

/*
 * The probe installed Common in the image that ships, so it carried every
 * package any part of OneUptime needs, its own development packages
 * (TypeScript, jest, ts-node), the type-check's output and, in the layer that
 * installed it, the build toolchain it purged later: 4.8 GB unpacked and a
 * 1,023 MiB download at 18.3.0. As for the Runner, the build stage installs,
 * type-checks, compiles and prunes, and the image copies /usr/src and the
 * synthetic monitors' helpers out of it. Unlike the Runner's, the image then
 * installs Playwright's browsers, with the probe's own Playwright.
 */
describe("Probe", () => {
  const TEMPLATE = "packages/Probe/Dockerfile.tpl";
  const stages = stagesOf(TEMPLATE, "production");
  const final = stages[stages.length - 1];
  const base = stages.find((stage) => {
    return stage.name === "base";
  });
  const build = stages.find((stage) => {
    return stage.name === "build";
  });

  const MODEL = "/usr/src/Common/Server/Utils/DataSecurity/Model";
  const SYNTHETIC = "/usr/src/app/Utils/Monitors/SyntheticRuntime";
  const PRUNE_COPY =
    "COPY ./Scripts/Docker/PruneUnreachablePackages.js /tmp/PruneUnreachablePackages.js";
  /*
   * The walk starts from what the probe runs: its entry, the synthetic-check
   * worker ProcessRunner forks by a path SyntheticMonitor computes, the
   * names-and-addresses model's worker thread and the stack-trace support
   * every start command requires first. The files that start or load them by
   * a computed name are entry loaders, and so is SqlMonitor, which loads the
   * SQL Server driver with createRequire() from the probe's own packages.
   * --source takes out of Common the modules the probe never loads.
   */
  const PRUNE_RUN = `RUN node /tmp/PruneUnreachablePackages.js --entry /usr/src/app/Index.ts --entry ${SYNTHETIC}/SyntheticMonitorWorker.ts --entry ${MODEL}/NameAddressModelWorker.cjs --entry /usr/src/Common/Server/Utils/TsNode/PrecompiledSourceMaps.js --entry-loader ${SYNTHETIC}/ProcessRunner.ts --entry-loader /usr/src/app/Utils/Monitors/MonitorTypes/SqlMonitor.ts --entry-loader ${MODEL}/NameAddressModelThread.ts --package /usr/src/Common --source /usr/src/Common && npm prune --omit=dev --offline --no-audit --no-fund && node -e "for (const name of ['ts-node', 'typescript']) for (const from of ['/usr/src/app', '/usr/src/Common']) { let found = ''; try { found = require.resolve(name, { paths: [from] }); } catch {} if (found) throw new Error(found + ' is still installed, and the image runs JavaScript'); }" && rm -rf /tmp/PruneUnreachablePackages.js /usr/src/app/build && chmod -R a+rX /usr/src/Common /usr/src/app`;
  const PRECOMPILE =
    "RUN node /usr/src/Common/Server/Utils/TsNode/Precompile.js --project /usr/src/app/tsconfig.json --root /usr/src/app --root /usr/src/Common";
  const INSTALL =
    "RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline";
  const BROWSERS =
    "RUN apt-get update && npx playwright install --with-deps chromium firefox && apt-get purge -y --auto-remove libavcodec59 xvfb xserver-common && rm -rf /var/lib/apt/lists/* && chmod -R a+rX /ms-playwright-browsers";
  const NATIVE_CHECK = `RUN node -e "require('mssql/msnodesqlv8')" && odbcinst -q -d -n "ODBC Driver 18 for SQL Server" && node -e "require('/usr/src/Common/node_modules/isolated-vm')" && { /usr/lib/oneuptime-probe/synthetic-process-memory 2>/dev/null; test $? -eq 2; }`;

  function indexOf(lines, line, from = 0) {
    const index = lines.indexOf(line, from);
    expect({ line, found: index !== -1 }).toEqual({ line, found: true });
    return index;
  }

  function installsToolchain(stage) {
    return stage.instructions.some((line) => {
      return installedPackagesIn(line).some((name) => {
        return COMPILERS.includes(name);
      });
    });
  }

  test("has a base stage, a build stage, and an image that starts from the base", () => {
    expect(base).toBeDefined();
    expect(build).toBeDefined();
    expect(stages).toHaveLength(3);
    expect(build.from).toBe("base");
    expect(final.from).toBe("base");
    expect(final.name).toBeNull();
  });

  test("the toolchain for native modules and the helpers is installed in the build stage only, before its first npm install", () => {
    expect(installsToolchain(build)).toBe(true);
    expect(installsToolchain(base)).toBe(false);
    expect(installsToolchain(final)).toBe(false);
    const install = build.instructions.findIndex((line) => {
      return installedPackagesIn(line).includes("g++");
    });
    expect(installedPackagesIn(build.instructions[install])).toEqual([
      "python3",
      "make",
      "g++",
      "unixodbc-dev",
    ]);
    const firstNpm = build.instructions.findIndex((line) => {
      return NPM_INSTALLS.test(line);
    });
    expect(install).toBeGreaterThanOrEqual(0);
    expect(install).toBeLessThan(firstNpm);
    // Nothing purges it: no stage that ships ever had it.
    expect(
      stages
        .flatMap((stage) => {
          return stage.instructions;
        })
        .filter((line) => {
          return /\bapt-get (purge|remove)\b[^&|;]*\s(g\+\+|python3|make|unixodbc-dev)(\s|$)/.test(
            line,
          );
        }),
    ).toEqual([]);
  });

  test("the base installs what the running probe needs: the monitors' tools, the Kerberos client and the ODBC driver", () => {
    const installed = base.instructions.flatMap(installedPackagesIn);
    for (const runtimePackage of [
      "iputils-ping",
      "fping",
      "traceroute",
      "dnsutils",
      "tcpdump",
      "tini",
      "krb5-user",
      "msodbcsql18",
    ]) {
      expect(installed).toContain(runtimePackage);
    }
  });

  test("the image copies only /usr/src and the synthetic monitors' helpers out of the build stage, and installs with npm only Playwright's browsers", () => {
    expect(
      final.instructions.filter((line) => {
        return /^COPY/.test(line);
      }),
    ).toEqual([
      "COPY --from=build /usr/src /usr/src",
      "COPY --from=build /usr/lib/oneuptime-probe /usr/lib/oneuptime-probe",
    ]);
    expect(
      final.instructions.filter((line) => {
        return NPM_INSTALLS.test(line);
      }),
    ).toEqual([BROWSERS]);
    // With the probe's own Playwright, which the browsers must match.
    expect(final.instructions.indexOf("WORKDIR /usr/src/app")).toBeLessThan(
      final.instructions.indexOf(BROWSERS),
    );
    expect(final.instructions.indexOf(BROWSERS)).toBeGreaterThan(
      final.instructions.indexOf("COPY --from=build /usr/src /usr/src"),
    );
  });

  test("the build stage compiles the helpers; the image loads every native piece once more, after its last install", () => {
    for (const helper of [
      "-o /usr/lib/oneuptime-probe/libsynthetic-no-sync.so /tmp/synthetic-no-sync.c",
      "-o /usr/lib/oneuptime-probe/synthetic-process-memory /tmp/synthetic-process-memory.c",
    ]) {
      expect({
        helper,
        compiled: build.instructions.some((line) => {
          return line.includes(helper);
        }),
      }).toEqual({ helper, compiled: true });
    }
    const check = indexOf(final.instructions, NATIVE_CHECK);
    expect(check).toBeGreaterThan(indexOf(final.instructions, BROWSERS));
  });

  test("the build stage installs Common and the probe, type-checks, compiles, then prunes both", () => {
    const lines = build.instructions;
    const commonInstall = indexOf(lines, INSTALL);
    expect(lines[commonInstall - 3]).toBe("WORKDIR /usr/src/Common");
    const probeInstall = indexOf(lines, INSTALL, commonInstall + 1);
    expect(lines.slice(commonInstall, probeInstall)).toContain(
      "COPY --exclude=Tests ./packages/Common /usr/src/Common",
    );
    expect(lines.slice(commonInstall, probeInstall)).toContain(
      "WORKDIR /usr/src/app",
    );
    const typeCheck = indexOf(lines, "RUN npm run compile");
    const compile = indexOf(lines, PRECOMPILE);
    const copy = indexOf(lines, PRUNE_COPY);
    const prune = indexOf(lines, PRUNE_RUN);
    expect(probeInstall).toBeLessThan(typeCheck);
    expect(lines.slice(probeInstall, typeCheck)).toContain(
      "COPY --exclude=Tests ./packages/Probe /usr/src/app",
    );
    // The JavaScript is compiled once the types are checked, with the
    // TypeScript and ts-node the prune then takes away.
    expect(typeCheck).toBeLessThan(compile);
    // The prune comes last: the development packages the type-check read
    // go with it, and so does the type-check's output (build/).
    expect(compile).toBeLessThan(copy);
    expect(prune).toBe(copy + 1);
    expect(prune).toBe(lines.length - 1);
  });

  test("every file the prune walks or lets load is where the build stage copies it", () => {
    const inImage = [
      ["/usr/src/app/", "packages/Probe/"],
      ["/usr/src/Common/", "packages/Common/"],
    ];
    const prune = build.instructions.find((line) => {
      return line.startsWith("RUN node /tmp/PruneUnreachablePackages.js");
    });
    const files = [...prune.matchAll(/--(?:entry|entry-loader) (\S+)/g)].map(
      (match) => {
        return match[1];
      },
    );

    expect(files).toHaveLength(7);
    for (const file of files) {
      const [prefix, repository] = inImage.find(([candidate]) => {
        return file.startsWith(candidate);
      });
      expect({
        file,
        exists: fs.existsSync(
          path.join(REPO_ROOT, repository, file.slice(prefix.length)),
        ),
      }).toEqual({ file, exists: true });
    }
  });

  /*
   * ProcessRunner forks the worker by the path SyntheticMonitor builds beside
   * its own file, so the walk from Index.ts never reads it: it is an entry
   * of its own. If the worker moves, this fails before the image's prune
   * does.
   */
  test("the prune walks the worker SyntheticMonitor has ProcessRunner fork for each synthetic check", () => {
    const monitor = read(
      "packages/Probe/Utils/Monitors/MonitorTypes/SyntheticMonitor.ts",
    );
    expect(monitor).toMatch(
      /workerEntryPath: path\.join\(\s*__dirname,\s*"\.\.\/SyntheticRuntime",\s*`SyntheticMonitorWorker\$\{path\.extname\(__filename\)\}`,?\s*\)/,
    );
    expect(PRUNE_RUN).toContain(
      `--entry ${SYNTHETIC}/SyntheticMonitorWorker.ts `,
    );
  });

  test("the prune walks the TypeScript of the file the probe's start command runs, from the folder it is copied to", () => {
    const probePackage = readJson("packages/Probe/package.json");
    expect(probePackage.scripts.start).toMatch(
      /exec node --no-node-snapshot --require Common\/Server\/Utils\/TsNode\/PrecompiledSourceMaps\.js Index\.js$/,
    );
    expect(fs.existsSync(path.join(REPO_ROOT, "packages/Probe/Index.ts"))).toBe(
      true,
    );
    expect(probePackage.dependencies.Common).toBe("file:../Common");
    // The image runs JavaScript: ts-node and TypeScript are development
    // packages, and go with the prune.
    for (const name of ["ts-node", "typescript"]) {
      expect(probePackage.dependencies[name]).toBeUndefined();
      expect(probePackage.devDependencies[name]).toBeDefined();
    }
    // Playwright runs the browsers the image installs with it, so it is one
    // of the probe's own packages, which the prune keeps.
    expect(probePackage.dependencies.playwright).toBeDefined();
    expect(final.instructions).toContain("WORKDIR /usr/src/app");
    expect(final.instructions[final.instructions.length - 1]).toMatch(
      /exec node --no-node-snapshot --require Common\/Server\/Utils\/TsNode\/PrecompiledSourceMaps\.js Index\.js"\s*\]$/,
    );
  });

  test("the development image is the build stage with the browsers, everything installed where it runs", () => {
    const development = stagesOf(TEMPLATE, "development");
    expect(
      development.map((stage) => {
        return stage.name;
      }),
    ).toEqual(["base", "build"]);
    const developmentLines = development[1].instructions;
    expect(
      developmentLines.filter((line) => {
        return NPM_INSTALLS.test(line);
      }),
    ).toEqual([
      INSTALL,
      INSTALL,
      `${BROWSERS} && chmod -R a+rX /usr/src/Common /usr/src/app`,
    ]);
    expect(installsToolchain(development[1])).toBe(true);
    expect(developmentLines[developmentLines.length - 1]).toBe(
      'CMD [ "bash", "/usr/src/app/Start.dev.sh" ]',
    );
  });
});

/*
 * The browser runner (oneuptime/browser-runner) runs the probe's synthetic
 * checks from the probe's own code: the image is the Node.js probe's without
 * what only its other monitors needed.
 */
describe("Browser runner", () => {
  const TEMPLATE = "packages/BrowserRunner/Dockerfile.tpl";
  const stages = stagesOf(TEMPLATE, "production");
  const final = stages[stages.length - 1];
  const base = stages.find((stage) => {
    return stage.name === "base";
  });
  const build = stages.find((stage) => {
    return stage.name === "build";
  });

  const SYNTHETIC = "/usr/src/app/Utils/Monitors/SyntheticRuntime";
  const PRUNE_COPY =
    "COPY ./Scripts/Docker/PruneUnreachablePackages.js /tmp/PruneUnreachablePackages.js";
  /*
   * The walk starts from what the runner runs: its entry, the check's worker
   * ProcessRunner forks by a path the runner computes, and the stack-trace
   * support its start command requires first. --source takes out of both
   * folders the modules the runner never loads.
   */
  const PRUNE_RUN = `RUN node /tmp/PruneUnreachablePackages.js --entry /usr/src/app/BrowserRunner/Index.ts --entry ${SYNTHETIC}/SyntheticMonitorWorker.ts --entry /usr/src/Common/Server/Utils/TsNode/PrecompiledSourceMaps.js --entry-loader ${SYNTHETIC}/ProcessRunner.ts --package /usr/src/Common --source /usr/src/Common --source /usr/src/app && npm prune --omit=dev --offline --no-audit --no-fund && node -e "for (const name of ['ts-node', 'typescript']) for (const from of ['/usr/src/app', '/usr/src/Common']) { let found = ''; try { found = require.resolve(name, { paths: [from] }); } catch {} if (found) throw new Error(found + ' is still installed, and the image runs JavaScript'); }" && rm -rf /tmp/PruneUnreachablePackages.js /usr/src/app/build && chmod -R a+rX /usr/src/Common /usr/src/app`;
  const PRECOMPILE =
    "RUN node /usr/src/Common/Server/Utils/TsNode/Precompile.js --project /usr/src/app/tsconfig.json --root /usr/src/app --root /usr/src/Common";
  const INSTALL =
    "RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline";
  const BROWSERS =
    "RUN apt-get update && npx playwright install --with-deps chromium firefox && apt-get purge -y --auto-remove libavcodec59 xvfb xserver-common && rm -rf /var/lib/apt/lists/* && chmod -R a+rX /ms-playwright-browsers";
  const NATIVE_CHECK =
    "RUN { /usr/lib/oneuptime-probe/synthetic-process-memory 2>/dev/null; test $? -eq 2; }";

  function indexOf(lines, line, from = 0) {
    const index = lines.indexOf(line, from);
    expect({ line, found: index !== -1 }).toEqual({ line, found: true });
    return index;
  }

  function installsToolchain(stage) {
    return stage.instructions.some((line) => {
      return installedPackagesIn(line).some((name) => {
        return COMPILERS.includes(name);
      });
    });
  }

  test("has a base stage, a build stage, and an image that starts from the base", () => {
    expect(base).toBeDefined();
    expect(build).toBeDefined();
    expect(stages).toHaveLength(3);
    expect(build.from).toBe("base");
    expect(final.from).toBe("base");
    expect(final.name).toBeNull();
  });

  test("the toolchain is installed in the build stage only, before its first npm install", () => {
    expect(installsToolchain(build)).toBe(true);
    expect(installsToolchain(base)).toBe(false);
    expect(installsToolchain(final)).toBe(false);
    const install = build.instructions.findIndex((line) => {
      return installedPackagesIn(line).includes("g++");
    });
    const firstNpm = build.instructions.findIndex((line) => {
      return NPM_INSTALLS.test(line);
    });
    expect(install).toBeGreaterThanOrEqual(0);
    expect(install).toBeLessThan(firstNpm);
  });

  test("the base installs tini and none of the probe's monitors' tools", () => {
    const installed = base.instructions.flatMap(installedPackagesIn);
    expect(installed).toContain("tini");
    for (const tool of [
      "iputils-ping",
      "traceroute",
      "dnsutils",
      "tcpdump",
      "krb5-user",
      "msodbcsql18",
    ]) {
      expect(installed).not.toContain(tool);
    }
  });

  test("the image copies only /usr/src and the checks' helpers out of the build stage, and installs with npm only Playwright's browsers", () => {
    expect(
      final.instructions.filter((line) => {
        return /^COPY/.test(line);
      }),
    ).toEqual([
      "COPY --from=build /usr/src /usr/src",
      "COPY --from=build /usr/lib/oneuptime-probe /usr/lib/oneuptime-probe",
    ]);
    expect(
      final.instructions.filter((line) => {
        return NPM_INSTALLS.test(line);
      }),
    ).toEqual([BROWSERS]);
    // With the runner's own Playwright, which the browsers must match.
    expect(final.instructions.indexOf("WORKDIR /usr/src/app")).toBeLessThan(
      final.instructions.indexOf(BROWSERS),
    );
    expect(final.instructions.indexOf(BROWSERS)).toBeGreaterThan(
      final.instructions.indexOf("COPY --from=build /usr/src /usr/src"),
    );
  });

  test("the build stage compiles the helpers; the image runs the memory helper once more, after its last install", () => {
    for (const helper of [
      "-o /usr/lib/oneuptime-probe/libsynthetic-no-sync.so /tmp/synthetic-no-sync.c",
      "-o /usr/lib/oneuptime-probe/synthetic-process-memory /tmp/synthetic-process-memory.c",
    ]) {
      expect({
        helper,
        compiled: build.instructions.some((line) => {
          return line.includes(helper);
        }),
      }).toEqual({ helper, compiled: true });
    }
    const check = indexOf(final.instructions, NATIVE_CHECK);
    expect(check).toBeGreaterThan(indexOf(final.instructions, BROWSERS));
  });

  test("the build stage installs Common and the probe's code, type-checks, compiles, then prunes both", () => {
    const lines = build.instructions;
    const commonInstall = indexOf(lines, INSTALL);
    const probeInstall = indexOf(lines, INSTALL, commonInstall + 1);
    expect(lines.slice(commonInstall, probeInstall)).toContain(
      "COPY --exclude=Tests ./packages/Common /usr/src/Common",
    );
    const typeCheck = indexOf(lines, "RUN npm run compile");
    const compile = indexOf(lines, PRECOMPILE);
    const copy = indexOf(lines, PRUNE_COPY);
    const prune = indexOf(lines, PRUNE_RUN);
    expect(lines.slice(probeInstall, typeCheck)).toContain(
      "COPY --exclude=Tests ./packages/Probe /usr/src/app",
    );
    expect(typeCheck).toBeLessThan(compile);
    expect(compile).toBeLessThan(copy);
    expect(prune).toBe(copy + 1);
    expect(prune).toBe(lines.length - 1);
  });

  test("every file the prune walks or lets load is where the build stage copies it", () => {
    const inImage = [
      ["/usr/src/app/", "packages/Probe/"],
      ["/usr/src/Common/", "packages/Common/"],
    ];
    const files = [...PRUNE_RUN.matchAll(/--(?:entry|entry-loader) (\S+)/g)].map(
      (match) => {
        return match[1];
      },
    );

    expect(files).toHaveLength(4);
    for (const file of files) {
      const [prefix, repository] = inImage.find(([candidate]) => {
        return file.startsWith(candidate);
      });
      expect({
        file,
        exists: fs.existsSync(
          path.join(REPO_ROOT, repository, file.slice(prefix.length)),
        ),
      }).toEqual({ file, exists: true });
    }
  });

  /*
   * ProcessRunner forks the worker by the path BrowserRun builds from its own
   * folder, so the walk from the runner's entry never reads it: it is an
   * entry of its own. If the worker moves, this fails before the prune does.
   */
  test("the prune walks the worker the runner has ProcessRunner fork for each check", () => {
    expect(read("packages/Probe/BrowserRunner/BrowserRun.ts")).toMatch(
      /"\.\.\/Utils\/Monitors\/SyntheticRuntime",\s*`SyntheticMonitorWorker\$\{path\.extname\(__filename\)\}`/,
    );
    expect(PRUNE_RUN).toContain(
      `--entry ${SYNTHETIC}/SyntheticMonitorWorker.ts `,
    );
  });

  test("starts the runner's compiled entry as root, listening on 127.0.0.1 with a key of its own", () => {
    expect(
      fs.existsSync(
        path.join(REPO_ROOT, "packages/Probe/BrowserRunner/Index.ts"),
      ),
    ).toBe(true);
    expect(final.instructions).toContain("WORKDIR /usr/src/app");
    expect(final.instructions).toContain("ENV BIND_HOST=127.0.0.1");
    expect(final.instructions).toContain(
      "ENV PROBE_BROWSER_RUNNER_KEY_FILE=/run/oneuptime-browser-runner/key",
    );
    expect(
      final.instructions.some((line) => {
        return /^USER\b/.test(line);
      }),
    ).toBe(false);
    expect(final.instructions[final.instructions.length - 1]).toBe(
      'CMD [ "node", "--no-node-snapshot", "--require", "Common/Server/Utils/TsNode/PrecompiledSourceMaps.js", "BrowserRunner/Index.js" ]',
    );
  });
});

/*
 * The Kubernetes AI agent runs in every cluster that installs the
 * kubernetes-agent chart, by default, with a ServiceAccount that can read the
 * whole cluster. So it ships as little as it can: node, tini, the CA store and
 * one kubectl binary that was checked against a pinned digest in a stage of
 * its own. (KubernetesAiAccessDocsKubectlPin.test.ts holds that pin equal to
 * the Runner's.)
 */
describe("Kubernetes AI agent", () => {
  const template = "agents/KubernetesAIAgent/Dockerfile.tpl";
  const KUBECTL_COPY =
    /^COPY --from=(\S+) \/usr\/local\/bin\/kubectl \/usr\/local\/bin\/kubectl$/;

  function shippedLines(environment) {
    const stages = stagesOf(template, environment);
    const [chain] = shippedStages(stages);
    return {
      stages,
      chain,
      lines: [...chain].reverse().flatMap((stage) => {
        return stage.instructions;
      }),
    };
  }

  test("is a template the repository builds", () => {
    expect(TEMPLATES).toContain(template);
  });

  test("copies kubectl in from a stage that does not ship", () => {
    const { stages, chain, lines } = shippedLines("production");
    const copies = lines.filter((line) => {
      return KUBECTL_COPY.test(line);
    });
    expect(copies).toHaveLength(1);

    const donorName = KUBECTL_COPY.exec(copies[0])[1].toLowerCase();
    const donor = stages.find((stage) => {
      return stage.name === donorName;
    });
    expect(donor).toBeDefined();
    expect(
      chain.map((stage) => {
        return stage.name;
      }),
    ).not.toContain(donorName);
  });

  test("the download stage checks the binary against its pinned sha256 before installing it", () => {
    const { stages, lines } = shippedLines("production");
    const donorName = KUBECTL_COPY.exec(
      lines.find((line) => {
        return KUBECTL_COPY.test(line);
      }),
    )[1].toLowerCase();
    const donor = stages.find((stage) => {
      return stage.name === donorName;
    });

    // One instruction downloads, verifies and installs, so a failed check
    // fails the build before anything reaches /usr/local/bin.
    const download = donor.instructions.filter((line) => {
      return /https:\/\/dl\.k8s\.io\/release\//.test(line);
    });
    expect(download).toHaveLength(1);
    const verify = download[0].search(/\bsha256sum -c\b/);
    const install = download[0].search(
      /\binstall\b[^&|;]*\s\/usr\/local\/bin\/kubectl\b/,
    );
    expect(verify).toBeGreaterThan(-1);
    expect(install).toBeGreaterThan(verify);

    // Both architectures are pinned, in this stage, to a full digest.
    for (const arch of ["AMD64", "ARM64"]) {
      expect(donor.instructions).toEqual(
        expect.arrayContaining([
          expect.stringMatching(
            new RegExp(`^ARG KUBECTL_SHA256_${arch}=[0-9a-f]{64}$`),
          ),
        ]),
      );
    }
  });

  test.each(ENVIRONMENTS)(
    "%s: installs nothing from the OS beyond the CA store and tini (no download tool ships)",
    (environment) => {
      const { lines } = shippedLines(environment);
      expect(lines.flatMap(installedPackagesIn).sort()).toEqual([
        "ca-certificates",
        "tini",
      ]);
    },
  );

  test.each(ENVIRONMENTS)(
    "%s: runs as the image's non-root node user (UID 1000, what the chart's securityContext asks for)",
    (environment) => {
      const users = shippedLines(environment).lines.filter((line) => {
        return /^USER /.test(line);
      });
      expect(users[users.length - 1]).toBe("USER node");
    },
  );

  test("production starts the compiled agent under tini, not ts-node", () => {
    const { lines } = shippedLines("production");
    const commands = lines.filter((line) => {
      return /^CMD /.test(line);
    });
    expect(commands[commands.length - 1]).toMatch(
      /^CMD \[ ?"node", "build\/dist\/Index\.js" ?\]$/,
    );
    expect(lines).toContain('ENTRYPOINT ["/sbin/tini", "--"]');
    expect(lines).toContain("RUN npm run compile");
  });
});

/*
 * The resource AI agent runs next to the collector of every Docker, Podman,
 * Swarm, Proxmox, VMware, Ceph, database and host agent, and for the socket
 * and host kinds as root, with the engine socket or the host's namespaces.
 * So it ships only node, tini, the CA store and the programs its executors
 * spawn: the ceph CLI and nsenter from Alpine's own signed packages, and the
 * docker CLI and govc from their own releases, each checked against a digest
 * pinned per architecture in a stage that does not ship. Alpine's builds of
 * those two had high vulnerabilities their upstream releases did not: govc's
 * x/text (#9830), and the Go that built docker-cli (#10383). No download
 * tool ships; Proxmox and the databases are reached from Node itself.
 */
describe("Resource AI agent", () => {
  const template = "agents/ResourceAIAgent/Dockerfile.tpl";
  const DOCKER_COPY =
    /^COPY --from=(\S+) \/usr\/bin\/docker \/usr\/bin\/docker$/;
  const GOVC_COPY = /^COPY --from=(\S+) \/usr\/bin\/govc \/usr\/bin\/govc$/;

  /*
   * The first Docker release built with a Go that fixes CVE-2026-97033 to
   * CVE-2026-97043 (Go 1.26.11 and 1.27.4, 2026-11-10): 29.10.0, built with
   * 1.27.4 (read with go version -m). Alpine 3.24's docker-cli 29.9.3-r1,
   * and Docker's own 29.9.3, are built before it. So that a revert, a merge
   * or a "pin what worked" cannot take the image back to one of them.
   */
  const FIRST_FIXED_DOCKER = "29.10.0";

  function shippedLines(environment) {
    const stages = stagesOf(template, environment);
    const [chain] = shippedStages(stages);
    return {
      stages,
      chain,
      lines: [...chain].reverse().flatMap((stage) => {
        return stage.instructions;
      }),
    };
  }

  // The stage a binary is copied in from, by the COPY that names it.
  function donorStage(environment, copyPattern) {
    const { stages, lines } = shippedLines(environment);
    const copy = lines.find((line) => {
      return copyPattern.test(line);
    });
    expect(copy).toBeDefined();
    const donorName = copyPattern.exec(copy)[1].toLowerCase();
    return stages.find((stage) => {
      return stage.name === donorName;
    });
  }

  // Compares two major.minor.patch releases part by part, as numbers.
  function compareReleases(left, right) {
    const a = left.split(".").map(Number);
    const b = right.split(".").map(Number);
    for (let index = 0; index < Math.max(a.length, b.length); index += 1) {
      const difference = (a[index] || 0) - (b[index] || 0);
      if (difference !== 0) {
        return difference;
      }
    }
    return 0;
  }

  // The value of an ARG a stage declares with a default.
  function argOf(stage, name) {
    const pattern = new RegExp(`^ARG ${name}=(\\S+)$`);
    const line = stage.instructions.find((instruction) => {
      return pattern.test(instruction);
    });
    return line ? pattern.exec(line)[1] : undefined;
  }

  // Where an executor runs its program: its exported *_BINARY constant.
  function executorBinary(file, constant) {
    const match = new RegExp(
      `^export const ${constant}: string = "([^"]+)";$`,
      "m",
    ).exec(read(file));
    expect(match).not.toBeNull();
    return match[1];
  }

  test("is a template the repository builds", () => {
    expect(TEMPLATES).toContain(template);
  });

  test.each(ENVIRONMENTS)(
    "%s: installs nothing from the OS beyond the CA store, tini and the two programs its executors run from Alpine",
    (environment) => {
      const { lines } = shippedLines(environment);
      expect(lines.flatMap(installedPackagesIn).sort()).toEqual([
        "ca-certificates",
        "ceph19-common",
        "tini",
        "util-linux-misc",
      ]);
    },
  );

  test.each(ENVIRONMENTS)(
    "%s: copies in the docker CLI and govc alone, each from a stage that does not ship",
    (environment) => {
      const { stages, chain, lines } = shippedLines(environment);
      const copies = lines.filter((line) => {
        return /^COPY --from=/.test(line);
      });
      expect(copies).toHaveLength(2);
      expect(copies).toEqual([
        expect.stringMatching(DOCKER_COPY),
        expect.stringMatching(GOVC_COPY),
      ]);

      const donorNames = [
        DOCKER_COPY.exec(copies[0])[1].toLowerCase(),
        GOVC_COPY.exec(copies[1])[1].toLowerCase(),
      ];
      // Two stages of their own: neither download rides on the other's.
      expect(new Set(donorNames).size).toBe(2);
      for (const donorName of donorNames) {
        expect(
          stages.map((stage) => {
            return stage.name;
          }),
        ).toContain(donorName);
        expect(
          chain.map((stage) => {
            return stage.name;
          }),
        ).not.toContain(donorName);
      }
    },
  );

  test.each(ENVIRONMENTS)(
    "%s: puts the docker CLI and govc where DockerExecutor and GovcExecutor run them",
    (environment) => {
      const { lines } = shippedLines(environment);
      const destinations = lines
        .filter((line) => {
          return /^COPY --from=/.test(line);
        })
        .map((line) => {
          return line.split(/\s+/).pop();
        });

      expect(destinations).toEqual([
        executorBinary(
          "agents/ResourceAIAgent/Executors/DockerExecutor.ts",
          "DOCKER_BINARY",
        ),
        executorBinary(
          "agents/ResourceAIAgent/Executors/GovcExecutor.ts",
          "GOVC_BINARY",
        ),
      ]);
    },
  );

  test("the govc stage checks VMware's release against its pinned sha256 before installing it", () => {
    const donor = donorStage("production", GOVC_COPY);

    // One instruction downloads, verifies and installs, so a failed check
    // fails the build before anything reaches /usr/bin.
    const download = donor.instructions.filter((line) => {
      return /https:\/\/github\.com\/vmware\/govmomi\/releases\/download\//.test(
        line,
      );
    });
    expect(download).toHaveLength(1);
    const verify = download[0].search(/\bsha256sum -c\b/);
    const install = download[0].search(
      /\binstall\b[^&|;]*\s\/usr\/bin\/govc\b/,
    );
    expect(verify).toBeGreaterThan(-1);
    expect(install).toBeGreaterThan(verify);

    // A release, and both architectures pinned to a full digest.
    expect(donor.instructions).toEqual(
      expect.arrayContaining([
        expect.stringMatching(/^ARG GOVC_VERSION=v\d+\.\d+\.\d+$/),
        expect.stringMatching(/^ARG GOVC_SHA256_AMD64=[0-9a-f]{64}$/),
        expect.stringMatching(/^ARG GOVC_SHA256_ARM64=[0-9a-f]{64}$/),
      ]),
    );
  });

  test("the docker stage checks Docker's static release against its pinned sha256 before installing the CLI out of it", () => {
    const donor = donorStage("production", DOCKER_COPY);

    // One instruction downloads, verifies, unpacks and installs, so a failed
    // check fails the build before anything is unpacked or reaches /usr/bin.
    const download = donor.instructions.filter((line) => {
      return /https:\/\/download\.docker\.com\/linux\/static\/stable\//.test(
        line,
      );
    });
    expect(download).toHaveLength(1);
    const verify = download[0].search(/\bsha256sum -c\b/);
    const unpack = download[0].search(/\btar\b/);
    const install = download[0].search(
      /\binstall\b[^&|;]*\s\/usr\/bin\/docker\b/,
    );
    expect(verify).toBeGreaterThan(-1);
    expect(unpack).toBeGreaterThan(verify);
    expect(install).toBeGreaterThan(unpack);

    // Only the CLI comes out of the archive: not dockerd, containerd or runc.
    expect(download[0]).toMatch(/\btar -xzf \S+ -C \S+ docker\/docker &&/);

    // Docker's names for the two architectures the image is built for.
    expect(download[0]).toMatch(
      /\bamd64\) platform=x86_64; sha256="\$\{DOCKER_SHA256_AMD64\}"/,
    );
    expect(download[0]).toMatch(
      /\barm64\) platform=aarch64; sha256="\$\{DOCKER_SHA256_ARM64\}"/,
    );

    // A release, and both architectures pinned to a full digest.
    expect(donor.instructions).toEqual(
      expect.arrayContaining([
        expect.stringMatching(/^ARG DOCKER_VERSION=\d+\.\d+\.\d+$/),
        expect.stringMatching(/^ARG DOCKER_SHA256_AMD64=[0-9a-f]{64}$/),
        expect.stringMatching(/^ARG DOCKER_SHA256_ARM64=[0-9a-f]{64}$/),
      ]),
    );
    expect(argOf(donor, "DOCKER_SHA256_AMD64")).not.toBe(
      argOf(donor, "DOCKER_SHA256_ARM64"),
    );
  });

  test("releases compare part by part, as numbers (29.10.0 is newer than 29.9.3)", () => {
    expect(compareReleases("29.9.3", "29.10.0")).toBeLessThan(0);
    expect(compareReleases("29.10.0", "29.10.0")).toBe(0);
    expect(compareReleases("29.10.1", "29.10.0")).toBeGreaterThan(0);
    expect(compareReleases("30.0.0", "29.10.0")).toBeGreaterThan(0);
    expect(compareReleases("28.99.99", "29.10.0")).toBeLessThan(0);
  });

  test(`the docker CLI is ${FIRST_FIXED_DOCKER} or later, the first Docker release built with a Go that fixes CVE-2026-97033 to CVE-2026-97043`, () => {
    const version = argOf(
      donorStage("production", DOCKER_COPY),
      "DOCKER_VERSION",
    );
    expect(version).toMatch(/^\d+\.\d+\.\d+$/);
    if (compareReleases(version, FIRST_FIXED_DOCKER) < 0) {
      throw new Error(
        `${template} pins DOCKER_VERSION=${version}, a Docker release built with a Go that has CVE-2026-97033 to CVE-2026-97043. Move it, and both digests, to ${FIRST_FIXED_DOCKER} or later.`,
      );
    }
  });

  test.each(ENVIRONMENTS)(
    "%s: runs as the image's non-root node user by default (UID 1000; the compose files run the socket and host kinds as root)",
    (environment) => {
      const users = shippedLines(environment).lines.filter((line) => {
        return /^USER /.test(line);
      });
      expect(users[users.length - 1]).toBe("USER node");
    },
  );

  test("production starts the compiled agent under tini, not ts-node", () => {
    const { lines } = shippedLines("production");
    const commands = lines.filter((line) => {
      return /^CMD /.test(line);
    });
    expect(commands[commands.length - 1]).toMatch(
      /^CMD \[ ?"node", "build\/dist\/Index\.js" ?\]$/,
    );
    expect(lines).toContain('ENTRYPOINT ["/sbin/tini", "--"]');
    expect(lines).toContain("RUN npm run compile");
  });
});

describe("E2E", () => {
  const template = "packages/E2E/Dockerfile.tpl";
  const lines = stagesOf(template, "production").flatMap((stage) => {
    return stage.instructions;
  });
  const packageJson = readJson("packages/E2E/package.json");
  const lock = readJson("packages/E2E/package-lock.json");

  test("installs the package without its lifecycle scripts", () => {
    const installs = lines.filter((line) => {
      return /\bnpm ci\b/.test(line);
    });
    // Common's install first (its dependencies need their scripts), then
    // E2E's own.
    expect(installs).toHaveLength(2);
    expect(installs[0]).not.toMatch(/--ignore-scripts/);
    expect(installs[1]).toMatch(/--ignore-scripts/);
    const workdirs = lines.filter((line) => {
      return /^WORKDIR /.test(line);
    });
    expect(workdirs).toEqual([
      "WORKDIR /usr/src/Common",
      "WORKDIR /usr/src/app",
    ]);
  });

  test("the flag is only safe while no dependency has an install script", () => {
    // It is there for the root preinstall; if a dependency gains an install
    // script, --ignore-scripts would silently skip it too.
    expect(packageJson.scripts.preinstall).toMatch(/playwright install/);
    const withScripts = Object.entries(lock.packages)
      .filter(([location, entry]) => {
        return location !== "" && entry.hasInstallScript && !entry.optional;
      })
      .map(([location]) => {
        return location;
      });
    expect(withScripts).toEqual([]);
  });

  test("installs exactly the browsers the suite's projects launch, with their system libraries", () => {
    const browserInstall = lines.filter((line) => {
      return /\bnpx playwright install\b/.test(line);
    });
    expect(browserInstall).toHaveLength(1);
    // The FFmpeg stack Playwright lists for Firefox is removed in the same
    // layer, as in the Probe image (ProbeBrowserInstall.test.ts says why).
    expect(browserInstall[0]).toMatch(
      /apt-get update && npx playwright install --with-deps chromium firefox && apt-get purge -y --auto-remove libavcodec59 && rm -rf \/var\/lib\/apt\/lists\/\*/,
    );

    const configs = fs
      .readdirSync(path.join(REPO_ROOT, "packages/E2E"))
      .filter((name) => {
        return /^playwright\..*config\.ts$/.test(name);
      });
    expect(configs.length).toBeGreaterThan(5);
    const inPlaywrightImageOnly = configsRunOnlyInPlaywrightImage(
      packageJson.scripts,
    );
    for (const name of configs) {
      // Commented-out projects (the Pixel/iPhone examples) launch nothing.
      const source = read(`packages/E2E/${name}`)
        .split("\n")
        .filter((line) => {
          return !/^\s*(\/\/|\*|\/\*)/.test(line);
        })
        .join("\n");
      const engines = new Set();
      for (const match of source.matchAll(/devices\[\s*["'](.+?)["']\s*\]/g)) {
        // The engine is the descriptor's defaultBrowserType in Playwright's
        // deviceDescriptorsSource.json. A device missing here fails the test
        // until someone looks it up: every iPhone/iPad is webkit, as
        // "Desktop Safari" is.
        const DEVICE_ENGINES = {
          "Desktop Chrome": "chromium",
          "Desktop Firefox": "firefox",
          "Desktop Safari": "webkit",
          "Pixel 5": "chromium",
          "Pixel 7": "chromium",
        };
        engines.add(
          DEVICE_ENGINES[match[1]] || `unclassified device ${match[1]}`,
        );
      }
      for (const match of source.matchAll(/browserName:\s*["'](\w+)["']/g)) {
        engines.add(match[1]);
      }
      for (const engine of engines) {
        expect({ name, engine }).toEqual({
          name,
          engine: expect.stringMatching(
            inPlaywrightImageOnly.has(name)
              ? /^(chromium|firefox|webkit)$/
              : /^(chromium|firefox)$/,
          ),
        });
      }
    }
  });

  test("lets WebKit in only where the Playwright image runs a suite, and never into the deployed suites", () => {
    const inPlaywrightImageOnly = configsRunOnlyInPlaywrightImage(
      packageJson.scripts,
    );

    // App Test's offline groups and the Enterprise Edition Test's browser
    // suites run in it...
    expect([...inPlaywrightImageOnly]).toEqual(
      expect.arrayContaining([
        "playwright.rules-menu-section-ui.config.ts",
        "playwright.model-tables-ui.config.ts",
        "playwright.bulk-actions-ui.config.ts",
      ]),
    );
    // ...and the suites that run in this image do not: the default one (its
    // CMD, npm test) and the release's licensed and lapsed Enterprise
    // suites (`docker compose run e2e npm run ...`).
    for (const config of [
      "playwright.config.ts",
      "playwright.enterprise-licensed.config.ts",
      "playwright.enterprise-lapsed.config.ts",
    ]) {
      expect({ config, webkit: inPlaywrightImageOnly.has(config) }).toEqual({
        config,
        webkit: false,
      });
    }
  });
});

/*
 * The packages/E2E configs that only the Playwright image runs
 * (mcr.microsoft.com/playwright, which has Chromium, Firefox and WebKit):
 * every workflow job that runs one - with `npm run <script>` in a step, or
 * as one of its matrix's `suites`, the way App Test's offline groups run
 * theirs - has that image as its container. A config run anywhere else -
 * in the E2E image, by its CMD or `docker compose run e2e npm run ...`, or
 * in a job with its own install - has only the E2E image's two engines.
 */
function configsRunOnlyInPlaywrightImage(scripts) {
  const placesByConfig = new Map();
  const workflows = fs
    .readdirSync(path.join(REPO_ROOT, ".github/workflows"))
    .filter((name) => {
      return /\.ya?ml$/.test(name);
    });

  for (const file of workflows) {
    const workflow = yaml.load(read(`.github/workflows/${file}`)) || {};

    for (const job of Object.values(workflow.jobs || {})) {
      const container = job.container || "";
      const image =
        typeof container === "string" ? container : container.image || "";
      const inPlaywrightImage = /^mcr\.microsoft\.com\/playwright:/.test(image);
      const matrix = (job.strategy || {}).matrix || {};
      const scriptsRun = [
        ...(job.steps || []).flatMap((step) => {
          return [
            ...String(step.run || "").matchAll(/\bnpm run ([\w:-]+)/g),
          ].map((match) => {
            return match[1];
          });
        }),
        ...(Array.isArray(matrix.include) ? matrix.include : []).flatMap(
          (entry) => {
            return String(entry.suites || "")
              .split(/\s+/)
              .filter(Boolean);
          },
        ),
      ];

      for (const script of scriptsRun) {
        const config = /--config (\S+)/.exec(scripts[script] || "");

        if (config) {
          placesByConfig.set(config[1], [
            ...(placesByConfig.get(config[1]) || []),
            inPlaywrightImage,
          ]);
        }
      }
    }
  }

  return new Set(
    [...placesByConfig]
      .filter(([, places]) => {
        return places.every(Boolean);
      })
      .map(([config]) => {
        return config;
      }),
  );
}

describe("App", () => {
  const lines = stagesOf("packages/App/Dockerfile.tpl", "production").flatMap(
    (stage) => {
      return stage.instructions;
    },
  );

  test("drops aedes' examples in the same layer that installs them", () => {
    const appInstall = lines.filter((line) => {
      return (
        /\bnpm ci\b/.test(line) && /node_modules\/aedes\/examples/.test(line)
      );
    });
    expect(appInstall).toEqual([
      "RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline && rm -rf node_modules/aedes/examples",
    ]);
  });

  test("the prune still has something to remove: the App depends on aedes", () => {
    // If aedes ever leaves the App, drop the rm too.
    expect(
      readJson("packages/App/package.json").dependencies.aedes,
    ).toBeDefined();
    expect(
      readJson("packages/App/package-lock.json").packages["node_modules/aedes"],
    ).toBeDefined();
  });

  /*
   * Each edition's image used to be its build stage: the six frontends' own
   * installs (500 MB, there only to bundle them), every package Common lists
   * (810 MB, of which the App reaches a part), Common's and the App's tests,
   * the type-check's output and the build toolchain's layers. Now both
   * start from a runtime stage that installs nothing and copy /usr/src out of
   * a pruned build (PruneUnreachablePackages.test.js covers the prune and the
   * App's walk; EnterpriseEditionBuild.test.js the stage graph).
   */
  describe("ships only what the App runs", () => {
    const stages = stagesOf("packages/App/Dockerfile.tpl", "production");
    const byName = (name) => {
      return stages.find((stage) => {
        return stage.name === name;
      });
    };
    const runtime = byName("runtime");
    const PRUNE_COPY =
      "COPY ./Scripts/Docker/PruneUnreachablePackages.js /tmp/PruneUnreachablePackages.js";
    const CALENDAR =
      "/usr/src/Common/Server/Utils/ScheduledMaintenance/ExternalCalendar";
    // Data Security's names-and-addresses model, whose worker thread alone requires ONNX Runtime.
    const MODEL = "/usr/src/Common/Server/Utils/DataSecurity/Model";
    // The compatible endpoints' translation threads (#12278), which the App's pool starts.
    const COMPATIBLE = "/usr/src/app/FeatureSet/Telemetry/Utils/Compatible";
    // The thread a dSYM upload is read in, off the event loop (#12289).
    const DSYM = "/usr/src/app/FeatureSet/Telemetry/Utils/Dsym";
    // The worker thread the OpenAPI spec is built in, off the event loop (#12168).
    const UTILS = "/usr/src/Common/Server/Utils";
    /*
     * Each frontend keeps only what the App serves of it once it is built,
     * its bundle (public/) and its page (views/), and the browser recorder its
     * bundle and the Manifest the App reads it through (#12137).
     */
    const FRONTENDS_REMOVAL = `for frontend in ${WEB_FRONTENDS.join(" ")}; do find /usr/src/app/FeatureSet/$frontend -mindepth 1 -maxdepth 1 ! -name public ! -name views -exec rm -rf {} +; done`;
    const BROWSER_RECORDER_REMOVAL =
      "find /usr/src/app/FeatureSet/BrowserRecorder -mindepth 1 -maxdepth 1 ! -name public ! -name 'Manifest.*' -exec rm -rf {} +";
    const pruneLine = (extraEntries) => {
      return [
        "RUN node /tmp/PruneUnreachablePackages.js",
        "--entry /usr/src/app/Index.ts",
        "--entry /usr/src/app/Migrate.ts",
        "--entry /usr/src/app/RotateEncryptionSecret.ts",
        "--entry /usr/src/app/AdoptEncryptionSecret.ts",
        `--entry ${CALENDAR}/ExternalCalendarExpansionWorker.cjs`,
        `--entry ${MODEL}/NameAddressModelWorker.cjs`,
        `--entry ${COMPATIBLE}/CompatibleTranslationWorker.cjs`,
        `--entry ${DSYM}/DsymUploadWorker.cjs`,
        `--entry ${UTILS}/OpenAPISpecWorker.cjs`,
        "--entry /usr/src/Common/Server/Utils/TsNode/PrecompiledSourceMaps.js",
        ...extraEntries.map((entry) => {
          return `--entry ${entry}`;
        }),
        "--entry-loader /usr/src/app/Utils/EnterpriseLoader.ts",
        `--entry-loader ${CALENDAR}/ExternalCalendarExpansion.ts`,
        `--entry-loader ${MODEL}/NameAddressModelThread.ts`,
        `--entry-loader ${COMPATIBLE}/CompatibleTranslationPool.ts`,
        `--entry-loader ${DSYM}/DsymUploadThread.ts`,
        `--entry-loader ${UTILS}/OpenAPISpecThread.ts`,
        "--package /usr/src/Common",
        "&& npm prune --omit=dev --offline --no-audit --no-fund",
        "&& node -e \"for (const name of ['ts-node', 'typescript']) for (const from of ['/usr/src/app', '/usr/src/Common']) { let found = ''; try { found = require.resolve(name, { paths: [from] }); } catch {} if (found) throw new Error(found + ' is still installed, and the image runs JavaScript'); }\"",
        "&& rm -rf /tmp/PruneUnreachablePackages.js /usr/src/Common/Tests /usr/src/app/build /usr/src/app/Tests /usr/src/app/FeatureSet/BrowserRecorder/Tests /usr/src/app/FeatureSet/MCP/Tests /usr/src/app/FeatureSet/MobileRecorder /usr/src/app/FeatureSet/*/node_modules",
        `&& ${FRONTENDS_REMOVAL}`,
        `&& ${BROWSER_RECORDER_REMOVAL}`,
      ].join(" ");
    };

    test("the runtime stage starts from the same Node.js image as the build, updates npm, and installs neither a package nor a compiler", () => {
      expect(runtime).toBeDefined();
      expect(runtime.from).toBe(byName("base").from);
      expect(runtime.instructions).toContain(UPDATE_RUN);
      expect(
        runtime.instructions.filter((line) => {
          return NPM_INSTALLS.test(line);
        }),
      ).toEqual([]);
      expect(
        runtime.instructions.flatMap(installedPackagesIn).filter((name) => {
          return COMPILERS.includes(name) || name === "python3";
        }),
      ).toEqual([]);
      // The tools the build stage's image had, for what runs in the container.
      expect(runtime.instructions.flatMap(installedPackagesIn)).toEqual(
        expect.arrayContaining(["bash", "curl"]),
      );
      expect(runtime.instructions).toContain("ENV PRODUCTION=true");
      expect(runtime.instructions).toContain("WORKDIR /usr/src/app");
    });

    const precompileLine = (extraRoots) => {
      return [
        "RUN node /usr/src/Common/Server/Utils/TsNode/Precompile.js --project /usr/src/app/tsconfig.json --root /usr/src/app --root /usr/src/Common",
        ...extraRoots.map((root) => {
          return `--root ${root}`;
        }),
      ].join(" ");
    };
    /*
     * The whole OpenAPI spec, built once from the JavaScript just compiled,
     * so no API pod builds it at its start (#12497).
     */
    const PREBUILD_SPEC =
      "RUN node /usr/src/Common/Server/Utils/OpenAPISpecPrebuild.js";
    /*
     * The schema migrations' names, written once from the same JavaScript,
     * so a process that never applies them waits on their names instead of
     * loading over 1,300 migrations (#12145).
     */
    const PREBUILD_MIGRATION_NAMES =
      "RUN node /usr/src/Common/Server/Infrastructure/Postgres/SchemaMigrationNamesPrebuild.js";
    /*
     * A pruned stage's prune, found by what it runs rather than where it
     * stands: a step added before it moves it, and #12497's did.
     */
    const pruneOf = (stageName) => {
      const prunes = byName(stageName).instructions.filter((line) => {
        return line.startsWith("RUN node /tmp/PruneUnreachablePackages.js ");
      });
      expect(prunes).toHaveLength(1);
      return prunes[0];
    };

    test.each([
      ["community", "community-build", [], []],
      [
        "enterprise",
        "enterprise-build",
        ["/usr/src/ee/Server/Index.ts"],
        ["/usr/src/ee"],
      ],
    ])(
      "the %s image copies only /usr/src out of a build compiled and pruned from %s",
      (edition, build, extraEntries, extraRoots) => {
        const image = byName(edition);
        const pruned = byName(`${edition}-pruned`);

        expect(image.from).toBe("runtime");
        expect(pruned.from).toBe(build);
        expect(
          image.instructions.filter((line) => {
            return /^COPY\b/.test(line) || NPM_INSTALLS.test(line);
          }),
        ).toEqual([`COPY --from=${edition}-pruned /usr/src /usr/src`]);
        expect(pruned.instructions).toEqual([
          precompileLine(extraRoots),
          PREBUILD_SPEC,
          PREBUILD_MIGRATION_NAMES,
          PRUNE_COPY,
          pruneLine(extraEntries),
        ]);
      },
    );

    test("every file the prune walks or lets load is where the build stage copies it", () => {
      const inImage = [
        ["/usr/src/app/", "packages/App/"],
        ["/usr/src/Common/", "packages/Common/"],
        ["/usr/src/ee/", "ee/"],
      ];
      const files = [
        ...pruneOf("enterprise-pruned").matchAll(
          /--(?:entry|entry-loader) (\S+)/g,
        ),
      ].map((match) => {
        return match[1];
      });

      // Adopting ENCRYPTION_SECRET's command is one of them (#13026).
      expect(files).toHaveLength(17);
      for (const file of files) {
        const [prefix, repository] = inImage.find(([candidate]) => {
          return file.startsWith(candidate);
        });
        expect({
          file,
          exists: fs.existsSync(
            path.join(REPO_ROOT, repository, file.slice(prefix.length)),
          ),
        }).toEqual({ file, exists: true });
      }
    });

    test("the App's start command and its migrate command run the JavaScript of the two entries the prune starts from", () => {
      const appPackage = readJson("packages/App/package.json");
      expect(appPackage.scripts.start).toMatch(
        /exec node --no-node-snapshot --require Common\/Server\/Utils\/TsNode\/PrecompiledSourceMaps\.js Index\.js$/,
      );
      // The Helm chart's migrate job runs `npm run migrate` in this image.
      expect(appPackage.scripts.migrate).toMatch(
        /exec node --no-node-snapshot --require Common\/Server\/Utils\/TsNode\/PrecompiledSourceMaps\.js Migrate\.js$/,
      );
      expect(
        read("HelmChart/Public/oneuptime/templates/migrate-job.yaml"),
      ).toContain('command: ["npm", "run", "migrate"]');
      // The image runs JavaScript: ts-node is a development package, and
      // goes with the prune.
      expect(appPackage.dependencies["ts-node"]).toBeUndefined();
      expect(appPackage.devDependencies["ts-node"]).toBeDefined();
    });

    test("the build's other files under /usr/src stay: the licence files, the agents, the mermaid build and the features whose tests go", () => {
      const removed = pruneOf("community-pruned")
        .split("rm -rf ")[1]
        .split(" && ")[0]
        .split(" ");
      expect(removed).toEqual([
        "/tmp/PruneUnreachablePackages.js",
        "/usr/src/Common/Tests",
        "/usr/src/app/build",
        "/usr/src/app/Tests",
        "/usr/src/app/FeatureSet/BrowserRecorder/Tests",
        "/usr/src/app/FeatureSet/MCP/Tests",
        "/usr/src/app/FeatureSet/MobileRecorder",
        "/usr/src/app/FeatureSet/*/node_modules",
      ]);
      for (const kept of [
        "/usr/src/LICENSE",
        "/usr/src/agents",
        "/usr/src/Common/build",
        "/usr/src/app/FeatureSet/Dashboard/public",
        "/usr/src/app/FeatureSet/BrowserRecorder",
        "/usr/src/app/FeatureSet/MCP",
      ]) {
        expect(
          removed.some((removedPath) => {
            return kept === removedPath || kept.startsWith(`${removedPath}/`);
          }),
        ).toBe(false);
      }
    });

    /*
     * The frontends were shipped whole: every image carried their sources,
     * translations and build configuration, 292 MiB that only the bundler
     * read - the Dashboard's src/ alone 273 MiB, its locales most of that.
     * Now each frontend keeps what the App serves of it (#12137).
     */
    describe("each frontend keeps only what the App serves of it", () => {
      const FEATURE_SET = "packages/App/FeatureSet";

      test.each(["community-pruned", "enterprise-pruned"])(
        "%s removes each web frontend's all but its bundle and page, the browser recorder's all but its bundle and Manifest, and the React Native recorder",
        (stageName) => {
          const prune = pruneOf(stageName);

          expect(prune).toContain(` && ${FRONTENDS_REMOVAL}`);
          expect(prune).toContain(` && ${BROWSER_RECORDER_REMOVAL}`);
          expect(prune.split("rm -rf ")[1].split(" ")).toContain(
            "/usr/src/app/FeatureSet/MobileRecorder",
          );
          // After the prune: nothing reads a frontend's sources after that.
          expect(prune.indexOf(FRONTENDS_REMOVAL)).toBeGreaterThan(
            prune.indexOf("npm prune"),
          );
        },
      );

      test("the web frontends whose sources go are the ones the build bundles", () => {
        const check = byName("community-build").instructions.find((line) => {
          return line.startsWith(
            "RUN node /usr/src/Common/UI/esbuild-precompress.js --check",
          );
        });

        expect(check).toBeDefined();
        expect(
          [...check.matchAll(/FeatureSet\/(\w+)\/public\/dist/g)].map(
            (match) => {
              return match[1];
            },
          ),
        ).toEqual(WEB_FRONTENDS);
        // And every frontend folder with a page is one of them.
        expect(
          fs
            .readdirSync(path.join(REPO_ROOT, FEATURE_SET))
            .filter((name) => {
              return fs.existsSync(
                path.join(REPO_ROOT, FEATURE_SET, name, "views", "index.ejs"),
              );
            })
            .sort(),
        ).toEqual([...WEB_FRONTENDS].sort());
      });

      test("every file the App serves of a web frontend is in its bundle or its page", () => {
        const frontendIndex = read(`${FEATURE_SET}/Frontend/Index.ts`);
        const served = [
          ...frontendIndex.matchAll(
            /"\/usr\/src\/app\/FeatureSet\/(\w+)\/([^"]*)"/g,
          ),
        ].map((match) => {
          return { frontend: match[1], path: match[2] };
        });

        expect(
          [
            ...new Set(
              served.map((file) => {
                return file.frontend;
              }),
            ),
          ].sort(),
        ).toEqual([...WEB_FRONTENDS].sort());
        for (const file of served) {
          expect({
            ...file,
            kept:
              file.path === "public" ||
              file.path.startsWith("public/") ||
              file.path.startsWith("views/"),
          }).toEqual({ ...file, kept: true });
        }
      });

      test("the server imports nothing from a frontend's folder but the browser recorder's Manifest, which reads the bundle it keeps", () => {
        const frontends = [
          ...WEB_FRONTENDS,
          "BrowserRecorder",
          "MobileRecorder",
        ];
        const roots = [
          path.join(REPO_ROOT, "packages", "App"),
          path.join(REPO_ROOT, "packages", "Common", "Server"),
        ];
        const skipped = new Set(["node_modules", "build", "Tests"]);
        const IMPORTED =
          /(?:\bfrom\s*|\bimport\s*\(\s*|\brequire\s*\(\s*|^\s*import\s+)["']([^"']+)["']/gm;
        const reached = new Set();
        const files = [];
        const walk = (directory) => {
          for (const entry of fs.readdirSync(directory, {
            withFileTypes: true,
          })) {
            const full = path.join(directory, entry.name);
            if (entry.isDirectory()) {
              const inFrontend =
                path.dirname(full) === path.join(REPO_ROOT, FEATURE_SET) &&
                frontends.includes(entry.name);
              if (!skipped.has(entry.name) && !inFrontend) {
                walk(full);
              }
            } else if (/\.(ts|js|cjs)$/.test(entry.name)) {
              files.push(full);
            }
          }
        };
        roots.forEach(walk);

        for (const file of files) {
          for (const match of fs
            .readFileSync(file, "utf8")
            .matchAll(IMPORTED)) {
            if (!match[1].startsWith(".")) {
              continue;
            }
            const target = path
              .relative(
                path.join(REPO_ROOT, FEATURE_SET),
                path.resolve(path.dirname(file), match[1]),
              )
              .split(path.sep);
            if (frontends.includes(target[0])) {
              reached.add(target.join("/"));
            }
          }
        }

        // Read in enough files that a broken walk could not pass.
        expect(files.length).toBeGreaterThan(1000);
        expect([...reached].sort()).toEqual(["BrowserRecorder/Manifest"]);
        expect(read(`${FEATURE_SET}/BrowserRecorder/Manifest.ts`)).toContain(
          'nodePath.join(__dirname, "public", "dist")',
        );
      });
    });
  });
});

describe("Nginx", () => {
  const stages = stagesOf("packages/Nginx/Dockerfile.tpl", "production");
  const final = stages[stages.length - 1];
  // nginx with Node.js and npm: what the build stage and the image start from.
  const base = stages.find((stage) => {
    return stage.name === "base";
  });
  const build = stages.find((stage) => {
    return stage.name === "build";
  });

  function alpineOf(image) {
    const match = /-alpine(\d+\.\d+)$/.exec(image);
    return match ? match[1] : null;
  }

  test("has a base stage, a build stage, and an image that starts from the base", () => {
    expect(base).toBeDefined();
    expect(build).toBeDefined();
    expect(build.from).toBe("base");
    expect(final.from).toBe("base");
    expect(final.name).not.toBe("build");
  });

  test("the node donor and the nginx base are pinned to the same Alpine release", () => {
    const donor = stages.find((stage) => {
      return stage.name === "node26";
    });
    expect(donor).toBeDefined();
    expect(alpineOf(donor.from)).not.toBeNull();
    expect(alpineOf(base.from)).toBe(alpineOf(donor.from));
  });

  test("the nginx base names an exact release", () => {
    expect(base.from).toMatch(/^nginx:\d+\.\d+\.\d+-alpine\d+\.\d+$/);
  });

  test("removes exactly the dynamic modules nginx.conf never loads", () => {
    const removal = base.instructions.find((line) => {
      return /\bapk del\b/.test(line);
    });
    expect(removal).toMatch(
      /apk del --no-cache nginx-module-image-filter nginx-module-xslt nginx-module-geoip$/,
    );

    const configuration = [
      read("packages/Nginx/nginx.conf"),
      read("packages/Nginx/default.conf.template"),
    ].join("\n");
    const loaded = [
      ...configuration.matchAll(/^\s*load_module\s+modules\/(\S+?)\.so;/gm),
    ].map((match) => {
      return match[1];
    });
    expect(loaded).toEqual(["ngx_http_js_module"]);
    // ...and nothing uses a directive of a removed module.
    expect(configuration).not.toMatch(/^\s*(image_filter|xslt_|geoip)/m);
  });

  test("keeps the njs module it does load", () => {
    const install = base.instructions.find((line) => {
      return /\bapk add\b/.test(line);
    });
    expect(installedPackagesIn(install)).toEqual(
      expect.arrayContaining(["nginx-module-njs", "libstdc++"]),
    );
  });

  /*
   * node is copied from the official node image, not installed with apk, so
   * nothing pulls in the libraries it links against. Node 26.11's x86-64
   * build links libatomic: when the node:26-alpine tag moved to it, every
   * build of this image stopped at "libatomic.so.1: No such file or
   * directory (needed by /usr/local/bin/node)".
   */
  test("installs the libraries the copied node binary links against", () => {
    const install = base.instructions.find((line) => {
      return /\bapk add\b/.test(line);
    });
    expect(installedPackagesIn(install)).toEqual(
      expect.arrayContaining(["libstdc++", "libatomic"]),
    );
  });

  /*
   * Installing Common in the image that ships put 1.1 GB in an image of
   * 1.5 GB: every package any part of OneUptime needs, npm's download cache
   * and Common's tests, for a sidecar that loads about 105 MB of packages.
   * The build stage installs, type-checks and prunes, Common's packages and
   * the modules of its source the sidecar never loads (--source); the image
   * copies /usr/src out of it and installs nothing
   * (PruneUnreachablePackages.test.js covers the prune itself).
   */
  describe("ships only what the certificate sidecar runs", () => {
    const PRUNE_COPY =
      "COPY ./Scripts/Docker/PruneUnreachablePackages.js /tmp/PruneUnreachablePackages.js";
    /*
     * Data Security's names-and-addresses model, whose worker thread alone
     * requires ONNX Runtime. The sidecar reaches, through Common, the code
     * that starts it, so the prune walks the worker as an entry and lets its
     * starter through as an entry loader, as the App's image does.
     */
    const MODEL = "/usr/src/Common/Server/Utils/DataSecurity/Model";
    const PRUNE_RUN = `RUN node /tmp/PruneUnreachablePackages.js --entry /usr/src/app/Index.ts --entry ${MODEL}/NameAddressModelWorker.cjs --entry /usr/src/Common/Server/Utils/TsNode/PrecompiledSourceMaps.js --entry-loader ${MODEL}/NameAddressModelThread.ts --package /usr/src/Common --source /usr/src/Common && npm prune --omit=dev --offline --no-audit --no-fund && node -e "for (const name of ['ts-node', 'typescript']) for (const from of ['/usr/src/app', '/usr/src/Common']) { let found = ''; try { found = require.resolve(name, { paths: [from] }); } catch {} if (found) throw new Error(found + ' is still installed, and the image runs JavaScript'); }" && rm -rf /tmp/PruneUnreachablePackages.js /usr/src/Common/Tests /usr/src/app/build /usr/src/app/Tests && chmod +x /usr/src/app/run.sh`;
    // What the prune keeps of ONNX Runtime: what the model's thread loads.
    const SLIM_COPY =
      "COPY ./Scripts/Docker/FetchDataSecurityModel.js /tmp/FetchDataSecurityModel.js";
    const SLIM_RUN =
      "RUN node /tmp/FetchDataSecurityModel.js --runtime /usr/src/Common/node_modules/onnxruntime-web && rm /tmp/FetchDataSecurityModel.js";
    const PRECOMPILE =
      "RUN node /usr/src/Common/Server/Utils/TsNode/Precompile.js --project /usr/src/app/tsconfig.json --root /usr/src/app --root /usr/src/Common";
    // The schema migrations' names the sidecar waits on (#12145).
    const PREBUILD_MIGRATION_NAMES =
      "RUN node /usr/src/Common/Server/Infrastructure/Postgres/SchemaMigrationNamesPrebuild.js";

    function indexOf(lines, line) {
      const index = lines.indexOf(line);
      expect({ line, found: index !== -1 }).toEqual({ line, found: true });
      return index;
    }

    test("the image installs nothing with npm, and takes only /usr/src from the build stage", () => {
      expect(
        final.instructions.filter((line) => {
          return NPM_INSTALLS.test(line);
        }),
      ).toEqual([]);
      expect(
        final.instructions.filter((line) => {
          return /^COPY --from=/.test(line);
        }),
      ).toEqual(["COPY --from=build /usr/src /usr/src"]);
    });

    test("the build stage installs Common and the sidecar, type-checks, then prunes", () => {
      const lines = build.instructions;
      const commonInstall = indexOf(lines, "RUN npm ci --no-audit --no-fund");
      expect(lines[commonInstall - 2]).toBe("WORKDIR /usr/src/Common");
      const sidecarInstall = lines.indexOf(
        "RUN npm ci --no-audit --no-fund",
        commonInstall + 1,
      );
      expect(sidecarInstall).toBeGreaterThan(commonInstall);
      expect(lines.slice(commonInstall, sidecarInstall)).toContain(
        "COPY ./packages/Common /usr/src/Common",
      );
      const typeCheck = indexOf(lines, "RUN npm run compile");
      const compile = indexOf(lines, PRECOMPILE);
      const names = indexOf(lines, PREBUILD_MIGRATION_NAMES);
      const copy = indexOf(lines, PRUNE_COPY);
      const prune = indexOf(lines, PRUNE_RUN);
      expect(sidecarInstall).toBeLessThan(typeCheck);
      expect(lines.slice(sidecarInstall, typeCheck)).toContain(
        "COPY ./packages/Nginx /usr/src/app",
      );
      // The JavaScript is compiled once the types are checked, with the
      // TypeScript and ts-node the prune then takes away.
      expect(typeCheck).toBeLessThan(compile);
      /*
       * The sidecar waits for the schema migrations its code needs: their
       * names are written from that JavaScript, and it reads them instead of
       * loading the migrations.
       */
      expect(names).toBe(compile + 1);
      // The prune comes last: the development packages (the @types the
      // type-check reads, ts-node and TypeScript) go with it.
      expect(compile).toBeLessThan(copy);
      expect(prune).toBe(copy + 1);
      expect(prune).toBe(lines.length - 1);
    });

    /*
     * The prune keeps ONNX Runtime's WebAssembly package, which the model's
     * worker requires: 146 MB, of which the thread loads 15 in Node.js. The
     * App's image slims it as it fetches the model; this one fetches no
     * model, since the sidecar never scans.
     */
    test("the build stage keeps of ONNX Runtime only what the model's thread loads, and fetches none of the model", () => {
      const lines = build.instructions;
      const commonInstall = indexOf(lines, "RUN npm ci --no-audit --no-fund");
      const slim = indexOf(lines, SLIM_RUN);

      expect(lines[slim - 1]).toBe(SLIM_COPY);
      // After the install that puts the package there, before Common's
      // sources, so a change to them does not slim it again.
      expect(slim - 1).toBe(commonInstall + 1);
      expect(lines[slim + 1]).toBe("COPY ./packages/Common /usr/src/Common");
      expect(
        stages
          .flatMap((stage) => {
            return stage.instructions;
          })
          .filter((line) => {
            return /NameAddressModel\.json|--manifest|huggingface/.test(line);
          }),
      ).toEqual([]);
    });

    test("every file the prune walks or lets load is where the build stage copies it", () => {
      const inImage = [
        ["/usr/src/app/", "packages/Nginx/"],
        ["/usr/src/Common/", "packages/Common/"],
      ];
      const prune = build.instructions.find((line) => {
        return line.startsWith("RUN node /tmp/PruneUnreachablePackages.js");
      });
      const files = [...prune.matchAll(/--(?:entry|entry-loader) (\S+)/g)].map(
        (match) => {
          return match[1];
        },
      );

      expect(files).toHaveLength(4);
      for (const file of files) {
        const [prefix, repository] = inImage.find(([candidate]) => {
          return file.startsWith(candidate);
        });
        expect({
          file,
          exists: fs.existsSync(
            path.join(REPO_ROOT, repository, file.slice(prefix.length)),
          ),
        }).toEqual({ file, exists: true });
      }
    });

    test("the prune walks the TypeScript of the file the sidecar's start script runs, from the folder it is copied to", () => {
      const nginxPackage = readJson("packages/Nginx/package.json");
      expect(nginxPackage.scripts.start).toMatch(
        /exec node --require Common\/Server\/Utils\/TsNode\/PrecompiledSourceMaps\.js Index\.js$/,
      );
      expect(nginxPackage.dependencies["ts-node"]).toBeUndefined();
      expect(
        fs.existsSync(path.join(REPO_ROOT, "packages/Nginx/Index.ts")),
      ).toBe(true);
      // ...and prunes the package it imports, where it is installed.
      expect(nginxPackage.dependencies.Common).toBe("file:../Common");
      expect(final.instructions).toContain("WORKDIR /usr/src/app");
      expect(final.instructions[final.instructions.length - 1]).toBe(
        'CMD ["./run.sh"]',
      );
    });

    test("the build context lets the prune script and the runtime's slimmer in", () => {
      for (const script of [
        "Scripts/Docker/PruneUnreachablePackages.js",
        "Scripts/Docker/FetchDataSecurityModel.js",
      ]) {
        expect({ script, ignored: dockerignored(script) }).toEqual({
          script,
          ignored: false,
        });
        expect(fs.existsSync(path.join(REPO_ROOT, script))).toBe(true);
      }
    });
  });
});

/*
 * Home's image installed Common and Home in the stage that shipped: the
 * toolchain's layer, npm's download cache, Common's development packages and
 * every package any part of OneUptime needs, for a site that loads a fraction
 * of them. Besides the blog, that was 558 MB to download in 33 layers, 2.9 GB
 * unpacked. The build stage now installs, type-checks, compiles, builds the
 * stylesheet and prunes, Common's packages and the modules of its source
 * Home never loads (--source); the image copies the blog out of the blog
 * stage, its history out of the history's, and /usr/src out of the build
 * stage, and installs nothing: 273 MB in 17 layers, 1.3 GB unpacked
 * (measured with a stand-in blog, #12142).
 */
describe("Home", () => {
  const stages = stagesOf("packages/Home/Dockerfile.tpl", "production");
  const final = stages[stages.length - 1];
  const stageNamed = (name) => {
    return stages.find((stage) => {
      return stage.name === name;
    });
  };
  const base = stageNamed("base");
  const blog = stageNamed("blog");
  // The blog's history, read once (Tests/Ops/HomeBlogHistory.test.js).
  const blogHistory = stageNamed("blog-history");
  const build = stageNamed("build");
  const rustBuild = stageNamed("rust-build");
  const TOOLCHAIN = "RUN apk add --no-cache python3 make g++";
  const TOOLCHAIN_PACKAGES = ["python3", "make", "g++", "gcc"];

  function indexOf(lines, line) {
    const index = lines.indexOf(line);
    expect({ line, found: index !== -1 }).toEqual({ line, found: true });
    return index;
  }

  test("has base, blog, blog-history, asset build, rust-build, and a minimal Alpine Rust runtime final stage", () => {
    expect(base).toBeDefined();
    expect(blog).toBeDefined();
    expect(blogHistory).toBeDefined();
    expect(build).toBeDefined();
    expect(rustBuild).toBeDefined();
    expect(blog.from).toBe("base");
    expect(blogHistory.from).toBe("blog");
    expect(build.from).toBe("base");
    expect(rustBuild.from).toBe("mirror.gcr.io/library/rust:1.100-alpine");
    expect(final.from).toBe("mirror.gcr.io/library/alpine:3.23");
    expect(final.name).toBeNull();
  });

  test("build toolchains are installed in build and rust-build only, never in shipped or blog stages", () => {
    const toolchain = indexOf(build.instructions, TOOLCHAIN);
    const firstInstall = build.instructions.findIndex((line) => {
      return NPM_INSTALLS.test(line);
    });
    expect(firstInstall).toBeGreaterThan(toolchain);

    for (const stage of [base, blog, blogHistory, final]) {
      const compilers = stage.instructions
        .filter((line) => {
          return /\bapk add\b/.test(line);
        })
        .flatMap((line) => {
          return installedPackagesIn(line).filter((name) => {
            return TOOLCHAIN_PACKAGES.includes(name);
          });
        });
      expect({ stage: stage.name, compilers }).toEqual({
        stage: stage.name,
        compilers: [],
      });
    }
  });

  describe("ships only the Rust binary and static/blog assets", () => {
    const INSTALL =
      "RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline";
    const COMMON_COPY =
      "COPY --exclude=Tests ./packages/Common /usr/src/Common";
    const HOME_COPY =
      "COPY --chown=1000:1000 --exclude=Tests ./packages/Home /usr/src/app";
    const STYLESHEET =
      "RUN --mount=from=blog,source=/usr/src/blog,target=/tmp/blog TAILWIND_BLOG_ROOT=/tmp/blog npm run build:css -- --require-blog";
    const COMPRESS =
      "RUN node /usr/src/Common/UI/esbuild-precompress.js --write Static build/tailwind";

    test("the shipped image runs no Node.js or npm, installs only ca-certificates and git, and copies only static assets, blog, history and the Rust binary", () => {
      expect(
        final.instructions.filter((line) => {
          return NPM_INSTALLS.test(line);
        }),
      ).toEqual([]);
      const installed = final.instructions
        .filter((line) => {
          return /\bapk add\b/.test(line);
        })
        .flatMap((line) => {
          return installedPackagesIn(line);
        });
      expect(installed).toEqual(["ca-certificates", "git"]);
      expect(
        final.instructions.filter((line) => {
          return /^(COPY|ADD)\b/.test(line);
        }),
      ).toEqual([
        "COPY --from=blog --chown=1000:1000 /usr/src/blog /usr/src/blog",
        "COPY --from=blog-history /usr/src/blog-history /usr/src/blog-history",
        "COPY --from=build --chown=1000:1000 /usr/src/app/Static /usr/src/app/Static",
        "COPY --from=build --chown=1000:1000 /usr/src/app/build/tailwind /usr/src/app/build/tailwind",
        "COPY --from=build --chown=1000:1000 /usr/src/app/Scripts/Install.sh /usr/src/app/Scripts/Install.sh",
        "COPY --from=build --chown=1000:1000 /usr/src/Common/Server/Static/Vendor /usr/src/Common/Server/Static/Vendor",
        "COPY --from=build --chown=1000:1000 /usr/src/Common/Server/Static/Brand /usr/src/Common/Server/Static/Brand",
        "COPY --from=build --chown=1000:1000 /usr/src/Common/build/mermaid-browser /usr/src/Common/build/mermaid-browser",
        "COPY --from=build --chown=1000:1000 /usr/src/compose.quickstart.yml /usr/src/compose.quickstart.yml",
        "COPY --from=build --chown=1000:1000 /usr/src/compose.quickstart.seccomp.json /usr/src/compose.quickstart.seccomp.json",
        "COPY --from=rust-build /src/rust/target/release/oneuptime-home /usr/local/bin/oneuptime-home",
      ]);
      expect(final.instructions).toContain("USER node");
      expect(final.instructions).toContain("WORKDIR /usr/src/app");
      expect(final.instructions[final.instructions.length - 1]).toBe(
        'ENTRYPOINT ["/usr/local/bin/oneuptime-home"]',
      );
    });

    test("the asset build stage installs Common and Home, builds mermaid, builds and compresses the Tailwind stylesheet, and ships no node_modules", () => {
      const lines = build.instructions;
      const commonInstall = indexOf(lines, INSTALL);
      expect(lines[commonInstall - 2]).toBe("WORKDIR /usr/src/Common");
      const homeInstall = lines.indexOf(INSTALL, commonInstall + 1);
      expect(homeInstall).toBeGreaterThan(commonInstall);
      expect(lines[homeInstall - 2]).toBe("WORKDIR /usr/src/app");
      const commonCopy = indexOf(lines, COMMON_COPY);
      const homeCopy = indexOf(lines, HOME_COPY);
      const stylesheet = indexOf(lines, STYLESHEET);
      const compress = indexOf(lines, COMPRESS);

      // Both installs come before the sources, so a change to the sources
      // installs nothing again.
      expect(homeInstall).toBeLessThan(commonCopy);
      expect(commonCopy).toBeLessThan(homeCopy);
      expect(homeCopy).toBeLessThan(stylesheet);
      expect(stylesheet).toBeLessThan(compress);
      expect(compress).toBe(lines.length - 1);
    });

    test("the rust-build stage compiles oneuptime-home in release mode and .dockerignore keeps rust/target out of the context", () => {
      expect(rustBuild.instructions).toContain("COPY ./rust /src/rust");
      expect(rustBuild.instructions).toContain(
        "RUN cargo build --release --bin oneuptime-home",
      );
      expect(dockerignored("rust/Cargo.toml")).toBe(false);
      expect(dockerignored("rust/bins/oneuptime-home/src/main.rs")).toBe(false);
      expect(dockerignored("rust/target/release/oneuptime-home")).toBe(true);
    });
  });
});

/*
 * No image runs its tests, so no image that ships carries them. They were 185
 * MB of Common's 297, and one of Common's fixtures, an SVG data URI with a
 * script in it (Tests/Utils/Markdown/InlineImageDataUri.test.ts), is what ClamAV
 * calls phishing. Iron Bank's pipeline fails an image on any ClamAV detection,
 * which is why IronBank/<Project>/Dockerfile cuts them out of a release in a
 * `shipped` stage.
 *
 * Every layer counts. An `rm` in a stage the image is built on only hides what
 * a layer below it holds: a pull still downloads it and a scan of the layers
 * still reads it. So tests either never enter the stages an image is made of
 * (COPY --exclude=Tests: the Probe, Home, the Test Server, and the Kubernetes AI
 * agent, cost agent and log tailer and the resource AI agent), or enter a stage
 * that does not ship and leave it before the image copies out of it (the App,
 * the Runner, Nginx). .dockerignore cannot do it for Common: the E2E image's
 * fixtures import Common's test helpers.
 */
const TEST_FOLDER_NAME = "Tests";

// The images that exist to run tests: the suite's own image, and the E2E image.
const IMAGES_THAT_RUN_TESTS = [
  "Tests/Dockerfile.tpl",
  "packages/E2E/Dockerfile.tpl",
];

// Every folder git tracks under the name Tests, the topmost one of each path.
function trackedTestFolders() {
  const listing = spawnSync("git", ["ls-files"], {
    cwd: REPO_ROOT,
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
  });

  if (listing.status !== 0) {
    throw new Error(`git ls-files failed: ${listing.stderr}`);
  }

  const folders = new Set();

  for (const file of listing.stdout.split("\n")) {
    const parts = file.split("/");
    const at = parts.indexOf(TEST_FOLDER_NAME);

    // The last part is the file's name: a file called Tests is no folder.
    if (at !== -1 && at < parts.length - 1) {
      folders.add(parts.slice(0, at + 1).join("/"));
    }
  }

  return [...folders];
}

const TEST_FOLDERS = trackedTestFolders();
const RECURSIVE_RM = /\brm\s+-[a-zA-Z]*[rR][a-zA-Z]*\s+([^&|;]+)/g;

// Where a COPY out of the build context puts the test folders it brings.
function testFoldersCopiedFromContext(line, copy, workdir) {
  const excluded = [...line.matchAll(/\s--exclude=(\S+)/g)].map((match) => {
    return match[1];
  });
  const destination = path.posix.resolve(workdir, copy.destination);
  const copied = [];

  for (const written of copy.sources) {
    // As Docker reads a source: rooted at the context, which ".." cannot leave.
    const source = path.posix
      .normalize(`/${written}`)
      .slice(1)
      .replace(/\/$/, "");

    for (const folder of TEST_FOLDERS) {
      if (dockerignored(folder)) {
        continue;
      }

      if (folder === source || source.startsWith(`${folder}/`)) {
        // All of what it copies is tests.
        copied.push(destination);
      } else if (source === "" || folder.startsWith(`${source}/`)) {
        const inside = source === "" ? folder : folder.slice(source.length + 1);

        if (!excluded.includes(inside)) {
          copied.push(`${destination}/${inside}`);
        }
      }
    }
  }

  return copied;
}

/*
 * Follows the test folders through a stage's instructions. `end` is what the
 * finished stage holds, which is all that a COPY --from of it gets. `layers` is
 * everything that any layer of it, or of a stage it is built FROM, ever held:
 * what an image built on it carries, whatever a later `rm` hides.
 */
function followTestFolders(stages, stage) {
  const earlier = stages.slice(0, stage.index);
  const stageNamed = (reference) => {
    return /^\d+$/.test(reference)
      ? earlier[Number(reference)]
      : earlier.find((candidate) => {
          return candidate.name === reference.toLowerCase();
        });
  };
  const parent = stageNamed(stage.from);
  const {
    end,
    layers,
    workdir: startingWorkdir,
  } = parent
    ? followTestFolders(stages, parent)
    : { end: new Set(), layers: new Set(), workdir: "/" };
  let workdir = startingWorkdir;

  const add = (folder) => {
    end.add(folder);
    layers.add(folder);
  };

  for (const line of stage.instructions) {
    const workdirLine = /^WORKDIR (\S+)$/.exec(line);

    if (workdirLine) {
      workdir = path.posix.resolve(workdir, workdirLine[1]);
      continue;
    }

    const copy = parseCopy(line);

    if (copy) {
      if (typeof copy.from !== "string") {
        testFoldersCopiedFromContext(line, copy, workdir).forEach(add);
        continue;
      }

      // A --from that names no stage is an image, whose files are not ours.
      const donor = stageNamed(copy.from);

      if (donor) {
        const destination = path.posix.resolve(workdir, copy.destination);
        const held = followTestFolders(stages, donor).end;

        for (const source of copy.sources) {
          const from = source.replace(/\/$/, "");

          for (const folder of held) {
            if (folder === from || folder.startsWith(`${from}/`)) {
              add(`${destination}${folder.slice(from.length)}`);
            }
          }
        }
      }
      continue;
    }

    for (const removal of line.matchAll(RECURSIVE_RM)) {
      for (const target of removal[1].trim().split(/\s+/)) {
        const removed = path.posix.resolve(workdir, target);

        for (const folder of [...end]) {
          if (folder === removed || folder.startsWith(`${removed}/`)) {
            end.delete(folder);
          }
        }
      }
    }
  }

  return { end, layers, workdir };
}

function sorted(folders) {
  return [...folders].sort();
}

// What each target of a template carries, by the name of its last stage.
function testFoldersShipped(template) {
  const stages = stagesOf(template, "production");

  return shippedStages(stages).map((chain) => {
    return {
      target: chain[0].name,
      folders: sorted(followTestFolders(stages, chain[0]).layers),
    };
  });
}

describe("the images that ship carry no tests", () => {
  const SHIPPED_TEMPLATES = TEMPLATES.filter((template) => {
    return !IMAGES_THAT_RUN_TESTS.includes(template);
  });
  const COMMON_TESTS = "/usr/src/Common/Tests";
  const OWN_TESTS = "/usr/src/app/Tests";
  // Deeper in the App than its own, so removing that one leaves them.
  const APP_FEATURE_TESTS = [
    "/usr/src/app/FeatureSet/BrowserRecorder/Tests",
    "/usr/src/app/FeatureSet/MCP/Tests",
    "/usr/src/app/FeatureSet/MobileRecorder/Tests",
  ];

  test("the two images that run tests are templates, and every other Node image is checked", () => {
    expect(TEMPLATES).toEqual(expect.arrayContaining(IMAGES_THAT_RUN_TESTS));
    expect(
      nodeTemplates().filter((template) => {
        return !SHIPPED_TEMPLATES.includes(template);
      }),
    ).toEqual(IMAGES_THAT_RUN_TESTS);
  });

  /*
   * This covers what the `shipped` stage of each IronBank/<Project>/Dockerfile
   * cuts out of the release it pins, so a release built from these templates
   * leaves that stage nothing to do.
   */
  test.each(
    SHIPPED_TEMPLATES.map((template) => {
      return [template];
    }),
  )("%s: no layer holds any tests", (template) => {
    for (const { target, folders } of testFoldersShipped(template)) {
      expect({ template, target, folders }).toEqual({
        template,
        target,
        folders: [],
      });
    }
  });

  test.each([
    ["packages/Runner/Dockerfile.tpl", "build", [COMMON_TESTS, OWN_TESTS]],
    ["packages/Nginx/Dockerfile.tpl", "build", [COMMON_TESTS, OWN_TESTS]],
    [
      "packages/App/Dockerfile.tpl",
      "community-pruned",
      [COMMON_TESTS, OWN_TESTS, ...APP_FEATURE_TESTS],
    ],
    [
      "packages/App/Dockerfile.tpl",
      "enterprise-pruned",
      [COMMON_TESTS, OWN_TESTS, ...APP_FEATURE_TESTS],
    ],
  ])(
    "%s's %s stage brings tests in, and has removed them all when the image copies out of it",
    (template, stageName, broughtIn) => {
      const stages = stagesOf(template, "production");
      const { end, layers } = followTestFolders(
        stages,
        stages.find((stage) => {
          return stage.name === stageName;
        }),
      );

      expect(sorted(layers)).toEqual(expect.arrayContaining(broughtIn));
      expect(sorted(end)).toEqual([]);
    },
  );

  /*
   * The E2E image is the exception that keeps this per image. If its fixtures
   * ever stop importing Common's tests, this fails: Common's tests can then go
   * in .dockerignore, and take the --exclude flags with them.
   */
  test("the E2E image needs Common's tests, so the build context keeps them", () => {
    const importers = spawnSync(
      "git",
      ["grep", "-l", 'from "Common/Tests/', "--", "packages/E2E"],
      { cwd: REPO_ROOT, encoding: "utf8" },
    )
      .stdout.split("\n")
      .filter(Boolean);

    expect(importers.length).toBeGreaterThan(0);
    expect(dockerignored("packages/Common/Tests")).toBe(false);

    const [{ folders }] = testFoldersShipped("packages/E2E/Dockerfile.tpl");

    expect(folders).toContain(COMMON_TESTS);
  });

  /*
   * --exclude reached the stable syntax in Dockerfile frontend 1.19. Under an
   * older one a build stops on the flag, and that would first show on the
   * image's own build, so it is held here too.
   */
  test("a template that uses COPY --exclude asks for a syntax that has it", () => {
    const usesExclude = (template) => {
      return ENVIRONMENTS.some((environment) => {
        return stagesOf(template, environment).some((stage) => {
          return stage.instructions.some((line) => {
            return /^COPY\s.*--exclude=/.test(line);
          });
        });
      });
    };
    const using = TEMPLATES.filter(usesExclude);

    expect(using).toEqual(
      expect.arrayContaining([
        "agents/KubernetesAIAgent/Dockerfile.tpl",
        "agents/KubernetesCostAgent/Dockerfile.tpl",
        "agents/KubernetesLogTailer/Dockerfile.tpl",
        "agents/ResourceAIAgent/Dockerfile.tpl",
        "packages/Home/Dockerfile.tpl",
        "packages/Probe/Dockerfile.tpl",
        "packages/TestServer/Dockerfile.tpl",
      ]),
    );
    for (const template of using) {
      const syntax = /^# syntax=docker\/dockerfile:(\d+)\.(\d+)\n/.exec(
        read(template),
      );

      expect({ template, syntax: Boolean(syntax) }).toEqual({
        template,
        syntax: true,
      });
      expect({
        template,
        major: Number(syntax[1]),
        atLeast19: Number(syntax[2]) >= 19,
      }).toEqual({ template, major: 1, atLeast19: true });
    }
  });

  describe("what the check reads in a Dockerfile", () => {
    const COPY_COMMON = "COPY ./packages/Common /usr/src/Common";

    function layersOf(dockerfile) {
      const stages = parseStages(dockerfile).map((stage) => {
        return { ...stage, instructions: instructions(stage.body) };
      });

      return sorted(
        followTestFolders(stages, stages[stages.length - 1]).layers,
      );
    }

    test.each([
      ["a plain copy", `FROM x\n${COPY_COMMON}\n`, [COMMON_TESTS]],
      [
        "a copy to a path relative to the WORKDIR",
        "FROM x\nWORKDIR /usr/src\nCOPY packages/Common ./Common\n",
        [COMMON_TESTS],
      ],
      [
        "an rm in the same stage, which only hides them",
        `FROM x\n${COPY_COMMON}\nRUN rm -rf ${COMMON_TESTS}\n`,
        [COMMON_TESTS],
      ],
      [
        "an rm in the stage the image is built FROM",
        `FROM x AS base\n${COPY_COMMON}\nRUN rm -rf ${COMMON_TESTS}\nFROM base\n`,
        [COMMON_TESTS],
      ],
      [
        "a copy out of a build stage that kept them",
        `FROM x AS build\n${COPY_COMMON}\nFROM x\nCOPY --from=build /usr/src /usr/src\n`,
        [COMMON_TESTS],
      ],
      [
        "a build stage's copy put somewhere else",
        `FROM x AS build\n${COPY_COMMON}\nFROM x\nCOPY --from=build /usr/src/Common /opt/Common\n`,
        ["/opt/Common/Tests"],
      ],
      [
        "a copy of a folder inside the tests",
        "FROM x\nCOPY ./packages/Common/Tests/Helpers /opt/helpers\n",
        ["/opt/helpers"],
      ],
      [
        "an --exclude of something else",
        "FROM x\nCOPY --exclude=*.md ./packages/Common /usr/src/Common\n",
        [COMMON_TESTS],
      ],
      [
        "an --exclude that is not the folder's own path",
        "FROM x\nCOPY --exclude=Test ./packages/Common /usr/src/Common\n",
        [COMMON_TESTS],
      ],
      [
        "a package's deeper test folders, when only its topmost is removed",
        `FROM x AS build\nCOPY ./packages/App /usr/src/app\nRUN rm -rf ${OWN_TESTS}\nFROM x\nCOPY --from=build /usr/src /usr/src\n`,
        APP_FEATURE_TESTS,
      ],
      [
        "an agent's copy, with other flags and no --exclude",
        "FROM x\nCOPY --chown=node:node ./agents/KubernetesAIAgent /usr/src/app\n",
        [OWN_TESTS],
      ],
    ])("counts %s", (_name, dockerfile, expected) => {
      expect(layersOf(dockerfile)).toEqual(expected);
    });

    test("counts the whole build context, Common's tests with it", () => {
      expect(layersOf("FROM x\nCOPY . /src\n")).toContain(
        "/src/packages/Common/Tests",
      );
    });

    test.each([
      [
        "a copy that excludes them",
        "FROM x\nCOPY --exclude=Tests ./packages/Common /usr/src/Common\n",
      ],
      [
        "a copy with other flags that excludes them",
        "FROM x\nCOPY --chown=1000:1000 --exclude=Tests ./packages/Probe /usr/src/app\n",
      ],
      [
        "a copy out of a build stage that removed them",
        `FROM x AS build\n${COPY_COMMON}\nRUN rm -rf ${COMMON_TESTS}\nFROM x\nCOPY --from=build /usr/src /usr/src\n`,
      ],
      [
        "a build stage's copy of a folder without them",
        `FROM x AS build\n${COPY_COMMON}\nFROM x\nCOPY --from=build /usr/src/Common/Scripts /opt/Scripts\n`,
      ],
      ["a folder .dockerignore leaves out", "FROM x\nCOPY ./ee /usr/src/ee\n"],
      [
        "a package's manifests",
        "FROM x\nCOPY ./packages/Common/package*.json /usr/src/Common/\n",
      ],
      [
        "a build stage that is not copied out of",
        `FROM x AS build\n${COPY_COMMON}\nFROM x\n`,
      ],
    ])("does not count %s", (_name, dockerfile) => {
      expect(layersOf(dockerfile)).toEqual([]);
    });
  });
});

/*
 * That --exclude does what the check above reads it to do, with the frontend
 * the Probe asks for and the real .dockerignore. These are the Probe's own
 * copies, and it is the fixture ClamAV flags that must not arrive. BuildKit
 * sends only what they copy, so this needs docker but no image. The copy of
 * Common also shows the real .dockerignore leaving Common/UI's component
 * screenshots out (#12658).
 */
function hasBuildx() {
  const plugin = spawnSync("docker", ["buildx", "version"], {
    encoding: "utf8",
  });
  const daemon = spawnSync(
    "docker",
    ["version", "--format", "{{.Server.Version}}"],
    { encoding: "utf8" },
  );

  return plugin.status === 0 && daemon.status === 0;
}

(hasBuildx() ? describe : describe.skip)(
  "the Probe's copies, built with BuildKit",
  () => {
    const TEMPLATE = "packages/Probe/Dockerfile.tpl";
    const FIXTURE = "Tests/Utils/Markdown/InlineImageDataUri.test.ts";
    let work = "";
    let output = "";
    let build = null;

    function foldersNamed(directory, name) {
      return fs
        .readdirSync(directory, { withFileTypes: true })
        .filter((entry) => {
          return entry.isDirectory();
        })
        .flatMap((entry) => {
          const inside = path.join(directory, entry.name);

          return entry.name === name ? [inside] : foldersNamed(inside, name);
        });
    }

    beforeAll(() => {
      work = fs.mkdtempSync(path.join(os.tmpdir(), "image-without-tests-"));
      output = path.join(work, "image");

      const copies = stagesOf(TEMPLATE, "production")
        .flatMap((stage) => {
          return stage.instructions;
        })
        .filter((line) => {
          return /^COPY\s.*--exclude=Tests\s/.test(line);
        });
      const dockerfile = path.join(work, "Dockerfile");

      fs.writeFileSync(
        dockerfile,
        [read(TEMPLATE).split("\n")[0], "FROM scratch", ...copies, ""].join(
          "\n",
        ),
      );

      build = spawnSync(
        "docker",
        [
          "buildx",
          "build",
          "--no-cache",
          "--file",
          dockerfile,
          "--output",
          `type=local,dest=${output}`,
          REPO_ROOT,
        ],
        { encoding: "utf8", timeout: 600000 },
      );
    }, 620000);

    afterAll(() => {
      fs.rmSync(work, { recursive: true, force: true });
    });

    test("builds", () => {
      expect({
        status: build.status,
        stderr: build.status === 0 ? "" : build.stderr,
      }).toEqual({ status: 0, stderr: "" });
    });

    test("leaves out the tests, the fixture ClamAV flags among them", () => {
      expect(
        fs.existsSync(path.join(REPO_ROOT, "packages/Common", FIXTURE)),
      ).toBe(true);
      expect(fs.existsSync(path.join(REPO_ROOT, "packages/Probe/Tests"))).toBe(
        true,
      );
      expect(
        foldersNamed(path.join(output, "usr/src"), TEST_FOLDER_NAME),
      ).toEqual([]);
    });

    test("leaves out Common/UI's component screenshots (#12658)", () => {
      expect(
        fs.existsSync(
          path.join(
            REPO_ROOT,
            "packages/Common/UI/Components/Pagination/Screenshots",
          ),
        ),
      ).toBe(true);
      expect(
        foldersNamed(path.join(output, "usr/src/Common/UI"), "Screenshots"),
      ).toEqual([]);
      for (const kept of [
        "usr/src/Common/UI/Components/Pagination/Pagination.tsx",
        "usr/src/Common/UI/Images/logo-sm.svg",
      ]) {
        expect({ kept, there: fs.existsSync(path.join(output, kept)) }).toEqual(
          { kept, there: true },
        );
      }
    });

    test("and copies the rest", () => {
      for (const kept of [
        "usr/src/Common/package.json",
        "usr/src/Common/Utils/Markdown/InlineImageDataUri.ts",
        "usr/src/app/Index.ts",
        "usr/src/app/package.json",
      ]) {
        expect({ kept, there: fs.existsSync(path.join(output, kept)) }).toEqual(
          { kept, there: true },
        );
      }
    });
  },
);

describe("the OpenTelemetry collector pin", () => {
  const COLLECTOR = /otel\/opentelemetry-collector-contrib:(\d+\.\d+\.\d+)/g;
  // The Swarm agent's files version: APP_VERSION's default in its compose file.
  const SWARM_APP_VERSION_DEFAULT = /APP_VERSION=\$\{APP_VERSION:-([^}]+)\}/;

  function pinsIn(relativePath) {
    return [...read(relativePath).matchAll(COLLECTOR)].map((match) => {
      return match[1];
    });
  }

  const PINNED = [
    "agents/DockerAgent/Dockerfile.tpl",
    "agents/PodmanAgent/Dockerfile.tpl",
    "agents/DockerSwarmAgent/docker-compose.yml",
    "agents/VMwareAgent/docker-compose.yml",
    "agents/DatabaseAgent/docker-compose.yml",
    "agents/StorageArrayAgent/docker-compose.yml",
    // Pinned since the agents report their version (they ran :latest).
    "agents/ProxmoxAgent/docker-compose.yml",
    "agents/CephAgent/docker-compose.yml",
    "agents/OpenStackAgent/docker-compose.yml",
    "agents/OpenStackAgent/docker-compose.traces.yml",
    "agents/OpenStackAgent/docker-compose.logs.yml",
    "agents/XcpNgAgent/docker-compose.yml",
    // The journald wrapper image the Proxmox README and guide build.
    "agents/ProxmoxAgent/README.md",
    "packages/App/FeatureSet/Dashboard/src/Pages/Proxmox/Utils/DocumentationMarkdown.ts",
    "Tests/Ops/validate-collector-configs.sh",
    "Tests/Ops/ContainerAgentDockerApiVersionRuntime.test.js",
    "packages/App/FeatureSet/Dashboard/src/Pages/VMware/Utils/DocumentationMarkdown.ts",
  ];

  test("is one version everywhere the agents run it or it is validated", () => {
    const versions = new Set();
    for (const file of PINNED) {
      const pins = pinsIn(file);
      expect({ file, pinned: pins.length > 0 }).toEqual({ file, pinned: true });
      pins.forEach((version) => {
        return versions.add(version);
      });
    }
    expect([...versions]).toHaveLength(1);
  });

  /*
   * validate-collector-configs.sh checks the Kubernetes agent chart's
   * collector configs against this pin, so the chart runs it too (its
   * values.yaml names repository and tag apart, which the pattern above
   * does not see).
   */
  test("the Kubernetes agent chart runs it", () => {
    const values = yaml.load(
      read("HelmChart/Public/kubernetes-agent/values.yaml"),
    );
    expect(values.image).toEqual(
      expect.objectContaining({
        repository: "otel/opentelemetry-collector-contrib",
        tag: pinsIn("agents/DockerAgent/Dockerfile.tpl")[0],
      }),
    );
  });

  /*
   * The version a pinned-collector agent's files report: the collector
   * release they pin, with the last number raised each time OneUptime
   * changes the files on the same collector (the Swarm agent's 0.161.1, after
   * #5076's CPU processors) - never a number below the collector's, and
   * never another collector line (Common's AgentFilesVersion.test.ts holds
   * the files to it).
   */
  function isFilesVersionOf(version, collector) {
    const parts = (value) => {
      return String(value)
        .split(".")
        .map((part) => {
          return Number(part);
        });
    };
    const [major, minor, patch] = parts(version);
    const [collectorMajor, collectorMinor, collectorPatch] = parts(collector);
    return (
      major === collectorMajor &&
      minor === collectorMinor &&
      Number.isInteger(patch) &&
      patch >= collectorPatch
    );
  }

  test("the Swarm agent's APP_VERSION default and the severity model follow it", () => {
    const [version] = pinsIn("agents/DockerAgent/Dockerfile.tpl");
    const filesVersion = read(
      "agents/DockerSwarmAgent/docker-compose.yml",
    ).match(SWARM_APP_VERSION_DEFAULT)?.[1];
    expect({
      version: filesVersion,
      isOfThePin: isFilesVersionOf(filesVersion, version),
    }).toEqual({
      version: filesVersion,
      isOfThePin: true,
    });
    expect(read("Tests/Ops/Utils/StanzaSeverity.js")).toContain(
      `const OTEL_COLLECTOR_VERSION = "${version}";`,
    );
  });

  test("a files version is the pin or a later patch of it, never another collector", () => {
    expect(isFilesVersionOf("0.161.0", "0.161.0")).toBe(true);
    expect(isFilesVersionOf("0.161.1", "0.161.0")).toBe(true);
    expect(isFilesVersionOf("0.160.9", "0.161.0")).toBe(false);
    expect(isFilesVersionOf("0.162.0", "0.161.0")).toBe(false);
    expect(isFilesVersionOf("1.161.0", "0.161.0")).toBe(false);
    expect(isFilesVersionOf("0.161", "0.161.0")).toBe(false);
  });

  /*
   * Each file's collector services, by name, so a new one is named here, and each
   * runs the pin. The Storage Array Agent runs two: the agent, and PowerStore's
   * syslog receiver (powerstore-syslog), which runs the agent's own image through
   * the *collector-image alias so the two cannot drift apart. The Docker Swarm
   * agent runs two too: the agent, and the check of its config with your log
   * operators (#11225), the collector's own validate, which runs once first.
   */
  test("the Swarm, VMware, Database, Proxmox, Ceph, OpenStack, Storage Array and XCP-ng compose files run the pinned collector", () => {
    const pinned = `otel/opentelemetry-collector-contrib:${pinsIn("agents/DockerAgent/Dockerfile.tpl")[0]}`;
    const collectorServicesOf = {
      "agents/DockerSwarmAgent/docker-compose.yml": [
        "oneuptime-docker-swarm-agent",
        "oneuptime-docker-swarm-agent-config-check",
      ],
      "agents/VMwareAgent/docker-compose.yml": ["oneuptime-vmware-agent"],
      "agents/DatabaseAgent/docker-compose.yml": ["oneuptime-database-agent"],
      "agents/ProxmoxAgent/docker-compose.yml": ["oneuptime-proxmox-agent"],
      "agents/CephAgent/docker-compose.yml": ["oneuptime-ceph-agent"],
      "agents/OpenStackAgent/docker-compose.yml": ["oneuptime-openstack-agent"],
      "agents/OpenStackAgent/docker-compose.traces.yml": [
        "oneuptime-openstack-traces",
      ],
      "agents/OpenStackAgent/docker-compose.logs.yml": [
        "oneuptime-openstack-logs",
      ],
      "agents/StorageArrayAgent/docker-compose.yml": [
        "oneuptime-storage-array-agent",
        "powerstore-syslog",
      ],
      "agents/XcpNgAgent/docker-compose.yml": ["oneuptime-xcp-ng-agent"],
    };
    for (const [file, services] of Object.entries(collectorServicesOf)) {
      const compose = yaml.load(read(file));
      const collectors = Object.entries(compose.services).filter(
        ([, service]) => {
          return /opentelemetry-collector-contrib/.test(service.image || "");
        },
      );
      expect({
        file,
        collectors: Object.fromEntries(
          collectors.map(([name, service]) => {
            return [name, service.image];
          }),
        ),
      }).toEqual({
        file,
        collectors: Object.fromEntries(
          services.map((name) => {
            return [name, pinned];
          }),
        ),
      });
    }
  });

  test("PowerStore's syslog receiver runs the Storage Array Agent's own collector image, through the alias", () => {
    const text = read("agents/StorageArrayAgent/docker-compose.yml");
    const compose = yaml.load(text);
    expect(compose.services["powerstore-syslog"].image).toBe(
      compose.services["oneuptime-storage-array-agent"].image,
    );
    // Written once: the agent anchors it and the syslog receiver aliases it.
    expect(text.match(/opentelemetry-collector-contrib:/g)).toHaveLength(1);
    expect(text).toMatch(
      /\n {4}image: &collector-image otel\/opentelemetry-collector-contrib:/,
    );
    expect(text).toMatch(
      /\n {2}powerstore-syslog:\n {4}image: \*collector-image\n/,
    );
  });

  /*
   * The pipelines that can send something to OneUptime without the stamp. What
   * counts is what leaves the collector. A pipeline that only hands its data to
   * other pipelines through connectors sends nothing itself, so it is fine exactly
   * when every pipeline it feeds is. One with any other exporter must stamp for
   * itself, because that way out skips the pipeline it also feeds, and a connector
   * nothing reads leaves nothing to vouch for it. The collector refuses a loop of
   * connectors, so this does too rather than calling one stamped.
   */
  function pipelinesThatSendUnstamped(config) {
    const pipelines = config.service.pipelines;
    const connectors = Object.keys(config.connectors || {});

    const isStamped = (name, walked) => {
      const pipeline = pipelines[name];
      if ((pipeline.processors || []).includes("resource")) {
        return true;
      }
      const exporters = pipeline.exporters || [];
      if (walked.includes(name) || exporters.length === 0) {
        return false;
      }
      return exporters.every((exporter) => {
        if (!connectors.includes(exporter)) {
          return false;
        }
        const fed = Object.keys(pipelines).filter((other) => {
          return (pipelines[other].receivers || []).includes(exporter);
        });
        return (
          fed.length > 0 &&
          fed.every((other) => {
            return isStamped(other, [...walked, name]);
          })
        );
      });
    };

    return Object.keys(pipelines).filter((name) => {
      return !isStamped(name, []);
    });
  }

  test("a pipeline goes without the stamp only if all it sends reaches one that stamps", () => {
    const stamps = {
      receivers: ["forward/in"],
      processors: ["resource"],
      exporters: ["otlphttp"],
    };
    const forwards = {
      receivers: ["prometheus"],
      processors: ["memory_limiter"],
      exporters: ["forward/in"],
    };
    const connectors = { "forward/in": {} };

    // The first case is the rule's whole point, and what it has always caught.
    expect(
      pipelinesThatSendUnstamped({
        service: {
          pipelines: { metrics: { ...stamps, processors: ["batch"] } },
        },
      }),
    ).toEqual(["metrics"]);
    expect(
      pipelinesThatSendUnstamped({
        connectors,
        service: { pipelines: { metrics: stamps, increases: forwards } },
      }),
    ).toEqual([]);
    // Through two connectors, which is still one way out.
    expect(
      pipelinesThatSendUnstamped({
        connectors: { ...connectors, "forward/first": {} },
        service: {
          pipelines: {
            metrics: stamps,
            second: {
              ...forwards,
              receivers: ["forward/first"],
            },
            first: { ...forwards, exporters: ["forward/first"] },
          },
        },
      }),
    ).toEqual([]);
    // Forwarding is no excuse when the pipeline it feeds does not stamp either.
    expect(
      pipelinesThatSendUnstamped({
        connectors,
        service: {
          pipelines: {
            metrics: { ...stamps, processors: ["batch"] },
            increases: forwards,
          },
        },
      }),
    ).toEqual(["metrics", "increases"]);
    // One pipeline it feeds stamps and another does not: the second is a way out.
    expect(
      pipelinesThatSendUnstamped({
        connectors,
        service: {
          pipelines: {
            metrics: stamps,
            other: { ...stamps, processors: ["batch"] },
            increases: forwards,
          },
        },
      }),
    ).toEqual(["other", "increases"]);
    // Forwarding and also sending: what it sends directly never reaches the stamp.
    expect(
      pipelinesThatSendUnstamped({
        connectors,
        service: {
          pipelines: {
            metrics: stamps,
            increases: { ...forwards, exporters: ["forward/in", "otlphttp"] },
          },
        },
      }),
    ).toEqual(["increases"]);
    // A name that looks like a connector and is not declared as one is an exporter.
    expect(
      pipelinesThatSendUnstamped({
        service: { pipelines: { metrics: stamps, increases: forwards } },
      }),
    ).toEqual(["increases"]);
    // A connector nothing reads, an exporter list nothing fills, and a loop.
    expect(
      pipelinesThatSendUnstamped({
        connectors,
        service: { pipelines: { increases: forwards } },
      }),
    ).toEqual(["increases"]);
    expect(
      pipelinesThatSendUnstamped({
        service: { pipelines: { metrics: { processors: ["batch"] } } },
      }),
    ).toEqual(["metrics"]);
    expect(
      pipelinesThatSendUnstamped({
        connectors,
        service: {
          pipelines: {
            a: {
              receivers: ["forward/in"],
              processors: [],
              exporters: ["forward/in"],
            },
          },
        },
      }),
    ).toEqual(["a"]);
  });

  /*
   * These agents are the stock collector plus a config, so the config is
   * what tells OneUptime the agent's version: it must stamp exactly the pin
   * the compose file beside it runs, or the version sign on the resource's
   * page compares the wrong number. The Storage Array agent runs one of
   * three configs (the kind of array decides which), so each stamps it. The
   * XCP-ng agent's stamps it on every pool it reports.
   */
  test.each([
    ["ProxmoxAgent", "otel-collector-config.yaml"],
    ["CephAgent", "otel-collector-config.yaml"],
    ["OpenStackAgent", "otel-collector-config.yaml"],
    ["OpenStackAgent", "otel-collector-traces.yaml"],
    ["OpenStackAgent", "otel-collector-logs-files.yaml"],
    ["OpenStackAgent", "otel-collector-logs-journald.yaml"],
    ["VMwareAgent", "otel-collector-config.yaml"],
    ["StorageArrayAgent", "otel-collector-config.yaml"],
    ["StorageArrayAgent", "otel-collector-config.flasharray-exporter.yaml"],
    ["StorageArrayAgent", "otel-collector-config.flashblade.yaml"],
    ["XcpNgAgent", "otel-collector-config.yaml"],
  ])(
    "agents/%s/%s stamps the pin as oneuptime.agent.version",
    (agent, file) => {
      const config = yaml.load(read(`agents/${agent}/${file}`));
      const stamps = config.processors.resource.attributes.filter(
        (attribute) => {
          return attribute.key === "oneuptime.agent.version";
        },
      );
      expect(stamps).toHaveLength(1);
      expect(stamps[0]).toEqual(
        expect.objectContaining({
          key: "oneuptime.agent.version",
          action: "upsert",
        }),
      );
      // The files' version, on the collector the compose file beside it runs.
      expect({
        file,
        isOfThePin: isFilesVersionOf(
          stamps[0].value,
          pinsIn(`agents/${agent}/docker-compose.yml`)[0],
        ),
      }).toEqual({ file, isOfThePin: true });
      // Everything that leaves the collector has passed the processor that stamps it.
      expect(pipelinesThatSendUnstamped(config)).toEqual([]);
    },
  );
});
