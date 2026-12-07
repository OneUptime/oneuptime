import { JSONObject } from "../JSON";

/*
 * WHAT WENT WRONG ON A PROBE, ON ITS PAGE (#12964).
 *
 * A probe logs well: the settings it started with, where each request to
 * OneUptime that failed got stuck, a layer-by-layer self-test after three
 * failures, and its warnings. But those lines were only on the probe's
 * host, and the person reading the probe's page is often not the one with
 * a shell on it - on OneUptime Cloud, never. So each replica now sends, with
 * its check-in, what is new since the last check-in OneUptime answered:
 *
 *   - the warnings and errors it logged, the latest
 *     MAX_PROBE_RECENT_LOG_LINES, each cut to
 *     MAX_PROBE_RECENT_LOG_LINE_LENGTH characters, redacted as its log is;
 *   - each time it could not reach OneUptime, once it reaches it again:
 *     from when to when, how many requests failed, where they stalled, the
 *     last error and the self-test's stages (ProbeDisconnection);
 *   - the settings it started with, the block it prints at startup with
 *     keys and passwords hidden: once, and again every
 *     PROBE_STARTUP_SETTINGS_RESEND_MS, so they are kept while it runs.
 *
 * OneUptime keeps them in Valkey for 24 hours, per probe and replica
 * (Server/Utils/Probe/ProbeRecentProblemsStore), never in Postgres. The
 * probe's page shows them to its project's owners and admins
 * (GET /probe/:id/recent-problems), and Health > Global Probes shows the
 * global probes' to master admins (GET /probe/:id/global-recent-problems).
 * A probe started with PROBE_SEND_RECENT_LOGS=false sends none of it.
 *
 * Everything a probe sends is read strictly and cut to these bounds again
 * here: a probe's key can be held by anyone.
 */

// Where they travel in the body of a probe's check-in (POST /alive).
export const PROBE_RECENT_PROBLEMS_FIELD: string = "recentProblems";

// Where a custom probe's page asks for them, after the probe's id.
export const PROBE_RECENT_PROBLEMS_ROUTE: string = "/recent-problems";

// Where Health > Global Probes asks for a global probe's.
export const GLOBAL_PROBE_RECENT_PROBLEMS_ROUTE: string =
  "/global-recent-problems";

// How long OneUptime keeps what a replica sent.
export const PROBE_RECENT_PROBLEMS_TTL_SECONDS: number = 24 * 60 * 60;

export const MAX_PROBE_RECENT_LOG_LINES: number = 50;
export const MAX_PROBE_RECENT_LOG_LINE_LENGTH: number = 1024;
export const MAX_PROBE_DISCONNECTIONS: number = 20;
export const MAX_PROBE_STARTUP_SETTINGS_LENGTH: number = 8 * 1024;
export const MAX_PROBE_RECENT_PROBLEMS_REPLICAS: number = 20;

// A replica sends its startup settings again this often.
export const PROBE_STARTUP_SETTINGS_RESEND_MS: number = 60 * 60 * 1000;

const MAX_INSTANCE_ID_LENGTH: number = 128;
const MAX_HOSTNAME_LENGTH: number = 255;
const MAX_SELF_TEST_ERROR_LENGTH: number = 300;
const MAX_FAILED_REQUEST_COUNT: number = 1000000000;
const MAX_ELAPSED_MS: number = 24 * 60 * 60 * 1000;

// The level of a line of the probe's log it sends.
export enum ProbeRecentLogLevel {
  Warning = "WARN",
  Error = "ERROR",
}

/*
 * Where a request to OneUptime got stuck, as the probe reads it off its
 * socket: the probe's own ProbeRequestStallPhase, by the same names, which
 * its failure reports and the docs use.
 */
export enum ProbeStallPhase {
  SocketAssignment = "SocketAssignment",
  TcpConnect = "TcpConnect",
  TlsHandshake = "TlsHandshake",
  RequestSend = "RequestSend",
  WaitingForServerResponse = "WaitingForServerResponse",
  ResponseBody = "ResponseBody",
  Unknown = "Unknown",
}

