import { PluralTemplate, translationKey } from "../Translator";

/*
 * WHAT ONLY THE SERVER AND THE CLUSTER SEE, REPORTED BY A SCHEDULED DOCTOR
 * (#12820).
 *
 * OneUptime Health checks OneUptime from inside: its datastores, its jobs,
 * its settings. What only the machine it runs on or the cluster can see - a
 * container that keeps restarting or ran out of memory, the server's disk,
 * the certificate people get at HOST, a pod in CrashLoopBackOff, a migrate
 * Job that failed, a volume that would not mount - `npm run doctor` and
 * diagnose.sh see, and only when someone runs them, usually after users
 * complain.
 *
 * Now they run on a schedule, and report:
 *
 *   - on Docker Compose, npm start schedules `npm run doctor -- --report`
 *     as DOCTOR_SCHEDULE in config.env says (Scripts/Install/
 *     DoctorSchedule.js): the source "host";
 *   - on Kubernetes, the Helm chart's doctor CronJob (doctor.schedule) runs
 *     diagnose.sh --scheduled with a Role that may read the namespace's
 *     pods, Jobs, events and volumes and nothing else - no Secret, no exec,
 *     no log: the source "cluster".
 *
 * Each posts its run's report (Scripts/Install/DoctorReport.schema.json)
 * with the cluster key to POST /api/admin/health/host-checks, and says how
 * often it runs (everyMinutes). Of a report the server keeps only the
 * doctor's own findings to fix or worth a look, and its own checks that
 * could not run: ids, levels, what it found and the fix. Never a finding's
 * details, which hold log lines, nor the report's target, which names the
 * folder and the host. It keeps the last report of each source, with when
 * it came (GlobalConfig.hostChecks), read strictly here, and OneUptime
 * Health says:
 *
 *   - each kind of finding of the last report, under "Seen from the host"
 *     or "Seen from the cluster": the findings of one id are one finding,
 *     whichever containers or pods they are about, so the same finding in
 *     the next report is the same finding. The Workers' record keeps it
 *     open, and master admins are told of it once when it is something to
 *     fix (finding_alerts in Rust), not at every report;
 *   - when no report came for twice the schedule, that the reports
 *     stopped, worth a look. What the last one found is still listed,
 *     worth a look at most: nobody knows whether it is still so, so nobody
 *     is reminded of it;
 *   - each check of the last report the doctor could not make, under what
 *     it found: what was not checked and why, and how to let it run, in the
 *     report's own words (#22232). While there is one, the page never says
 *     that nothing is to look at;
 *   - nothing a week after the last report came: its schedule was turned
 *     off (doctor.schedule.enabled: false), or the install moved. On
 *     Docker Compose, npm start with DOCTOR_SCHEDULE=off tells the server
 *     at once ({ stopped: true, tool } to the same route).
 *
 * A report run by hand (`npm run doctor -- --report`) where none runs on a
 * schedule expects none after it: what it found is listed for a day. Where
 * one does, it is one more of the schedule's reports, and the next is
 * awaited as before.
 *
 * A finding the server says itself - one of its own ids - is said once, by
 * the server. And the doctors that ask the server how it is (POST
 * /api/admin/health/doctor) check the host and the cluster themselves, so
 * the answer they get leaves the reported findings out
 * (withoutReportedChecks).
 *
 * Pure, with no Node or browser APIs.
 */

// Whose view a report is.
export enum HostChecksSource {
  // `npm run doctor -- --report`, on the Docker Compose server.
  Host = "host",
  // The Helm chart's doctor CronJob, diagnose.sh --scheduled, in the cluster.
  Cluster = "cluster",
}

// The doctors that report, by their report's `tool`, and whose view each is.
export const HOST_CHECKS_TOOLS: Readonly<Record<string, HostChecksSource>> = {
  "npm-run-doctor": HostChecksSource.Host,
  "diagnose-sh": HostChecksSource.Cluster,
};

// Where a doctor posts its report, or says its schedule was turned off.
export const HOST_CHECKS_URL_PATH: string = "/api/admin/health/host-checks";

