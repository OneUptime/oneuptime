import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  DOCS_LANGUAGES,
  DocsFence,
  listPages,
  readPage,
  scanMarkdown,
} from "../FeatureSet/Docs/DocsContentSupport";
import {
  PROBE_RESTART_POLICY,
  ProbeRunCommandData,
  getProbeDockerRunCommand,
  getProbeDockerRunCommandsThroughProxy,
} from "../../FeatureSet/Dashboard/src/Components/Probe/ProbeRunCommand";
import { PROBE_IMAGE_TAG_PLACEHOLDER } from "../../FeatureSet/Docs/Utils/Placeholders";

/*
 * EVERY WAY TO RUN A CUSTOM PROBE BRINGS IT BACK, ON THE HOST'S NETWORK
 * (#12959).
 *
 * The command the dashboard printed had no restart policy, so a probe it
 * started stayed stopped after its host rebooted, or after it crashed or ran
 * out of memory; and install.sh ran the probe on Docker's bridge network,
 * where it receives no SNMP traps, syslog or flows and has no IPv6. Here
 * every recipe is read where it is written - the dashboard's commands, every
 * docs page in every language, install.sh's compose file and the air-gapped
 * pages of the website - and each one must restart the probe and run it on
 * the host's network:
 *
 *   - docker run: --restart unless-stopped and --network host;
 *   - Docker Compose: restart: unless-stopped and network_mode: host;
 *   - Kubernetes: a Deployment, whose pods Kubernetes starts again.
 *
 * A recipe that loses its restart policy, or its host networking, fails
 * here, naming where it is.
 */

const REPO_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");
const PROBE_INSTALL_SCRIPT: string = path.join(
  REPO_ROOT,
  "packages",
  "Probe",
  "Install",
  "install.sh",
);
const AIR_GAPPED_PAGES: string = path.join(
  REPO_ROOT,
  "packages",
  "Home",
  "Utils",
  "AirGappedPages.ts",
);

/*
 * The one recipe that is not on the host's network, on purpose: the docs'
 * "IPv6 without host networking", for a host where host networking cannot
 * be used. It restarts like every other.
 */
const WITHOUT_HOST_NETWORKING_ON_PURPOSE: Array<string> = [
  "--network oneuptime-probe-ipv6",
];

type RecipeKind = "docker run" | "Docker Compose" | "Kubernetes";

interface Recipe {
  where: string;
  kind: RecipeKind;
  text: string;
}

const PROBE_IMAGE: RegExp = /(?:^|[\s/])oneuptime\/probe(?::|\s|$)/m;
const DOCKER_RUN: RegExp = /^\s*docker run\s/;
// "docker run ... -p 162:162/udp oneuptime/probe": the rest is elided.
const ELIDED_DOCKER_RUN: RegExp = /^\s*docker run \.\.\.\s/;
const COMPOSE_FILE: RegExp = /^services:\s*$/m;
const KUBERNETES_MANIFEST: RegExp = /^apiVersion:/m;
const COMPOSE_HOST_NETWORK: RegExp = /^\s+network_mode: host\s*$/m;
const KUBERNETES_DEPLOYMENT: RegExp = /^kind: Deployment\s*$/m;

// The probe recipes in one block of code, by kind.
function recipesIn(where: string, code: string): Array<Recipe> {
  const recipes: Array<Recipe> = [];

  if (!PROBE_IMAGE.test(code)) {
    return recipes;
  }

  // A command continued over lines with backslashes, as one line.
  const commands: Array<string> = code
    .replace(/[ \t]*\\\n\s*/g, " ")
    .split("\n");

  for (const command of commands) {
    /*
     * "docker run ... -p 162:162/udp oneuptime/probe" shows one option, not
     * a way to run the probe: the rest of the command is elided.
     */
    const isFragment: boolean = ELIDED_DOCKER_RUN.test(command);

    if (DOCKER_RUN.test(command) && !isFragment && PROBE_IMAGE.test(command)) {
      recipes.push({ where, kind: "docker run", text: command.trim() });
    }
  }

  if (COMPOSE_FILE.test(code)) {
    recipes.push({ where, kind: "Docker Compose", text: code });
  } else if (KUBERNETES_MANIFEST.test(code)) {
    recipes.push({ where, kind: "Kubernetes", text: code });
  }

  return recipes;
}

// What is wrong with a recipe: an empty list when nothing is.
function problemsOf(recipe: Recipe): Array<string> {
  const problems: Array<string> = [];

  switch (recipe.kind) {
    case "docker run": {
      if (!recipe.text.includes(`--restart ${PROBE_RESTART_POLICY}`)) {
        problems.push(`no --restart ${PROBE_RESTART_POLICY}`);
      }

      const onPurpose: boolean = WITHOUT_HOST_NETWORKING_ON_PURPOSE.some(
        (option: string): boolean => {
          return recipe.text.includes(option);
        },
      );

      if (!onPurpose && !recipe.text.includes("--network host")) {
        problems.push("not on the host's network (--network host)");
      }
      break;
    }
    case "Docker Compose": {
      if (
        !new RegExp(`^\\s+restart: ${PROBE_RESTART_POLICY}\\s*$`, "m").test(
          recipe.text,
        )
      ) {
        problems.push(`no restart: ${PROBE_RESTART_POLICY}`);
      }

      if (!COMPOSE_HOST_NETWORK.test(recipe.text)) {
        problems.push("not on the host's network (network_mode: host)");
      }
      break;
    }
    case "Kubernetes": {
      if (!KUBERNETES_DEPLOYMENT.test(recipe.text)) {
        problems.push("not a Deployment, so nothing starts it again");
      }
      break;
    }
  }

  return problems;
}