// A stage of the probe's connectivity self-test, in the order it runs them.
export enum ProbeSelfTestStageName {
  Dns = "dns",
  Tcp = "tcp",
  Tls = "tls",
  Http = "http",
}

export enum ProbeSelfTestOutcome {
  Passed = "passed",
  Failed = "failed",
  // Not attempted: a host that is an address, or TLS over a TCP that failed.
  Skipped = "skipped",
}

export interface ProbeRecentLogLine {
  // When the probe logged it, on its clock (ISO 8601).
  time: string;
  level: ProbeRecentLogLevel;
  // As the probe's log has it, redacted.
  message: string;
}

export interface ProbeSelfTestStage {
  stage: ProbeSelfTestStageName;
  outcome: ProbeSelfTestOutcome;
  elapsedInMs: number | null;
  // What failed, in the probe's words.
  error: string | null;
}

export interface ProbeSelfTest {
  // When it ran, on the probe's clock (ISO 8601).
  testedAt: string;
  // Through the probe's proxy: its TCP stage is the hop to the proxy.
  throughProxy: boolean;
  stages: Array<ProbeSelfTestStage>;
}

// A time the probe could not reach OneUptime, from its first failed request.
export interface ProbeDisconnection {
  // When the first request that failed was sent, on the probe's clock.
  from: string;
  // When a request reached OneUptime again, on the probe's clock.
  to: string;
  failedRequestCount: number;
  // Where most of its requests got stuck.
  stalledAt: ProbeStallPhase;
  // The last request's error, in the probe's words.
  error: string | null;
  // The last self-test it ran while it could not.
  selfTest: ProbeSelfTest | null;
}

// What a replica sends with a check-in: what is new since the last one.
export interface ProbeRecentProblemsReport {
  instanceId: string;
  hostname: string;
  // The settings it started with, as text, when sent with this check-in.
  startupSettings: string | null;
  // Oldest first.
  lines: Array<ProbeRecentLogLine>;
  // Oldest first.
  disconnections: Array<ProbeDisconnection>;
}

// What OneUptime keeps of a replica: everything it sent in 24 hours.
export interface ProbeReplicaRecentProblems extends ProbeRecentProblemsReport {
  // When OneUptime last heard from it, on OneUptime's clock (ISO 8601).
  receivedAt: string;
}

// A probe's replicas, the one heard from last first.
export interface ProbeRecentProblems {
  replicas: Array<ProbeReplicaRecentProblems>;
}

// Text no longer than `maxLength`, an ellipsis ending one that was cut.
const cutText: (text: string, maxLength: number) => string = (
  text: string,
  maxLength: number,
): string => {
  if (text.length <= maxLength) {
    return text;
  }

  return `${text.substring(0, Math.max(0, maxLength - 1))}…`;
};

const isObject: (value: unknown) => value is JSONObject = (
  value: unknown,
): value is JSONObject => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const readIso: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const time: number = Date.parse(value);

  return Number.isFinite(time) ? new Date(time).toISOString() : null;
};

const readCount: (value: unknown, max: number) => number | null = (
  value: unknown,
  max: number,
): number | null => {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
    return null;
  }

  return Math.min(Math.round(value), max);
};

// A name on one line: printable, trimmed, cut to `maxLength`.
const readName: (value: unknown, maxLength: number) => string | null = (
  value: unknown,
  maxLength: number,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  // eslint-disable-next-line no-control-regex
  const text: string = value.replace(/[\u0000-\u001f\u007f]/g, "").trim();

  return text ? cutText(text, maxLength) : null;
};

/*
 * Text that may run over lines - a log line, an error, the settings block:
 * its line breaks and tabs kept, other control characters dropped.
 */
const readText: (value: unknown, maxLength: number) => string | null = (
  value: unknown,
  maxLength: number,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = value
    // eslint-disable-next-line no-control-regex
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/g, "")
    .trimEnd();

  return text.trim() ? cutText(text, maxLength) : null;
};

const readEnum: <T extends string>(
  value: unknown,
  values: ReadonlyArray<T>,
) => T | null = <T extends string>(
  value: unknown,
  values: ReadonlyArray<T>,
): T | null => {
  return values.includes(value as T) ? (value as T) : null;
};

