import HostChecksUtil, {
  HOST_CHECKS_FINDINGS_LIMIT,
  HOST_CHECKS_OVERDUE_FINDING_ID,
  HOST_CHECK_FINDING_PREFIX,
  HostChecksFact,
  HostChecksReport,
  HostChecksSource,
  HostChecksState,
  InstallationHealthHostChecksLine,
} from "../../../Types/InstallationHealth/HostChecks";
import InstallationHealthUtil, {
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthUncheckedReason,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { ONEUPTIME_HEALTH_GUIDES } from "../../../Types/InstallationHealth/InstallationHealthGuides";
import {
  InstallationHealthHistoryPeriod,
  InstallationHealthOpenPeriod,
  InstallationHealthPeriodChanges,
  InstallationHealthPeriodSeen,
  InstallationHealthPeriodToOpen,
  getInstallationHealthFindingKind,
  planInstallationHealthPeriodChanges,
} from "../../../Types/InstallationHealth/InstallationHealthHistory";
import FindingAlertsUtil, {
  FindingAlertChange,
  FindingAlertItem,
  FindingAlertPlan,
  FindingAlertState,
} from "../../../Types/ServerSending/FindingAlerts";
import { ServerAlertChannel } from "../../../Types/ServerSending/ServerAlerts";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT THE SCHEDULED DOCTOR SAW FROM THE HOST AND THE CLUSTER, ON ONEUPTIME
 * HEALTH (#12820).
 *
 * npm run doctor -- --report on the Docker Compose server, and the Helm
 * chart's doctor CronJob, post the report of each run with the cluster key.
 * The server keeps the last of each, without a finding's details (its log
 * lines), and OneUptime Health lists each kind of finding of it, with when
 * the report came. A kind is the same finding from report to report, so
 * master admins are told of one to fix once, not at every report. When the
 * reports stop for twice the schedule, OneUptime Health says so.
 */

const RECEIVED: Date = new Date("2026-12-06T08:00:00.000Z");

function minutesAfter(date: Date, minutes: number): Date {
  return new Date(date.getTime() + minutes * 60 * 1000);
}

// A finding of a report as the doctors write it (DoctorReport.schema.json).
function reportFinding(data: {
  id: string;
  level?: string | undefined;
  source?: string | undefined;
  component?: string | null | undefined;
  title?: string | undefined;
  fix?: string | null | undefined;
  details?: Array<string> | undefined;
}): Record<string, unknown> {
  return {
    id: data.id,
    level: data.level || "fix",
    source: data.source || "host",
    component: data.component === undefined ? null : data.component,
    title: data.title || "The container keeps restarting.",
    fix: data.fix === undefined ? "Run npm run logs." : data.fix,
    details: data.details || [],
  };
}

// What a doctor posts: { everyMinutes, report }.
function post(data: {
  tool?: string | undefined;
  everyMinutes?: number | null | undefined;
  findings?: Array<Record<string, unknown>> | undefined;
  skipped?: Array<Record<string, unknown>> | undefined;
}): Record<string, unknown> {
  return {
    everyMinutes: data.everyMinutes === undefined ? 15 : data.everyMinutes,
    report: {
      schemaVersion: 1,
      tool: data.tool || "npm-run-doctor",
      version: "18.4.0",
      checkedAt: "2026-12-06T07:59:30.000Z",
      target: {
        kind: "docker-compose",
        context: null,
        namespace: null,
        release: null,
        folder: "/home/oneuptime/oneuptime",
        host: "status.acme.io",
      },
      findings: data.findings || [],
      skipped: data.skipped || [],
      summary: "1 to fix.",
      exitCode: 1,
    },
  };
}

function reportOf(
  body: Record<string, unknown>,
  at: Date = RECEIVED,
): HostChecksReport {
  const report: HostChecksReport | null = HostChecksUtil.readPost(body, at);

  expect(report).not.toBeNull();

  return report!;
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

// What OneUptime Health lists at `now` of the reports kept.
function findingsAt(
  state: HostChecksState,
  now: Date,
): Array<InstallationHealthFinding> {
  return InstallationHealthUtil.evaluate(
    facts({ hostChecks: HostChecksUtil.getFacts(state, now) }),
  );
}

const RESTARTING: Record<string, unknown> = reportFinding({
  id: "container-restarting",
  component: "app",
  title: "app restarted 6 times in the last hour.",
  fix: "Run npm run logs --services=app to see why it stops.",
  details: ["2026-12-06T07:58:00Z Error: connect ECONNREFUSED 10.0.0.4:5432"],
});

describe("a report a doctor posts", () => {
  test("keeps the doctor's own findings to fix or worth a look, and its checks that could not run: never their details, nor where it ran", () => {
    const report: HostChecksReport = reportOf(
      post({
        findings: [
          RESTARTING,
          reportFinding({
            id: "disk-low",
            level: "warn",
            title: "The disk has 4 GB free.",
          }),
          reportFinding({
            id: "secrets-set",
            level: "ok",
            title: "Every secret is set.",
          }),
          reportFinding({
            id: "products-off",
            level: "note",
            title: "Copilot is off.",
          }),
          reportFinding({
            id: "postgres-connections",
            source: "server",
            title: "PostgreSQL has 3 connections left.",
          }),
        ],
        skipped: [
          {
            id: "volume-disks",
            source: "host",
            component: "postgres",
            title: "The disk of postgres's volume could not be read.",
            fix: null,
          },
          {
            id: "clickhouse-disk",
            source: "server",
            component: "ClickHouse disk",
            title: "ClickHouse's disk could not be read.",
            fix: null,
          },
        ],
      }),
    );

    expect(report).toEqual({
      source: HostChecksSource.Host,
      receivedAt: RECEIVED.toISOString(),
      checkedAt: "2026-12-06T07:59:30.000Z",
      everyMinutes: 15,
      findings: [
        {
          id: "container-restarting",
          level: "fix",
          component: "app",
          title: "app restarted 6 times in the last hour.",
          fix: "Run npm run logs --services=app to see why it stops.",
        },
        {
          id: "disk-low",
          level: "warn",
          component: null,
          title: "The disk has 4 GB free.",
          fix: "Run npm run logs.",
        },
      ],
      skipped: [
        {
          id: "volume-disks",
          component: "postgres",
          title: "The disk of postgres's volume could not be read.",
        },
      ],
    });
    expect(JSON.stringify(report)).not.toContain("ECONNREFUSED");
    expect(JSON.stringify(report)).not.toContain("/home/oneuptime");
  });

  test("of the Helm chart's CronJob is the cluster's view", () => {
    expect(reportOf(post({ tool: "diagnose-sh" })).source).toBe(
      HostChecksSource.Cluster,
    );
  });

  test("run by hand awaits no next one", () => {
    expect(reportOf(post({ everyMinutes: null })).everyMinutes).toBeNull();
    expect(
      reportOf({ report: (post({}) as { report: unknown }).report })
        .everyMinutes,
    ).toBeNull();
  });

  test.each([
    ["no report", { everyMinutes: 15 }],
    [
      "another schema",
      {
        ...post({}),
        report: {
          ...(post({})["report"] as Record<string, unknown>),
          schemaVersion: 2,
        },
      },
    ],
    ["a doctor that does not report", post({ tool: "quickstart-doctor" })],
    ["a schedule no doctor has", post({ everyMinutes: 7 })],
    [
      "no time it ran",
      {
        ...post({}),
        report: {
          ...(post({})["report"] as Record<string, unknown>),
          checkedAt: "yesterday",
        },
      },
    ],
    [
      "no findings",
      {
        ...post({}),
        report: {
          ...(post({})["report"] as Record<string, unknown>),
          findings: null,
        },
      },
    ],
  ])("is refused when it has %s", (_what: string, body: unknown) => {
    expect(HostChecksUtil.readPost(body, RECEIVED)).toBeNull();
  });

  test("keeps a finding only with a kebab-case id short enough to read, its words in one line, and no more than the limit", () => {
    const report: HostChecksReport = reportOf(
      post({
        findings: [
          reportFinding({ id: "Not Kebab" }),
          reportFinding({ id: `a${"-b".repeat(60)}` }),
          reportFinding({
            id: "multi-line",
            title: "First line\nsecond\tline\u0007.",
          }),
          ...Array.from(
            { length: HOST_CHECKS_FINDINGS_LIMIT + 5 },
            (_: unknown, index: number) => {
              return reportFinding({ id: `finding-${index}` });
            },
          ),
        ],
      }),
    );

    expect(report.findings).toHaveLength(HOST_CHECKS_FINDINGS_LIMIT);
    expect(report.findings[0]).toMatchObject({
      id: "multi-line",
      title: "First line second line .",
    });
  });
});

describe("the reports kept", () => {
  test("are read strictly, a source at a time, and round-trip through JSON", () => {
    const report: HostChecksReport = reportOf(post({ findings: [RESTARTING] }));
    const state: HostChecksState = HostChecksUtil.withReport({}, report);

    expect(HostChecksUtil.readState(JSON.parse(JSON.stringify(state)))).toEqual(
      state,
    );
    expect(HostChecksUtil.readState(null)).toEqual({});
    expect(
      HostChecksUtil.readState({ host: { ...report, receivedAt: "never" } }),
    ).toEqual({});
    // A report kept under the other source's name is none.
    expect(HostChecksUtil.readState({ cluster: report })).toEqual({});
  });

  test("hold the last report of each source: the host's does not replace the cluster's", () => {
    const host: HostChecksReport = reportOf(post({}));
    const cluster: HostChecksReport = reportOf(post({ tool: "diagnose-sh" }));
    const both: HostChecksState = HostChecksUtil.withReport(
      HostChecksUtil.withReport({}, host),
      cluster,
    );

    expect(Object.keys(both).sort()).toEqual(["cluster", "host"]);
    expect(HostChecksUtil.withoutSource(both, HostChecksSource.Host)).toEqual({
      cluster: cluster,
    });
  });

  test("a schedule turned off names its source, { stopped: true, tool }, and nothing else does", () => {
    expect(
      HostChecksUtil.readStopped({ stopped: true, tool: "npm-run-doctor" }),
    ).toBe(HostChecksSource.Host);
    expect(
      HostChecksUtil.readStopped({ stopped: true, tool: "diagnose-sh" }),
    ).toBe(HostChecksSource.Cluster);

    for (const body of [
      { stopped: "true", tool: "npm-run-doctor" },
      { stopped: false, tool: "npm-run-doctor" },
      { stopped: true, tool: "quickstart-doctor" },
      { stopped: true, tool: "__proto__" },
      { stopped: true },
      post({}),
      [],
      null,
      "stopped",
    ]) {
      expect(HostChecksUtil.readStopped(body)).toBeNull();
    }
  });

  test("a report run by hand where the doctor runs on a schedule keeps the schedule, so the next is still awaited", () => {
    const scheduled: HostChecksState = HostChecksUtil.withReport(
      {},
      reportOf(post({ everyMinutes: 30 })),
    );
    const byHand: HostChecksState = HostChecksUtil.withReport(
      scheduled,
      reportOf(post({ everyMinutes: null }), minutesAfter(RECEIVED, 10)),
    );

    expect(byHand.host?.everyMinutes).toBe(30);
    expect(byHand.host?.receivedAt).toBe(
      minutesAfter(RECEIVED, 10).toISOString(),
    );
  });
});

describe("when the reports stop", () => {
  const state: HostChecksState = HostChecksUtil.withReport(
    {},
    reportOf(post({ everyMinutes: 15, findings: [RESTARTING] })),
  );

  test("nothing is said while the next is due, within twice the schedule", () => {
    expect(
      HostChecksUtil.getFacts(state, minutesAfter(RECEIVED, 30))[0]?.isOverdue,
    ).toBe(false);
  });

  test("OneUptime Health says so after twice the schedule, worth a look, with when the last came, and what it found is worth a look at most", () => {
    const findings: Array<InstallationHealthFinding> = findingsAt(
      state,
      minutesAfter(RECEIVED, 31),
    );

    expect(
      findings.map((finding: InstallationHealthFinding) => {
        return [finding.id, finding.level];
      }),
    ).toEqual([
      [
        InstallationHealthFindingId.HostChecksOverdue,
        InstallationHealthLevel.Warn,
      ],
      ["host-check-container-restarting", InstallationHealthLevel.Warn],
    ]);
    expect(findings[0]).toMatchObject({
      title: "Seen from the host",
      values: { every: "15 minutes", time: "2026-12-06 08:00 UTC" },
      plurals: { every: { count: 15 } },
      times: { time: RECEIVED.toISOString() },
      guidePath: ONEUPTIME_HEALTH_GUIDES.scheduledDoctorStopped,
    });
    expect(findings[0]!.sentence).toBe(
      "npm run doctor runs on the server every 15 minutes, but has not reported since 2026-12-06 08:00 UTC, so what only the server sees is not checked: its containers, its disk and the certificate people get.",
    );
  });

  test("a schedule of an hour is said in hours", () => {
    const hourly: HostChecksState = HostChecksUtil.withReport(
      {},
      reportOf(post({ tool: "diagnose-sh", everyMinutes: 60 })),
    );
    const finding: InstallationHealthFinding | undefined = findingsAt(
      hourly,
      minutesAfter(RECEIVED, 121),
    ).find((each: InstallationHealthFinding): boolean => {
      return each.id === InstallationHealthFindingId.ClusterChecksOverdue;
    });

    expect(finding?.values["every"]).toBe("1 hour");
    expect(finding?.title).toBe("Seen from the cluster");
  });

  test("a week after the last report, nothing is said: the schedule was turned off, or the install moved", () => {
    expect(
      HostChecksUtil.getFacts(state, minutesAfter(RECEIVED, 7 * 24 * 60 + 1)),
    ).toEqual([]);
  });

  test("a report run by hand, where none runs on a schedule, is listed a day and never overdue", () => {
    const byHand: HostChecksState = HostChecksUtil.withReport(
      {},
      reportOf(post({ everyMinutes: null, findings: [RESTARTING] })),
    );

    expect(
      HostChecksUtil.getFacts(byHand, minutesAfter(RECEIVED, 23 * 60)),
    ).toEqual([{ report: byHand.host, isOverdue: false }]);
    expect(
      HostChecksUtil.getFacts(byHand, minutesAfter(RECEIVED, 25 * 60)),
    ).toEqual([]);
  });

  test("a report the server took later than now, by a clock that moved back, is as if just in", () => {
    expect(
      HostChecksUtil.getFacts(state, minutesAfter(RECEIVED, -120))[0]
        ?.isOverdue,
    ).toBe(false);
  });

  test("the overdue ids are the catalogue's", () => {
    expect(HOST_CHECKS_OVERDUE_FINDING_ID[HostChecksSource.Host]).toBe(
      InstallationHealthFindingId.HostChecksOverdue,
    );
    expect(HOST_CHECKS_OVERDUE_FINDING_ID[HostChecksSource.Cluster]).toBe(
      InstallationHealthFindingId.ClusterChecksOverdue,
    );
    expect(HOST_CHECK_FINDING_PREFIX[HostChecksSource.Host]).toBe(
      InstallationHealthFindingId.HostCheck,
    );
    expect(HOST_CHECK_FINDING_PREFIX[HostChecksSource.Cluster]).toBe(
      InstallationHealthFindingId.ClusterCheck,
    );
  });
});

describe("what a report found, on OneUptime Health", () => {
  test("is a finding of each kind, in the doctor's words, with its fix, the host's title and guide, at the worst level of the kind", () => {
    const state: HostChecksState = HostChecksUtil.withReport(
      {},
      reportOf(
        post({
          findings: [
            reportFinding({
              id: "container-restarting",
              level: "warn",
              component: "worker",
              title: "worker restarted twice in the last hour.",
              fix: "Run npm run logs --services=worker.",
            }),
            RESTARTING,
            reportFinding({
              id: "disk-low",
              level: "warn",
              title: "The disk has 4 GB free.",
              fix: null,
            }),
          ],
        }),
      ),
    );
    const findings: Array<InstallationHealthFinding> = findingsAt(
      state,
      minutesAfter(RECEIVED, 5),
    );

    expect(findings).toHaveLength(2);
    expect(findings[0]).toMatchObject({
      id: "host-check-container-restarting",
      level: InstallationHealthLevel.Fix,
      title: "Seen from the host",
      words:
        INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.HostCheck].words,
      fix: "Run npm run logs --services=app to see why it stops.",
      values: {
        findings:
          "app restarted 6 times in the last hour. worker restarted twice in the last hour.",
      },
      guidePath: ONEUPTIME_HEALTH_GUIDES.seenFromTheHostOrTheCluster,
      sentence:
        "On the server, npm run doctor found: app restarted 6 times in the last hour. worker restarted twice in the last hour.",
    });
    // The doctor gave no fix: the catalogue's.
    expect(findings[1]).toMatchObject({
      id: "host-check-disk-low",
      level: InstallationHealthLevel.Warn,
      fix: INSTALLATION_HEALTH_WORDS[InstallationHealthFindingId.HostCheck].fix,
    });
  });

  test("names what each is about when its words do not, says each once, the first three, and how many more", () => {
    const text: string = HostChecksUtil.sentencesOf(
      ["app", "app", "worker", "probe-1", "probe-2"].map(
        (component: string) => {
          return {
            id: "container-unhealthy",
            level: "fix" as const,
            component: component,
            title: "Its health check fails",
            fix: null,
          };
        },
      ),
    );

    expect(text).toBe(
      "app: Its health check fails. worker: Its health check fails. probe-1: Its health check fails. And 1 more.",
    );
  });

  test("of the cluster is titled so, and links the same guide", () => {
    const state: HostChecksState = HostChecksUtil.withReport(
      {},
      reportOf(
        post({
          tool: "diagnose-sh",
          findings: [
            reportFinding({
              id: "pod-crashloop",
              component: "oneuptime-app-6f7c9",
              title: "Pod oneuptime-app-6f7c9 is in CrashLoopBackOff.",
              fix: "kubectl logs oneuptime-app-6f7c9 --previous",
            }),
          ],
        }),
      ),
    );

    expect(findingsAt(state, RECEIVED)[0]).toMatchObject({
      id: "cluster-check-pod-crashloop",
      title: "Seen from the cluster",
      sentence:
        "In the cluster, diagnose.sh found: Pod oneuptime-app-6f7c9 is in CrashLoopBackOff.",
      guidePath: ONEUPTIME_HEALTH_GUIDES.seenFromTheHostOrTheCluster,
    });
  });

  test("leaves out what the server says itself: one of its own ids, or a step of the setup checklist", () => {
    const state: HostChecksState = HostChecksUtil.withReport(
      {},
      reportOf(
        post({
          findings: [
            reportFinding({ id: InstallationHealthFindingId.ValkeyMemory }),
            reportFinding({ id: "setup-backups" }),
            RESTARTING,
          ],
        }),
      ),
    );

    expect(
      findingsAt(state, RECEIVED).map((finding: InstallationHealthFinding) => {
        return finding.id;
      }),
    ).toEqual(["host-check-container-restarting"]);
  });

  test("a report that found nothing lists nothing, and the server that has no report says nothing of it", () => {
    expect(
      findingsAt(HostChecksUtil.withReport({}, reportOf(post({}))), RECEIVED),
    ).toEqual([]);
    expect(InstallationHealthUtil.evaluate(facts())).toEqual([]);
  });

  test("each finding's id is read whole by a browser, and its kind is its source's", () => {
    const longest: string = `a${"-b".repeat(39)}`;
    const state: HostChecksState = HostChecksUtil.withReport(
      {},
      reportOf(post({ findings: [reportFinding({ id: longest })] })),
    );
    const finding: InstallationHealthFinding = findingsAt(state, RECEIVED)[0]!;

    expect(finding.id.length).toBeLessThanOrEqual(100);
    expect(getInstallationHealthFindingKind(finding.id)).toBe(
      InstallationHealthFindingId.HostCheck,
    );
    expect(HostChecksUtil.sourceOfFindingId(finding.id)).toBe(
      HostChecksSource.Host,
    );
    expect(
      HostChecksUtil.sourceOfFindingId(
        InstallationHealthFindingId.ClusterChecksOverdue,
      ),
    ).toBe(HostChecksSource.Cluster);
    expect(
      HostChecksUtil.sourceOfFindingId(
        InstallationHealthFindingId.ValkeyMemory,
      ),
    ).toBeNull();
  });
});

describe("the answer", () => {
  const state: HostChecksState = HostChecksUtil.withReport(
    {},
    reportOf(
      post({
        findings: [RESTARTING],
        skipped: [
          {
            id: "volume-disks",
            source: "host",
            component: "postgres",
            title: "Not read.",
            fix: null,
          },
        ],
      }),
    ),
  );

  function answerAt(
    now: Date,
    hostChecks?: Array<HostChecksFact> | null,
  ): InstallationHealthAnswer {
    return InstallationHealthUtil.getAnswer({
      facts: facts(
        hostChecks === undefined
          ? { hostChecks: HostChecksUtil.getFacts(state, now) }
          : { hostChecks: hostChecks },
      ),
      addressProof: null,
      checkedAt: now.toISOString(),
    });
  }

  test("carries the card's line of each report, and reads it back", () => {
    const answer: InstallationHealthAnswer = answerAt(
      minutesAfter(RECEIVED, 31),
    );
    const line: InstallationHealthHostChecksLine = {
      source: HostChecksSource.Host,
      receivedAt: RECEIVED.toISOString(),
      everyMinutes: 15,
      isOverdue: true,
      skipped: ["postgres"],
    };

    expect(answer.hostChecks).toEqual([line]);
    expect(
      InstallationHealthUtil.parseAnswer(JSON.parse(JSON.stringify(answer)))
        ?.hostChecks,
    ).toEqual([line]);
    expect(HostChecksUtil.getSkippedNames(line)).toBe("postgres");
  });

  test("of a server no doctor reports to is as before", () => {
    const answer: InstallationHealthAnswer = answerAt(RECEIVED, []);

    expect(Object.keys(answer)).not.toContain("hostChecks");
    expect(
      Object.keys(
        InstallationHealthUtil.parseAnswer(
          JSON.parse(JSON.stringify(answer)),
        ) as InstallationHealthAnswer,
      ),
    ).not.toContain("hostChecks");
  });

  test("names the check, so a server that could not read the reports says so and never clears what they found", () => {
    expect(answerAt(RECEIVED).checked).toContain(
      InstallationHealthCheck.HostChecks,
    );
    expect(
      InstallationHealthUtil.getAnswer({
        facts: facts({
          hostChecks: null,
          unchecked: [
            {
              check: InstallationHealthCheck.HostChecks,
              reason: InstallationHealthUncheckedReason.Failed,
              error: "Connection terminated unexpectedly",
            },
          ],
        }),
        addressProof: null,
        checkedAt: RECEIVED.toISOString(),
      }).checked,
    ).not.toContain(InstallationHealthCheck.HostChecks);
  });

  test("the doctors that ask the server get it without what the scheduled doctor reported, which they check themselves: that the reports stopped stays", () => {
    const answer: InstallationHealthAnswer =
      HostChecksUtil.withoutReportedChecks(
        answerAt(minutesAfter(RECEIVED, 31)),
      );

    expect(
      answer.findings.map((finding: InstallationHealthFinding) => {
        return finding.id;
      }),
    ).toEqual([InstallationHealthFindingId.HostChecksOverdue]);
  });

  test("reads lines strictly: none from an older server, one a source", () => {
    expect(HostChecksUtil.readLines(undefined)).toEqual([]);
    expect(
      HostChecksUtil.readLines([
        {
          source: "host",
          receivedAt: RECEIVED.toISOString(),
          everyMinutes: 15,
          isOverdue: false,
          skipped: [],
        },
        {
          source: "host",
          receivedAt: RECEIVED.toISOString(),
          everyMinutes: 5,
          isOverdue: false,
          skipped: [],
        },
        { source: "elsewhere", receivedAt: RECEIVED.toISOString() },
        // Run by hand: never overdue.
        {
          source: "cluster",
          receivedAt: RECEIVED.toISOString(),
          everyMinutes: null,
          isOverdue: true,
        },
      ]),
    ).toEqual([
      {
        source: "host",
        receivedAt: RECEIVED.toISOString(),
        everyMinutes: 15,
        isOverdue: false,
        skipped: [],
      },
      {
        source: "cluster",
        receivedAt: RECEIVED.toISOString(),
        everyMinutes: null,
        isOverdue: false,
        skipped: [],
      },
    ]);
  });
});

describe("master admins are told of a finding to fix once", () => {
  function channels(): Array<ServerChannelStatus> {
    return [ServerSendingChannel.Email, ServerSendingChannel.Push].map(
      (channel: ServerSendingChannel): ServerChannelStatus => {
        return {
          channel: channel,
          state: ServerSendingState.Working,
        } as ServerChannelStatus;
      },
    );
  }

  /*
   * The Workers' record, a check every 5 minutes, and what FindingAlerts
   * tells after each: two reports, 15 minutes apart, of the same container
   * restarting - now about another container too - are one finding, told
   * of once.
   */
  test("when it opens, and not again at the next report that finds it still", () => {
    const first: HostChecksState = HostChecksUtil.withReport(
      {},
      reportOf(post({ findings: [RESTARTING] })),
    );
    const second: HostChecksState = HostChecksUtil.withReport(
      first,
      reportOf(
        post({
          findings: [
            reportFinding({
              id: "container-restarting",
              component: "worker",
              title: "worker restarted 4 times in the last hour.",
            }),
            RESTARTING,
          ],
        }),
        minutesAfter(RECEIVED, 15),
      ),
    );

    let open: Array<InstallationHealthOpenPeriod> = [];
    let state: FindingAlertState = {};
    const told: Array<FindingAlertChange> = [];

    for (let minute: number = 0; minute <= 30; minute += 5) {
      const now: Date = minutesAfter(RECEIVED, minute);
      const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer(
        {
          facts: facts({
            hostChecks: HostChecksUtil.getFacts(
              minute < 15 ? first : second,
              now,
            ),
          }),
          addressProof: null,
          checkedAt: now.toISOString(),
        },
      );
      const changes: InstallationHealthPeriodChanges =
        planInstallationHealthPeriodChanges({
          openPeriods: open,
          answer: answer,
          checkedAt: now,
        });

      expect(changes.notSeen).toEqual([]);

      const wereOpen: Array<InstallationHealthOpenPeriod> = open;

      open = [
        ...changes.toOpen.map(
          (
            opened: InstallationHealthPeriodToOpen,
          ): InstallationHealthOpenPeriod => {
            return {
              id: opened.findingKey,
              findingKey: opened.findingKey,
              level: opened.finding.level,
              checkCount: 1,
              clearCheckCount: 0,
              clearedAt: null,
              openedAt: now,
              lastFinding: opened.finding,
            };
          },
        ),
        ...changes.seen.map(
          (
            seen: InstallationHealthPeriodSeen,
          ): InstallationHealthOpenPeriod => {
            const before: InstallationHealthOpenPeriod = wereOpen.find(
              (period: InstallationHealthOpenPeriod): boolean => {
                return period.findingKey === seen.findingKey;
              },
            )!;

            return {
              ...before,
              level: seen.level,
              checkCount: seen.checkCount,
              lastFinding: seen.finding,
            };
          },
        ),
      ];

      const periods: Array<InstallationHealthHistoryPeriod> = open.map(
        (
          period: InstallationHealthOpenPeriod,
        ): InstallationHealthHistoryPeriod => {
          return {
            findingKey: period.findingKey,
            kind: getInstallationHealthFindingKind(period.findingKey),
            level: period.level,
            lastLevel: period.lastFinding!.level,
            openedAt: period.openedAt.toISOString(),
            lastSeenAt: now.toISOString(),
            clearedAt: null,
            closedAt: null,
            checkCount: period.checkCount,
            finding: period.lastFinding!,
            worstFinding: period.lastFinding!,
          };
        },
      );
      const plan: FindingAlertPlan = FindingAlertsUtil.plan({
        periods: periods,
        state: state,
        answer: {
          channels: channels(),
          globalProbes: { total: 0, reporting: 0 },
        },
        settings: {
          smsNumber: null,
          isPushOn: true,
          adminNotificationEmail: "ops@example.test",
          isMasterAdminsFallbackOn: true,
        },
        now: now,
      });

      state = plan.state;

      for (const message of plan.messages) {
        told.push(message.change);
        expect(
          message.items.map((item: FindingAlertItem): string => {
            return item.findingKey;
          }),
        ).toEqual(["host-check-container-restarting"]);
        state = FindingAlertsUtil.afterSending({
          state: state,
          message: message,
          sentThrough: [ServerAlertChannel.Email],
          now: now,
        });
      }
    }

    expect(told).toEqual([FindingAlertChange.Opened]);
  });
});
