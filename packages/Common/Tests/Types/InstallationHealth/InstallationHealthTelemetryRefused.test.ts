import { describe, expect, test } from "@jest/globals";
import path from "path";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthValkeySnapshot,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  TELEMETRY_REFUSED_LISTED_PROJECTS,
  TELEMETRY_REFUSED_PROJECTS_PATH,
  VALKEY_MEMORY_REFUSING_TELEMETRY_WORDS,
  getTelemetryRefusedProjectPath,
} from "../../../Types/InstallationHealth/TelemetryRefusals";
import TelemetryIngestRefusalsUtil, {
  TelemetryIngestRefusals,
  TelemetryIngestRefusalsSnapshot,
  TelemetryIngestWalRefusedProject,
} from "../../../Types/Telemetry/TelemetryIngestRefusals";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerSetupChecklist";
import { ONEUPTIME_HEALTH_GUIDES } from "../../../Types/InstallationHealth/InstallationHealthGuides";

/*
 * THE TELEMETRY ONEUPTIME REFUSES NOW, AS FINDINGS (#12764): every
 * project's while Valkey is too full, something to fix; and what this
 * release refuses for its buffer on disk. On the Health page's list of what
 * needs attention, in `npm run doctor` and in diagnose.sh, for as long as
 * the refusal lasts.
 */

const GIGABYTE: number = 1000 * 1000 * 1000;
const NOW: string = "2026-12-04T12:00:00.000Z";

const ACME: string = "863451e2-ca8c-4511-9e8b-322596eea195";
const BETA: string = "5d9cb7a4-1c3e-4b0f-9f6e-0d2a7c1b9e11";

// <repo>/packages/Common/Tests/Types/InstallationHealth -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

function requireScript<T>(relativePath: string): T {
  // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
  return require(path.join(REPOSITORY_ROOT, relativePath)) as T;
}

// A server with nothing else wrong.
const facts: (
  overrides?: Partial<InstallationHealthFacts>,
) => InstallationHealthFacts = (
  overrides: Partial<InstallationHealthFacts> = {},
): InstallationHealthFacts => {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "14.0.108",
      latest: "14.0.108",
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: null,
    ...overrides,
  };
};

// A Valkey this full of its 4 GB, as Health reads its INFO.
const valkeyAt: (percent: number) => InstallationHealthValkeySnapshot = (
  percent: number,
): InstallationHealthValkeySnapshot => {
  return {
    usedMemoryInBytes: (4 * GIGABYTE * percent) / 100,
    maxMemoryInBytes: 4 * GIGABYTE,
    maxMemoryPolicy: "noeviction",
  };
};

// What one process that takes telemetry wrote it refuses.
const snapshot: (
  overrides?: Partial<TelemetryIngestRefusalsSnapshot>,
) => TelemetryIngestRefusalsSnapshot = (
  overrides: Partial<TelemetryIngestRefusalsSnapshot> = {},
): TelemetryIngestRefusalsSnapshot => {
  return {
    process: "ingest-1:7",
    readAt: Date.parse(NOW),
    valkeyMemoryLimitPercent: 85,
    isRefusingAll: false,
    usedMemoryInBytes: GIGABYTE,
    maxMemoryInBytes: 4 * GIGABYTE,
    isQueueValkeySeparate: false,
    ...overrides,
  };
};

// Every process's, added up as Health reads them, with the projects' names.
const refusals: (
  snapshots: Array<TelemetryIngestRefusalsSnapshot>,
  names?: Record<string, string>,
) => TelemetryIngestRefusals = (
  snapshots: Array<TelemetryIngestRefusalsSnapshot>,
  names: Record<string, string> = { [ACME]: "Acme", [BETA]: "Beta" },
): TelemetryIngestRefusals => {
  const merged: TelemetryIngestRefusals = TelemetryIngestRefusalsUtil.merge({
    snapshots: snapshots,
    valkeyMemoryLimitPercent: 85,
  });

  return {
    ...merged,
    walProjects: (merged.walProjects || []).map(
      (
        project: TelemetryIngestWalRefusedProject,
      ): TelemetryIngestWalRefusedProject => {
        return { ...project, projectName: names[project.projectId] || null };
      },
    ),
  };
};