function expectEveryRecipeSound(recipes: Array<Recipe>): void {
  const unsound: Array<{ where: string; kind: RecipeKind; problems: string }> =
    recipes
      .map((recipe: Recipe) => {
        return {
          where: recipe.where,
          kind: recipe.kind,
          problems: problemsOf(recipe).join("; "),
        };
      })
      .filter((entry: { problems: string }): boolean => {
        return entry.problems !== "";
      });

  expect(unsound).toEqual([]);
}

function countOf(recipes: Array<Recipe>, kind: RecipeKind): number {
  return recipes.filter((recipe: Recipe): boolean => {
    return recipe.kind === kind;
  }).length;
}

// Every probe recipe in the docs of one language.
function docsRecipes(language: string): Array<Recipe> {
  return listPages(language).flatMap((page: string): Array<Recipe> => {
    const markdown: string = readPage(language, page);

    if (!PROBE_IMAGE.test(markdown)) {
      return [];
    }

    return scanMarkdown(markdown).fences.flatMap(
      (fence: DocsFence): Array<Recipe> => {
        return recipesIn(`${language}/${page}:${fence.line}`, fence.code);
      },
    );
  });
}

// The compose file install.sh writes: the text of its heredoc.
function installScriptComposeFile(): string {
  const script: string = fs.readFileSync(PROBE_INSTALL_SCRIPT, "utf8");

  return (
    script.match(/cat > "\$COMPOSE_FILE" <<'EOF'\n([\s\S]*?)\nEOF\n/)?.[1] || ""
  );
}

/*
 * The code the air-gapped pages of the website show: each `text: [...]`
 * array of string literals, joined with new lines as the page joins them.
 */
function airGappedCodeBlocks(): Array<string> {
  const source: string = fs.readFileSync(AIR_GAPPED_PAGES, "utf8");

  return Array.from(
    source.matchAll(/text: \[([\s\S]*?)\]\.join\("\\n"\)/g),
  ).map((match: RegExpMatchArray): string => {
    return Array.from((match[1] as string).matchAll(/"((?:[^"\\]|\\.)*)"/g))
      .map((literal: RegExpMatchArray): string => {
        return JSON.parse(`"${literal[1] as string}"`) as string;
      })
      .join("\n");
  });
}

const COMMAND_DATA: ProbeRunCommandData = {
  probeId: "c5d2e7d0-7f7b-4b6e-9a1e-2d1e8d6d9b10",
  probeKey: "c0ffee00-1111-4222-8333-444455556666",
  oneUptimeUrl: "https://oneuptime.example.com",
  serverVersion: "18.3.0",
};

describe("every way to run a custom probe restarts it, on the host's network", () => {
  test("the dashboard's commands: Add a probe, and the probe's own page", () => {
    const recipes: Array<Recipe> = [
      ...recipesIn("dashboard", getProbeDockerRunCommand(COMMAND_DATA)),
      ...recipesIn(
        "dashboard, through a proxy",
        getProbeDockerRunCommandsThroughProxy(COMMAND_DATA),
      ),
    ];

    expect(countOf(recipes, "docker run")).toBe(3);
    expectEveryRecipeSound(recipes);
  });

  test("install.sh's compose file", () => {
    const compose: string = installScriptComposeFile();
    const recipes: Array<Recipe> = recipesIn("install.sh", compose);

    expect(compose).toContain("oneuptime-probe:");
    expect(
      recipes.map((recipe: Recipe): RecipeKind => {
        return recipe.kind;
      }),
    ).toEqual(["Docker Compose"]);
    expectEveryRecipeSound(recipes);
  });

  test.each(DOCS_LANGUAGES)("the docs, in %s", (language: string) => {
    const recipes: Array<Recipe> = docsRecipes(language);

    // The pages that run a probe are read (control).
    expect(countOf(recipes, "docker run")).toBeGreaterThanOrEqual(5);
    expect(countOf(recipes, "Docker Compose")).toBeGreaterThanOrEqual(4);
    expect(countOf(recipes, "Kubernetes")).toBeGreaterThanOrEqual(4);
    expectEveryRecipeSound(recipes);
  });

  test("the website's air-gapped pages", () => {
    const recipes: Array<Recipe> = airGappedCodeBlocks().flatMap(
      (code: string, index: number): Array<Recipe> => {
        return recipesIn(`AirGappedPages code block ${index + 1}`, code);
      },
    );

    expect(countOf(recipes, "docker run")).toBeGreaterThanOrEqual(1);
    expect(countOf(recipes, "Docker Compose")).toBeGreaterThanOrEqual(1);
    expectEveryRecipeSound(recipes);
  });
});

