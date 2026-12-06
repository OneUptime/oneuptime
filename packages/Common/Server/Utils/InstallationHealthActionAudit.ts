import InstanceHealthLogService from "../Services/InstanceHealthLogService";
import logger, { OPERATOR_NOTICE } from "./Logger";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "../../Models/DatabaseModels/InstanceHealthLog";
import { InstallationHealthActionKind } from "../../Types/InstallationHealth/InstallationHealthActions";
import { JSONObject } from "../../Types/JSON";
import { fillTemplate } from "../../Types/Translator";

/*
 * THE AUDIT TRAIL OF THE FIXES A MASTER ADMIN RUNS FROM ONEUPTIME HEALTH
 * (#12802, Types/InstallationHealth/InstallationHealthActions).
 *
 * Each turns a setting on, sends an email, runs migrations or ends work in
 * a datastore. So each run is recorded where master admins read what was
 * done to this install: OneUptime Health > Instance Logs (InstanceHealthLog),
 * with who ran it, on what, and how it went - and in the server's log,
 * whatever LOG_LEVEL is, as a master admin's other actions are
 * (RaisedLogLevelAudit, QueueFailedJobsAudit). Entries are only added, never
 * changed. Retrying a queue's failed jobs is recorded by
 * QueueFailedJobsAudit, as on Background Queues.
 */

export type AuditedInstallationHealthActionKind = Exclude<
  InstallationHealthActionKind,
  InstallationHealthActionKind.RetryFailedJobs
>;

const EVENT_TYPES: Record<
  AuditedInstallationHealthActionKind,
  InstanceHealthLogEventType
> = {
  [InstallationHealthActionKind.EnableClickhousePruning]:
    InstanceHealthLogEventType.ClickHousePruningTurnedOn,
  [InstallationHealthActionKind.SendTestEmail]:
    InstanceHealthLogEventType.TestEmailSent,
  [InstallationHealthActionKind.RerunPendingMigrations]:
    InstanceHealthLogEventType.PendingMigrationsRun,
  [InstallationHealthActionKind.KillClickhouseMutation]:
    InstanceHealthLogEventType.ClickHouseMutationKilled,
  [InstallationHealthActionKind.TerminatePostgresBackend]:
    InstanceHealthLogEventType.PostgresProcessEnded,
};

/*
 * What each entry says, in English with {{placeholders}}: {{who}} is the
 * master admin who ran it.
 */
export const INSTALLATION_HEALTH_ACTION_AUDIT_WORDS: {
  pruningOn: string;
  testEmailAccepted: string;
  testEmailRefused: string;
  testEmailNotSetUp: string;
  migrationsStarted: string;
  mutationKilled: string;
  processEnded: string;
  failed: string;
} = {
  pruningOn:
    "{{who}} turned on automatic pruning of ClickHouse from OneUptime Health: it starts once a disk is {{trigger}}% full, and deletes the oldest telemetry until it is {{target}}% full.",
  testEmailAccepted:
    "{{who}} sent a test email to {{email}} from OneUptime Health, and {{sentThrough}} took it.",
  testEmailRefused:
    "{{who}} sent a test email to {{email}} from OneUptime Health, and {{sentThrough}} refused it: {{reason}}",
  testEmailNotSetUp:
    "{{who}} sent a test email to {{email}} from OneUptime Health, and nothing was sent: {{reason}}",
  migrationsStarted:
    "{{who}} ran the pending migrations from OneUptime Health, on this server.",
  mutationKilled:
    "{{who}} killed mutation {{mutation}} of {{database}}.{{table}} in ClickHouse from OneUptime Health.",
  processEnded:
    "{{who}} ended PostgreSQL process {{pid}}, which held a lock other queries waited on, from OneUptime Health.",
  failed:
    "{{who}} ran {{action}} from OneUptime Health, and it failed: {{reason}}",
};

// Who ran it, as a sentence starts with them.
export const getInstallationHealthActionAuditWho: (
  userId: string | null | undefined,
) => string = (userId: string | null | undefined): string => {
  return userId ? `Master admin ${userId}` : "A master admin";
};

export interface InstallationHealthActionAuditEntry {
  kind: AuditedInstallationHealthActionKind;
  isSucceeded: boolean;
  // A sentence of INSTALLATION_HEALTH_ACTION_AUDIT_WORDS, and its values.
  words: string;
  values: Record<string, string>;
  userId: string | null | undefined;
}

// The entry's message, in English, as Instance Logs keeps it.
export function getInstallationHealthActionAuditMessage(
  entry: InstallationHealthActionAuditEntry,
): string {
  return fillTemplate(entry.words, {
    ...entry.values,
    who: getInstallationHealthActionAuditWho(entry.userId),
  });
}

export default class InstallationHealthActionAudit {
  /*
   * Records a run. Throws what Postgres refused: the caller logs it, and
   * the run stands.
   */
  public static async record(
    entry: InstallationHealthActionAuditEntry,
  ): Promise<void> {
    const message: string = getInstallationHealthActionAuditMessage(entry);

    logger.info(message, OPERATOR_NOTICE);

    const metadata: JSONObject = {
      action: entry.kind,
      ...entry.values,
      byUserId: entry.userId || null,
    };

    const log: InstanceHealthLog = new InstanceHealthLog();
    log.eventType = EVENT_TYPES[entry.kind];
    log.status = entry.isSucceeded
      ? InstanceHealthLogStatus.Succeeded
      : InstanceHealthLogStatus.Failed;
    log.message = message;
    log.metadata = metadata;
    log.completedAt = new Date();

    await InstanceHealthLogService.create({
      data: log,
      props: { isRoot: true },
    });
  }
}