const NOTHING_REFUSED: TelemetryIngestRefusals = refusals([]);

const ids: (findings: Array<InstallationHealthFinding>) => Array<string> = (
  findings: Array<InstallationHealthFinding>,
): Array<string> => {
  return findings.map((finding: InstallationHealthFinding): string => {
    return finding.id;
  });
};

const find: (
  findings: Array<InstallationHealthFinding>,
  id: string,
) => InstallationHealthFinding = (
  findings: Array<InstallationHealthFinding>,
  id: string,
): InstallationHealthFinding => {
  const found: InstallationHealthFinding | undefined = findings.find(
    (finding: InstallationHealthFinding): boolean => {
      return finding.id === id;
    },
  );

  expect({ id, found: Boolean(found) }).toEqual({ id, found: true });

  return found!;
};

describe("nothing refused", () => {
  test("a server whose processes refuse nothing has no finding of it", () => {
    expect(
      InstallationHealthUtil.evaluate(
        facts({
          telemetryIngestRefusals: NOTHING_REFUSED,
          valkeyHealth: valkeyAt(40),
        }),
      ),
    ).toEqual([]);
  });

  test("a reader that does not ask is told nothing", () => {
    expect(
      InstallationHealthUtil.telemetryRefusedFindings(
        facts({ valkeyHealth: valkeyAt(95) }),
      ),
    ).toEqual([]);
  });

  test("the answer says the refusals were checked", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({ telemetryIngestRefusals: NOTHING_REFUSED }),
      addressProof: null,
      checkedAt: NOW,
    });

    expect(answer.checked).toContain(InstallationHealthCheck.TelemetryRefusals);
    expect(answer.findings).toEqual([]);
  });
});

