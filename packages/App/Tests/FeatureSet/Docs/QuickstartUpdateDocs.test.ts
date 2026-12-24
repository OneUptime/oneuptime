import {
  flattened,
  listItems,
  sectionAtEnglishPlace,
  upgradingPage,
} from "./UpgradingDocsNotes";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { slugifyMarkdownHeading } from "Common/Utils/MarkdownSlugify";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * What the docs say of the quickstart's Valkey (#18705): the quickstart runs
 * none since 18.8.0, its app takes over what the Valkey of an older release
 * still holds, and the container of that Valkey is removed by hand. Whoever
 * wants a Valkey names the profile and the host.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");
const REMOVES_OLD_VALKEY: string =
  "docker compose -f compose.quickstart.yml rm --stop --force valkey";

function dockerComposePage(language: string): string {
  return fs.readFileSync(
    path.join(
      REPO_ROOT,
      "packages/App/FeatureSet/Docs/Content",
      language,
      "installation/docker-compose.md",
    ),
    "utf8",
  );
}

// "Update the quickstart", by the command that only this section has.
function updateSection(language: string): { heading: string; text: string } {
  const sections: Array<string> = dockerComposePage(language)
    .split(/^### /m)
    .slice(1)
    .filter((section: string): boolean => {
      return section.includes(REMOVES_OLD_VALKEY);
    });

  expect(sections).toHaveLength(1);

  return { heading: sections[0]!.split("\n")[0]!, text: sections[0]! };
}

describe("the quickstart's Valkey in the docs", () => {
  it("runs only with the profile that the docs name", () => {
    const compose: string = fs.readFileSync(
      path.join(REPO_ROOT, "compose.quickstart.yml"),
      "utf8",
    );
    const service: string =
      compose.split(/^ {2}(?=[a-z-]+:$)/m).find((part: string): boolean => {
        return part.startsWith("valkey:\n") && part.includes("image:");
      }) || "";

    expect(service).toContain("    profiles:\n      - ha\n");
  });

  it.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s: the update says how the old Valkey is removed and how one is run",
    (language: string) => {
      const { text } = updateSection(language);

      expect(text).toContain(
        "docker compose -f compose.quickstart.yml up -d\n",
      );

      for (const said of [
        "`COMPOSE_PROFILES=ha`",
        "`COMPOSE_PROFILES=clamav,ha`",
        "`VALKEY_HOST=valkey`",
        "`VALKEY_APPEND_ONLY=yes`",
      ]) {
        expect({ said, isThere: text.includes(said) }).toEqual({
          said,
          isThere: true,
        });
      }
    },
  );

  it("the upgrade guide says where the jobs are now, and who removes the container", () => {
    const guide: string = flattened(upgradingPage("en"));

    expect(guide).toContain(
      "(BullMQ); OneUptime now keeps them in PostgreSQL.",
    );
    expect(guide).toContain(
      "On the standalone quickstart, you remove it yourself: see [Update the quickstart](/docs/installation/docker-compose#update-the-quickstart).",
    );
  });

  // Each language in its own words, by the name that its section has.
  it.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s: the upgrade guide leads to that section",
    (language: string) => {
      const heading: string = updateSection(language).heading;
      const notes: Array<string> = listItems(
        sectionAtEnglishPlace(language, "Other changes in 18"),
      ).filter((item: string): boolean => {
        return item.includes("BullMQ");
      });

      expect(notes).toHaveLength(1);

      for (const said of [
        "PostgreSQL",
        "`VALKEY_HOST`",
        "`npm start`",
        `[${heading}](/docs/installation/docker-compose#${slugifyMarkdownHeading(heading)})`,
      ]) {
        expect({ said, isThere: notes[0]!.includes(said) }).toEqual({
          said,
          isThere: true,
        });
      }
    },
  );

  it.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s: the workers of the scale overlay run the background jobs",
    (language: string) => {
      const row: string =
        dockerComposePage(language)
          .split("\n")
          .find((line: string): boolean => {
            return line.startsWith("| `worker` |");
          }) || "";

      expect(row).toContain("`WORKER_REPLICAS`");
      expect(row).not.toContain("BullMQ");
    },
  );
});
