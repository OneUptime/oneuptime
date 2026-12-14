import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Regression tests for container boot time.
 *
 * Every production image already runs `npm run compile` (tsc) at BUILD time, so
 * the codebase is fully type-checked before the image is published. The runtime
 * entrypoint then boots through `node --require ts-node/register Index.ts`,
 * which throws that away and re-runs the entire type-check inside every
 * container, on every start, before the HTTP listener binds.
 *
 * That is minutes of boot per pod. It is the amplifier behind the rolling-update
 * capacity hole: a tier cannot be replaced faster than its pods can start, and
 * recovery from a node failure or OOM kill is just as slow.
 *
 * TS_NODE_TRANSPILE_ONLY=1 strips the types without re-checking them. The dev
 * loop already does exactly this via nodemon; only production did not.
 *
 * The end state, which every image has reached: no ts-node in a running
 * image at all. The agents (KubernetesCostAgent, KubernetesLogTailer, ...)
 * run `CMD ["node", "build/dist/Index.js"]`, which tsc wrote; the servers
 * (App, Probe, Runner, test server) compile each TypeScript file beside
 * itself with Common/Server/Utils/TsNode/Precompile.js and their start
 * script runs Index.js after PrecompiledSourceMaps.js. Home's image and the
 * ingress's run Rust binaries instead. These tests hold
 * every image to that, and to checking its types at build time, since
 * nothing checks them when it runs.
 */

const REPO_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..", "..");

/*
 * Service directories sit one level below the repository root, below
 * packages/, or below agents/. Every discovery pass below scans all three.
 */
const SERVICE_PARENT_DIRECTORIES: Array<string> = [".", "packages", "agents"];

// Repo-relative paths of every candidate service directory.
const listServiceDirectories: () => Array<string> = (): Array<string> => {
  const directories: Array<string> = [];

  for (const parent of SERVICE_PARENT_DIRECTORIES) {
    for (const entry of fs.readdirSync(path.join(REPO_ROOT, parent), {
      withFileTypes: true,
    })) {
      if (!entry.isDirectory() || entry.name === "node_modules") {
        continue;
      }

      directories.push(path.join(parent, entry.name));
    }
  }

  return directories;
};

interface ServiceImage {
  service: string;
  /*
   * The part of the Dockerfile that produces the production image. Templated
   * Dockerfiles carry a `{{ if eq .Env.ENVIRONMENT "development" }}` branch that
   * we must not confuse with the production one.
   */
  productionStanza: string;
  /*
   * The whole Dockerfile as it renders for production: everything before the
   * development branch plus the production stanza. Stages defined before the
   * branch (a shared `base`) belong to the production build too.
   */
  productionDockerfile: string;
  // The `start` script the production CMD ultimately runs, if it runs one.
  startScript: string | null;
  // Scripts declared in the service's package.json, if it has one.
  scripts: Record<string, string>;
}

// One `FROM` stage of a Dockerfile.
interface DockerfileStage {
  // The `AS <name>`, lower-cased, or null for an unnamed stage.
  name: string | null;
  // What it is built FROM: an image or an earlier stage's name (lower-cased).
  from: string;
  // The instructions after the FROM line, up to the next FROM.
  body: string;
}

// CMD forms that hand control to `npm start`.
const CMD_NPM_START_EXEC_FORM: RegExp = /CMD\s*\[\s*"npm"\s*,\s*"start"\s*\]/;
const CMD_NPM_START_SHELL_FORM: RegExp = /CMD\s+npm\s+start/;
// An exec-form CMD line, its JSON array captured.
const CMD_EXEC_FORM_LINE: RegExp = /^CMD\s*(\[.*\])\s*$/m;
const CMD_INVOKES_TS_NODE: RegExp = /CMD.*ts-node\/register/;
const TRANSPILE_ONLY_ENV: RegExp = /ENV\s+TS_NODE_TRANSPILE_ONLY=1/;
const CMD_PRECOMPILED_ENTRYPOINT: RegExp =
  /CMD\s*\[\s*"node"\s*,\s*"build\/dist\/Index\.js"\s*\]/;
