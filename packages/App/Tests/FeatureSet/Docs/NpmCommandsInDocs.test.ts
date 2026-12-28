import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Each `npm run` command a page of the docs names is one package.json has: a
 * script that was renamed or removed leaves no page behind that still tells
 * readers to run it (#18755). Local Development went on naming two commands
 * for database migrations that were gone.
 *
 * A command is looked up in the package.json of the repository's root, where
 * the pages run them, or of the folder a `cd` of the same code block goes to.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");
const CONTENT_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Content",
);

const FENCE: RegExp = /^\s*```/;
const CHANGE_FOLDER: RegExp = /^\s*cd (packages\/[\w./-]+)\s*$/;
// `npm run backup`, `npm run --silent status-check`.
const NPM_RUN: RegExp = /npm run (?:--?[\w-]+ )*([a-z][\w:-]*)/g;

const scripts: Map<string, Set<string>> = new Map();

function scriptsOf(folder: string): Set<string> {
  let names: Set<string> | undefined = scripts.get(folder);

  if (!names) {
    const file: string = path.join(REPO_ROOT, folder, "package.json");
    names = new Set(
      Object.keys(
        (
          JSON.parse(fs.readFileSync(file, "utf8")) as {
            scripts: Record<string, string>;
          }
        ).scripts,
      ),
    );
    scripts.set(folder, names);
  }

  return names;
}

// The commands of some Markdown no package.json has, each with its line.
function missingCommands(markdown: string): Array<string> {
  const missing: Array<string> = [];
  let folder: string = "";

  markdown.split("\n").forEach((line: string, index: number) => {
    if (FENCE.test(line)) {
      folder = "";
      return;
    }

    folder = CHANGE_FOLDER.exec(line)?.[1] || folder;

    for (const match of line.matchAll(NPM_RUN)) {
      if (!scriptsOf(folder).has(match[1]!)) {
        missing.push(`${index + 1}: npm run ${match[1]}`);
      }
    }
  });

  return missing;
}

describe("the npm commands the docs name", () => {
  it("finds a command no package.json has, also after a flag and in a package's folder", () => {
    expect(
      missingCommands(
        [
          "Run `npm run dev`, then `npm run generate-postgres-migration`.",
          "```bash",
          "npm run --silent doctor",
          "npm run --silent doctors",
          "cd packages/App",
          "npm run compile",
          "```",
          "Run `npm run compile`.",
        ].join("\n"),
      ),
    ).toEqual([
      "1: npm run generate-postgres-migration",
      "4: npm run doctors",
      "8: npm run compile",
    ]);
  });

  it.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s: every one is a script of package.json",
    (language: string) => {
      const folder: string = path.join(CONTENT_DIR, language);
      const missing: Array<string> = (
        fs.readdirSync(folder, {
          recursive: true,
          encoding: "utf8",
        }) as Array<string>
      )
        .filter((file: string): boolean => {
          return file.endsWith(".md");
        })
        .flatMap((file: string): Array<string> => {
          return missingCommands(
            fs.readFileSync(path.join(folder, file), "utf8"),
          ).map((command: string): string => {
            return `${file}:${command}`;
          });
        });

      expect(missing).toEqual([]);
    },
  );
});