export default class ProbeRecentProblemsUtil {
  // Text no longer than `maxLength`, an ellipsis ending one that was cut.
  public static cut(text: string, maxLength: number): string {
    return cutText(text, maxLength);
  }

  public static readLine(value: unknown): ProbeRecentLogLine | null {
    if (!isObject(value)) {
      return null;
    }

    const time: string | null = readIso(value["time"]);
    const level: ProbeRecentLogLevel | null = readEnum(
      value["level"],
      Object.values(ProbeRecentLogLevel),
    );
    const message: string | null = readText(
      value["message"],
      MAX_PROBE_RECENT_LOG_LINE_LENGTH,
    );

    if (!time || !level || !message) {
      return null;
    }

    return { time, level, message };
  }

  public static readSelfTest(value: unknown): ProbeSelfTest | null {
    if (!isObject(value)) {
      return null;
    }

    const testedAt: string | null = readIso(value["testedAt"]);

    if (!testedAt || !Array.isArray(value["stages"])) {
      return null;
    }

    const stages: Array<ProbeSelfTestStage> = [];

    for (const item of value["stages"] as Array<unknown>) {
      if (!isObject(item)) {
        continue;
      }

      const stage: ProbeSelfTestStageName | null = readEnum(
        item["stage"],
        Object.values(ProbeSelfTestStageName),
      );
      const outcome: ProbeSelfTestOutcome | null = readEnum(
        item["outcome"],
        Object.values(ProbeSelfTestOutcome),
      );

      if (
        !stage ||
        !outcome ||
        stages.some((kept: ProbeSelfTestStage): boolean => {
          return kept.stage === stage;
        })
      ) {
        continue;
      }

      stages.push({
        stage,
        outcome,
        elapsedInMs: readCount(item["elapsedInMs"], MAX_ELAPSED_MS),
        error: readText(item["error"], MAX_SELF_TEST_ERROR_LENGTH),
      });
    }

    if (stages.length === 0) {
      return null;
    }

    return {
      testedAt,
      throughProxy: value["throughProxy"] === true,
      stages: ProbeRecentProblemsUtil.inStageOrder(stages),
    };
  }

  /*
   * The probe's own self-test result (ProbeApiDiagnostics
   * .runConnectivitySelfTest) as a ProbeSelfTest: each stage it ran,
   * passed, failed or not attempted, with its time and its error.
   */
  public static fromSelfTestResult(
    result: unknown,
    testedAt: Date,
  ): ProbeSelfTest | null {
    if (!isObject(result)) {
      return null;
    }

    const stageFields: Array<[ProbeSelfTestStageName, string]> = [
      [ProbeSelfTestStageName.Dns, "dnsResolution"],
      [ProbeSelfTestStageName.Tcp, "tcpConnect"],
      [ProbeSelfTestStageName.Tls, "tlsHandshake"],
      [ProbeSelfTestStageName.Http, "httpRequest"],
    ];

    const stages: Array<JSONObject> = [];

    for (const [stage, field] of stageFields) {
      const stageResult: unknown = result[field];

      if (!isObject(stageResult)) {
        continue;
      }

      const outcome: ProbeSelfTestOutcome =
        typeof stageResult["skipped"] === "string" && stageResult["skipped"]
          ? ProbeSelfTestOutcome.Skipped
          : stageResult["ok"] === true
            ? ProbeSelfTestOutcome.Passed
            : ProbeSelfTestOutcome.Failed;

      stages.push({
        stage,
        outcome,
        elapsedInMs: (stageResult["elapsedInMs"] as number) ?? null,
        error:
          outcome === ProbeSelfTestOutcome.Failed
            ? (stageResult["error"] as string) ?? null
            : null,
      });
    }

    return ProbeRecentProblemsUtil.readSelfTest({
      testedAt: testedAt.toISOString(),
      throughProxy: result["throughProxy"] === true,
      stages,
    });
  }