/*
 * A server's start script: the JavaScript Precompile.js wrote, after the
 * stack-trace support for it.
 */
const STARTS_PRECOMPILED_SERVER: RegExp =
  /&& exec node (--no-node-snapshot )?--require Common\/Server\/Utils\/TsNode\/PrecompiledSourceMaps\.js Index\.js$/;
/*
 * The build step that writes that JavaScript, anchored to a RUN instruction.
 * The App's Enterprise Edition compiles ee/ in the same step (group 1).
 */
const RUN_PRECOMPILE_INSTRUCTION: RegExp =
  /^\s*RUN\s+node\s+\/usr\/src\/Common\/Server\/Utils\/TsNode\/Precompile\.js\s+--project\s+\/usr\/src\/app\/tsconfig\.json\s+--root\s+\/usr\/src\/app\s+--root\s+\/usr\/src\/Common(\s+--root\s+\/usr\/src\/ee)?\s*$/m;
const TS_NODE_ANYWHERE: RegExp = /ts-node\/register/;
/*
 * The actual build step, anchored to a RUN instruction. A plain substring
 * search would also match a comment that merely mentions `npm run compile`.
 * App runs `npm run compile-server` (sources only; CI's Compile step runs
 * `npm run compile` for both sources and tests).
 */
const RUN_COMPILE_INSTRUCTION: RegExp =
  /^\s*RUN\s+npm\s+run\s+(compile(?:-server)?)\s*$/m;
// Captures the body of a tsconfig `"include": [ ... ]` array.
const INCLUDE_ARRAY_BLOCK: RegExp = /"include"\s*:\s*\[([^\]]*)\]/;
const QUOTED_STRING: RegExp = /"[^"]*"/g;

// Where the development branch of a Dockerfile.tpl starts.
const DEVELOPMENT_BRANCH_START: string =
  '{{ if eq .Env.ENVIRONMENT "development" }}';
// A FROM line: `FROM <image or stage> [AS <name>]`, case-insensitive like Docker.
const FROM_INSTRUCTION: RegExp =
  /^\s*FROM\s+(?:--\S+\s+)*(\S+)(?:\s+AS\s+(\S+))?\s*$/i;
const USER_NODE_INSTRUCTION: RegExp = /^\s*USER\s+node\s*$/m;
// `COPY --from=<stage>`, among any other flags: the stage it copies out of.
const COPY_FROM_STAGE: RegExp = /^\s*COPY\s+(?:--\S+\s+)*?--from=(\S+)/i;
// Any COPY/ADD whose source is the ee/ directory (./ee, ee, ./ee/...).
const COPIES_ENTERPRISE_DIRECTORY: RegExp =
  /^\s*(?:COPY|ADD)\s+(?:--\S+\s+)*(?:\.\/)?ee(?:\/\S*)?\s/im;
const SETS_ONEUPTIME_EDITION: RegExp = /^\s*ENV\s+ONEUPTIME_EDITION[=\s]/m;
const SETS_ENTERPRISE_EDITION_MARKER: RegExp =
  /^\s*ENV\s+ONEUPTIME_EDITION=enterprise\s*$/m;

// The final stages the edition split builds (packages/App/Dockerfile.tpl).
const EDITION_STAGE_NAMES: Array<string> = ["community", "enterprise"];

// Splits a Dockerfile into its FROM stages, in order.
const splitStages: (dockerfile: string) => Array<DockerfileStage> = (
  dockerfile: string,
): Array<DockerfileStage> => {
  const stages: Array<DockerfileStage> = [];
  let current: DockerfileStage | null = null;

  for (const line of dockerfile.split("\n")) {
    const from: RegExpMatchArray | null = line.match(FROM_INSTRUCTION);

    if (from) {
      current = {
        from: (from[1] ?? "").toLowerCase(),
        name: from[2] ? from[2].toLowerCase() : null,
        body: "",
      };
      stages.push(current);
      continue;
    }

    if (current) {
      current.body += `${line}\n`;
    }
  }

  return stages;
};