// How often a doctor may run, in minutes: what DOCTOR_SCHEDULE and doctor.schedule.everyMinutes take.
export const HOST_CHECKS_EVERY_MINUTES: ReadonlyArray<number> = [
  5, 10, 15, 30, 60,
];

// Reports stopped once none came for this many times the schedule.
export const HOST_CHECKS_OVERDUE_AFTER_SCHEDULES: number = 2;

// A scheduled report is forgotten this long after it came.
export const HOST_CHECKS_FORGET_AFTER_MS: number = 7 * 24 * 60 * 60 * 1000;

// A report run by hand is listed this long.
export const HOST_CHECKS_BY_HAND_SHOWN_FOR_MS: number = 24 * 60 * 60 * 1000;

// The most findings, and checks that could not run, kept of a report.
export const HOST_CHECKS_FINDINGS_LIMIT: number = 50;
export const HOST_CHECKS_SKIPPED_LIMIT: number = 20;

// The longest text kept of what a finding found, of why a check could not run, and of the fix of either.
export const HOST_CHECK_TEXT_LIMIT: number = 1000;
const COMPONENT_LIMIT: number = 200;

/*
 * The longest the sentences of one kind are said in: within what a browser
 * reads of a value (InstallationHealthUtil.parseAnswer).
 */
const SENTENCES_LIMIT: number = 1800;

// The sentences of one kind said in its words; the rest are counted.
const SENTENCES_SAID: number = 3;

/*
 * A doctor's id, kebab-case as DoctorReport.schema.json has it, and short
 * enough that its finding's id - the source's prefix and it - is read
 * whole in a browser (100 characters).
 */
const HOST_CHECK_ID: RegExp = /^[a-z0-9]+(-[a-z0-9]+)*$/;
const HOST_CHECK_ID_LIMIT: number = 80;

/*
 * The findings' ids on OneUptime Health: each kind of a report's, after its
 * source's prefix, and that its reports stopped. InstallationHealth's
 * catalogue has an entry of each (HostCheck, ClusterCheck,
 * HostChecksOverdue, ClusterChecksOverdue), with the same ids.
 */
export const HOST_CHECK_FINDING_PREFIX: Readonly<
  Record<HostChecksSource, string>
> = {
  [HostChecksSource.Host]: "host-check",
  [HostChecksSource.Cluster]: "cluster-check",
};

export const HOST_CHECKS_OVERDUE_FINDING_ID: Readonly<
  Record<HostChecksSource, string>
> = {
  [HostChecksSource.Host]: "host-checks-overdue",
  [HostChecksSource.Cluster]: "cluster-checks-overdue",
};

// Each source's heading on the card, and the title of its findings.
export const HOST_CHECKS_TITLES: Readonly<Record<HostChecksSource, string>> = {
  [HostChecksSource.Host]: translationKey("Seen from the host"),
  [HostChecksSource.Cluster]: translationKey("Seen from the cluster"),
};

// The card's lines under each source's heading.
export const HOST_CHECKS_LINES: Readonly<{
  scheduled: string;
  byHand: string;
  nothingFound: string;
}> = {
  scheduled: translationKey(
    "Last report {{time}}, from a check that runs every {{every}}.",
  ),
  byHand: translationKey("Last report {{time}}, from a check run by hand."),
  nothingFound: translationKey("Nothing to fix or to look at."),
};

/*
 * How many checks the doctor could not make, over a row of each (#22232):
 * under what it found, or in place of "Nothing to fix or to look at.",
 * which is not known while a check did not run.
 */
export const HOST_CHECKS_SKIPPED: Readonly<{
  afterFindings: PluralTemplate;
  nothingFound: PluralTemplate;
}> = {
  afterFindings: {
    one: translationKey("{{count}} check could not run."),
    other: translationKey("{{count}} checks could not run."),
  },
  nothingFound: {
    one: translationKey(
      "Nothing wrong found, but {{count}} check could not run.",
    ),
    other: translationKey(
      "Nothing wrong found, but {{count}} checks could not run.",
    ),
  },
};

// How often a check runs: "15 minutes", "1 hour".
export const HOST_CHECKS_EVERY: Readonly<{
  minute: { one: string; other: string };
  hour: { one: string; other: string };
}> = {
  minute: {
    one: translationKey("{{count}} minute"),
    other: translationKey("{{count}} minutes"),
  },
  hour: {
    one: translationKey("{{count}} hour"),
    other: translationKey("{{count}} hours"),
  },
};

