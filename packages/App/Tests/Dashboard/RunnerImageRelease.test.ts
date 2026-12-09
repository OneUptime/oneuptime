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
  getGlobalRunnerDockerCommand,
  getRunnerImage,
} from "Common/Types/Runner/RunnerContainer";
import { getRunnerUpgradeCommand } from "../../FeatureSet/Dashboard/src/Components/Runner/RunnerImage";
import { RUNNER_IMAGE_TAG_PLACEHOLDER } from "../../FeatureSet/Docs/Utils/Placeholders";

/*
 * EVERY WAY TO START OR UPGRADE A RUNNER STARTS THE RELEASE ITS ONEUPTIME
 * RUNS (#13062), as every way to start a custom probe does (#12960).
 *
 * `oneuptime/runner:release` is the newest release, which a self-hosted
 * OneUptime that has not upgraded yet is older than: a Runner started from
 * it ran ahead of its server, and nothing marks a Runner that is ahead. The
 * Admin Dashboard's global Runner command and a project Runner's setup and
 * upgrade commands name the release OneUptime runs; the docs' code names
 * {{RUNNER_IMAGE_TAG}}, which the OneUptime that serves them renders as its
 * release; the install script's compose file reads the release it wrote
 * into the Runner's .env; and the website's air-gapped pages, which know no
 * install, say <version>. Only a OneUptime that runs no release names the
 * newest one.
 */

const REPO_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");

const RUNNER_IMAGE_TAG: RegExp = /oneuptime\/runner:([^\s"'`]+)/g;

function readRepoFile(...parts: Array<string>): string {
  return fs.readFileSync(path.join(REPO_ROOT, ...parts), "utf8");
}

// The tag of every Runner image a block of code names.
function runnerImageTagsIn(code: string): Array<string> {
  return Array.from(code.matchAll(RUNNER_IMAGE_TAG)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
}

// The tag of every Runner image the docs' code names, in one language.
function docsRunnerImageTags(
  language: string,
): Array<{ where: string; tag: string }> {
  return listPages(language).flatMap(
    (page: string): Array<{ where: string; tag: string }> => {
      return scanMarkdown(readPage(language, page)).fences.flatMap(
        (fence: DocsFence): Array<{ where: string; tag: string }> => {
          return runnerImageTagsIn(fence.code).map((tag: string) => {
            return { where: `${language}/${page}:${fence.line}`, tag: tag };
          });
        },
      );
    },
  );
}

/*
 * The code the air-gapped pages of the website show: each `text: [...]`
 * array of string literals, joined with new lines as the page joins them.
 */
function airGappedCodeBlocks(): Array<string> {
  const source: string = readRepoFile(
    "packages",
    "Home",
    "Utils",
    "AirGappedPages.ts",
  );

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

describe("every way to start or upgrade a Runner starts the release its OneUptime runs", () => {
  test("the Admin Dashboard's command that starts a global Runner", () => {
    expect(
      runnerImageTagsIn(
        getGlobalRunnerDockerCommand({
          runnerId: "c5d2e7d0-7f7b-4b6e-9a1e-2d1e8d6d9b10",
          runnerKey: "c0ffee00-1111-4222-8333-444455556666",
          oneuptimeUrl: "https://oneuptime.example.com",
          serverVersion: "18.3.0",
        }),
      ),
    ).toEqual(["18.3.0"]);
  });

  test("a project Runner's upgrade, and the setup command it starts again", () => {
    expect(runnerImageTagsIn(getRunnerUpgradeCommand("18.3.0"))).toEqual([
      "18.3.0",
    ]);

    // The setup command on the Runner's page runs the same image (React, read as written).
    expect(
      readRepoFile(
        "packages/App/FeatureSet/Dashboard/src/Components/Runner/InstallInstructions.tsx",
      ),
    ).toContain("  -d ${getRunnerImage(AppVersion)}`;");
  });

  test("a release's version, as a tag writes it too", () => {
    expect(getRunnerImage("18.3.0")).toBe("oneuptime/runner:18.3.0");
    expect(getRunnerImage("v18.3.0")).toBe("oneuptime/runner:18.3.0");
  });

  test("the newest release only for a OneUptime that runs none", () => {
    for (const version of [undefined, "", "unknown", "1.0.0", "18.4.0-rc.1"]) {
      expect({ version, image: getRunnerImage(version) }).toEqual({
        version,
        image: "oneuptime/runner:release",
      });
    }
  });

  test.each(DOCS_LANGUAGES)("the docs' code, in %s", (language: string) => {
    const tags: Array<{ where: string; tag: string }> =
      docsRunnerImageTags(language);

    // The pages that start and upgrade a Runner are read (control).
    expect(tags.length).toBeGreaterThanOrEqual(4);
    expect(
      tags.filter((entry: { tag: string }): boolean => {
        return entry.tag !== RUNNER_IMAGE_TAG_PLACEHOLDER;
      }),
    ).toEqual([]);
  });

  test("the install script's compose file", () => {
    const script: string = readRepoFile(
      "packages",
      "Runner",
      "Install",
      "install.sh",
    );
    const compose: string =
      script.match(/cat > "\$COMPOSE_FILE" <<'EOF'\n([\s\S]*?)\nEOF\n/)?.[1] ||
      "";

    expect(runnerImageTagsIn(compose)).toEqual([
      "${RUNNER_IMAGE_TAG:-release}",
    ]);
  });

  test("the website's air-gapped pages", () => {
    const tags: Array<string> = airGappedCodeBlocks().flatMap(
      (code: string): Array<string> => {
        return runnerImageTagsIn(code);
      },
    );

    expect(tags.length).toBeGreaterThanOrEqual(1);
    expect(Array.from(new Set(tags))).toEqual(["<version>"]);
  });
});