// The stage and every stage it is built FROM, nearest first.
const stageAncestry: (
  stages: Array<DockerfileStage>,
  name: string,
) => Array<DockerfileStage> = (
  stages: Array<DockerfileStage>,
  name: string,
): Array<DockerfileStage> => {
  const chain: Array<DockerfileStage> = [];
  let next: string | null = name;

  while (next !== null) {
    const wanted: string = next;
    const stage: DockerfileStage | undefined = stages.find(
      (candidate: DockerfileStage) => {
        return candidate.name === wanted;
      },
    );

    if (!stage || chain.includes(stage)) {
      break;
    }

    chain.push(stage);
    next = stage.from;
  }

  return chain;
};

/*
 * Every stage an image is built from: the stage, its FROM ancestry, and each
 * stage a COPY --from in any of them copies out of, with that stage's own,
 * each once - as Tests/Ops/Utils/DockerfileTemplate's buildOrder reads them.
 * The App's edition images start from a runtime stage and copy /usr/src out
 * of a pruned build (#5584), so what that build ran - the type-check, the
 * copy of ee/ - is what the image is made of.
 */
const buildOrder: (
  stages: Array<DockerfileStage>,
  name: string,
) => Array<DockerfileStage> = (
  stages: Array<DockerfileStage>,
  name: string,
): Array<DockerfileStage> => {
  const order: Array<DockerfileStage> = [];
  const visit: (stageName: string) => void = (stageName: string): void => {
    for (const stage of stageAncestry(stages, stageName)) {
      if (order.includes(stage)) {
        continue;
      }

      order.push(stage);

      for (const line of stage.body.split("\n")) {
        const source: string | undefined = line
          .match(COPY_FROM_STAGE)?.[1]
          ?.toLowerCase();

        if (
          source &&
          stages.some((candidate: DockerfileStage): boolean => {
            return candidate.name === source;
          })
        ) {
          visit(source);
        }
      }
    }
  };

  visit(name);

  return order;
};

const listServiceImages: () => Array<ServiceImage> =
  (): Array<ServiceImage> => {
    const images: Array<ServiceImage> = [];

    for (const directory of listServiceDirectories()) {
      const dockerfilePath: string = path.join(
        REPO_ROOT,
        directory,
        "Dockerfile.tpl",
      );
      if (!fs.existsSync(dockerfilePath)) {
        continue;
      }

      const dockerfile: string = fs.readFileSync(dockerfilePath, "utf8");

      /*
       * Everything after the last `{{ else }}` is the production branch. Files
       * with no dev/prod split are production in their entirety.
       */
      const elseIndex: number = dockerfile.lastIndexOf("{{ else }}");
      const productionStanza: string =
        elseIndex === -1 ? dockerfile : dockerfile.slice(elseIndex);
      const developmentIndex: number = dockerfile.indexOf(
        DEVELOPMENT_BRANCH_START,
      );
      const productionDockerfile: string =
        elseIndex === -1 || developmentIndex === -1
          ? dockerfile
          : dockerfile.slice(0, developmentIndex) + productionStanza;

      let startScript: string | null = null;
      let scripts: Record<string, string> = {};
      const packageJsonPath: string = path.join(
        REPO_ROOT,
        directory,
        "package.json",
      );
      if (fs.existsSync(packageJsonPath)) {
        const parsed: { scripts?: Record<string, string> } = JSON.parse(
          fs.readFileSync(packageJsonPath, "utf8"),
        ) as { scripts?: Record<string, string> };
        scripts = parsed.scripts ?? {};
        startScript = scripts["start"] ?? null;
      }

      images.push({
        service: path.basename(directory),
        productionStanza,
        productionDockerfile,
        startScript,
        scripts,
      });
    }

    return images;
  };

