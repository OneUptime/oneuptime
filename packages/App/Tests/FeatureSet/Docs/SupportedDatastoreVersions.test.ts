import { readPage } from "./DocsContentSupport";
import { slugifyMarkdownHeading } from "Common/Server/Types/MarkdownSlugify";
import SupportedVersionsUtil, {
  Datastore,
  DatastoreSupport,
  END_OF_LIFE_WARNING_MONTHS,
  SUPPORTED_DATASTORE_VERSIONS,
} from "Common/Types/Datastore/SupportedVersions";
import { DATASTORE_VERSIONS_GUIDE } from "Common/Types/InstallationHealth/DatastoreVersionHealth";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";

/*
 * THE DATASTORE VERSIONS ONEUPTIME RUNS ON, AND WHAT IT SHIPS (#12893).
 *
 * OneUptime Health holds each datastore to SUPPORTED_DATASTORE_VERSIONS
 * (Common/Types/Datastore/SupportedVersions). The images Docker Compose and
 * the chart run, config.example.env's PostgreSQL, npm run upgrade-postgres
 * and the upgrade guide's "Supported versions" are held to it here, so a
 * release that moves one moves the others.
 */

const REPO_DIR: string = path.resolve(__dirname, "../../../../..");
const CHART: string = "HelmChart/Public/oneuptime";

/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
const jsYaml: { load: (text: string) => unknown } = require(
  path.join(REPO_DIR, "packages", "Common", "node_modules", "js-yaml"),
);

// What npm run upgrade-postgres moves from and to, and to which volume.
const upgradePostgresScript: {
  DEFAULT_VERSION: string;
  DEFAULT_VOLUME: string;
  TARGET_VERSION: string;
  volumeFor: (version: string) => string;
} = require(path.join(REPO_DIR, "Scripts", "Install", "UpgradePostgres.js"));

// What config.env says, as npm start reads it.
const settingsScript: {
  readSettings: (contents: string) => Map<string, string>;
} = require(
  path.join(REPO_DIR, "Scripts", "Install", "ReplacePlaceholderSecrets.js"),
);