  public static readDisconnection(value: unknown): ProbeDisconnection | null {
    if (!isObject(value)) {
      return null;
    }

    const from: string | null = readIso(value["from"]);
    const to: string | null = readIso(value["to"]);
    const failedRequestCount: number | null = readCount(
      value["failedRequestCount"],
      MAX_FAILED_REQUEST_COUNT,
    );

    if (
      !from ||
      !to ||
      failedRequestCount === null ||
      Date.parse(to) < Date.parse(from)
    ) {
      return null;
    }

    return {
      from,
      to,
      failedRequestCount,
      stalledAt:
        readEnum(value["stalledAt"], Object.values(ProbeStallPhase)) ||
        ProbeStallPhase.Unknown,
      error: readText(value["error"], MAX_PROBE_RECENT_LOG_LINE_LENGTH),
      selfTest: ProbeRecentProblemsUtil.readSelfTest(value["selfTest"]),
    };
  }

  // A replica's report, as a probe sent it: null for anything not this shape.
  public static readReport(value: unknown): ProbeRecentProblemsReport | null {
    if (!isObject(value)) {
      return null;
    }

    const instanceId: string | null = readName(
      value["instanceId"],
      MAX_INSTANCE_ID_LENGTH,
    );

    if (!instanceId) {
      return null;
    }

    const lines: Array<ProbeRecentLogLine> = [];

    for (const item of Array.isArray(value["lines"])
      ? (value["lines"] as Array<unknown>).slice(-MAX_PROBE_RECENT_LOG_LINES)
      : []) {
      const line: ProbeRecentLogLine | null =
        ProbeRecentProblemsUtil.readLine(item);

      if (line) {
        lines.push(line);
      }
    }

    const disconnections: Array<ProbeDisconnection> = [];

    for (const item of Array.isArray(value["disconnections"])
      ? (value["disconnections"] as Array<unknown>).slice(
          -MAX_PROBE_DISCONNECTIONS,
        )
      : []) {
      const disconnection: ProbeDisconnection | null =
        ProbeRecentProblemsUtil.readDisconnection(item);

      if (disconnection) {
        disconnections.push(disconnection);
      }
    }

    return {
      instanceId,
      hostname: readName(value["hostname"], MAX_HOSTNAME_LENGTH) || instanceId,
      startupSettings: readText(
        value["startupSettings"],
        MAX_PROBE_STARTUP_SETTINGS_LENGTH,
      ),
      lines,
      disconnections,
    };
  }

  // What OneUptime keeps of a replica, as kept or answered.
  public static readReplica(value: unknown): ProbeReplicaRecentProblems | null {
    const report: ProbeRecentProblemsReport | null =
      ProbeRecentProblemsUtil.readReport(value);
    const receivedAt: string | null = isObject(value)
      ? readIso(value["receivedAt"])
      : null;

    if (!report || !receivedAt) {
      return null;
    }

    return { ...report, receivedAt };
  }

  // Whether a report holds anything to keep.
  public static isEmpty(report: ProbeRecentProblemsReport): boolean {
    return (
      report.startupSettings === null &&
      report.lines.length === 0 &&
      report.disconnections.length === 0
    );
  }

  // Whether a replica reported a problem: a line or a disconnection.
  public static hasProblems(replica: ProbeRecentProblemsReport): boolean {
    return replica.lines.length > 0 || replica.disconnections.length > 0;
  }