// Does this image's production entrypoint go through ts-node?
const bootsThroughTsNode: (image: ServiceImage) => boolean = (
  image: ServiceImage,
): boolean => {
  const runsNpmStart: boolean =
    CMD_NPM_START_EXEC_FORM.test(image.productionStanza) ||
    CMD_NPM_START_SHELL_FORM.test(image.productionStanza);

  if (
    runsNpmStart &&
    image.startScript !== null &&
    image.startScript.includes("ts-node/register")
  ) {
    return true;
  }

  // Some images invoke ts-node straight from CMD or via a wrapper script.
  return CMD_INVOKES_TS_NODE.test(image.productionStanza);
};

const SERVICE_IMAGES: Array<ServiceImage> = listServiceImages();

// Services whose production image runs a compiled native Rust binary instead of Node.js.
const NATIVE_RUST_SERVICES: Array<string> = ["Home"];

/*
 * The ingress image runs nginx, and run.sh starts its certificate sidecar,
 * oneuptime-ingress, a Rust binary the image compiles: it runs no Node.js,
 * whatever its package's start script says.
 */
const RUST_SIDECAR_SERVICES: Array<string> = ["Nginx"];

// A service whose image runs no Node.js at all.
const runsNoNode: (image: ServiceImage) => boolean = (
  image: ServiceImage,
): boolean => {
  return (
    NATIVE_RUST_SERVICES.includes(image.service) ||
    RUST_SIDECAR_SERVICES.includes(image.service)
  );
};