export type HostCheckLevel = "fix" | "warn";

// A finding of a report: the doctor's own, never its details.
export interface HostCheckFinding {
  // The doctor's id: "container-restarting", "pod-not-ready".
  id: string;
  level: HostCheckLevel;
  // What it is about, when findings of one id can be about more than one thing: a service, a pod.
  component: string | null;
  // What was found, in one English sentence.
  title: string;
  // The fix, in English; null when the doctor gave none.
  fix: string | null;
}

// A check of the doctor's that could not run.
export interface HostCheckSkipped {
  id: string;
  component: string | null;
  // What was not checked and why, in one English sentence; null of a report that only names the check.
  title: string | null;
  // How to let it run, in English; null when the doctor did not say.
  fix: string | null;
}

// The last report of a source, as the server keeps it.
export interface HostChecksReport {
  source: HostChecksSource;
  // When the server took it: what the last report and reports stopping are counted from.
  receivedAt: string;
  // When the doctor began its run, by its own clock.
  checkedAt: string;
  // How often the doctor runs; null for a report run by hand.
  everyMinutes: number | null;
  findings: Array<HostCheckFinding>;
  skipped: Array<HostCheckSkipped>;
}

// What GlobalConfig.hostChecks keeps: the last report of each source.
export type HostChecksState = Partial<
  Record<HostChecksSource, HostChecksReport>
>;

// A report OneUptime Health says now, and whether its reports stopped.
export interface HostChecksFact {
  report: HostChecksReport;
  isOverdue: boolean;
}

/*
 * A check the doctor could not make, as the card says it (#22232): the
 * report's own sentence and fix, in English. Its name alone when that is
 * all there is: a report without the sentence, or the answer of a server
 * of before 19.1.
 */
export interface InstallationHealthSkippedCheck {
  name: string;
  title: string | null;
  fix: string | null;
}

/*
 * What the card says of each source beside its findings (the answer's
 * `hostChecks`): when the last report came, how often the check runs,
 * whether the reports stopped, and the checks it could not run.
 */
export interface InstallationHealthHostChecksLine {
  source: HostChecksSource;
  receivedAt: string;
  everyMinutes: number | null;
  isOverdue: boolean;
  skippedChecks: Array<InstallationHealthSkippedCheck>;
}

/*
 * A finding OneUptime Health lists of a report, before InstallationHealth
 * words it from its catalogue entry: a kind of the report's ("check"), or
 * that the reports stopped ("overdue").
 */
export interface HostCheckFindingSay {
  id: string;
  source: HostChecksSource;
  kind: "check" | "overdue";
  level: HostCheckLevel;
  // A check: what was found, and the fix of the worst, when the doctor gave one.
  findings?: string | undefined;
  fix?: string | null | undefined;
  // Reports stopped: when the last one came, and how often the check runs.
  receivedAt?: string | undefined;
  everyMinutes?: number | undefined;
}

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return typeof value === "object" && value !== null && !Array.isArray(value);
};

// A text as kept: one line, no control character, at most `limit` characters; null when empty.
const readText: (value: unknown, limit: number) => string | null = (
  value: unknown,
  limit: number,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = Array.from(value)
    .map((character: string): string => {
      return character < " " || character === "\u007f" ? " " : character;
    })
    .join("")
    .replace(/\s+/g, " ")
    .trim();

  return text ? text.slice(0, limit) : null;
};

const readTime: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && !Number.isNaN(Date.parse(value))
    ? new Date(value).toISOString()
    : null;
};

const readId: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" &&
    value.length <= HOST_CHECK_ID_LIMIT &&
    HOST_CHECK_ID.test(value)
    ? value
    : null;
};

const readSource: (value: unknown) => HostChecksSource | null = (
  value: unknown,
): HostChecksSource | null => {
  return Object.values(HostChecksSource).includes(value as HostChecksSource)
    ? (value as HostChecksSource)
    : null;
};

// How a sentence ends.
const SENTENCE_END: RegExp = /[.!?:]$/;

