import InstallationHealthUtil, {
  CLICKHOUSE_DISK_FIX_FREE_PERCENT,
  CLICKHOUSE_DISK_WARN_FREE_PERCENT,
  INSTALLATION_HEALTH_ADMIN_PATHS,
  INSTALLATION_HEALTH_BEHIND_BY,
  INSTALLATION_HEALTH_CHECK_TITLES,
  INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX,
  INSTALLATION_HEALTH_GLOBAL_PROBE_DISCONNECTED_WORDS,
  INSTALLATION_HEALTH_GUIDES,
  INSTALLATION_HEALTH_MONITORS_CHECKED_BY_NO_OTHER_PROBE,
  INSTALLATION_HEALTH_MONITORS_CHECKED_FROM_FEWER_PROBES,
  INSTALLATION_HEALTH_UNCHECKED_FIX,
  INSTALLATION_HEALTH_UNCHECKED_WORDS,
  INSTALLATION_HEALTH_UNUSED_GLOBAL_PROBE_FIX,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthCheck,
  InstallationHealthFindingId,
  InstallationHealthUncheckedReason,
  QUEUE_BACKLOG_LIMIT,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  INSTALLATION_HEALTH_ACTION_DONE_WORDS,
  INSTALLATION_HEALTH_ACTION_WORDS,
} from "../../../Types/InstallationHealth/InstallationHealthActions";
import {
  INSTALLATION_HEALTH_MIGRATIONS,
  INSTALLATION_HEALTH_DATABASE_MIGRATED_BY_WORDS,
} from "../../../Types/InstallationHealth/DatabaseAheadHealth";
import {
  INSTALLATION_HEALTH_ACTION_AUDIT_WORDS,
  INSTANCE_HEALTH_LOG_WHO,
  RAISED_LOG_LEVEL_AUDIT_SERVICES,
  RAISED_LOG_LEVEL_AUDIT_WORDS,
} from "../../../Types/InstallationHealth/InstanceHealthLogWords";
import {
  INSTALLATION_HEALTH_BACKGROUND_JOBS_FAILING_WORDS,
  INSTALLATION_HEALTH_QUEUE_JOB_FAILURES,
  QUEUE_JOB_FAILURES_FAILING_COUNT,
  QUEUE_JOB_FAILURES_RECENT_MS,
} from "../../../Types/InstallationHealth/QueueJobFailuresHealth";
import {
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS,
  INSTALLATION_HEALTH_SCHEDULED_JOBS,
} from "../../../Types/InstallationHealth/QueueWorkersHealth";
import { INSTALLATION_HEALTH_SELF_HEARTBEAT_REFUSED_WORDS } from "../../../Types/InstallationHealth/SelfHeartbeatHealth";
import {
  INSTALLATION_HEALTH_TRUSTED_CA_EXPIRING_WORDS,
  INSTALLATION_HEALTH_TRUSTED_CA_NO_CERTIFICATES_WORDS,
} from "../../../Types/InstallationHealth/TrustedCaCertificatesHealth";
import { GLOBAL_PROBE_LEFT_BEHIND_AFTER_MS } from "../../../Types/Probe/GlobalProbesDisconnected";
import { PRESET_TITLES } from "../../../Types/Product/ServerProducts";
import { ServerInstallKind } from "../../../Types/ServerSetup/ServerInstallKind";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE RUST SERVER WORDS ITS FINDINGS AS THIS CATALOGUE DOES (#14399).
 *
 * The Admin Dashboard reads OneUptime Health's answer with
 * InstallationHealthUtil.parseAnswer, which keeps a finding only with its
 * `title` and `words`, and translates both by the key they are: words the
 * catalogue does not hold are shown untranslated, and a finding without them
 * is left out. The Rust server (ou-admin) writes each finding from its own
 * copy of the catalogue - every finding's title, words, fix and guide, each
 * check's title, why a check could not run, the words its findings, fixes
 * and Instance Logs entries choose between, the pages and guides they link
 * to, and the limits they are judged by - kept in
 * rust/crates/ou-admin/src/health_catalogue.json, which it builds in.
 *
 * This holds that file to the catalogue: a finding, a check or a sentence
 * added or changed here fails this until the file is written again -
 * UPDATE_RUST_HEALTH_CATALOGUE=1 npx jest RustHealthCatalogue writes it.
 */

const REPOSITORY_DIRECTORY: string = path.resolve(__dirname, "../../../../..");
const RUST_CATALOGUE_FILE: string = path.join(
  REPOSITORY_DIRECTORY,
  "rust/crates/ou-admin/src/health_catalogue.json",
);

type CatalogueEntry = {
  title: string;
  words: string;
  fix: string;
  fixOn?: Record<string, string>;
  guide: string;
  guideOn?: Record<string, string>;
};

const sortedObject: <T>(entries: Array<[string, T]>) => Record<string, T> = <T>(
  entries: Array<[string, T]>,
): Record<string, T> => {
  const sorted: Array<[string, T]> = [...entries].sort(
    (left: [string, T], right: [string, T]): number => {
      return left[0] < right[0] ? -1 : left[0] > right[0] ? 1 : 0;
    },
  );
  return Object.fromEntries(sorted) as Record<string, T>;
};

const catalogue: () => Record<string, unknown> = (): Record<
  string,
  unknown
> => {
  const findings: Array<[string, CatalogueEntry]> = (
    Object.values(InstallationHealthFindingId) as Array<string>
  ).map((id: string): [string, CatalogueEntry] => {
    const words: CatalogueEntry = INSTALLATION_HEALTH_WORDS[
      id as InstallationHealthFindingId
    ] as unknown as CatalogueEntry;
    const entry: CatalogueEntry = {
      title: words.title,
      words: words.words,
      fix: words.fix,
      guide: words.guide,
    };
    if (words.fixOn) {
      entry.fixOn = sortedObject(Object.entries(words.fixOn));
    }
    if (words.guideOn) {
      entry.guideOn = sortedObject(Object.entries(words.guideOn));
    }
    return [id, entry];
  });

  return {
    findings: sortedObject(findings),
    // Every check, in the order the catalogue lists them: the order a reader lists those that could not run.
    checks: (Object.values(InstallationHealthCheck) as Array<string>).map(
      (check: string): { check: string; title: string } => {
        return {
          check: check,
          title:
            INSTALLATION_HEALTH_CHECK_TITLES[check as InstallationHealthCheck],
        };
      },
    ),
    uncheckedWords: sortedObject(
      (Object.values(InstallationHealthUncheckedReason) as Array<string>).map(
        (reason: string): [string, string] => {
          return [
            reason,
            INSTALLATION_HEALTH_UNCHECKED_WORDS[
              reason as InstallationHealthUncheckedReason
            ],
          ];
        },
      ),
    ),
    uncheckedFix: sortedObject(
      Object.entries(INSTALLATION_HEALTH_UNCHECKED_FIX),
    ),
    // A ClickHouse disk short of room: what to do, by install kind (clickhouseDiskFix).
    clickhouseDiskFix: sortedObject(
      Object.entries({
        [ServerInstallKind.Kubernetes]:
          INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.kubernetes,
        [ServerInstallKind.DockerCompose]:
          INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.dockerCompose,
        [ServerInstallKind.DockerComposeQuickstart]:
          INSTALLATION_HEALTH_CLICKHOUSE_DISK_FIX.dockerComposeQuickstart,
      }),
    ),
    actionDoneWords: sortedObject(
      Object.entries(INSTALLATION_HEALTH_ACTION_DONE_WORDS),
    ),
    actionWords: sortedObject(Object.entries(INSTALLATION_HEALTH_ACTION_WORDS)),
    actionAuditWords: sortedObject(
      Object.entries(INSTALLATION_HEALTH_ACTION_AUDIT_WORDS),
    ),
    adminPaths: sortedObject(Object.entries(INSTALLATION_HEALTH_ADMIN_PATHS)),
    guides: sortedObject(Object.entries(INSTALLATION_HEALTH_GUIDES)),
    // The words a finding chooses between, by "<group>.<case>".
    words: sortedObject(
      Object.entries({
        noQueueWorkers: INSTALLATION_HEALTH_NO_QUEUE_WORKERS_WORDS,
        backgroundJobsFailing:
          INSTALLATION_HEALTH_BACKGROUND_JOBS_FAILING_WORDS,
        globalProbeDisconnected:
          INSTALLATION_HEALTH_GLOBAL_PROBE_DISCONNECTED_WORDS,
        instanceHealthLogWho: INSTANCE_HEALTH_LOG_WHO,
        // A raised log level's entries in Instance Logs, and the services they name (#12835).
        raisedLogLevelAudit: RAISED_LOG_LEVEL_AUDIT_WORDS,
        raisedLogLevelAuditServices: RAISED_LOG_LEVEL_AUDIT_SERVICES,
      }).flatMap(
        ([group, cases]: [string, Record<string, string>]): Array<
          [string, string]
        > => {
          return Object.entries(cases).map(
            ([name, words]: [string, string]): [string, string] => {
              return [`${group}.${name}`, words];
            },
          );
        },
      ),
    ),
    sentences: sortedObject(
      Object.entries({
        selfHeartbeatRefused: INSTALLATION_HEALTH_SELF_HEARTBEAT_REFUSED_WORDS,
        databaseMigratedBy: INSTALLATION_HEALTH_DATABASE_MIGRATED_BY_WORDS,
        unusedGlobalProbeFix: INSTALLATION_HEALTH_UNUSED_GLOBAL_PROBE_FIX,
        trustedCaNoCertificates:
          INSTALLATION_HEALTH_TRUSTED_CA_NO_CERTIFICATES_WORDS,
        trustedCaExpiring: INSTALLATION_HEALTH_TRUSTED_CA_EXPIRING_WORDS,
      }),
    ),
    plurals: sortedObject(
      Object.entries({
        scheduledJobs: INSTALLATION_HEALTH_SCHEDULED_JOBS,
        queueJobFailures: INSTALLATION_HEALTH_QUEUE_JOB_FAILURES,
        migrations: INSTALLATION_HEALTH_MIGRATIONS,
        monitorsCheckedByNoOtherProbe:
          INSTALLATION_HEALTH_MONITORS_CHECKED_BY_NO_OTHER_PROBE,
        monitorsCheckedFromFewerProbes:
          INSTALLATION_HEALTH_MONITORS_CHECKED_FROM_FEWER_PROBES,
        days: INSTALLATION_HEALTH_BEHIND_BY.day,
      }).map(
        ([name, words]: [string, { one: string; other: string }]): [
          string,
          { one: string; other: string },
        ] => {
          return [name, { one: words.one, other: words.other }];
        },
      ),
    ),
    presetTitles: sortedObject(Object.entries(PRESET_TITLES)),
    limits: {
      queueBacklog: QUEUE_BACKLOG_LIMIT,
      clickhouseDiskWarnFreePercent: CLICKHOUSE_DISK_WARN_FREE_PERCENT,
      clickhouseDiskFixFreePercent: CLICKHOUSE_DISK_FIX_FREE_PERCENT,
      queueJobFailuresFailingCount: QUEUE_JOB_FAILURES_FAILING_COUNT,
      queueJobFailuresRecentMs: QUEUE_JOB_FAILURES_RECENT_MS,
      globalProbeLeftBehindAfterMs: GLOBAL_PROBE_LEFT_BEHIND_AFTER_MS,
    },
  };
};

const expectedFile: () => string = (): string => {
  return `${JSON.stringify(catalogue(), null, 2)}\n`;
};

describe("the Rust server's copy of OneUptime Health's catalogue", () => {
  test("rust/crates/ou-admin/src/health_catalogue.json is the catalogue", () => {
    const expected: string = expectedFile();

    if (process.env["UPDATE_RUST_HEALTH_CATALOGUE"] === "1") {
      fs.writeFileSync(RUST_CATALOGUE_FILE, expected);
    }

    const actual: string = fs.existsSync(RUST_CATALOGUE_FILE)
      ? fs.readFileSync(RUST_CATALOGUE_FILE, "utf8")
      : "";

    // Written again with UPDATE_RUST_HEALTH_CATALOGUE=1 npx jest RustHealthCatalogue.
    expect(actual).toBe(expected);
  });

  test("names every finding's guide, as a finding of the catalogue is given one", () => {
    for (const id of Object.values(InstallationHealthFindingId)) {
      expect(InstallationHealthUtil.getGuide(id, undefined)).toBe(
        INSTALLATION_HEALTH_WORDS[id].guide,
      );
    }
  });
});