describe("every project's telemetry refused", () => {
  test("with the queue Valkey past the line, the card shows a fix saying so", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          isQueueValkeySeparate: true,
          isQueueValkeyConnected: true,
          valkeyHealth: valkeyAt(40),
          queueValkeyHealth: valkeyAt(87),
          telemetryIngestRefusals: refusals([
            snapshot({
              isRefusingAll: true,
              usedMemoryInBytes: 3.48 * GIGABYTE,
              maxMemoryInBytes: 4 * GIGABYTE,
              isQueueValkeySeparate: true,
            }),
          ]),
        }),
      );

    const refused: InstallationHealthFinding = find(
      findings,
      InstallationHealthFindingId.TelemetryRefusedAll,
    );

    expect(refused.level).toBe(InstallationHealthLevel.Fix);
    expect(refused.values).toEqual({
      instance: "Queue Valkey",
      percent: "87",
      limit: "85",
    });
    expect(refused.sentence).toBe(
      "OneUptime is refusing every project's logs, traces, metrics and other telemetry: Queue Valkey is using 87% of its memory, and OneUptime refuses telemetry from 85% (TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT). Senders are told to retry later, so their telemetry arrives late, or never once a sender gives up. Monitors keep checking.",
    );
    expect(refused.fixSentence).toContain("valkey.master.resources");
    expect(refused.fixSentence).toContain("VALKEY_MAX_MEMORY");
    expect(refused.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.redis);

    // What to fix comes first.
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
  });

  test("the queue Valkey's memory is something to fix from the line, not from 90%, and says telemetry is refused", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          isQueueValkeySeparate: true,
          isQueueValkeyConnected: true,
          valkeyHealth: valkeyAt(86),
          queueValkeyHealth: valkeyAt(87),
          telemetryIngestRefusals: NOTHING_REFUSED,
        }),
      );

    const queueMemory: InstallationHealthFinding = find(
      findings,
      `${InstallationHealthFindingId.ValkeyMemory}-queue`,
    );

    expect(queueMemory.level).toBe(InstallationHealthLevel.Fix);
    expect(queueMemory.words).toBe(VALKEY_MEMORY_REFUSING_TELEMETRY_WORDS);
    expect(queueMemory.sentence).toBe(
      "Queue Valkey is using 87% of its memory limit (3.5 GB of 4 GB), and OneUptime refuses telemetry from 85%, so every project's telemetry is being refused. When memory fills, writes fail and nobody can sign in.",
    );

    /*
     * The cache Valkey holds no telemetry: in its own words, though from
     * 85% it is something to fix too, by OneUptime Health's one rule
     * (HealthThresholds, #12768).
     */
    const cacheMemory: InstallationHealthFinding = find(
      findings,
      InstallationHealthFindingId.ValkeyMemory,
    );

    expect(cacheMemory.level).toBe(InstallationHealthLevel.Fix);
    expect(cacheMemory.words).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ValkeyMemory].words,
    );
  });

  test("Health's own reading of the one Valkey past the line says it, before any process has", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          valkeyHealth: valkeyAt(88),
          telemetryIngestRefusals: NOTHING_REFUSED,
        }),
      );

    expect(
      find(findings, InstallationHealthFindingId.TelemetryRefusedAll).values,
    ).toEqual({ instance: "Valkey", percent: "88", limit: "85" });
    expect(find(findings, InstallationHealthFindingId.ValkeyMemory).level).toBe(
      InstallationHealthLevel.Fix,
    );
  });

  test("below the line nothing is refused, and the memory is worth a look as before", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          valkeyHealth: valkeyAt(84),
          telemetryIngestRefusals: NOTHING_REFUSED,
        }),
      );

    expect(ids(findings)).toEqual([InstallationHealthFindingId.ValkeyMemory]);
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.words).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ValkeyMemory].words,
    );
  });

  test("with the refusal off, a full Valkey refuses nothing and is judged as before", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          valkeyHealth: valkeyAt(95),
          telemetryIngestRefusals: {
            ...NOTHING_REFUSED,
            valkeyMemoryLimitPercent: 0,
          },
        }),
      );

    expect(ids(findings)).toEqual([InstallationHealthFindingId.ValkeyMemory]);
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
    expect(findings[0]!.words).toBe(
      INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.ValkeyMemory].words,
    );
  });

  test("a process that says it refuses everyone is believed, with the memory it read", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.telemetryRefusedFindings(
        facts({
          // Health's own reading, a moment later, is just under the line.
          valkeyHealth: valkeyAt(84),
          telemetryIngestRefusals: refusals([
            snapshot({
              isRefusingAll: true,
              usedMemoryInBytes: 3.44 * GIGABYTE,
              maxMemoryInBytes: 4 * GIGABYTE,
            }),
          ]),
        }),
      );

    expect(ids(findings)).toEqual([
      InstallationHealthFindingId.TelemetryRefusedAll,
    ]);
    expect(findings[0]!.values["percent"]).toBe("86");
  });
});

/*
 * WHAT THIS RELEASE REFUSES FOR A REASON OF ITS OWN (#15526): every
 * project's while a process's telemetry buffer on disk is nearly full, and
 * a project holding most of a half-full buffer.
 */

// A process whose buffer on disk holds `walUsedBytes` of the 1000 it may.
const bufferFull: (
  process: string,
  walUsedBytes: number,
) => TelemetryIngestRefusalsSnapshot = (
  process: string,
  walUsedBytes: number,
): TelemetryIngestRefusalsSnapshot => {
  return snapshot({
    process: process,
    walHighWaterPercent: 85,
    walReleasePercent: 68,
    walProjectSharePercent: 50,
    isRefusingAllForWal: true,
    walUsedBytes: walUsedBytes,
    walMaxBytes: 1_000,
  });
};

// A process refusing these projects, each holding this share of its half-full buffer.
const bufferHeldBy: (
  process: string,
  shares: Record<string, number>,
) => TelemetryIngestRefusalsSnapshot = (
  process: string,
  shares: Record<string, number>,
): TelemetryIngestRefusalsSnapshot => {
  return snapshot({
    process: process,
    walHighWaterPercent: 85,
    walReleasePercent: 68,
    walProjectSharePercent: 50,
    walUsedBytes: 600,
    walMaxBytes: 1_000,
    walProjects: Object.entries(shares).map(
      ([projectId, sharePercent]: [string, number]): {
        projectId: string;
        sharePercent: number;
      } => {
        return { projectId: projectId, sharePercent: sharePercent };
      },
    ),
  });
};

