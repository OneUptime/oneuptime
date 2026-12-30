import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import DatastoreVersionHealthUtil, {
  DATASTORE_VERSIONS_GUIDE,
  DATASTORE_VERSION_TITLE,
  DATASTORE_VERSION_WORDS,
  DatastoreVersionReading,
  DatastoreVersionVerdict,
  InstallationHealthDatastoreVersions,
} from "../../../Types/InstallationHealth/DatastoreVersionHealth";
import { Datastore } from "../../../Types/Datastore/SupportedVersions";
import { slugifyMarkdownHeading } from "../../../Utils/MarkdownSlugify";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { getTemplatePlaceholders } from "../../../Types/Translator";
import { describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE DATASTORE VERSIONS, AS ONEUPTIME HEALTH SAYS THEM (#12893).
 *
 * Each datastore's version, as it says it, against the versions OneUptime
 * runs on: older than the oldest is something to fix, naming both; from
 * six months before its end of life, worth a look, with the day and the
 * version to move to; newer than the newest tested, worth knowing. A Redis
 * in Valkey's place, which says no Valkey version, is said nothing of.
 */

// A Markdown heading's marks: "## ".
const MARKDOWN_HEADING: RegExp = /^#{1,6} /;

// As PostgreSQL 15, ClickHouse and Valkey of Docker Compose say them.
const COMPOSE: Omit<InstallationHealthDatastoreVersions, "readOn"> = {
  postgres: "15.10 (Debian 15.10-1.pgdg120+1)",
  clickhouse: "26.8.80.15",
  valkey: "9.1.0",
};

function versions(
  readOn: string,
  overrides: Partial<InstallationHealthDatastoreVersions> = {},
): InstallationHealthDatastoreVersions {
  return { ...COMPOSE, readOn: readOn, ...overrides };
}

function facts(
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [{ name: "WorkerCritical", waiting: 0, workers: 2, overdue: 0 }],
    version: {
      current: "18.4.0",
      latest: "18.4.0",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    ...overrides,
  };
}

function findingsOn(
  datastoreVersions: InstallationHealthDatastoreVersions | null | undefined,
  installKind?: ServerInstallKind,
): Array<InstallationHealthFinding> {
  return InstallationHealthUtil.evaluate(
    facts({ datastoreVersions, installKind }),
  );
}

describe("PostgreSQL 15's end of life (11 November 2027)", () => {
  test("until 10 May 2027, nothing is said", () => {
    expect(findingsOn(versions("2027-05-10"))).toEqual([]);
    expect(findingsOn(versions("2026-12-04"))).toEqual([]);
  });

  test("from 11 May 2027, a warning that names PostgreSQL 15 and its end-of-life date", () => {
    const findings: Array<InstallationHealthFinding> = findingsOn(
      versions("2027-05-11"),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: `${InstallationHealthFindingId.DatastoreVersionEndOfLife}-postgresql`,
      level: InstallationHealthLevel.Warn,
      title: "Datastore version",
      words: DATASTORE_VERSION_WORDS.endOfLife.words,
      values: {
        datastore: "PostgreSQL",
        version: "15",
        date: "2027-11-11",
        recommended: "17",
      },
      guidePath: DATASTORE_VERSIONS_GUIDE,
      sentence:
        "PostgreSQL 15 reaches end of life on 2027-11-11, after which it gets no fixes, security fixes included. 17 is the version to move to.",
    });
  });

  test("on and after the day, it says the end of life came, and goes on warning", () => {
    for (const day of ["2027-11-11", "2028-06-01"]) {
      const findings: Array<InstallationHealthFinding> = findingsOn(
        versions(day),
      );

      expect(findings).toHaveLength(1);
      expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
      expect(findings[0]!.words).toBe(
        DATASTORE_VERSION_WORDS.endOfLife.wordsAfter,
      );
      expect(findings[0]!.sentence).toBe(
        "PostgreSQL 15 reached end of life on 2027-11-11, and gets no fixes, security fixes included. 17 is the version to move to.",
      );
    }
  });

  test("the fix is the way to move on this install: npm run upgrade-postgres on Docker Compose, CloudNativePG on Kubernetes, both when it cannot tell", () => {
    const fixOn: (installKind?: ServerInstallKind) => string | null = (
      installKind?: ServerInstallKind,
    ): string | null => {
      return findingsOn(versions("2027-06-01"), installKind)[0]!.fixSentence;
    };

    expect(fixOn(ServerInstallKind.DockerCompose)).toBe(
      "Back up, then run npm run upgrade-postgres, or upgrade a database of your own as its provider describes.",
    );
    expect(fixOn(ServerInstallKind.Kubernetes)).toBe(
      "Move the chart's PostgreSQL to CloudNativePG with postgresOperator.cnpg.migrateFrom: standalone, or upgrade a database of your own as its provider describes.",
    );

    for (const unknown of [ServerInstallKind.Unknown, undefined]) {
      expect(fixOn(unknown)).toBe(
        "Back up, then run npm run upgrade-postgres on Docker Compose, move the chart's PostgreSQL to CloudNativePG with postgresOperator.cnpg.migrateFrom: standalone on Kubernetes, or upgrade a database of your own as its provider describes.",
      );
    }
  });

  test("PostgreSQL 17, which a new install runs, is far from its end of life", () => {
    expect(findingsOn(versions("2027-06-01", { postgres: "17.2" }))).toEqual(
      [],
    );
  });
});

/*
 * ClickHouse fixes 26.7 no longer (#22080). OneUptime runs on it, so somebody
 * who runs a ClickHouse of their own may still have it, with nothing else to
 * tell them.
 */
describe("ClickHouse 26.7, which gets no fixes since 24 October 2026", () => {
  test("is worth a warning on every install, with 26.8 to move to", () => {
    for (const installKind of [
      ServerInstallKind.DockerCompose,
      ServerInstallKind.Kubernetes,
      undefined,
    ]) {
      const findings: Array<InstallationHealthFinding> = findingsOn(
        versions("2026-12-29", { clickhouse: "26.7.38.18" }),
        installKind,
      );

      expect(findings).toHaveLength(1);
      expect(findings[0]).toMatchObject({
        id: `${InstallationHealthFindingId.DatastoreVersionEndOfLife}-clickhouse`,
        level: InstallationHealthLevel.Warn,
        sentence:
          "ClickHouse 26.7 reached end of life on 2026-10-24, and gets no fixes, security fixes included. 26.8 is the version to move to.",
        // Not PostgreSQL's ways to move.
        fixSentence:
          "Back up, then move ClickHouse as the upgrade guide describes.",
        guidePath: DATASTORE_VERSIONS_GUIDE,
      });
    }
  });

  test("while 26.8, which a new install runs, is said nothing of", () => {
    expect(
      findingsOn(versions("2026-12-29", { clickhouse: "26.8.80.15" })),
    ).toEqual([]);
  });
});

describe("a version older than OneUptime runs on", () => {
  test("is something to fix, naming the version and the oldest one", () => {
    const findings: Array<InstallationHealthFinding> = findingsOn(
      versions("2026-12-04", { postgres: "14.15" }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      id: `${InstallationHealthFindingId.DatastoreVersionUnsupported}-postgresql`,
      level: InstallationHealthLevel.Fix,
      sentence:
        "PostgreSQL 14 is older than 15, the oldest version OneUptime runs on. 17 is the version to move to.",
      fixSentence:
        "Back up, then move PostgreSQL as the upgrade guide describes.",
      guidePath: DATASTORE_VERSIONS_GUIDE,
    });
  });

  test("ClickHouse and Valkey too, each a finding of its own", () => {
    const findings: Array<InstallationHealthFinding> = findingsOn(
      versions("2026-12-04", { clickhouse: "25.7.4.11", valkey: "7.0.15" }),
    );

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.sentence;
      }),
    ).toEqual([
      "ClickHouse 25.7 is older than 26.7, the oldest version OneUptime runs on. 26.8 is the version to move to.",
      "Valkey 7.0 is older than 7.2, the oldest version OneUptime runs on. 9.1 is the version to move to.",
    ]);
    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([
      `${InstallationHealthFindingId.DatastoreVersionUnsupported}-clickhouse`,
      `${InstallationHealthFindingId.DatastoreVersionUnsupported}-valkey`,
    ]);
  });
});

