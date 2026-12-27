import fs from "fs";
import path from "path";
import { describe, expect, test } from "@jest/globals";
import {
  emailTemplateProblems,
  pageLoadProblems,
} from "../Helpers/MarkupReferences";

/*
 * WHAT THE SERVER DRAWS LOADS NOTHING FROM ANOTHER HOST.
 *
 * On a network without the internet a page that asks another host for a script
 * waits until the connection times out (#2570), and an email that asks one for
 * a picture shows a broken one. Everywhere else a third party is told who
 * opened what, and when (#5124). The templates are looked for, not listed, so
 * one added later is read too.
 */

const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../..");
const TEMPLATE: RegExp = /\.(?:html|hbs|ejs)$/;
const NOT_DRAWN_FROM: ReadonlySet<string> = new Set([
  "tests",
  "fixtures",
  "target",
  "node_modules",
]);

// The website and its blog, which no installation serves.
const WEBSITE: string = "rust/crates/ou-home/";

const EMAILS: string = "rust/crates/ou-notifications/templates/";

/*
 * What an email may link to beside the installation itself. A link is followed
 * by a person, and loads nothing before that.
 */
const LINKED_HOSTS: ReadonlyArray<string> = ["oneuptime.com"];

function templatesUnder(directory: string): Array<string> {
  const absolute: string = path.join(REPOSITORY_ROOT, directory);

  if (!fs.existsSync(absolute)) {
    return [];
  }

  return fs
    .readdirSync(absolute, { withFileTypes: true })
    .flatMap((entry: fs.Dirent): Array<string> => {
      const relative: string = `${directory}/${entry.name}`;

      if (entry.isDirectory()) {
        return NOT_DRAWN_FROM.has(entry.name) ? [] : templatesUnder(relative);
      }

      return TEMPLATE.test(entry.name) ? [relative] : [];
    });
}

const TEMPLATES: ReadonlyArray<string> = [
  "rust/crates",
  "ee/Rust",
  "packages/Common/Views",
  "packages/App/FeatureSet/StatusPage/views",
].flatMap(templatesUnder);

function problemsOf(
  isRead: (file: string) => boolean,
  find: (source: string) => Array<string>,
): Array<string> {
  const files: Array<string> = TEMPLATES.filter(isRead);

  expect(files.length).toBeGreaterThan(20);

  return files.flatMap((file: string): Array<string> => {
    const source: string = fs.readFileSync(
      path.join(REPOSITORY_ROOT, file),
      "utf8",
    );

    return find(source).map((problem: string): string => {
      return `${file}: ${problem}`;
    });
  });
}

describe("what the server draws loads nothing from another host", () => {
  test("a page of an installation", () => {
    expect(
      problemsOf(
        (file: string): boolean => {
          return !file.startsWith(WEBSITE) && !file.startsWith(EMAILS);
        },
        (source: string): Array<string> => {
          return pageLoadProblems(source, []);
        },
      ),
    ).toEqual([]);
  });

  test("an email", () => {
    expect(
      problemsOf(
        (file: string): boolean => {
          return file.startsWith(EMAILS);
        },
        (source: string): Array<string> => {
          return emailTemplateProblems(source, LINKED_HOSTS);
        },
      ),
    ).toEqual([]);
  });
});