// What npm start sets for a new install (#12893).
const postgresDataScript: {
  postgresDataFindings: (options: Record<string, unknown>) => Array<{
    level: string;
    message: string;
  }>;
} = require(
  path.join(REPO_DIR, "Scripts", "Install", "PostgresDataVersion.js"),
);
/* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

function source(relativePath: string): string {
  return fs.readFileSync(path.join(REPO_DIR, relativePath), "utf8");
}

function yamlOf(relativePath: string): Record<string, unknown> {
  return jsYaml.load(source(relativePath)) as Record<string, unknown>;
}

function objectAt(
  data: Record<string, unknown>,
  ...keys: Array<string>
): Record<string, unknown> {
  let value: unknown = data;

  for (const key of keys) {
    value = (value as Record<string, unknown>)[key];
  }

  return value as Record<string, unknown>;
}

const support: (datastore: Datastore) => DatastoreSupport = (
  datastore: Datastore,
): DatastoreSupport => {
  return SupportedVersionsUtil.getSupport(datastore);
};

// An image's tag: "postgres:15" -> "15", "valkey/valkey:9.1-alpine" -> "9.1-alpine".
const tagOf: (image: string) => string = (image: string): string => {
  return image.slice(image.lastIndexOf(":") + 1);
};

// Whether OneUptime runs on a version, as the image's tag writes it.
const isSupported: (datastore: Datastore, tag: string) => boolean = (
  datastore: Datastore,
  tag: string,
): boolean => {
  const comparable: string | null = SupportedVersionsUtil.getComparable(
    datastore,
    tag,
  );

  return (
    comparable !== null &&
    SupportedVersionsUtil.compare(comparable, support(datastore).minimum) >=
      0 &&
    SupportedVersionsUtil.compare(
      comparable,
      support(datastore).newestTested,
    ) <= 0
  );
};

// A heading that ends the section: "## " to "#### ".
const SECTION_HEADING: RegExp = /^#{1,4} /;

// "2027-11-11" as the guide writes a day: "11 November 2027".
const MONTHS: Array<string> = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
];

const dayOf: (iso: string) => string = (iso: string): string => {
  const [year, month, day] = iso.split("-").map(Number) as [
    number,
    number,
    number,
  ];

  return `${day} ${MONTHS[month - 1]} ${year}`;
};

const compose: Record<string, unknown> = yamlOf("docker-compose.base.yml");
const values: Record<string, unknown> = yamlOf(`${CHART}/values.yaml`);
const services: Record<string, Record<string, unknown>> = compose[
  "services"
] as Record<string, Record<string, unknown>>;
const configExampleText: string = source("config.example.env");
const configExample: Map<string, string> =
  settingsScript.readSettings(configExampleText);

describe("what Docker Compose runs", () => {
  it("PostgreSQL: the oldest OneUptime runs on for an install without POSTGRES_VERSION, which config.example.env names in a comment only", () => {
    const postgres: DatastoreSupport = support(Datastore.PostgreSQL);

    // Under IMAGE_REGISTRY when config.env names one (#12978).
    expect(services["postgres"]!["image"]).toBe(
      `\${IMAGE_REGISTRY:+\${IMAGE_REGISTRY}/}postgres:\${POSTGRES_VERSION:-${upgradePostgresScript.DEFAULT_VERSION}}`,
    );
    expect(services["postgres"]!["volumes"]).toContain(
      `\${POSTGRES_VOLUME:-${upgradePostgresScript.DEFAULT_VOLUME}}:/var/lib/postgresql/data`,
    );
    expect(upgradePostgresScript.DEFAULT_VERSION).toBe(postgres.minimum);

    // npm run update adds what the template sets to config.env: every install's, not a new one's.
    expect(configExample.has("POSTGRES_VERSION")).toBe(false);
    expect(configExample.has("POSTGRES_VOLUME")).toBe(false);
    expect(configExampleText).toContain(
      `\n# POSTGRES_VERSION=${postgres.recommended}\n# POSTGRES_VOLUME=${upgradePostgresScript.DEFAULT_VOLUME}\n`,
    );
  });

  it("PostgreSQL: npm start gives a new install the version a new install runs, before PostgreSQL first starts", () => {
    /*
     * A config.env of its own, as npm start writes one: whole or not at
     * all, through a temporary file it renames (#13029).
     */
    const folder: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "postgres-new-install-"),
    );
    const configPath: string = path.join(folder, "config.env");

    fs.writeFileSync(configPath, "HOST=oneuptime.example.com\n");

    const findings: Array<{ level: string; message: string }> =
      postgresDataScript.postgresDataFindings({
        runCommand: (): { status: number; stdout: string; stderr: string } => {
          return {
            status: 1,
            stdout: "",
            stderr:
              "Error response from daemon: get oneuptime_postgres: no such volume",
          };
        },
        config: {
          services: {
            postgres: {
              image: `postgres:${upgradePostgresScript.DEFAULT_VERSION}`,
              volumes: [
                {
                  type: "volume",
                  source: "postgres",
                  target: "/var/lib/postgresql/data",
                },
              ],
            },
          },
          volumes: { postgres: { name: "oneuptime_postgres" } },
        },
        settings: new Map([["DATABASE_HOST", "postgres"]]),
        fileSystem: fs,
        configPath: configPath,
      });
    const written: string = fs.readFileSync(configPath, "utf8");

    fs.rmSync(folder, { recursive: true, force: true });

    expect(
      findings.map((finding: { level: string }): string => {
        return finding.level;
      }),
    ).toEqual(["ok"]);
    expect(settingsScript.readSettings(written).get("POSTGRES_VERSION")).toBe(
      support(Datastore.PostgreSQL).recommended,
    );
    expect(written).toContain("HOST=oneuptime.example.com\n");
  });

  it("npm run upgrade-postgres moves PostgreSQL to the version a new install runs, on a volume the compose file declares", () => {
    const postgres: DatastoreSupport = support(Datastore.PostgreSQL);

    expect(upgradePostgresScript.TARGET_VERSION).toBe(postgres.recommended);
    expect(Object.keys(compose["volumes"] as Record<string, unknown>)).toEqual(
      expect.arrayContaining([
        upgradePostgresScript.DEFAULT_VOLUME,
        upgradePostgresScript.volumeFor(postgres.recommended),
      ]),
    );
    expect(
      (
        JSON.parse(source("package.json")) as {
          scripts: Record<string, string>;
        }
      ).scripts["upgrade-postgres"],
    ).toBe("node ./Scripts/Install/UpgradePostgres.js && npm run start");
  });

  it("ClickHouse and Valkey: the version a new install runs", () => {
    for (const [datastore, service] of [
      [Datastore.ClickHouse, "clickhouse"],
      [Datastore.Valkey, "valkey"],
    ] as Array<[Datastore, string]>) {
      const tag: string = tagOf(String(services[service]!["image"]));

      expect({
        datastore,
        tag,
        supported: isSupported(datastore, tag),
      }).toEqual({ datastore, tag, supported: true });
      expect(SupportedVersionsUtil.getComparable(datastore, tag)).toBe(
        support(datastore).recommended,
      );
    }
  });
});

