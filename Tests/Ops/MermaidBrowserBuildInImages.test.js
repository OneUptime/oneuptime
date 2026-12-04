"use strict";

/**
 * The App image serves the docs and the Home image serves the blog, and both
 * draw diagrams with the mermaid Common/Server/Utils/VendorAssets.ts serves
 * from Common/build/mermaid-browser. That directory is not in git: it is a
 * build of mermaid's ES module source, with the packages npm installed, that
 * Common/Scripts/build-mermaid-browser.js writes. So both images have to run
 * the script - after Common's npm ci, which installs esbuild, mermaid and
 * katex, and after Common's sources are copied in - in a stage every target
 * they ship builds on, in production and in development. If they did not,
 * every diagram would quietly be a 404.
 */

const fs = require("fs");
const path = require("path");

const {
  render,
  parseStages,
  buildOrder,
  instructions,
} = require("./Utils/DockerfileTemplate");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

const BUILD_SCRIPT = "packages/Common/Scripts/build-mermaid-browser.js";
const BUILD = "RUN node /usr/src/Common/Scripts/build-mermaid-browser.js";
// Home leaves Common's tests out as it copies; the App's pruned stages remove them.
const COPY_COMMON =
  /^COPY (?:--exclude=Tests )?\.\/packages\/Common \/usr\/src\/Common$/;
const COMMON_WORKDIR = "WORKDIR /usr/src/Common";

const IMAGES = ["packages/App/Dockerfile.tpl", "packages/Home/Dockerfile.tpl"];
const ENVIRONMENTS = ["production", "development"];

const COMMON_IN_IMAGE = "/usr/src/Common";
const DEVELOPMENT_COMPOSE = "Scripts/Dev/docker-compose.dev.yml";

function read(relativePath) {
  return fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8");
}

function stagesOf(template, environment) {
  return parseStages(
    render(read(template), environment, {
      fileExists: (relativePath) => {
        return fs.existsSync(path.join(REPO_ROOT, relativePath));
      },
    }),
  ).map((stage) => {
    return { ...stage, instructions: instructions(stage.body) };
  });
}

/*
 * The stages a build of `stage` runs, in buildOrder's order. A last stage
 * with no name of its own (Home's) has buildOrder's order for the stage it
 * is built FROM and for each stage it copies out of, then its own steps.
 */
function buildOrderOf(stages, stage) {
  if (stage.name) {
    return buildOrder(stages, stage.name);
  }

  const order = buildOrder(stages, stage.from);

  for (const line of stage.instructions) {
    const match = /^COPY\s+(?:--\S+\s+)*?--from=(\S+)/i.exec(line);

    for (const source of match
      ? buildOrder(stages, match[1].toLowerCase())
      : []) {
      if (!order.includes(source)) {
        order.push(source);
      }
    }
  }

  return order.concat([stage]);
}

/*
 * What a build of the template ships, each as the instructions it runs from
 * its first stage to its last: the App's two edition targets, or the last
 * stage. A target is made of the stages it is built FROM and of the build
 * stages it copies /usr/src out of (the App's images start from a runtime
 * stage and copy /usr/src, where the build lands, out of a pruned build;
 * Home's last stage starts from its base and copies /usr/src out of its
 * build stage).
 */
function shippedInstructionLists(stages) {
  const targets = stages.filter((stage) => {
    return stage.name === "community" || stage.name === "enterprise";
  });
  const finals = targets.length > 0 ? targets : [stages[stages.length - 1]];

  return finals.map((stage) => {
    const chain = buildOrderOf(stages, stage);

    return {
      target: stage.name || "(last stage)",
      lines: chain.flatMap((link) => {
        return link.instructions;
      }),
    };
  });
}

describe("images that draw diagrams build mermaid from its source", () => {
  test("the script the images run is in the repository", () => {
    expect(fs.existsSync(path.join(REPO_ROOT, BUILD_SCRIPT))).toBe(true);
  });

  for (const image of IMAGES) {
    for (const environment of ENVIRONMENTS) {
      describe(`${image} (${environment})`, () => {
        const shipped = shippedInstructionLists(stagesOf(image, environment));

        test("ships at least one target to check", () => {
          expect(shipped.length).toBeGreaterThan(0);
        });

        for (const { target, lines } of shipped) {
          test(`${target} runs the build once, after Common is installed and copied in`, () => {
            const builds = lines.filter((line) => {
              return line === BUILD;
            });

            expect(builds).toHaveLength(1);

            const buildAt = lines.indexOf(BUILD);
            const copyAt = lines.findIndex((line) => {
              return COPY_COMMON.test(line);
            });
            const workdirAt = lines.indexOf(COMMON_WORKDIR);
            const installAt = lines.findIndex((line, index) => {
              return index > workdirAt && /\bnpm ci\b/.test(line);
            });

            expect(workdirAt).toBeGreaterThanOrEqual(0);
            expect(installAt).toBeGreaterThan(workdirAt);
            expect(copyAt).toBeGreaterThan(installAt);
            expect(buildAt).toBeGreaterThan(copyAt);
          });
        }
      });
    }
  }

  /*
   * VendorAssets serves MERMAID_BROWSER_BUILD_DIRECTORY, the script's default
   * output (both take it from Common/UI/esbuild-mermaid.js), so in the images
   * it is this path under /usr/src/Common.
   */
  function buildDirectoryInImage() {
    const {
      MERMAID_BROWSER_BUILD_DIRECTORY,
    } = require("../../packages/Common/UI/esbuild-mermaid");
    const relative = path.relative(
      path.join(REPO_ROOT, "packages", "Common"),
      MERMAID_BROWSER_BUILD_DIRECTORY,
    );

    return path.posix.join(COMMON_IN_IMAGE, ...relative.split(path.sep));
  }

  test("the build lands inside Common, which every image copies in", () => {
    expect(buildDirectoryInImage()).toBe(
      "/usr/src/Common/build/mermaid-browser",
    );
  });

  test("no development container mounts the host's files over the image's build", () => {
    const build = buildDirectoryInImage();
    const targets = [
      ...read(DEVELOPMENT_COMPOSE).matchAll(
        /^\s*-\s*[^\s:#]+:(\/usr\/src\/Common[^\s:]*)/gm,
      ),
    ].map((match) => {
      return match[1].replace(/\/+$/, "");
    });

    // The development containers mount Common's source directories one by one.
    expect(targets.length).toBeGreaterThan(0);
    expect(
      targets.filter((target) => {
        return build === target || build.startsWith(`${target}/`);
      }),
    ).toEqual([]);
  });
});
