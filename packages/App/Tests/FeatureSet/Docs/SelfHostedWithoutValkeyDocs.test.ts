import {
  flattened,
  headingAtEnglishPlace,
  sectionAtEnglishPlace,
} from "./UpgradingDocsNotes";
import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Since 18.8.0 a server on Docker Compose runs without a Valkey unless one is
 * asked for, and a server that starts waits for PostgreSQL alone (#17582,
 * #17777). The self-hosted pages say so in every docs language (#18763), as
 * Docker Compose does:
 *
 *   - Disaster Recovery has a row for each volume docker-compose.yml makes,
 *     and says what a crash costs without a Valkey in the words of Docker
 *     Compose;
 *   - Move OneUptime starts no Valkey;
 *   - the upgrade guide asks whoever relied on the default host name `redis`
 *     to name it.
 */

const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");
const CONTENT_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Content",
);

function repoFile(name: string): string {
  return fs.readFileSync(path.join(REPO_ROOT, name), "utf8");
}

function pageLines(language: string, name: string): Array<string> {
  return fs
    .readFileSync(path.join(CONTENT_DIR, language, `${name}.md`), "utf8")
    .split("\n");
}

// The volumes docker-compose.yml declares, such as `postgres`.
function composeVolumes(): Array<string> {
  const compose: string = repoFile("docker-compose.yml");
  const fromVolumes: string = compose.slice(compose.search(/^volumes:$/m));
  // Up to the next section, `networks`.
  const declared: string = fromVolumes.split(/\n(?=[a-z])/)[0]!;

  return Array.from(
    declared.matchAll(/^ {2}([a-z0-9-]+):/gm),
    (match: RegExpMatchArray): string => {
      return match[1]!;
    },
  );
}

describe("the self-hosted pages on a server without a Valkey", () => {
  it("reads the volumes of docker-compose.yml", () => {
    expect(composeVolumes()).toEqual(
      expect.arrayContaining(["postgres", "clickhouse", "valkey"]),
    );
  });

  it.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s: Disaster Recovery has a row for each volume, and what a crash costs without a Valkey",
    (language: string) => {
      const lines: Array<string> = pageLines(
        language,
        "installation/disaster-recovery",
      );

      for (const volume of composeVolumes()) {
        expect({
          volume,
          rows: lines.filter((line: string): boolean => {
            return line.startsWith(`| \`oneuptime_${volume}\` |`);
          }).length,
        }).toEqual({ volume, rows: 1 });
      }

      // The paragraph of Docker Compose: `app`'s own memory, PostgreSQL as it stops.
      const crash: Array<string> = pageLines(
        language,
        "installation/docker-compose",
      ).filter((line: string): boolean => {
        return (
          line.includes("Valkey") &&
          line.includes("`app`") &&
          line.includes("PostgreSQL") &&
          lines.includes(line)
        );
      });

      expect(crash).toHaveLength(1);
    },
  );

  it.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s: Move OneUptime starts the datastores without a Valkey",
    (language: string) => {
      const started: Array<string> = pageLines(
        language,
        "installation/move",
      ).filter((line: string): boolean => {
        return line.includes("docker compose up -d --wait");
      });

      expect(started.length).toBeGreaterThan(1);
      expect(started.join("\n")).not.toContain("valkey");
    },
  );

  it.each(SUPPORTED_DOCS_LANGUAGE_CODES)(
    "%s: the upgrade guide asks for the host name that was the default",
    (language: string) => {
      const note: string =
        sectionAtEnglishPlace(language, "What you need to do for 18")
          .split(/\n(?=\d+\. \*\*)/)
          .map(flattened)
          .find((item: string): boolean => {
            return item.startsWith("9. **");
          }) || "";

      for (const said of [
        "`docker run`",
        "`redis`",
        "`VALKEY_HOST=redis`",
        "`REDIS_HOST`",
      ]) {
        expect({ said, isThere: note.includes(said) }).toEqual({
          said,
          isThere: true,
        });
      }

      // The notes for 13, where the default was said to stay, point there.
      expect(
        sectionAtEnglishPlace(language, "Names that stayed Redis on purpose"),
      ).toContain(
        `(#${headingAtEnglishPlace(language, "What you need to do for 18").slug})`,
      );
    },
  );
});

describe("the checks of a Kubernetes install say the same", () => {
  it.each([
    "HelmChart/Public/diagnose.sh",
    "Scripts/Install/KubernetesDoctor.js",
    "rust/crates/ou-ops/src/doctor/kubernetes/findings.rs",
  ])("%s: a pod waits for PostgreSQL alone", (file: string) => {
    expect(repoFile(file)).toContain(
      "OneUptime's pods are not ready until PostgreSQL answers them as they start, and later while PostgreSQL cannot be reached. They do not wait for ClickHouse or Valkey: when one of those does not answer, the log and OneUptime Health name it.",
    );
  });
});