describe("Container boot configuration", () => {
  test("the repository actually has service images to check", () => {
    /*
     * Guards against the discovery above silently matching nothing, which would
     * make every test below vacuously pass.
     */
    expect(SERVICE_IMAGES.length).toBeGreaterThan(5);
  });

  describe("no image boots through ts-node", () => {
    /*
     * ts-node in a running image meant TypeScript and ts-node in every
     * process, every module compiled again at each start, and, without
     * TS_NODE_TRANSPILE_ONLY, the whole type-check redone at boot.
     */
    test("not one does", () => {
      expect(
        SERVICE_IMAGES.filter(bootsThroughTsNode).map((image: ServiceImage) => {
          return image.service;
        }),
      ).toEqual([]);
    });

    test("and none sets the flag ts-node's boot needed", () => {
      expect(
        SERVICE_IMAGES.filter((image: ServiceImage) => {
          return TRANSPILE_ONLY_ENV.test(image.productionDockerfile);
        }).map((image: ServiceImage) => {
          return image.service;
        }),
      ).toEqual([]);
    });
  });

  describe("servers run the JavaScript their build compiled", () => {
    const servers: Array<ServiceImage> = SERVICE_IMAGES.filter(
      (image: ServiceImage) => {
        return (
          !runsNoNode(image) &&
          image.startScript !== null &&
          STARTS_PRECOMPILED_SERVER.test(image.startScript)
        );
      },
    );

    test("the App, the Probe, the Runner and the test server", () => {
      expect(
        servers
          .map((image: ServiceImage) => {
            return image.service;
          })
          .sort(),
      ).toEqual(["App", "Probe", "Runner", "TestServer"]);
    });

    /*
     * The image never checks its types when it runs, so its build must:
     * `npm run compile` (tsc), before Precompile.js writes the JavaScript.
     */
    test.each(
      servers.map((image: ServiceImage) => {
        return image.service;
      }),
    )("%s type-checks, then compiles, at build time", (service: string) => {
      const image: ServiceImage | undefined = SERVICE_IMAGES.find(
        (i: ServiceImage) => {
          return i.service === service;
        },
      );
      const stanza: string = image?.productionDockerfile ?? "";
      const typeCheck: number = stanza.search(RUN_COMPILE_INSTRUCTION);
      const compile: number = stanza.search(RUN_PRECOMPILE_INSTRUCTION);

      expect(typeCheck).toBeGreaterThanOrEqual(0);
      expect(compile).toBeGreaterThan(typeCheck);
    });
  });

  describe("images that run JavaScript compiled by tsc need no such flag", () => {
    /*
     * KubernetesCostAgent and KubernetesLogTailer boot `build/dist/Index.js`
     * directly, which tsc wrote, and must not regress back to ts-node.
     */
    const precompiledImages: Array<ServiceImage> = SERVICE_IMAGES.filter(
      (image: ServiceImage) => {
        return CMD_PRECOMPILED_ENTRYPOINT.test(image.productionStanza);
      },
    );

    test("the pattern is still in use somewhere", () => {
      expect(precompiledImages.length).toBeGreaterThan(0);
    });

    test.each(
      precompiledImages.map((i: ServiceImage) => {
        return i.service;
      }),
    )("%s does not boot through ts-node", (service: string) => {
      const image: ServiceImage | undefined = SERVICE_IMAGES.find(
        (i: ServiceImage) => {
          return i.service === service;
        },
      );

      expect(image).toBeDefined();
      expect(image?.productionStanza).not.toMatch(TS_NODE_ANYWHERE);
    });
  });

  describe("build-time type checking is still in place", () => {
    /*
     * An image that runs compiled JavaScript checks no types when it runs. If
     * a service ever drops `npm run compile`, its types would never be
     * verified at all.
     */
    const compiledImages: Array<ServiceImage> = SERVICE_IMAGES.filter(
      (image: ServiceImage) => {
        return (
          !runsNoNode(image) &&
          (CMD_PRECOMPILED_ENTRYPOINT.test(image.productionStanza) ||
            (image.startScript !== null &&
              STARTS_PRECOMPILED_SERVER.test(image.startScript)))
        );
      },
    );

    test("there are such images", () => {
      expect(compiledImages.length).toBeGreaterThan(5);
    });

    test.each(
      compiledImages.map((i: ServiceImage) => {
        return i.service;
      }),
    )("%s still runs `npm run compile` at build time", (service: string) => {
      const image: ServiceImage | undefined = SERVICE_IMAGES.find(
        (i: ServiceImage) => {
          return i.service === service;
        },
      );

      expect(image).toBeDefined();
      const match: RegExpMatchArray | null =
        image?.productionStanza.match(RUN_COMPILE_INSTRUCTION) ?? null;
      expect(match).not.toBeNull();
      const scriptName: string = match![1]!;
      expect(image?.scripts[scriptName] ?? "").toMatch(/\btsc\b/);
    });
  });

  describe("native Rust server images compile at build time and boot the Rust binary", () => {
    test.each(NATIVE_RUST_SERVICES)(
      "%s builds a release Rust binary, runs as node, and never starts ts-node",
      (service: string) => {
        const image: ServiceImage | undefined = SERVICE_IMAGES.find(
          (i: ServiceImage) => {
            return i.service === service;
          },
        );
        const stanza: string = image?.productionDockerfile ?? "";

        expect(image).toBeDefined();
        expect(stanza).toMatch(/RUN\s+cargo\s+build\s+--release\s+--bin\s+/);
        expect(stanza).toMatch(USER_NODE_INSTRUCTION);
        expect(stanza).toMatch(/ENTRYPOINT\s*\[\s*"\/usr\/local\/bin\//);
        expect(stanza).not.toMatch(TS_NODE_ANYWHERE);
      },
    );
  });

  describe("the ingress image compiles its Rust sidecar at build time and runs no Node.js", () => {
    test.each(RUST_SIDECAR_SERVICES)(
      "%s builds oneuptime-ingress in release, and its run.sh starts that and no Node.js",
      (service: string) => {
        const image: ServiceImage | undefined = SERVICE_IMAGES.find(
          (i: ServiceImage) => {
            return i.service === service;
          },
        );
        const runScript: string = fs
          .readFileSync(
            path.join(REPO_ROOT, "packages", service, "run.sh"),
            "utf8",
          )
          .split("\n")
          .filter((line: string) => {
            return !line.trim().startsWith("#");
          })
          .join("\n");

        expect(image).toBeDefined();
        expect(image?.productionDockerfile ?? "").toMatch(
          /RUN\s+cargo\s+build\s+--release\s+--bin\s+oneuptime-ingress\b/,
        );
        expect(image?.productionStanza ?? "").not.toMatch(TS_NODE_ANYWHERE);
        expect(runScript).toContain("exec oneuptime-ingress");
        expect(runScript).not.toMatch(/\bnode\b|\bnpm\b/);
      },
    );
  });

  describe("the dev loop keeps its existing transpile-only behaviour", () => {
    const nodemonServices: Array<string> = [
      "App",
      "Home",
      "Probe",
      "Runner",
      "TestServer",
    ];

    test.each(nodemonServices)(
      "%s nodemon config still uses transpile-only",
      (service: string) => {
        const nodemonPath: string = path.join(
          REPO_ROOT,
          "packages",
          service,
          "nodemon.json",
        );

        expect(fs.existsSync(nodemonPath)).toBe(true);
        expect(fs.readFileSync(nodemonPath, "utf8")).toContain(
          "TS_NODE_TRANSPILE_ONLY",
        );
      },
    );
  });

  describe("build-time type checking actually has inputs to check", () => {
    /*
     * A tsconfig `include` entry beginning with "/" is an ABSOLUTE glob rooted
     * at the filesystem, not at the tsconfig's directory. AIAgent, Probe and
     * Runner all shipped `["/**\/*.ts"]`, which meant `npm run compile`
     * matched whatever .ts files happened to lie within tsc's glob reach of `/`
     * -- nothing at all on a developer machine (tsc exits 2 with TS18003), and
     * an arbitrary set inside the container, where /usr/src/app sits shallow
     * enough to match.
     *
     * That made the build-time type-check environment-dependent and, on the
     * services above, effectively absent -- while the CI compile jobs stayed
     * green. Since TS_NODE_TRANSPILE_ONLY hands ALL type verification to that
     * build step, a broken `include` silently means no type checking anywhere.
     */
    const tsConfigPaths: Array<string> = listServiceDirectories()
      .map((directory: string) => {
        return path.join(directory, "tsconfig.json");
      })
      .filter((candidate: string) => {
        return fs.existsSync(path.join(REPO_ROOT, candidate));
      });

    test("there are tsconfigs to check", () => {
      expect(tsConfigPaths.length).toBeGreaterThan(0);
    });

    test.each(tsConfigPaths)(
      "%s has no absolute include glob",
      (tsConfigPath: string) => {
        /*
         * These tsconfigs are JSONC (comments and trailing commas), so they are
         * not valid JSON. Extract the include array textually instead of
         * hand-rolling a JSONC parser.
         */
        const raw: string = fs.readFileSync(
          path.join(REPO_ROOT, tsConfigPath),
          "utf8",
        );
        const includeBlock: RegExpMatchArray | null =
          raw.match(INCLUDE_ARRAY_BLOCK);

        if (includeBlock === null) {
          // No `include` at all: tsc defaults to the tsconfig's own directory.
          return;
        }

        const patterns: Array<string> = (
          includeBlock[1]?.match(QUOTED_STRING) ?? []
        ).map((quoted: string) => {
          return quoted.slice(1, -1);
        });

        expect(patterns.length).toBeGreaterThan(0);

        for (const pattern of patterns) {
          expect({
            tsConfigPath,
            pattern,
            absolute: pattern.startsWith("/"),
          }).toEqual({ tsConfigPath, pattern, absolute: false });
        }
      },
    );
  });

  describe("images built as Community and Enterprise targets", () => {
    /*
     * The App builds both editions from one Dockerfile: `--target community`
     * and `--target enterprise` (packages/App/Dockerfile.tpl). Docker does
     * inherit USER, ENV and CMD from a parent stage, but that is exactly why
     * the whole-stanza checks above cannot see a final stage that lost one of
     * them: they match the instruction anywhere in the production branch. Each
     * final stage is an image of its own, so each states its own boot
     * configuration, and nothing the Community image is built from may copy
     * ee/ in.
     */
    const stagesOf: (service: string) => Array<DockerfileStage> = (
      service: string,
    ): Array<DockerfileStage> => {
      const image: ServiceImage | undefined = SERVICE_IMAGES.find(
        (candidate: ServiceImage) => {
          return candidate.service === service;
        },
      );

      return image ? splitStages(image.productionDockerfile) : [];
    };

    const stageNamed: (
      service: string,
      name: string,
    ) => DockerfileStage | undefined = (
      service: string,
      name: string,
    ): DockerfileStage | undefined => {
      return stagesOf(service).find((stage: DockerfileStage) => {
        return stage.name === name;
      });
    };

    const editionServices: Array<string> = SERVICE_IMAGES.filter(
      (image: ServiceImage) => {
        return splitStages(image.productionDockerfile).some(
          (stage: DockerfileStage) => {
            return (
              stage.name !== null && EDITION_STAGE_NAMES.includes(stage.name)
            );
          },
        );
      },
    ).map((image: ServiceImage) => {
      return image.service;
    });

    const finalStages: Array<[string, string]> = editionServices.flatMap(
      (service: string) => {
        return EDITION_STAGE_NAMES.map((name: string): [string, string] => {
          return [service, name];
        });
      },
    );

    test("the App is built this way, with exactly one stage per edition", () => {
      expect(editionServices).toContain("App");

      for (const name of EDITION_STAGE_NAMES) {
        expect(
          stagesOf("App").filter((stage: DockerfileStage) => {
            return stage.name === name;
          }),
        ).toHaveLength(1);
      }
    });

    test.each(editionServices)(
      "%s: the community stage is last, so a build without --target is the Community Edition",
      (service: string) => {
        const stages: Array<DockerfileStage> = stagesOf(service);

        expect(stages[stages.length - 1]?.name).toBe("community");
      },
    );

    test.each(finalStages)(
      "%s: the %s stage runs as the node user",
      (service: string, name: string) => {
        expect(stageNamed(service, name)?.body).toMatch(USER_NODE_INSTRUCTION);
      },
    );

    test.each(finalStages)(
      "%s: the %s stage runs no ts-node and sets none of its flags",
      (service: string, name: string) => {
        const body: string = stageNamed(service, name)?.body ?? "";

        expect(body.length).toBeGreaterThan(0);
        expect(body).not.toMatch(TRANSPILE_ONLY_ENV);
        expect(body).not.toMatch(CMD_INVOKES_TS_NODE);
      },
    );

    /*
     * #5056: the stage runs package.json's start script itself, through sh,
     * so node is the container's one Node.js process. Under `npm start`, npm
     * stayed as node's parent, and OBI's Node.js agent (SIGUSR1, then the
     * inspector on 127.0.0.1:9229, which every process in the pod shares)
     * could land in npm instead of the app.
     */
    test.each(finalStages)(
      "%s: the %s stage boots package.json's start script through sh, never npm",
      (service: string, name: string) => {
        const body: string = stageNamed(service, name)?.body ?? "";
        const startScript: string | null =
          SERVICE_IMAGES.find((image: ServiceImage): boolean => {
            return image.service === service;
          })?.startScript ?? null;
        const cmd: RegExpMatchArray | null = body.match(CMD_EXEC_FORM_LINE);

        expect(startScript).not.toBeNull();
        expect(cmd).not.toBeNull();
        expect(JSON.parse(cmd![1]!)).toEqual(["sh", "-c", startScript]);
        expect(
          CMD_NPM_START_EXEC_FORM.test(body) ||
            CMD_NPM_START_SHELL_FORM.test(body),
        ).toBe(false);
      },
    );

    test.each(finalStages)(
      "%s: the %s stage is type-checked and compiled at build time (npm run compile, then Precompile.js, in what it is built from)",
      (service: string, name: string) => {
        const ancestry: Array<DockerfileStage> = buildOrder(
          stagesOf(service),
          name,
        );

        expect(
          ancestry.some((stage: DockerfileStage) => {
            return RUN_COMPILE_INSTRUCTION.test(stage.body);
          }),
        ).toBe(true);

        const precompiles: Array<RegExpMatchArray> = ancestry
          .map((stage: DockerfileStage): RegExpMatchArray | null => {
            return stage.body.match(RUN_PRECOMPILE_INSTRUCTION);
          })
          .filter((match: RegExpMatchArray | null): boolean => {
            return match !== null;
          }) as Array<RegExpMatchArray>;

        expect(precompiles.length).toBeGreaterThan(0);
        // ee/ is compiled where it is copied in: the Enterprise Edition only.
        expect(
          precompiles.some((match: RegExpMatchArray): boolean => {
            return match[1] !== undefined;
          }),
        ).toBe(name === "enterprise");
      },
    );

    test.each(editionServices)(
      "%s: nothing the community stage is built from copies ee/",
      (service: string) => {
        const ancestry: Array<DockerfileStage> = buildOrder(
          stagesOf(service),
          "community",
        );

        expect(ancestry.length).toBeGreaterThan(1);
        expect(
          ancestry
            .filter((stage: DockerfileStage) => {
              return COPIES_ENTERPRISE_DIRECTORY.test(stage.body);
            })
            .map((stage: DockerfileStage) => {
              return stage.name;
            }),
        ).toEqual([]);
      },
    );

    test.each(editionServices)(
      "%s: what the enterprise stage is built from does copy ee/ (so the check above can fail)",
      (service: string) => {
        expect(
          buildOrder(stagesOf(service), "enterprise").some(
            (stage: DockerfileStage) => {
              return COPIES_ENTERPRISE_DIRECTORY.test(stage.body);
            },
          ),
        ).toBe(true);
      },
    );

    test.each(editionServices)(
      "%s: the enterprise image is the community build plus ee/ (they share its layers)",
      (service: string) => {
        const communityParent: string | undefined = stageNamed(
          service,
          "community",
        )?.from;
        const enterpriseAncestry: Array<string | null> = stageAncestry(
          stagesOf(service),
          "enterprise",
        ).map((stage: DockerfileStage) => {
          return stage.name;
        });

        expect(communityParent).toBeDefined();
        expect(enterpriseAncestry).toContain(communityParent);

        // And the build that type-checks the community image builds the enterprise one too.
        const communityBuild: Array<DockerfileStage> = buildOrder(
          stagesOf(service),
          "community",
        ).filter((stage: DockerfileStage): boolean => {
          return RUN_COMPILE_INSTRUCTION.test(stage.body);
        });

        expect(communityBuild.length).toBeGreaterThan(0);
        expect(buildOrder(stagesOf(service), "enterprise")).toEqual(
          expect.arrayContaining(communityBuild),
        );
      },
    );

    test.each(editionServices)(
      "%s: only the enterprise stage sets ONEUPTIME_EDITION, to enterprise",
      (service: string) => {
        expect(stageNamed(service, "enterprise")?.body).toMatch(
          SETS_ENTERPRISE_EDITION_MARKER,
        );
        expect(
          buildOrder(stagesOf(service), "community").some(
            (stage: DockerfileStage) => {
              return SETS_ONEUPTIME_EDITION.test(stage.body);
            },
          ),
        ).toBe(false);
      },
    );
  });
});