// A sentence as said among others: with its end.
const asSentence: (text: string) => string = (text: string): string => {
  return SENTENCE_END.test(text) ? text : `${text}.`;
};

// A list read strictly: the entries that read, at most `limit` of them.
const readList: <T>(
  value: unknown,
  read: (entry: unknown) => T | null,
  limit: number,
) => Array<T> = <T>(
  value: unknown,
  read: (entry: unknown) => T | null,
  limit: number,
): Array<T> => {
  const kept: Array<T> = [];

  for (const entry of Array.isArray(value) ? (value as Array<unknown>) : []) {
    const item: T | null = read(entry);

    if (item !== null && kept.length < limit) {
      kept.push(item);
    }
  }

  return kept;
};

export default class HostChecksUtil {
  // How often a check runs, when it is a schedule a doctor may have: else null.
  public static readEveryMinutes(value: unknown): number | null {
    return typeof value === "number" &&
      HOST_CHECKS_EVERY_MINUTES.includes(value)
      ? value
      : null;
  }

  // The source a report's `tool` is, or null for a doctor that does not report.
  public static sourceOfTool(tool: unknown): HostChecksSource | null {
    return typeof tool === "string" &&
      Object.prototype.hasOwnProperty.call(HOST_CHECKS_TOOLS, tool)
      ? HOST_CHECKS_TOOLS[tool]!
      : null;
  }

  // A finding, read strictly: one to fix or worth a look, with its id and what it found.
  private static readFinding(value: unknown): HostCheckFinding | null {
    if (!isObject(value)) {
      return null;
    }

    const id: string | null = readId(value["id"]);
    const title: string | null = readText(
      value["title"],
      HOST_CHECK_TEXT_LIMIT,
    );
    const level: unknown = value["level"];

    if (!id || !title || (level !== "fix" && level !== "warn")) {
      return null;
    }

    return {
      id: id,
      level: level,
      component: readText(value["component"], COMPONENT_LIMIT),
      title: title,
      fix: readText(value["fix"], HOST_CHECK_TEXT_LIMIT),
    };
  }

  private static readSkipped(value: unknown): HostCheckSkipped | null {
    if (!isObject(value)) {
      return null;
    }

    const id: string | null = readId(value["id"]);

    if (!id) {
      return null;
    }

    return {
      id: id,
      component: readText(value["component"], COMPONENT_LIMIT),
      title: readText(value["title"], HOST_CHECK_TEXT_LIMIT),
      fix: readText(value["fix"], HOST_CHECK_TEXT_LIMIT),
    };
  }

  // Whether an entry of a report is the doctor's own (source "host"), not one it read of the server.
  private static isDoctorsOwn(entry: unknown): boolean {
    return isObject(entry) && entry["source"] === "host";
  }

  /*
   * What a doctor posted, as the server keeps it, or null when it is no
   * report the server takes: { everyMinutes, report }, the report of
   * schemaVersion 1 of npm run doctor or diagnose.sh, and everyMinutes a
   * schedule a doctor may have, or null (or left out) for a run by hand.
   * Only the doctor's own findings to fix or worth a look are kept, and its
   * own checks that could not run, without their details; never more than
   * the limits.
   */
  public static readPost(body: unknown, now: Date): HostChecksReport | null {
    if (!isObject(body) || !isObject(body["report"])) {
      return null;
    }

    const report: Record<string, unknown> = body["report"];
    const source: HostChecksSource | null = HostChecksUtil.sourceOfTool(
      report["tool"],
    );
    const checkedAt: string | null = readTime(report["checkedAt"]);
    const everyMinutes: unknown = body["everyMinutes"];

    if (
      report["schemaVersion"] !== 1 ||
      !source ||
      !checkedAt ||
      !Array.isArray(report["findings"]) ||
      (everyMinutes !== null &&
        everyMinutes !== undefined &&
        HostChecksUtil.readEveryMinutes(everyMinutes) === null)
    ) {
      return null;
    }

    return {
      source: source,
      receivedAt: now.toISOString(),
      checkedAt: checkedAt,
      everyMinutes: HostChecksUtil.readEveryMinutes(everyMinutes),
      findings: readList<HostCheckFinding>(
        report["findings"],
        (entry: unknown): HostCheckFinding | null => {
          return HostChecksUtil.isDoctorsOwn(entry)
            ? HostChecksUtil.readFinding(entry)
            : null;
        },
        HOST_CHECKS_FINDINGS_LIMIT,
      ),
      skipped: readList<HostCheckSkipped>(
        report["skipped"],
        (entry: unknown): HostCheckSkipped | null => {
          return HostChecksUtil.isDoctorsOwn(entry)
            ? HostChecksUtil.readSkipped(entry)
            : null;
        },
        HOST_CHECKS_SKIPPED_LIMIT,
      ),
    };
  }