describe("every project's telemetry refused for a buffer on disk nearly full", () => {
  test("the card is a fix naming the hosts, how full the buffer is and the lines it refuses by", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          valkeyHealth: valkeyAt(40),
          telemetryIngestRefusals: refusals([bufferFull("app-0:7", 910)]),
        }),
      );

    expect(ids(findings)).toEqual([
      InstallationHealthFindingId.TelemetryRefusedBuffer,
    ]);

    const refused: InstallationHealthFinding = findings[0]!;

    expect(refused.level).toBe(InstallationHealthLevel.Fix);
    expect(refused.title).toBe("Telemetry refused");
    expect(refused.values).toEqual({
      hosts: "app-0",
      percent: "91",
      limit: "85",
      release: "68",
    });
    expect(refused.sentence).toBe(
      "OneUptime is refusing every project's logs, traces, metrics and other telemetry on app-0: the buffer on disk there, where telemetry waits to be stored in ClickHouse, is 91% full, and OneUptime refuses telemetry from 85% until it is under 68% again. Senders are told to retry later, so their telemetry arrives late, or never once a sender gives up. Monitors keep checking.",
    );
    expect(refused.fixSentence).toContain(
      "app.telemetryFanInMaxPendingBytes on Kubernetes",
    );
    expect(refused.adminPath).toBe(INSTALLATION_HEALTH_ADMIN_PATHS.clickhouse);
    expect(refused.guidePath).toBe(
      ONEUPTIME_HEALTH_GUIDES.telemetryBufferNearlyFull,
    );
    expect(refused.guidePath).toBe(
      "/docs/self-hosted/oneuptime-health#telemetry-buffer-nearly-full",
    );
  });

  test("the standalone quickstart reads its own fix", () => {
    const refused: InstallationHealthFinding = find(
      InstallationHealthUtil.telemetryRefusedFindings(
        facts({
          installKind: ServerInstallKind.DockerComposeQuickstart,
          telemetryIngestRefusals: refusals([bufferFull("app-0:7", 910)]),
        }),
      ),
      InstallationHealthFindingId.TelemetryRefusedBuffer,
    );

    expect(refused.fixSentence).toContain(
      "TELEMETRY_FANIN_MAX_PENDING_BYTES in .env beside compose.quickstart.yml",
    );
    expect(refused.fixSentence).not.toContain("config.env");
  });

  test("a buffer under the line, still refusing until under the release share, says both", () => {
    const refused: InstallationHealthFinding = find(
      InstallationHealthUtil.telemetryRefusedFindings(
        facts({
          telemetryIngestRefusals: refusals([bufferFull("app-0:7", 700)]),
        }),
      ),
      InstallationHealthFindingId.TelemetryRefusedBuffer,
    );

    expect(refused.sentence).toContain(
      "is 70% full, and OneUptime refuses telemetry from 85% until it is under 68% again.",
    );
  });

  test("five hosts are named and the rest counted; what it holds in memory too never says more than 100%", () => {
    const refused: InstallationHealthFinding = find(
      InstallationHealthUtil.telemetryRefusedFindings(
        facts({
          telemetryIngestRefusals: refusals(
            [6, 1, 0, 3, 2, 5, 4].map(
              (pod: number): TelemetryIngestRefusalsSnapshot => {
                return bufferFull(`app-${pod}:1`, 1_200);
              },
            ),
          ),
        }),
      ),
      InstallationHealthFindingId.TelemetryRefusedBuffer,
    );

    expect(refused.values["hosts"]).toBe(
      "app-0, app-1, app-2, app-3, app-4, +2",
    );
    expect(refused.values["percent"]).toBe("100");
  });
});