  /*
   * What OneUptime keeps once a replica's report arrives: the lines and
   * disconnections it kept, then the new ones - one it already had (a
   * check-in the probe sent again) once - the latest within the bounds;
   * its startup settings when it sent them, else those it kept.
   */
  public static merge(data: {
    kept: ProbeReplicaRecentProblems | null;
    report: ProbeRecentProblemsReport;
    receivedAt: Date;
  }): ProbeReplicaRecentProblems {
    const kept: ProbeReplicaRecentProblems | null =
      data.kept && data.kept.instanceId === data.report.instanceId
        ? data.kept
        : null;

    const lineKey: (line: ProbeRecentLogLine) => string = (
      line: ProbeRecentLogLine,
    ): string => {
      return `${line.time}\n${line.level}\n${line.message}`;
    };

    const lines: Array<ProbeRecentLogLine> = [...(kept?.lines || [])];
    const lineKeys: Set<string> = new Set(lines.map(lineKey));

    for (const line of data.report.lines) {
      if (!lineKeys.has(lineKey(line))) {
        lineKeys.add(lineKey(line));
        lines.push(line);
      }
    }

    // A disconnection is the one that started then: the later copy is kept.
    const disconnectionsByStart: Map<string, ProbeDisconnection> = new Map();

    for (const disconnection of [
      ...(kept?.disconnections || []),
      ...data.report.disconnections,
    ]) {
      disconnectionsByStart.set(disconnection.from, disconnection);
    }

    const disconnections: Array<ProbeDisconnection> = Array.from(
      disconnectionsByStart.values(),
    ).sort((a: ProbeDisconnection, b: ProbeDisconnection): number => {
      return Date.parse(a.from) - Date.parse(b.from);
    });

    return {
      instanceId: data.report.instanceId,
      hostname: data.report.hostname,
      receivedAt: data.receivedAt.toISOString(),
      startupSettings:
        data.report.startupSettings ?? kept?.startupSettings ?? null,
      lines: lines.slice(-MAX_PROBE_RECENT_LOG_LINES),
      disconnections: disconnections.slice(-MAX_PROBE_DISCONNECTIONS),
    };
  }

  public static toJSON(replica: ProbeReplicaRecentProblems): JSONObject {
    return {
      instanceId: replica.instanceId,
      hostname: replica.hostname,
      receivedAt: replica.receivedAt,
      startupSettings: replica.startupSettings,
      lines: replica.lines.map((line: ProbeRecentLogLine): JSONObject => {
        return { ...line };
      }),
      disconnections: replica.disconnections.map(
        (disconnection: ProbeDisconnection): JSONObject => {
          return {
            ...disconnection,
            selfTest: disconnection.selfTest
              ? {
                  ...disconnection.selfTest,
                  stages: disconnection.selfTest.stages.map(
                    (stage: ProbeSelfTestStage): JSONObject => {
                      return { ...stage };
                    },
                  ),
                }
              : null,
          };
        },
      ),
    };
  }

  /*
   * The answer of GET /probe/:id/recent-problems and
   * /global-recent-problems: no replica when none sent anything in 24
   * hours, or Valkey could not be read.
   */
  public static toAnswer(problems: ProbeRecentProblems): JSONObject {
    return {
      replicas: problems.replicas.map(
        (replica: ProbeReplicaRecentProblems): JSONObject => {
          return ProbeRecentProblemsUtil.toJSON(replica);
        },
      ),
    };
  }

  public static fromAnswer(value: unknown): ProbeRecentProblems {
    const replicas: Array<ProbeReplicaRecentProblems> = [];

    if (isObject(value) && Array.isArray(value["replicas"])) {
      for (const item of (value["replicas"] as Array<unknown>).slice(
        0,
        MAX_PROBE_RECENT_PROBLEMS_REPLICAS,
      )) {
        const replica: ProbeReplicaRecentProblems | null =
          ProbeRecentProblemsUtil.readReplica(item);

        if (replica) {
          replicas.push(replica);
        }
      }
    }

    return { replicas: ProbeRecentProblemsUtil.lastHeardFirst(replicas) };
  }

  // A probe's replicas, the one heard from last first.
  public static lastHeardFirst(
    replicas: Array<ProbeReplicaRecentProblems>,
  ): Array<ProbeReplicaRecentProblems> {
    return [...replicas].sort(
      (
        a: ProbeReplicaRecentProblems,
        b: ProbeReplicaRecentProblems,
      ): number => {
        return (
          Date.parse(b.receivedAt) - Date.parse(a.receivedAt) ||
          a.hostname.localeCompare(b.hostname)
        );
      },
    );
  }

  private static inStageOrder(
    stages: Array<ProbeSelfTestStage>,
  ): Array<ProbeSelfTestStage> {
    const order: Array<ProbeSelfTestStageName> = Object.values(
      ProbeSelfTestStageName,
    );

    return [...stages].sort(
      (a: ProbeSelfTestStage, b: ProbeSelfTestStage): number => {
        return order.indexOf(a.stage) - order.indexOf(b.stage);
      },
    );
  }
}