  /*
   * Whose schedule a doctor says was turned off - { stopped: true, tool } -
   * or null for any other body.
   */
  public static readStopped(body: unknown): HostChecksSource | null {
    return isObject(body) && body["stopped"] === true
      ? HostChecksUtil.sourceOfTool(body["tool"])
      : null;
  }

  // A kept report, read strictly: anything else is none.
  public static readReport(value: unknown): HostChecksReport | null {
    if (!isObject(value)) {
      return null;
    }

    const source: HostChecksSource | null = readSource(value["source"]);
    const receivedAt: string | null = readTime(value["receivedAt"]);
    const checkedAt: string | null = readTime(value["checkedAt"]);

    if (!source || !receivedAt || !checkedAt) {
      return null;
    }

    return {
      source: source,
      receivedAt: receivedAt,
      checkedAt: checkedAt,
      everyMinutes: HostChecksUtil.readEveryMinutes(value["everyMinutes"]),
      findings: readList<HostCheckFinding>(
        value["findings"],
        (entry: unknown): HostCheckFinding | null => {
          return HostChecksUtil.readFinding(entry);
        },
        HOST_CHECKS_FINDINGS_LIMIT,
      ),
      skipped: readList<HostCheckSkipped>(
        value["skipped"],
        (entry: unknown): HostCheckSkipped | null => {
          return HostChecksUtil.readSkipped(entry);
        },
        HOST_CHECKS_SKIPPED_LIMIT,
      ),
    };
  }

  // What GlobalConfig.hostChecks holds, read strictly: each source's report, or none.
  public static readState(value: unknown): HostChecksState {
    const state: HostChecksState = {};

    if (!isObject(value)) {
      return state;
    }

    for (const source of Object.values(HostChecksSource)) {
      const report: HostChecksReport | null = HostChecksUtil.readReport(
        value[source],
      );

      if (report && report.source === source) {
        state[source] = report;
      }
    }

    return state;
  }

  /*
   * The state with a source's report in place of the one it held. A report
   * run by hand where the doctor runs on a schedule keeps the schedule: the
   * next scheduled report is awaited as before, so one run by hand never
   * hides that the schedule stopped.
   */
  public static withReport(
    state: HostChecksState,
    report: HostChecksReport,
  ): HostChecksState {
    return {
      ...state,
      [report.source]: {
        ...report,
        everyMinutes:
          report.everyMinutes === null
            ? state[report.source]?.everyMinutes || null
            : report.everyMinutes,
      },
    };
  }

  // The state without a source's report.
  public static withoutSource(
    state: HostChecksState,
    source: HostChecksSource,
  ): HostChecksState {
    const next: HostChecksState = { ...state };

    delete next[source];

    return next;
  }

  /*
   * The reports OneUptime Health says now, the host's first: each with
   * whether its reports stopped - none came for twice its schedule - and
   * none a week after it came, or a day after one run by hand. A report
   * the server took later than now, by a clock that moved back, is as if
   * just in.
   */
  public static getFacts(
    state: HostChecksState,
    now: Date,
  ): Array<HostChecksFact> {
    const facts: Array<HostChecksFact> = [];

    for (const source of Object.values(HostChecksSource)) {
      const report: HostChecksReport | undefined = state[source];

      if (!report) {
        continue;
      }

      const age: number = Math.max(
        0,
        now.getTime() - Date.parse(report.receivedAt),
      );

      if (report.everyMinutes === null) {
        if (age <= HOST_CHECKS_BY_HAND_SHOWN_FOR_MS) {
          facts.push({ report: report, isOverdue: false });
        }

        continue;
      }

      if (age > HOST_CHECKS_FORGET_AFTER_MS) {
        continue;
      }

      facts.push({
        report: report,
        isOverdue:
          age >
          HOST_CHECKS_OVERDUE_AFTER_SCHEDULES * report.everyMinutes * 60 * 1000,
      });
    }

    return facts;
  }