describe("what the chart runs", () => {
  it("its own PostgreSQL: a version OneUptime runs on, which an install's data was made by", () => {
    const tag: string = String(objectAt(values, "postgresql", "image")["tag"]);

    expect(isSupported(Datastore.PostgreSQL, tag)).toBe(true);
  });

  it("CloudNativePG's PostgreSQL, ClickHouse and Valkey: the versions a new install runs", () => {
    const cnpg: string = String(
      objectAt(values, "postgresOperator", "cnpg")["imageName"],
    );

    expect(
      SupportedVersionsUtil.getComparable(Datastore.PostgreSQL, tagOf(cnpg)),
    ).toBe(support(Datastore.PostgreSQL).recommended);
    expect(
      SupportedVersionsUtil.getComparable(
        Datastore.ClickHouse,
        String(objectAt(values, "clickhouse", "image")["tag"]),
      ),
    ).toBe(support(Datastore.ClickHouse).recommended);
    expect(
      SupportedVersionsUtil.getComparable(
        Datastore.Valkey,
        String(objectAt(values, "valkey", "image")["tag"]),
      ),
    ).toBe(support(Datastore.Valkey).recommended);
  });
});

describe("the upgrade guide's Supported versions", () => {
  const page: string = readPage("en", "installation/upgrading");
  const HEADING: string = "#### Supported versions";
  const section: string = ((): string => {
    const lines: Array<string> = page.split("\n");
    const start: number = lines.indexOf(HEADING);

    expect(start).toBeGreaterThan(-1);

    const end: number = lines.findIndex((line: string, index: number) => {
      return index > start && SECTION_HEADING.test(line);
    });

    return lines.slice(start, end).join("\n");
  })();

  it("is where OneUptime Health's datastore version findings link", () => {
    expect(DATASTORE_VERSIONS_GUIDE).toBe(
      `/docs/installation/upgrading#${slugifyMarkdownHeading(HEADING.slice(5))}`,
    );
  });

  it("lists each datastore's oldest, newest tested and new-install versions as OneUptime Health reads them", () => {
    for (const entry of SUPPORTED_DATASTORE_VERSIONS) {
      expect(section).toContain(
        `| ${entry.datastore} | ${entry.minimum} | ${entry.newestTested} | ${entry.recommended} |`,
      );
    }
  });

  it("gives PostgreSQL's ends of life from the oldest version to a new install's, and when the warning starts", () => {
    const postgres: DatastoreSupport = support(Datastore.PostgreSQL);
    const days: Array<string> = postgres.endOfLife
      .filter((entry: { version: string }): boolean => {
        return (
          SupportedVersionsUtil.compare(entry.version, postgres.minimum) >= 0 &&
          SupportedVersionsUtil.compare(entry.version, postgres.recommended) <=
            0
        );
      })
      .map((entry: { version: string; date: string }): string => {
        return dayOf(entry.date);
      });

    expect(days).toHaveLength(3);
    expect(section).toContain(
      `PostgreSQL ${postgres.minimum} reaches its end of life on ${days[0]}, 16 on ${days[1]} and ${postgres.recommended} on ${days[2]}`,
    );
    expect(END_OF_LIFE_WARNING_MONTHS).toBe(6);
    expect(section).toContain("From six months before a version's end of life");
  });

  it("names the way to move on each install", () => {
    expect(section).toContain("`npm run upgrade-postgres`");
    expect(section).toContain(
      "(/docs/installation/docker-compose#move-postgresql-to-a-newer-major-version)",
    );
    expect(section).toContain(
      "`postgresOperator.cnpg.migrateFrom: standalone`",
    );
    expect(
      objectAt(values, "postgresOperator", "cnpg")["migrateFrom"],
    ).toBeDefined();
  });
});

describe("the Docker Compose page's Move PostgreSQL to a newer major version", () => {
  const page: string = readPage("en", "installation/docker-compose");

  it("is a section of Update OneUptime, and names what npm run upgrade-postgres does", () => {
    const lines: Array<string> = page.split("\n");
    const start: number = lines.indexOf(
      "### Move PostgreSQL to a newer major version",
    );

    expect(start).toBeGreaterThan(-1);
    expect(
      lines
        .slice(0, start)
        .filter((line: string): boolean => {
          return line.startsWith("## ");
        })
        .pop(),
    ).toBe("## Update OneUptime");

    const postgres: DatastoreSupport = support(Datastore.PostgreSQL);
    const volume: string = upgradePostgresScript.volumeFor(
      postgres.recommended,
    );

    expect(page).toContain("npm run backup\nnpm run upgrade-postgres\n");
    expect(page).toContain(
      `\`POSTGRES_VERSION=${postgres.recommended}\` and \`POSTGRES_VOLUME=${volume}\``,
    );
    expect(page).toContain(`\`oneuptime_${volume}\``);
    expect(page).toContain(
      `which reaches its end of life on ${dayOf(SupportedVersionsUtil.getEndOfLife(Datastore.PostgreSQL, postgres.minimum)!)}`,
    );
  });
});