/*
 * EVERY WAY TO RUN A CUSTOM PROBE STARTS THE RELEASE ITS ONEUPTIME RUNS
 * (#12960).
 *
 * `oneuptime/probe:release` is the newest release, which a self-hosted
 * OneUptime that has not upgraded yet is older than: a probe started from it
 * ran ahead of its server. The dashboard's commands name the release
 * OneUptime runs; the docs' code names {{PROBE_IMAGE_TAG}}, which the
 * OneUptime that serves them renders as its release; install.sh's compose
 * file reads the release it wrote into the probe's .env
 * (Probe/Tests/Install/InstallScript); and the website's air-gapped pages,
 * which know no install, say <version>. Prose may still name
 * `oneuptime/probe:release`, to say what it is.
 */
const PROBE_IMAGE_TAG: RegExp = /oneuptime\/probe:([^\s"'`]+)/g;

// The tag of every probe image a block of code names.
function probeImageTagsIn(code: string): Array<string> {
  return Array.from(code.matchAll(PROBE_IMAGE_TAG)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
}

// The tag of every probe image the docs' code names, in one language.
function docsProbeImageTags(
  language: string,
): Array<{ where: string; tag: string }> {
  return listPages(language).flatMap(
    (page: string): Array<{ where: string; tag: string }> => {
      return scanMarkdown(readPage(language, page)).fences.flatMap(
        (fence: DocsFence): Array<{ where: string; tag: string }> => {
          return probeImageTagsIn(fence.code).map((tag: string) => {
            return { where: `${language}/${page}:${fence.line}`, tag: tag };
          });
        },
      );
    },
  );
}

describe("every way to run a custom probe starts the release its OneUptime runs", () => {
  test("the dashboard's commands", () => {
    expect(
      probeImageTagsIn(
        [
          getProbeDockerRunCommand(COMMAND_DATA),
          getProbeDockerRunCommandsThroughProxy(COMMAND_DATA),
        ].join("\n"),
      ),
    ).toEqual(["18.3.0", "18.3.0", "18.3.0"]);
  });

  test.each(DOCS_LANGUAGES)("the docs' code, in %s", (language: string) => {
    const tags: Array<{ where: string; tag: string }> =
      docsProbeImageTags(language);

    // The pages that run and update a probe are read (control).
    expect(tags.length).toBeGreaterThanOrEqual(15);
    expect(
      tags.filter((entry: { tag: string }): boolean => {
        return entry.tag !== PROBE_IMAGE_TAG_PLACEHOLDER;
      }),
    ).toEqual([]);
  });

  test("install.sh's compose file", () => {
    expect(probeImageTagsIn(installScriptComposeFile())).toEqual([
      "${PROBE_IMAGE_TAG:-release}",
    ]);
  });

  test("the website's air-gapped pages", () => {
    const tags: Array<string> = airGappedCodeBlocks().flatMap(
      (code: string): Array<string> => {
        return probeImageTagsIn(code);
      },
    );

    expect(tags.length).toBeGreaterThanOrEqual(2);
    expect(Array.from(new Set(tags))).toEqual(["<version>"]);
  });
});

describe("the checks, on recipes that lost what they need", () => {
  test("a docker run without a restart policy, or off the host's network", () => {
    expect(
      problemsOf({
        where: "x",
        kind: "docker run",
        text: "docker run --name oneuptime-probe --network host -e PROBE_KEY=k -d oneuptime/probe:release",
      }),
    ).toEqual(["no --restart unless-stopped"]);
    expect(
      problemsOf({
        where: "x",
        kind: "docker run",
        text: "docker run --name oneuptime-probe --restart unless-stopped -d oneuptime/probe:release",
      }),
    ).toEqual(["not on the host's network (--network host)"]);
  });

  test("a compose file that restarts always, or runs on Docker's bridge", () => {
    const compose: string = [
      "services:",
      "  oneuptime-probe:",
      "    image: oneuptime/probe:release",
      "    restart: always",
    ].join("\n");

    expect(
      problemsOf({ where: "x", kind: "Docker Compose", text: compose }),
    ).toEqual([
      "no restart: unless-stopped",
      "not on the host's network (network_mode: host)",
    ]);
  });

  test("finds each kind of recipe in a block, and nothing in other blocks", () => {
    expect(
      recipesIn(
        "x",
        "docker pull oneuptime/probe:release\ndocker rm -f oneuptime-probe",
      ),
    ).toEqual([]);
    expect(
      recipesIn(
        "x",
        "docker run --name x \\\n  -d oneuptime/probe:release",
      ).map((recipe: Recipe): string => {
        return recipe.text;
      }),
    ).toEqual(["docker run --name x -d oneuptime/probe:release"]);
    expect(recipesIn("x", "docker run -d oneuptime/runner:release")).toEqual(
      [],
    );
    expect(
      recipesIn("x", "docker run ... -p 162:162/udp oneuptime/probe"),
    ).toEqual([]);
  });
});
