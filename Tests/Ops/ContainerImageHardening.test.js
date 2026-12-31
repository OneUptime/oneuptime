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
 *    nine CVEs in every Node image. An image that starts no npm has none: it
 *    ships the node binary alone, on plain Debian or Alpine (#22070). One that
 *    does (the Runner, E2E) runs Scripts/Docker/UpdateNpmCli.js, before any
 *    install, in the stage that ships (UpdateNpmCli.test.js covers the script
 *    itself). The script also refuses a Node.js 26 before 26.15.1
 *    (CVE-2026-143945), so every node binary an image ships comes from a stage
 *    that runs it.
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

// A stage that has Node with its npm: FROM a node image, or a copy of the node
// binary and global node_modules out of one (as the Nginx image's test stage
// does).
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

function nodeTemplates(environment = "production") {
  return TEMPLATES.filter((template) => {
    const stages = stagesOf(template, environment);
    return shippedStages(stages).some((chain) => {
      return stageHasNode(chain[0], stages);
    });
  });
}

// The node binary, copied out of a Node image's stage.
const NODE_BINARY_COPY = /^COPY --from=(\S+) \/usr\/local\/bin\/node /;

// The templates whose image has node without npm: the binary, on another base.
function nodeBinaryTemplates(environment = "production") {
  return TEMPLATES.filter((template) => {
    const stages = stagesOf(template, environment);
    return shippedStages(stages).some((chain) => {
      return (
        !stageHasNode(chain[0], stages) &&
        chain.some((stage) => {
          return stage.instructions.some((line) => {
            return NODE_BINARY_COPY.test(line);
          });
        })
      );
    });
  });
}

// node:<version>[-<variant>] - only these variants are allowed.
const ALLOWED_NODE_VARIANT = /^node:[\d.]+-(alpine[\d.]*|slim|[a-z]+-slim)$/;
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
  test("detection finds exactly the images that ship npm, each of which runs it", () => {
    // If this fails because an image was added or removed, update the list:
    // it exists so a detection bug cannot make every check below vacuous. An
    // image belongs here only if it starts npm itself. Any other one ships
    // the node binary alone, as the ones below do.
    const runsNpm = (template, environment) => {
      const { instructions: lines } = stagesOf(template, environment).pop();
      return lines.some((line) => {
        return /^CMD\b.*\bnpm\b/.test(line);
      });
    };

    expect(nodeTemplates()).toEqual(["packages/E2E/Dockerfile.tpl"]);
    // `npm run dev`, which Docker Compose's development file runs.
    expect(nodeTemplates("development")).toEqual([
      "packages/E2E/Dockerfile.tpl",
      "packages/TestServer/Dockerfile.tpl",
    ]);
    for (const environment of ENVIRONMENTS) {
      for (const template of nodeTemplates(environment)) {
        expect({
          template,
          environment,
          runsNpm: runsNpm(template, environment),
        }).toEqual({ template, environment, runsNpm: true });
      }
    }
  });

  test("and exactly the images that ship the node binary alone", () => {
    expect(nodeBinaryTemplates()).toEqual([
      "Tests/Dockerfile.tpl",
      "packages/BrowserRunner/Dockerfile.tpl",
      "packages/TestServer/Dockerfile.tpl",
    ]);
  });

  test("and the collector-based agent images, and the Rust Home and Nginx images are not among them", () => {
    for (const template of [
      "agents/DockerAgent/Dockerfile.tpl",
      "agents/PodmanAgent/Dockerfile.tpl",
      "packages/Home/Dockerfile.tpl",
      "packages/Nginx/Dockerfile.tpl",
    ]) {
      expect(TEMPLATES).toContain(template);
      expect(nodeTemplates()).not.toContain(template);
    }
  });

  /*
   * The SIP voice gateway's image copied the node binary out of a Node stage
   * onto Debian. The gateway is a Rust binary now
   * (rust/bins/oneuptime-sip-voice-gateway): nothing of Node is built for
   * its image or copied into it, so no Node.js advisory reaches it.
   */
  test("the SIP voice gateway's image builds its Rust binary and ships no Node.js", () => {
    expect(
      fs.existsSync(path.join(REPO_ROOT, "packages", "SipVoiceGateway")),
    ).toBe(false);
    const stages = parseStages(read("rust/Dockerfile.sip-voice-gateway")).map(
      (stage) => {
        return { ...stage, instructions: instructions(stage.body) };
      },
    );
    const runtime = stages[stages.length - 1];
    // parseStages lowercases what a stage is built FROM.
    expect(runtime.from).toBe("${debian_image}");
    expect(runtime.instructions).toContain(
      "COPY --from=builder /src/rust/target/release/oneuptime-sip-voice-gateway /usr/local/bin/oneuptime-sip-voice-gateway",
    );
    for (const stage of stages) {
      expect({ stage: stage.name, from: stage.from }).not.toEqual({
        stage: stage.name,
        from: expect.stringMatching(NODE_IMAGE),
      });
      for (const line of stage.instructions) {
        expect({ stage: stage.name, line }).not.toEqual({
          stage: stage.name,
          line: expect.stringMatching(/\bnode\b|\bnpm\b|node_modules/),
        });
      }
    }
  });
});