describe("a project holding most of a buffer on disk", () => {
  test("the card names the project and its share, and links its page", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.telemetryRefusedFindings(
        facts({
          telemetryIngestRefusals: refusals([
            bufferHeldBy("app-0:7", { [ACME]: 74 }),
            bufferHeldBy("app-1:7", { [ACME]: 81, [BETA]: 50 }),
          ]),
        }),
      );

    expect(ids(findings)).toEqual([
      `telemetry-refused-buffer-project-${ACME}`,
      `telemetry-refused-buffer-project-${BETA}`,
    ]);

    const refused: InstallationHealthFinding = findings[0]!;

    expect(refused.level).toBe(InstallationHealthLevel.Warn);
    expect(refused.title).toBe("A project's telemetry refused");
    expect(refused.sentence).toBe(
      "OneUptime is refusing telemetry from Acme: it holds 81% of the telemetry waiting in a buffer on disk to be stored in ClickHouse, and once that buffer is half full, OneUptime refuses a project that holds 50% of it or more. Its senders are told to retry later, and every other project is taken as before.",
    );
    expect(refused.fixSentence).toContain("Find out why Acme sends so much");
    expect(refused.adminPath).toBe(getTelemetryRefusedProjectPath(ACME));
    expect(refused.guidePath).toBe(
      ONEUPTIME_HEALTH_GUIDES.telemetryBufferNearlyFull,
    );
  });

  test("past the projects named one by one, one more finding counts the rest", () => {
    const shares: Record<string, number> = {};

    for (let index: number = 0; index < 13; index++) {
      shares[`00000000-0000-4000-8000-${String(index).padStart(12, "0")}`] =
        60 + index;
    }

    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.telemetryRefusedFindings(
        facts({
          telemetryIngestRefusals: refusals(
            Object.entries(shares).map(
              ([projectId, share]: [
                string,
                number,
              ]): TelemetryIngestRefusalsSnapshot => {
                return bufferHeldBy(`app-${projectId}:1`, {
                  [projectId]: share,
                });
              },
            ),
            {},
          ),
        }),
      );

    expect(findings).toHaveLength(TELEMETRY_REFUSED_LISTED_PROJECTS + 1);
    // Named by its id when its name could not be read, the largest share first.
    expect(findings[0]!.sentence).toContain(
      "from 00000000-0000-4000-8000-000000000012: it holds 72%",
    );

    const more: InstallationHealthFinding = findings[findings.length - 1]!;

    expect(more.id).toBe(
      InstallationHealthFindingId.TelemetryRefusedBufferMoreProjects,
    );
    expect(more.level).toBe(InstallationHealthLevel.Warn);
    expect(more.sentence).toBe(
      "OneUptime is also refusing telemetry from 3 more projects, each because it holds most of the telemetry waiting in a buffer on disk to be stored in ClickHouse.",
    );
    expect(more.adminPath).toBe(TELEMETRY_REFUSED_PROJECTS_PATH);
  });
});

describe("every refusal together", () => {
  test("with every other refusal, what to fix comes first, and none is said while unread", () => {
    const all: TelemetryIngestRefusals = refusals([
      snapshot({
        ...bufferFull("app-0:7", 950),
        isRefusingAll: true,
        usedMemoryInBytes: 3.6 * GIGABYTE,
      }),
      bufferHeldBy("app-1:7", { [ACME]: 80 }),
    ]);

    expect(
      ids(
        InstallationHealthUtil.telemetryRefusedFindings(
          facts({ telemetryIngestRefusals: all }),
        ),
      ),
    ).toEqual([
      InstallationHealthFindingId.TelemetryRefusedAll,
      InstallationHealthFindingId.TelemetryRefusedBuffer,
      `telemetry-refused-buffer-project-${ACME}`,
    ]);
    expect(
      ids(
        InstallationHealthUtil.telemetryRefusedFindings(
          facts({ telemetryIngestRefusals: { ...all, isRead: false } }),
        ),
      ),
    ).toEqual([InstallationHealthFindingId.TelemetryRefusedUnchecked]);
  });
});