  /*
   * What OneUptime Health lists of the reports: a finding of each kind of
   * each report - every finding of that id, so the next report's is the
   * same finding whichever pod it is about now - at the worst level of
   * them, with the fix of the worst. While the reports stopped, that they
   * did, and each kind worth a look at most. A kind the server says itself
   * (isServerFinding, by the doctor's id) is left out.
   */
  public static getFindings(data: {
    facts: Array<HostChecksFact>;
    isServerFinding: (id: string) => boolean;
  }): Array<HostCheckFindingSay> {
    const said: Array<HostCheckFindingSay> = [];

    for (const fact of data.facts) {
      const source: HostChecksSource = fact.report.source;

      if (fact.isOverdue && fact.report.everyMinutes !== null) {
        said.push({
          id: HOST_CHECKS_OVERDUE_FINDING_ID[source],
          source: source,
          kind: "overdue",
          level: "warn",
          receivedAt: fact.report.receivedAt,
          everyMinutes: fact.report.everyMinutes,
        });
      }

      const kinds: Map<string, Array<HostCheckFinding>> = new Map<
        string,
        Array<HostCheckFinding>
      >();

      for (const finding of fact.report.findings) {
        if (data.isServerFinding(finding.id)) {
          continue;
        }

        kinds.set(finding.id, [...(kinds.get(finding.id) || []), finding]);
      }

      for (const [id, findings] of kinds) {
        const worstFirst: Array<HostCheckFinding> = [
          ...findings.filter((finding: HostCheckFinding): boolean => {
            return finding.level === "fix";
          }),
          ...findings.filter((finding: HostCheckFinding): boolean => {
            return finding.level !== "fix";
          }),
        ];
        const worst: HostCheckFinding = worstFirst[0]!;

        said.push({
          id: `${HOST_CHECK_FINDING_PREFIX[source]}-${id}`,
          source: source,
          kind: "check",
          level: fact.isOverdue ? "warn" : worst.level,
          findings: HostChecksUtil.sentencesOf(worstFirst),
          fix: worst.fix,
        });
      }
    }

    return said;
  }

  /*
   * What a kind's findings say, in one text: each one's sentence - after
   * what it is about, when the sentence does not name it - the first few,
   * and how many more.
   */
  public static sentencesOf(findings: Array<HostCheckFinding>): string {
    const sentences: Array<string> = [];

    for (const finding of findings) {
      const sentence: string = asSentence(
        finding.component && !finding.title.includes(finding.component)
          ? `${finding.component}: ${finding.title}`
          : finding.title,
      );

      if (!sentences.includes(sentence)) {
        sentences.push(sentence);
      }
    }

    const more: number = sentences.length - SENTENCES_SAID;
    const text: string = `${sentences.slice(0, SENTENCES_SAID).join(" ")}${
      more > 0 ? ` And ${more} more.` : ""
    }`;

    return text.length > SENTENCES_LIMIT
      ? `${text.slice(0, SENTENCES_LIMIT - 3)}...`
      : text;
  }

  /*
   * Whose view a finding of OneUptime Health is, when it is one of the
   * scheduled doctor's - a kind of its reports, or that they stopped - and
   * null for any other.
   */
  public static sourceOfFindingId(id: string): HostChecksSource | null {
    for (const source of Object.values(HostChecksSource)) {
      if (
        id === HOST_CHECKS_OVERDUE_FINDING_ID[source] ||
        id.startsWith(`${HOST_CHECK_FINDING_PREFIX[source]}-`)
      ) {
        return source;
      }
    }

    return null;
  }

  // Whether a finding of OneUptime Health is a kind the scheduled doctor reported.
  public static isReportedCheckId(id: string): boolean {
    return Object.values(HostChecksSource).some(
      (source: HostChecksSource): boolean => {
        return id.startsWith(`${HOST_CHECK_FINDING_PREFIX[source]}-`);
      },
    );
  }