describe("a version newer than OneUptime is tested on", () => {
  test("is worth knowing, nothing to fix, and listed last", () => {
    const findings: Array<InstallationHealthFinding> = findingsOn(
      versions("2026-12-04", { postgres: "18.1", valkey: "9.2.0" }),
    );

    expect(
      findings.map((finding: InstallationHealthFinding): string => {
        return `${finding.level} ${finding.sentence}`;
      }),
    ).toEqual([
      "info PostgreSQL 18 is newer than 17, the newest version OneUptime is tested on.",
      "info Valkey 9.2 is newer than 9.1, the newest version OneUptime is tested on.",
    ]);
    expect(findings[0]!.fixSentence).toBe(
      "Nothing to do while OneUptime works as it should. If something fails, run PostgreSQL 17.",
    );
    expect(
      findings.some((finding: InstallationHealthFinding): boolean => {
        return InstallationHealthUtil.needsAttention(finding);
      }),
    ).toBe(false);
  });
});

describe("what is said nothing of", () => {
  test("a Redis in Valkey's place, a datastore that said no version, or none read", () => {
    expect(
      findingsOn(versions("2026-12-04", { valkey: null, clickhouse: null })),
    ).toEqual([]);
    expect(
      findingsOn(versions("2026-12-04", { postgres: "PostgreSQL" })),
    ).toEqual([]);
    expect(findingsOn(null)).toEqual([]);
    expect(findingsOn(undefined)).toEqual([]);
  });

  test("an end of life is counted from the day the versions were read, and not without one", () => {
    expect(
      DatastoreVersionHealthUtil.read(Datastore.PostgreSQL, "15.10", ""),
    ).toBeNull();
    expect(
      DatastoreVersionHealthUtil.read(
        Datastore.PostgreSQL,
        "15.10",
        "2027-05-11T08:00:00.000Z",
      ),
    ).toMatchObject({
      verdict: DatastoreVersionVerdict.EndOfLife,
      endOfLife: "2027-11-11",
      isPastEndOfLife: false,
    });
  });
});