describe("what could not be read", () => {
  test("is said, never taken for nothing refused", () => {
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(
        facts({
          valkeyHealth: valkeyAt(40),
          telemetryIngestRefusals: TelemetryIngestRefusalsUtil.unread({
            valkeyMemoryLimitPercent: 85,
          }),
        }),
      );

    expect(ids(findings)).toEqual([
      InstallationHealthFindingId.TelemetryRefusedUnchecked,
    ]);
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.fixSentence).toBe(
      "Read the app's log for the AdminHealth error, then check again.",
    );
  });

  test("a read that failed outright is said the same way", () => {
    expect(
      ids(
        InstallationHealthUtil.telemetryRefusedFindings(
          facts({ telemetryIngestRefusals: null }),
        ),
      ),
    ).toEqual([InstallationHealthFindingId.TelemetryRefusedUnchecked]);
  });

  test("while Valkey does not answer, its own finding says why", () => {
    expect(
      InstallationHealthUtil.telemetryRefusedFindings(
        facts({ isValkeyConnected: false, telemetryIngestRefusals: null }),
      ),
    ).toEqual([]);
  });

  test("Health's own reading still says when every project's is refused", () => {
    expect(
      ids(
        InstallationHealthUtil.telemetryRefusedFindings(
          facts({
            valkeyHealth: valkeyAt(91),
            telemetryIngestRefusals: TelemetryIngestRefusalsUtil.unread({
              valkeyMemoryLimitPercent: 85,
            }),
          }),
        ),
      ),
    ).toEqual([InstallationHealthFindingId.TelemetryRefusedAll]);
  });
});

describe("npm run doctor", () => {
  test("prints the same findings, with the page each is fixed on", () => {
    const doctor: {
      serverFindings: (
        response: unknown,
        publicUrl: string,
      ) => Array<{ level: string; message: string; fix: string | null }>;
    } = requireScript("Scripts/Install/Doctor.js");

    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({
        valkeyHealth: valkeyAt(87),
        telemetryIngestRefusals: refusals([
          snapshot({
            isRefusingAll: true,
            usedMemoryInBytes: 3.48 * GIGABYTE,
          }),
          bufferHeldBy("app-1:7", { [ACME]: 74 }),
        ]),
      }),
      addressProof: null,
      checkedAt: NOW,
    });

    const printed: Array<{
      level: string;
      message: string;
      fix: string | null;
    }> = doctor.serverFindings(
      { status: 200, json: JSON.parse(JSON.stringify(answer)) },
      "https://oneuptime.example.com",
    );

    const all: { level: string; message: string; fix: string | null } =
      printed.find((line: { message: string }): boolean => {
        return line.message.startsWith("Telemetry refused: ");
      })!;

    expect(all.level).toBe("fix");
    expect(all.message).toContain(
      "Valkey is using 87% of its memory, and OneUptime refuses telemetry from 85%",
    );
    expect(all.fix).toContain(
      `https://oneuptime.example.com${INSTALLATION_HEALTH_ADMIN_PATHS.redis}`,
    );

    const project: { level: string; message: string; fix: string | null } =
      printed.find((line: { message: string }): boolean => {
        return line.message.startsWith("A project's telemetry refused: ");
      })!;

    expect(project.level).toBe("warn");
    expect(project.message).toContain(
      "refusing telemetry from Acme: it holds 74% of the telemetry waiting in a buffer on disk",
    );
    expect(project.fix).toContain(
      `https://oneuptime.example.com/admin/projects/${ACME}/ingestion-budgets`,
    );
  });

  test("an answer read back in a browser keeps them", () => {
    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: facts({
        telemetryIngestRefusals: refusals([
          bufferHeldBy("app-1:7", { [ACME]: 74 }),
        ]),
      }),
      addressProof: null,
      checkedAt: NOW,
    });

    const read: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer)));

    expect(read!.findings).toEqual(answer.findings);
    expect(read!.findings[0]!.id).toBe(
      `telemetry-refused-buffer-project-${ACME}`,
    );
  });
});
