import DocsNav, { NavGroup, NavLink } from "../../../FeatureSet/Docs/Utils/Nav";
import {
  DocsHeading,
  DOCS_LANGUAGES,
  hasPage,
  readPage,
  scanMarkdown,
} from "./DocsContentSupport";
import { tables } from "./DocsPageShape";
import { InstallationHealthFindingId } from "Common/Types/InstallationHealth/InstallationHealth";
import { SERVER_SETUP_GUIDES } from "Common/Types/ServerSetup/ServerSetupChecklist";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * The Disaster Recovery page (docs/installation/disaster-recovery, #12906):
 * what losing each volume costs, how much each way of backing up can lose,
 * and how to rehearse a restore. Held here to the volumes Docker Compose and
 * the chart keep, to the Admin Health findings it names, and to the pages
 * that send people to it: the upgrade guide's rule to check that a backup
 * restores, the Server Setup checklist's Backups guides and both production
 * checklists.
 */

const REPO_DIR: string = path.resolve(__dirname, "../../../../..");
const PAGE: string = "installation/disaster-recovery";
const PAGE_URL: string = `/docs/${PAGE}`;
const REHEARSAL_URL: string = `${PAGE_URL}#rehearse-a-restore`;

// A StatefulSet's volume claim template named data: its claims are data-<name>-<n>.
const CLAIM_NAMED_DATA: RegExp =
  /volumeClaimTemplates:\n\s+- metadata:\n\s+name: data\n/;

const english: () => string = (): string => {
  return readPage("en", PAGE);
};

// The lines of a page's section: from its heading to the next heading of its level or above.
const sectionOf: (markdown: string, slug: string) => string = (
  markdown: string,
  slug: string,
): string => {
  const headings: Array<DocsHeading> = scanMarkdown(markdown).headings;
  const index: number = headings.findIndex((heading: DocsHeading) => {
    return heading.slug === slug;
  });

  if (index === -1) {
    throw new Error(`No heading #${slug} on the page`);
  }

  const heading: DocsHeading = headings[index]!;
  const next: DocsHeading | undefined = headings
    .slice(index + 1)
    .find((other: DocsHeading) => {
      return other.level <= heading.level;
    });

  return markdown
    .split("\n")
    .slice(heading.line - 1, next ? next.line - 1 : undefined)
    .join("\n");
};

// The first cell of each row of the section's first table, the header left out.
const firstCells: (section: string) => Array<string> = (
  section: string,
): Array<string> => {
  const table: Array<Array<string>> | undefined = tables(section)[0];

  if (!table) {
    throw new Error("No table in the section");
  }

  return table.slice(1).map((row: Array<string>) => {
    return row[0]!;
  });
};

// The named volumes docker-compose.base.yml declares at its top level.
const composeVolumes: () => Array<string> = (): Array<string> => {
  const lines: Array<string> = fs
    .readFileSync(path.join(REPO_DIR, "docker-compose.base.yml"), "utf8")
    .split("\n");
  const start: number = lines.indexOf("volumes:");
  const volumes: Array<string> = [];

  for (const line of lines.slice(start + 1)) {
    /*
     * A comment between two volumes, such as the one on postgres-17 (#12893),
     * is no volume and does not end the list.
     */
    if (line.startsWith("  #")) {
      continue;
    }

    const match: RegExpMatchArray | null = line.match(
      /^ {2}([a-z0-9_-]+):\s*$/,
    );

    if (!match) {
      break;
    }

    volumes.push(match[1]!);
  }

  return volumes;
};

describe("The Disaster Recovery page", () => {
  it("is in the nav's Installation group, and every language has it", () => {
    const group: NavGroup | undefined = DocsNav.find((candidate: NavGroup) => {
      return candidate.title === "Installation";
    });
    const link: NavLink | undefined = group?.links.find(
      (candidate: NavLink) => {
        return candidate.url === PAGE_URL;
      },
    );

    expect(link?.title).toBe("Disaster Recovery");
    expect(english().split("\n")[0]).toBe("# Disaster Recovery");

    for (const language of DOCS_LANGUAGES) {
      expect({ language, has: hasPage(language, PAGE) }).toEqual({
        language,
        has: true,
      });
    }
  });

  it("has a row for every volume Docker Compose keeps", () => {
    const volumes: Array<string> = composeVolumes();

    expect(volumes).toEqual(
      expect.arrayContaining(["postgres", "clickhouse", "valkey"]),
    );
    expect(
      firstCells(sectionOf(english(), "volumes-on-docker-compose")).sort(),
    ).toEqual(
      volumes
        .map((volume: string) => {
          return `\`oneuptime_${volume}\``;
        })
        .sort(),
    );
  });

  it("has a row for the claims of each datastore the chart runs", () => {
    const rows: Array<string> = firstCells(
      sectionOf(english(), "volumes-on-kubernetes"),
    );

    for (const claim of [
      "data-<release>-postgresql-0",
      "data-<release>-clickhouse-shard0-0",
      "data-<release>-valkey-queue-0",
      "data-<release>-valkey-0",
      "<release>-postgresql-cnpg-1",
      "data-volume-template-chi-",
      "data-<release>-clickhouse-keeper-0",
    ]) {
      expect({
        claim,
        listed: rows.some((row: string) => {
          return row.includes(claim);
        }),
      }).toEqual({ claim, listed: true });
    }

    // The StatefulSets that make the chart's own claims name each "data".
    for (const template of [
      "postgresql-statefulset.yaml",
      "clickhouse-statefulset.yaml",
      "valkey-statefulset.yaml",
      "clickhouse-keeper.yaml",
    ]) {
      const text: string = fs.readFileSync(
        path.join(REPO_DIR, "HelmChart/Public/oneuptime/templates", template),
        "utf8",
      );

      expect({
        template,
        claim: CLAIM_NAMED_DATA.test(text),
      }).toEqual({ template, claim: true });
    }
  });

  it("names, beside each finding, an Admin Health finding id that exists", () => {
    const ids: Set<string> = new Set<string>(
      Object.values(InstallationHealthFindingId),
    );
    const named: Array<string> = [
      ...english().matchAll(/\*\*[^*]+\*\* \(`([a-z0-9-]+)`\)/g),
    ].map((match: RegExpMatchArray) => {
      return match[1]!;
    });

    expect(named).toEqual(
      expect.arrayContaining([
        "postgres",
        "clickhouse",
        "valkey",
        "queue-valkey",
        "valkey-persistence-failed",
        "clickhouse-disk",
        "encryption-secret-mismatch",
      ]),
    );

    for (const id of named) {
      expect({ id, exists: ids.has(id) }).toEqual({ id, exists: true });
    }
  });

  it("gives the recovery point and a recovery time of each way to back up", () => {
    const rows: Array<Array<string>> = tables(
      sectionOf(english(), "how-much-a-backup-can-lose"),
    )[0]!.slice(1);

    for (const method of [
      "`npm run backup`",
      "Enterprise Edition",
      "CloudNativePG",
      "cloud's snapshots",
    ]) {
      const row: Array<string> | undefined = rows.find(
        (candidate: Array<string>) => {
          return candidate[0]!.includes(method);
        },
      );

      expect({ method, cells: row?.length }).toEqual({ method, cells: 3 });
      expect(row![1]).toMatch(/^(Up to|Everything since)/);
      expect(row![2]!.length).toBeGreaterThan(0);
    }

    // Every night at BACKUP_AT, as config.example.env ships it.
    expect(
      fs.readFileSync(path.join(REPO_DIR, "config.example.env"), "utf8"),
    ).toMatch(/^BACKUP_AT=03:00$/m);
  });

  it("says plainly that there is no point-in-time recovery, and what it would take", () => {
    const section: string = sectionOf(english(), "no-point-in-time-recovery");

    expect(section).toContain(
      "No edition of OneUptime has point-in-time recovery.",
    );

    for (const way of ["pgBackRest", "WAL-G", "Barman Cloud plugin"]) {
      expect(section).toContain(way);
    }
  });

  it("is where the upgrade guide's rule to check the restore leads, in every language", () => {
    for (const language of DOCS_LANGUAGES) {
      const rule: string | undefined = readPage(
        language,
        "installation/upgrading",
      )
        .split("\n")
        .filter((line: string) => {
          return line.startsWith("- **");
        })[2];

      expect({ language, linked: rule?.includes(`](${PAGE_URL}#`) }).toEqual({
        language,
        linked: true,
      });
    }

    expect(readPage("en", "installation/upgrading")).toContain(
      `[check that you can restore the backup](${REHEARSAL_URL})`,
    );
    expect(english()).toContain("\n## Rehearse a restore\n");
  });

  it("is linked from the Server Setup checklist's Backups guides, and from both production checklists", () => {
    for (const guide of [
      SERVER_SETUP_GUIDES.backups,
      SERVER_SETUP_GUIDES.backupsOnKubernetes,
    ]) {
      const parts: Array<string> = guide.split("#");
      const page: string = parts[0]!.replace(/^\/docs\//, "");
      const anchor: string = parts[1]!;

      expect({
        guide,
        linked: sectionOf(readPage("en", page), anchor).includes(
          `](${PAGE_URL}`,
        ),
      }).toEqual({ guide, linked: true });

      for (const language of DOCS_LANGUAGES) {
        expect({
          language,
          page,
          linked: readPage(language, page).includes(`](${PAGE_URL}`),
        }).toEqual({ language, page, linked: true });
      }
    }

    // Docker Compose's production checklist: the Backups row.
    const backupsRow: string | undefined = sectionOf(
      readPage("en", "installation/docker-compose"),
      "production-checklist",
    )
      .split("\n")
      .find((line: string) => {
        return line.startsWith("| **Backups** |");
      });

    expect(backupsRow).toContain(`](${REHEARSAL_URL})`);

    // The Helm chart's: Back up your data.
    const chartChecklist: string = fs.readFileSync(
      path.join(
        REPO_DIR,
        "HelmChart/Public/oneuptime/docs/production-checklist.md",
      ),
      "utf8",
    );

    expect(
      chartChecklist.split("\n### Back up your data\n")[1]!.split("\n### ")[0]!,
    ).toContain(`https://oneuptime.com${REHEARSAL_URL}`);
  });
});