describe("every Node image updates npm with Scripts/Docker/UpdateNpmCli.js", () => {
  test("so does the Runner's, whose steps run node and npm", () => {
    const dockerfile = read("rust/Dockerfile.runner");
    const image = /^ARG NODE_IMAGE=(\S+)$/m.exec(dockerfile)[1];
    const stages = parseStages(dockerfile);
    const runtime = stages[stages.length - 1];
    const lines = instructions(runtime.body);

    // parseStages lowercases what a stage is built FROM.
    expect(runtime.from).toBe("${node_image}");
    expect(image.split("/").pop()).toMatch(ALLOWED_NODE_VARIANT);
    expect(lines).toContain(UPDATE_COPY);
    expect(lines[lines.indexOf(UPDATE_COPY) + 1]).toBe(UPDATE_RUN);
  });

  const cases = ENVIRONMENTS.flatMap((environment) => {
    return nodeTemplates(environment).map((template) => {
      return [template, environment];
    });
  });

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
          // A copied-in npm is updated after it arrives.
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

describe("every node binary an image ships is checked against the Node.js release floor", () => {
  // UpdateNpmCli.js refuses a Node.js below the oldest release its line may
  // ship (26.15.1 for Node.js 26, CVE-2026-143945). The Node images run it in
  // the stage that ships (above). An image that ships only the node binary,
  // copied out of a Node stage onto another base, must run it in the stage
  // the binary comes from: a binary copied from anything else is unchecked.
  function binaryCopies(template, environment) {
    return binaryCopiesOf(
      stagesOf(template, environment),
      template,
      environment,
    );
  }

  function binaryCopiesOf(stages, template, environment) {
    const copies = [];
    for (const chain of shippedStages(stages)) {
      for (const stage of chain) {
        for (const line of stage.instructions) {
          const match = NODE_BINARY_COPY.exec(line);
          if (match) {
            copies.push({
              template,
              environment,
              line,
              checked: ancestry(stages, match[1]).some((donor) => {
                return donor.instructions.includes(UPDATE_RUN);
              }),
            });
          }
        }
      }
    }
    return copies;
  }

  /*
   * Every copied-in node binary of the repository is checked, so these two
   * Dockerfiles, one whose node comes from a stage that runs UpdateNpmCli.js
   * and one whose node does not, show that the check below finds one that is
   * not.
   */
  test("finds a copied-in node binary, checked or not, so the check below is not vacuous", () => {
    const fixture = (donor) => {
      return parseStages(
        [
          "FROM public.ecr.aws/docker/library/node:26-bookworm-slim AS builder",
          ...donor,
          "FROM public.ecr.aws/docker/library/debian:bookworm-slim",
          "COPY --from=builder /usr/local/bin/node /usr/local/bin/node",
          'CMD ["node", "index.js"]',
          "",
        ].join("\n"),
      ).map((stage) => {
        return { ...stage, instructions: instructions(stage.body) };
      });
    };
    const line = "COPY --from=builder /usr/local/bin/node /usr/local/bin/node";

    expect(
      binaryCopiesOf(
        fixture([UPDATE_COPY, UPDATE_RUN]),
        "checked.Dockerfile",
        "production",
      ),
    ).toEqual([
      {
        template: "checked.Dockerfile",
        environment: "production",
        line,
        checked: true,
      },
    ]);
    expect(
      binaryCopiesOf(fixture([]), "unchecked.Dockerfile", "production"),
    ).toEqual([
      {
        template: "unchecked.Dockerfile",
        environment: "production",
        line,
        checked: false,
      },
    ]);
  });

  test("each one comes from a stage that runs UpdateNpmCli.js", () => {
    const unchecked = [];
    for (const template of TEMPLATES) {
      for (const environment of ENVIRONMENTS) {
        unchecked.push(
          ...binaryCopies(template, environment).filter((copy) => {
            return !copy.checked;
          }),
        );
      }
    }
    expect(unchecked).toEqual([]);
  });
});

/*
 * The browser runner's image was built on Node.js's own, so it shipped npm,
 * npx and the 163 packages npm brings though the runner starts neither, and
 * scanners reported each of their advisories (#22070). So did the image
 * `helm test` runs, and the test server's. They ship the node binary on plain
 * Debian or Alpine now.
 *
 * Nothing is deleted from them, either: a layer below would still hold it.
 * Tests/Ops/BrowserRunnerImageRuntime.test.js and TestImagesRuntime.test.js
 * look in the images themselves.
 */
describe("an image that starts no npm ships none", () => {
  const cases = nodeBinaryTemplates().map((template) => {
    return [template];
  });

  // A stage that holds an npm to copy, and what copies it.
  const NPM_COPY =
    /^COPY --from=\S+ (?:\S+ )*(?:\/|\/usr(?:\/local(?:\/(?:lib|bin|lib\/node_modules(?:\/\S*)?|bin\/(?:npm|npx|corepack)))?)?)\/? \S+$/;
  const STARTS_NPM = /(^|[\s;&|"'[(])(npm|npx|corepack)(?=[\s"',\])]|$)/;

  test.each(cases)(
    "%s: no stage it is made of has npm, copies one or starts one",
    (template) => {
      for (const chain of shippedStages(stagesOf(template, "production"))) {
        for (const stage of chain) {
          expect({
            from: stage.from,
            node: NODE_IMAGE.test(stage.from),
          }).toEqual({ from: stage.from, node: false });
          expect(
            stage.instructions.filter((line) => {
              return NPM_COPY.test(line) || STARTS_NPM.test(line);
            }),
          ).toEqual([]);
        }
      }
    },
  );

  // Plain Debian and Alpine have neither, and node does not start without
  // them: `node: error while loading shared libraries`.
  test.each(cases)(
    "%s: installs the libraries the node binary is linked with",
    (template) => {
      const [chain] = shippedStages(stagesOf(template, "production"));
      const installed = chain.flatMap((stage) => {
        return stage.instructions.flatMap(installedPackagesIn);
      });
      const debian = chain[chain.length - 1].from.includes("/debian:");

      expect(installed).toEqual(
        expect.arrayContaining(
          debian ? ["libatomic1", "libstdc++6"] : ["libatomic", "libstdc++"],
        ),
      );
    },
  );

  test("the patterns find every way npm gets in, and nothing else", () => {
    for (const line of [
      "COPY --from=build /usr/local /usr/local",
      "COPY --from=build /usr/local/ /usr/local/",
      "COPY --from=build / /",
      "COPY --from=build /usr/local/bin /usr/local/bin",
      "COPY --from=build /usr/local/lib /usr/local/lib",
      "COPY --from=build /usr/local/lib/node_modules /usr/local/lib/node_modules",
      "COPY --from=build /usr/local/lib/node_modules/npm /opt/npm",
      "COPY --from=build /usr/local/bin/node /usr/local/bin/npx /usr/local/bin/",
    ]) {
      expect({ line, found: NPM_COPY.test(line) }).toEqual({
        line,
        found: true,
      });
    }
    for (const line of [
      "RUN npx playwright install --with-deps chromium",
      "RUN apt-get update && npx playwright install chromium",
      "RUN npm ci",
      'CMD [ "npm", "start" ]',
      'CMD ["npm"]',
      'HEALTHCHECK CMD ["npx", "check"]',
      "RUN corepack enable",
    ]) {
      expect({ line, found: STARTS_NPM.test(line) }).toEqual({
        line,
        found: true,
      });
    }
    for (const line of [
      "COPY --from=build /usr/local/bin/node /usr/local/bin/node",
      "COPY --from=build /usr/src /usr/src",
      "COPY --from=build /usr/lib/oneuptime-probe /usr/lib/oneuptime-probe",
      "RUN node node_modules/playwright/cli.js install --with-deps --no-shell chromium firefox",
      'CMD [ "node", "--enable-source-maps", "Index.js" ]',
    ]) {
      expect({
        line,
        found: NPM_COPY.test(line) || STARTS_NPM.test(line),
      }).toEqual({ line, found: false });
    }
  });

  // The packages the image ran with, bundled into the one file it is.
  test("the test server ships as one file, with no packages", () => {
    const stages = stagesOf("packages/TestServer/Dockerfile.tpl", "production");
    const build = stages.find((stage) => {
      return stage.name === "build";
    });
    const final = stages[stages.length - 1];

    expect(stages).toHaveLength(2);
    expect(
      final.instructions.filter((line) => {
        return /^(COPY|ADD)\b/.test(line);
      }),
    ).toEqual([
      "COPY --from=build /usr/local/bin/node /usr/local/bin/node",
      "COPY --from=build /usr/src/app/build/Index.js /usr/src/app/build/Index.js.map /usr/src/app/",
    ]);
    // It is type-checked before it is bundled, which checks no types.
    expect(build.instructions[build.instructions.length - 1]).toBe(
      "RUN npm run compile && /usr/src/Common/node_modules/.bin/esbuild Index.ts --bundle --platform=node --target=node26 --sourcemap --outfile=build/Index.js",
    );
    expect(final.instructions).toContain("WORKDIR /usr/src/app");
    expect(final.instructions[final.instructions.length - 1]).toBe(
      'CMD [ "node", "--enable-source-maps", "Index.js" ]',
    );
  });

  // node alone: `helm test` gives it the whole script.
  test("the image helm test runs holds nothing but node", () => {
    const stages = stagesOf("Tests/Dockerfile.tpl", "production");
    const final = stages[stages.length - 1];

    expect(
      final.instructions.filter((line) => {
        return /^(COPY|ADD)\b/.test(line);
      }),
    ).toEqual(["COPY --from=node /usr/local/bin/node /usr/local/bin/node"]);
  });

  /*
   * By number: the kubelet starts a container with runAsNonRoot and no
   * runAsUser only when it can tell that the image's user is not root, which
   * it cannot from a name (USER node).
   */
  test.each([["Tests/Dockerfile.tpl"], ["packages/TestServer/Dockerfile.tpl"]])(
    "%s: runs as 1000, by number",
    (template) => {
      const users = stagesOf(template, "production").flatMap((stage) => {
        return stage.instructions.filter((line) => {
          return /^USER\b/.test(line);
        });
      });

      expect(users).toEqual(["USER 1000:1000"]);
    },
  );
});

describe(".dockerignore", () => {
  test("lets each of Scripts/ that an image copies into its build context", () => {
    const dockerfiles = spawnSync("git", ["ls-files", "--", "*Dockerfile*"], {
      cwd: REPO_ROOT,
      encoding: "utf8",
    })
      .stdout.trim()
      .split("\n");
    const copied = dockerfiles.flatMap((file) => {
      return [
        ...read(file).matchAll(/^COPY (?:--\S+ )*(?:\.\/)?(Scripts\/\S+) /gm),
      ].map(([, script]) => {
        return { file, script, leftOut: dockerignored(script) };
      });
    });

    expect(copied).toContainEqual({
      file: "rust/Dockerfile.app",
      script: "Scripts/Docker/UpdateNpmCli.js",
      leftOut: false,
    });
    expect(
      copied.filter(({ leftOut }) => {
        return leftOut;
      }),
    ).toEqual([]);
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

    expect(packages).toEqual(
      expect.arrayContaining(["Common", "BrowserRunner"]),
    );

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
    expect(froms.length).toBeGreaterThanOrEqual(10);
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
    for (const [template, environment] of [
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
    expect(cases.length).toBeGreaterThanOrEqual(1);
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

/*
 * The browser runner (oneuptime/browser-runner) is a standalone package
 * (packages/BrowserRunner) with zero dependency on packages/Probe or
 * packages/Common/Server.
 */
describe("Browser runner", () => {
  const TEMPLATE = "packages/BrowserRunner/Dockerfile.tpl";
  const stages = stagesOf(TEMPLATE, "production");
  const stageNamed = (name) => {
    return stages.find((stage) => {
      return stage.name === name;
    });
  };
  const build = stageNamed("build");
  // What ships: the last stage is this one, as it is.
  const final = stageNamed("runner");

  const INSTALL =
    "RUN --mount=type=cache,target=/tmp/npm npm ci --prefer-offline";
  const COMPILE_AND_PRUNE =
    "RUN npm run compile && npm prune --omit=dev --offline --no-audit --no-fund && node -e \"for (const name of ['ts-node', 'typescript']) { let found = ''; try { found = require.resolve(name, { paths: ['/usr/src/app'] }); } catch {} if (found) throw new Error(found + ' is still installed, and the image runs JavaScript'); }\" && rm -rf /usr/src/app/src /usr/src/app/tsconfig.json /usr/src/app/package-lock.json && chmod -R a+rX /usr/src/app";
  const BROWSERS =
    "RUN apt-get update && node node_modules/playwright/cli.js install --with-deps --no-shell chromium firefox && apt-get purge -y --auto-remove libavcodec59 xvfb xserver-common && rm -rf /var/lib/apt/lists/* && chmod -R a+rX /ms-playwright-browsers";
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

  test("has a build stage of Node.js's image, and an image of the Debian that is built on", () => {
    expect(
      stages.map(({ name }) => {
        return name;
      }),
    ).toEqual(["build", "runner", "test", null]);
    expect(build.from).toBe(
      "public.ecr.aws/docker/library/node:26-bookworm-slim",
    );
    expect(final.from).toBe(
      "public.ecr.aws/docker/library/debian:bookworm-slim",
    );
  });

  test("ships the runner as it is, without the tools its tests are given in a stage of their own (#22166)", () => {
    const last = stages[stages.length - 1];
    const tests = stageNamed("test");

    expect(last.from).toBe("runner");
    expect(last.instructions).toEqual([]);
    expect(tests.from).toBe("runner");
    expect(tests.instructions.flatMap(installedPackagesIn)).toEqual([
      "gcc",
      "libc6-dev",
      "strace",
    ]);
    // On CI a test that lacks its tool fails, and is not skipped.
    expect(tests.instructions).toContain("ENV CI=true");
  });

  test("the toolchain is installed in the build stage only, before its first npm install", () => {
    expect(installsToolchain(build)).toBe(true);
    expect(installsToolchain(final)).toBe(false);
    const install = build.instructions.findIndex((line) => {
      return installedPackagesIn(line).includes("gcc");
    });
    const firstNpm = build.instructions.findIndex((line) => {
      return NPM_INSTALLS.test(line);
    });
    expect(install).toBeGreaterThanOrEqual(0);
    expect(install).toBeLessThan(firstNpm);
  });

  test("the image installs tini and none of the probe's monitors' tools", () => {
    const installed = final.instructions.flatMap(installedPackagesIn);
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

  test("builds standalone with zero dependency on packages/Probe or packages/Common server files", () => {
    const allCopies = stages.flatMap((stage) => {
      return stage.instructions.filter((line) => {
        return /^COPY\b/.test(line);
      });
    });

    for (const line of allCopies) {
      expect(line).not.toContain("packages/Probe");
      if (line.includes("packages/Common")) {
        expect(line).toBe(
          "COPY ./packages/Common/SslCertificates /usr/local/share/ca-certificates",
        );
      }
    }
  });

  test("the image copies only node, /usr/src and the checks' helpers out of the build stage, and installs the browsers with the runner's Playwright", () => {
    expect(
      final.instructions.filter((line) => {
        return /^COPY --from=/.test(line);
      }),
    ).toEqual([
      "COPY --from=build /usr/local/bin/node /usr/local/bin/node",
      "COPY --from=build /usr/src /usr/src",
      "COPY --from=build /usr/lib/oneuptime-probe /usr/lib/oneuptime-probe",
    ]);
    // With the runner's own Playwright, which the browsers must match.
    indexOf(final.instructions, BROWSERS);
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

  test("the build stage installs BrowserRunner, compiles TypeScript to JavaScript, prunes dev packages, and drops TypeScript sources", () => {
    const lines = build.instructions;
    const install = indexOf(lines, INSTALL);
    const copyTsconfig = indexOf(
      lines,
      "COPY ./packages/BrowserRunner/tsconfig.json /usr/src/app/",
      install,
    );
    const copySrc = indexOf(
      lines,
      "COPY ./packages/BrowserRunner/src /usr/src/app/src",
      copyTsconfig,
    );
    const compileAndPrune = indexOf(lines, COMPILE_AND_PRUNE, copySrc);
    expect(compileAndPrune).toBe(copySrc + 1);
    expect(compileAndPrune).toBe(lines.length - 1);
  });

  test("the runner's compiled entry and worker exist where BrowserRun forks them", () => {
    expect(
      fs.existsSync(
        path.join(REPO_ROOT, "packages/BrowserRunner/src/Index.ts"),
      ),
    ).toBe(true);
    expect(
      fs.existsSync(
        path.join(
          REPO_ROOT,
          "packages/BrowserRunner/src/SyntheticRuntime/SyntheticMonitorWorker.ts",
        ),
      ),
    ).toBe(true);
    expect(read("packages/BrowserRunner/src/BrowserRun.ts")).toMatch(
      /"SyntheticRuntime",\s*`SyntheticMonitorWorker\$\{path\.extname\(__filename\)\}`/,
    );
  });

  test("starts the runner's compiled entry as root, listening on 127.0.0.1 with a key of its own", () => {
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
      'CMD [ "node", "--no-node-snapshot", "--enable-source-maps", "build/dist/src/Index.js" ]',
    );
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

describe("App (rust/Dockerfile.app)", () => {
  const stages = parseStages(read("rust/Dockerfile.app")).map((stage) => {
    return { ...stage, instructions: instructions(stage.body) };
  });
  const byName = (name) => {
    return stages.find((stage) => {
      return stage.name === name;
    });
  };
  const frontends = byName("frontends");
  const runtime = byName("runtime");

  test("App no longer depends on aedes (replaced by pure-Rust MQTT broker)", () => {
    expect(
      readJson("packages/App/package.json").dependencies.aedes,
    ).toBeUndefined();
    expect(read("rust/Dockerfile.app")).not.toContain("aedes");
  });

  test("the frontends stage updates npm via UpdateNpmCli.js and removes its build toolchain", () => {
    expect(frontends.instructions).toContain(UPDATE_COPY);
    expect(frontends.instructions).toContain(UPDATE_RUN);
    expect(frontends.instructions).toContain("RUN apk del .gyp");
  });

  test("the distroless runtime ships neither Node.js, npm, compilers, nor frontend sources", () => {
    expect(runtime.from).toBe("distroless");
    expect(byName("distroless").from).toBe("${distroless_image}");
    expect(
      runtime.instructions.filter((line) => {
        return NPM_INSTALLS.test(line);
      }),
    ).toEqual([]);
    expect(
      runtime.instructions.filter((line) => {
        return (
          /^COPY\b/.test(line) &&
          /FeatureSet\/[^/]+\/src\b|node_modules|Tests/.test(line)
        );
      }),
    ).toEqual([]);

    const check = frontends.instructions.find((line) => {
      return line.startsWith(
        "RUN node /usr/src/Common/UI/esbuild-precompress.js --check",
      );
    });
    expect(check).toBeDefined();
    expect(
      [...check.matchAll(/FeatureSet\/(\w+)\/public\/dist/g)].map((match) => {
        return match[1];
      }),
    ).toEqual(WEB_FRONTENDS);
    expect(
      fs
        .readdirSync(path.join(REPO_ROOT, "packages/App/FeatureSet"))
        .filter((name) => {
          return fs.existsSync(
            path.join(
              REPO_ROOT,
              "packages/App/FeatureSet",
              name,
              "views",
              "index.ejs",
            ),
          );
        })
        .sort(),
    ).toEqual([...WEB_FRONTENDS].sort());
  });
});

describe("Nginx", () => {
  const stages = stagesOf("packages/Nginx/Dockerfile.tpl", "production");
  const final = stages[stages.length - 1];
  const stageNamed = (name) => {
    return stages.find((stage) => {
      return stage.name === name;
    });
  };
  // nginx, bash, curl, openssl and njs: what the image and its test stage
  // start from.
  const base = stageNamed("base");
  // The base with Node.js, which packages/Nginx's tests run on (the Nginx
  // Test workflow's image job). It does not ship.
  const testStage = stageNamed("test");
  // The certificate sidecar, oneuptime-ingress, compiled.
  const rustBuild = stageNamed("rust-build");

  function alpineOf(image) {
    const match = /-alpine(\d+\.\d+)$/.exec(image);
    return match ? match[1] : null;
  }

  function packagesInstalledBy(stage) {
    return stage.instructions
      .filter((line) => {
        return /\bapk add\b/.test(line);
      })
      .flatMap((line) => {
        return installedPackagesIn(line);
      });
  }

  test("has a rust-build stage, a base stage, a test stage built from it, and an image that starts from the base", () => {
    expect(rustBuild).toBeDefined();
    expect(rustBuild.from).toBe("mirror.gcr.io/library/rust:1.100-alpine");
    expect(base).toBeDefined();
    expect(testStage).toBeDefined();
    expect(testStage.from).toBe("base");
    expect(final.from).toBe("base");
    expect(final.name).toBeNull();
  });

  test("the test stage's node donor and the nginx base are pinned to the same Alpine release", () => {
    const donor = stageNamed("node26");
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

  /*
   * What the image installs: bash for run.sh, curl for the status checks
   * Docker Compose and the Helm chart run in the container, openssl for the
   * placeholder certificate envsubst-on-templates.sh writes, and the njs
   * module nginx.conf loads. Nothing for Node.js: the sidecar is a static
   * binary.
   */
  test("installs bash, curl, openssl and the njs module it loads, and nothing for Node.js", () => {
    expect(packagesInstalledBy(base)).toEqual([
      "bash",
      "curl",
      "openssl",
      "nginx-module-njs",
    ]);
    expect(packagesInstalledBy(final)).toEqual([]);
  });

  /*
   * node is copied from the official node image, not installed with apk, so
   * nothing pulls in the libraries it links against. Node 26.11's x86-64
   * build links libatomic: when the node:26-alpine tag moved to it, every
   * build of the stage that copied it stopped at "libatomic.so.1: No such
   * file or directory (needed by /usr/local/bin/node)".
   */
  test("the test stage installs the libraries the copied node binary links against", () => {
    expect(packagesInstalledBy(testStage)).toEqual(
      expect.arrayContaining(["libstdc++", "libatomic"]),
    );
    expect(testStage.instructions).toContain(
      "COPY --from=node26 /usr/local/bin/node /usr/local/bin/node",
    );
  });

  /*
   * The certificate sidecar was a Node.js program, and the image shipped
   * Node.js, npm and the part of Common it loaded, pruned: 0.7 GB on disk, a
   * 175 MB download. It is now oneuptime-ingress (rust/bins/oneuptime-ingress),
   * one binary, and the image runs no JavaScript.
   */
  describe("ships only nginx, its configuration and the Rust certificate sidecar", () => {
    test("neither the image nor its base has Node.js, npm or a package of either", () => {
      for (const stage of [base, final]) {
        expect({
          stage: stage.name,
          node: stageHasNode(stage, stages),
          npm: stage.instructions.filter((line) => {
            return (
              NPM_INSTALLS.test(line) || /\bnode\b|node_modules/.test(line)
            );
          }),
        }).toEqual({ stage: stage.name, node: false, npm: [] });
      }
      expect(nodeTemplates()).not.toContain("packages/Nginx/Dockerfile.tpl");
    });

    test("the image copies the nginx configuration, run.sh and the sidecar, and nothing else", () => {
      expect(
        final.instructions.filter((line) => {
          return /^(COPY|ADD)\b/.test(line);
        }),
      ).toEqual([
        "COPY ./packages/Nginx/envsubst-on-templates.sh /etc/nginx/envsubst-on-templates.sh",
        "COPY ./packages/Nginx/default.conf.template /etc/nginx/templates/default.conf.template",
        "COPY ./packages/Nginx/nginx.conf /etc/nginx/nginx.conf",
        "COPY --from=rust-build /src/rust/target/release/oneuptime-ingress /usr/local/bin/oneuptime-ingress",
        "COPY ./packages/Nginx/run.sh /usr/src/app/run.sh",
      ]);
      expect(final.instructions).toContain("WORKDIR /usr/src/app");
      expect(final.instructions[final.instructions.length - 1]).toBe(
        'CMD ["./run.sh"]',
      );
    });

    test("the rust-build stage compiles oneuptime-ingress in release mode, and .dockerignore keeps rust/target out of the context", () => {
      expect(rustBuild.instructions).toContain("COPY ./rust /src/rust");
      expect(rustBuild.instructions).toContain(
        "RUN cargo build --release --locked --bin oneuptime-ingress",
      );
      expect(dockerignored("rust/Cargo.toml")).toBe(false);
      expect(dockerignored("rust/bins/oneuptime-ingress/src/main.rs")).toBe(
        false,
      );
      expect(dockerignored("rust/target/release/oneuptime-ingress")).toBe(true);
    });

    test("run.sh starts the sidecar the image holds, from the app and from the database, and checks your own certificate with it", () => {
      const runScript = read("packages/Nginx/run.sh");

      expect(runScript).toContain(
        'SIDECAR_FROM_APP_START_CMD="exec oneuptime-ingress"',
      );
      expect(runScript).toContain(
        'SIDECAR_FROM_DATABASE_START_CMD="exec oneuptime-ingress --from-database"',
      );
      expect(runScript).toContain(
        "oneuptime-ingress host-certificate --install /etc/nginx/certs || true",
      );
      expect(runScript).not.toMatch(/^\s*[^#\s][^\n]*\b(node|npm)\s/m);
    });
  });
});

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
    const HOME_TEMPLATES_COPY =
      "COPY --chown=1000:1000 ./rust/crates/ou-home/templates /usr/src/rust/crates/ou-home/templates";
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
        "COPY --from=build --chown=1000:1000 /usr/src/Common/Static/Vendor /usr/src/Common/Static/Vendor",
        "COPY --from=build --chown=1000:1000 /usr/src/Common/Static/Brand /usr/src/Common/Static/Brand",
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
      const homeTemplatesCopy = indexOf(lines, HOME_TEMPLATES_COPY);
      const stylesheet = indexOf(lines, STYLESHEET);
      const compress = indexOf(lines, COMPRESS);

      // Both installs come before the sources, so a change to the sources
      // installs nothing again.
      expect(homeInstall).toBeLessThan(commonCopy);
      expect(commonCopy).toBeLessThan(homeCopy);
      expect(homeCopy).toBeLessThan(homeTemplatesCopy);
      expect(homeTemplatesCopy).toBeLessThan(stylesheet);
      expect(stylesheet).toBeLessThan(compress);
      expect(compress).toBe(lines.length - 1);
    });

    test("the rust-build stage compiles oneuptime-home in release mode and .dockerignore keeps rust/target out of the context", () => {
      expect(rustBuild.instructions).toContain("COPY ./rust /src/rust");
      expect(rustBuild.instructions).toContain(
        "RUN cargo build --release --locked --bin oneuptime-home",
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
 * agent, cost agent and log tailer and the resource AI agent; Nginx copies
 * none of its package but its configuration and run.sh), or enter a stage
 * that does not ship and leave it before the image copies out of it (the App,
 * the Runner). .dockerignore cannot do it for Common: the E2E image's
 * fixtures import Common's test helpers.
 */
const TEST_FOLDER_NAME = "Tests";

// The image that exists to run tests. The one `helm test` runs
// (Tests/Dockerfile.tpl) carries none: the chart gives it its script.
const IMAGES_THAT_RUN_TESTS = ["packages/E2E/Dockerfile.tpl"];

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
    "/usr/src/app/FeatureSet/MobileRecorder/Tests",
  ];

  test("the image that runs tests is a template, and every other image with node is checked", () => {
    expect(TEMPLATES).toEqual(expect.arrayContaining(IMAGES_THAT_RUN_TESTS));
    expect(
      [...nodeTemplates(), ...nodeBinaryTemplates()].filter((template) => {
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

  test("rust/Dockerfile.app ships no Tests folder in either edition", () => {
    const stages = parseStages(read("rust/Dockerfile.app")).map((stage) => {
      return { ...stage, instructions: instructions(stage.body) };
    });
    for (const target of ["community", "enterprise"]) {
      const stage = stages.find((candidate) => candidate.name === target);
      expect(sorted(followTestFolders(stages, stage).layers)).toEqual([]);
    }
  });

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
        "packages/Home/Dockerfile.tpl",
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
  "Home's copies, built with BuildKit",
  () => {
    const TEMPLATE = "packages/Home/Dockerfile.tpl";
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

/*
 * The Rust images run as numeric nonroot 65532:65532: Kubernetes checks
 * runAsNonRoot only against a numeric user, so with a name a pod that sets
 * runAsNonRoot: true and no runAsUser is refused ("image has non-numeric
 * user (nonroot), cannot verify user is non-root"). An image whose files on
 * the host belong to 1000, the user it had on Node.js, runs as 1000:1000,
 * numeric too: the App (the key files of the hardening guide, #17341), the
 * Runner (the keys and kubeconfigs its steps use, #16988), the resource AI
 * agent (a Ceph keyring) and the SIP voice gateway (its voices volume).
 */
describe("the Rust images run as a numeric non-root user", () => {
  const RUST_DOCKERFILES = [
    "rust/Dockerfile.app",
    "rust/Dockerfile.oneuptime-agent",
    "rust/Dockerfile.probe",
    "rust/Dockerfile.resource-ai-agent",
    "rust/Dockerfile.runner",
    "rust/Dockerfile.sip-voice-gateway",
  ];
  const USERS = {
    "rust/Dockerfile.app": "USER 1000:1000",
    "rust/Dockerfile.resource-ai-agent": "USER 1000:1000",
    "rust/Dockerfile.runner": "USER 1000:1000",
    "rust/Dockerfile.sip-voice-gateway": "USER 1000:1000",
  };

  test("every Rust Dockerfile is checked", () => {
    const found = fs
      .readdirSync(path.join(REPO_ROOT, "rust"))
      .filter((name) => {
        return /^Dockerfile\./.test(name);
      })
      .map((name) => {
        return `rust/${name}`;
      })
      .sort();

    expect(found).toEqual([...RUST_DOCKERFILES].sort());
  });

  test.each(RUST_DOCKERFILES)(
    "%s runs as 65532:65532, distroless's nonroot user, or as the 1000:1000 its files belong to",
    (dockerfile) => {
      const stages = parseStages(read(dockerfile));
      const byName = new Map(
        stages
          .filter((stage) => {
            return stage.name;
          })
          .map((stage) => {
            return [stage.name, stage];
          }),
      );
      // Walk the final stage's FROM chain so multi-target files (Dockerfile.app's
      // community/enterprise inheriting from runtime) pick up runtime's USER.
      const chain = [];
      let current = stages[stages.length - 1];
      while (current) {
        chain.unshift(current);
        current = byName.get(current.from);
      }
      const users = chain
        .flatMap((stage) => {
          return instructions(stage.body);
        })
        .filter((line) => {
          return /^USER /.test(line);
        });

      expect(users[users.length - 1]).toBe(
        USERS[dockerfile] || "USER 65532:65532",
      );
    },
  );
});