  /*
   * An answer without the kinds the scheduled doctor reported: the doctors
   * that ask the server how it is (npm run doctor, diagnose.sh, helm test)
   * check the host and the cluster themselves, now, and would say each
   * twice. That the reports stopped is kept: only the server knows.
   */
  public static withoutReportedChecks<
    T extends { findings: Array<{ id: string }> },
  >(answer: T): T {
    return {
      ...answer,
      findings: answer.findings.filter((finding: { id: string }): boolean => {
        return !HostChecksUtil.isReportedCheckId(finding.id);
      }),
    };
  }

  // The card's line of each report OneUptime Health says.
  public static getLines(
    facts: Array<HostChecksFact>,
  ): Array<InstallationHealthHostChecksLine> {
    return facts.map(
      (fact: HostChecksFact): InstallationHealthHostChecksLine => {
        return {
          source: fact.report.source,
          receivedAt: fact.report.receivedAt,
          everyMinutes: fact.report.everyMinutes,
          isOverdue: fact.isOverdue,
          skippedChecks: fact.report.skipped.map(
            (check: HostCheckSkipped): InstallationHealthSkippedCheck => {
              return {
                name: check.component || check.id,
                title: check.title === null ? null : asSentence(check.title),
                fix: check.fix,
              };
            },
          ),
        };
      },
    );
  }

  /*
   * The checks of a line that could not run, read strictly. A server of
   * before 19.1 answers their names alone (`skipped`).
   */
  private static readSkippedChecks(
    line: Record<string, unknown>,
  ): Array<InstallationHealthSkippedCheck> {
    return readList<InstallationHealthSkippedCheck>(
      Array.isArray(line["skippedChecks"])
        ? line["skippedChecks"]
        : line["skipped"],
      (entry: unknown): InstallationHealthSkippedCheck | null => {
        const check: Record<string, unknown> = isObject(entry)
          ? entry
          : { name: entry };
        const name: string | null = readText(check["name"], COMPONENT_LIMIT);

        return name
          ? {
              name: name,
              title: readText(check["title"], HOST_CHECK_TEXT_LIMIT),
              fix: readText(check["fix"], HOST_CHECK_TEXT_LIMIT),
            }
          : null;
      },
      HOST_CHECKS_SKIPPED_LIMIT,
    );
  }

  // The card's lines of a server's answer, read strictly: none from an older server.
  public static readLines(
    value: unknown,
  ): Array<InstallationHealthHostChecksLine> {
    const lines: Array<InstallationHealthHostChecksLine> = [];

    for (const entry of Array.isArray(value) ? (value as Array<unknown>) : []) {
      if (!isObject(entry)) {
        continue;
      }

      const source: HostChecksSource | null = readSource(entry["source"]);
      const receivedAt: string | null = readTime(entry["receivedAt"]);

      if (
        !source ||
        !receivedAt ||
        lines.some((line: InstallationHealthHostChecksLine): boolean => {
          return line.source === source;
        })
      ) {
        continue;
      }

      const everyMinutes: number | null = HostChecksUtil.readEveryMinutes(
        entry["everyMinutes"],
      );

      lines.push({
        source: source,
        receivedAt: receivedAt,
        everyMinutes: everyMinutes,
        isOverdue: everyMinutes !== null && entry["isOverdue"] === true,
        skippedChecks: HostChecksUtil.readSkippedChecks(entry),
      });
    }

    return lines;
  }

  // How many checks the doctors could not make, over the views of an answer.
  public static countSkippedChecks(
    lines: Array<InstallationHealthHostChecksLine>,
  ): number {
    return lines.reduce(
      (count: number, line: InstallationHealthHostChecksLine): number => {
        return count + line.skippedChecks.length;
      },
      0,
    );
  }

  // How often a check runs, in the words of a count: 15 minutes, or 1 hour.
  public static getEvery(everyMinutes: number): {
    one: string;
    other: string;
    count: number;
  } {
    return everyMinutes % 60 === 0
      ? { ...HOST_CHECKS_EVERY.hour, count: everyMinutes / 60 }
      : { ...HOST_CHECKS_EVERY.minute, count: everyMinutes };
  }
}