describe("a datastore's end of life other than PostgreSQL's", () => {
  test("is fixed as the upgrade guide says, never with PostgreSQL's commands", () => {
    const reading: DatastoreVersionReading = {
      name: Datastore.Valkey,
      verdict: DatastoreVersionVerdict.EndOfLife,
      version: "8.0",
      minimum: "7.2",
      newestTested: "9.1",
      recommended: "9.1",
      endOfLife: "2027-01-01",
      isPastEndOfLife: false,
    };

    jest
      .spyOn(DatastoreVersionHealthUtil, "getReadings")
      .mockReturnValue([reading]);

    try {
      const findings: Array<InstallationHealthFinding> = findingsOn(
        versions("2026-12-04"),
        ServerInstallKind.DockerCompose,
      );

      expect(findings[0]!.fixSentence).toBe(
        "Back up, then move Valkey as the upgrade guide describes.",
      );
    } finally {
      jest.restoreAllMocks();
    }
  });
});

describe("the answer", () => {
  test("carries the findings to the terminals and the Admin Dashboard as they were made", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({
        datastoreVersions: versions("2027-06-01", { valkey: "9.2.0" }),
        installKind: ServerInstallKind.DockerCompose,
      }),
      addressProof: null,
      checkedAt: "2027-06-01T08:00:00.000Z",
    });
    const read: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer)));

    expect(read!.findings).toEqual(answer.findings);
    expect(
      read!.findings.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([
      `${InstallationHealthFindingId.DatastoreVersionEndOfLife}-postgresql`,
      `${InstallationHealthFindingId.DatastoreVersionUntested}-valkey`,
    ]);
  });
});

describe("the words", () => {
  const ALL: Array<string> = [
    DATASTORE_VERSION_TITLE,
    ...Object.values(DATASTORE_VERSION_WORDS).flatMap(
      (words: Record<string, string>): Array<string> => {
        return Object.values(words);
      },
    ),
  ];

  test("the catalogue's entries are DatastoreVersionHealth's", () => {
    for (const id of [
      InstallationHealthFindingId.DatastoreVersionUnsupported,
      InstallationHealthFindingId.DatastoreVersionEndOfLife,
      InstallationHealthFindingId.DatastoreVersionUntested,
    ]) {
      const entry: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[id];

      expect(entry.title).toBe(DATASTORE_VERSION_TITLE);
      expect(ALL).toContain(entry.words);
      expect(ALL).toContain(entry.fix);
    }
  });

  test("each fills from the values a finding has", () => {
    const values: Array<string> = Object.keys(
      DatastoreVersionHealthUtil.getValues({
        name: Datastore.PostgreSQL,
        verdict: DatastoreVersionVerdict.EndOfLife,
        version: "15",
        minimum: "15",
        newestTested: "17",
        recommended: "17",
        endOfLife: "2027-11-11",
        isPastEndOfLife: false,
      }),
    );

    for (const words of ALL) {
      for (const placeholder of getTemplatePlaceholders(words)) {
        expect({
          words,
          placeholder,
          known: values.includes(placeholder),
        }).toEqual({
          words,
          placeholder,
          known: true,
        });
      }
    }
  });

  test("every Admin Dashboard language has each, with its placeholders", () => {
    const locales: string = path.resolve(
      __dirname,
      "../../../../App/FeatureSet/AdminDashboard/src/Locales",
    );

    for (const file of fs.readdirSync(locales)) {
      const locale: Record<string, unknown> = JSON.parse(
        fs.readFileSync(path.join(locales, file), "utf8"),
      );

      for (const words of ALL) {
        expect({ file, words, has: typeof locale[words] }).toEqual({
          file,
          words,
          has: "string",
        });
        expect(getTemplatePlaceholders(String(locale[words])).sort()).toEqual(
          getTemplatePlaceholders(words).sort(),
        );
      }
    }
  });

  test("the guide is the upgrade guide's Supported versions", () => {
    const [page, anchor] = DATASTORE_VERSIONS_GUIDE.replace("/docs/", "").split(
      "#",
    ) as [string, string];
    const markdown: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../App/FeatureSet/Docs/Content/en",
        `${page}.md`,
      ),
      "utf8",
    );

    expect(
      markdown
        .split("\n")
        .filter((line: string): boolean => {
          return MARKDOWN_HEADING.test(line);
        })
        .map((line: string): string => {
          return slugifyMarkdownHeading(line.replace(MARKDOWN_HEADING, ""));
        }),
    ).toContain(anchor);
  });
});
