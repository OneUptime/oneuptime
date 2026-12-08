import InstanceHealthLogService from "../Services/InstanceHealthLogService";
import logger, { OPERATOR_NOTICE } from "./Logger";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "../../Models/DatabaseModels/InstanceHealthLog";
import { InstallationHealthActionKind } from "../../Types/InstallationHealth/InstallationHealthActions";
import {
  InstanceHealthLogValue,
  InstanceHealthLogWords,
  getInstanceHealthLogColumns,
  getInstanceHealthLogEnglish,
  getInstanceHealthLogWho,
} from "../../Types/InstallationHealth/InstanceHealthLogWords";
import { JSONObject } from "../../Types/JSON";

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
 *
 * What each entry says is a sentence of INSTALLATION_HEALTH_ACTION_AUDIT_WORDS
 * (Types/InstallationHealth/InstanceHealthLogWords), which Instance Logs
 * writes in the reader's language (#12803); the server's log, and the
 * entry's message, say it in English.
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
  [InstallationHealthActionKind.AdoptEncryptionSecret]:
    InstanceHealthLogEventType.EncryptionSecretAdopted,
};

export interface InstallationHealthActionAuditEntry {
  kind: AuditedInstallationHealthActionKind;
  isSucceeded: boolean;
  /*
   * A sentence of INSTALLATION_HEALTH_ACTION_AUDIT_WORDS, and its values:
   * {{who}} is the master admin who ran it, put in here.
   */
  words: string;
  values: Record<string, InstanceHealthLogValue>;
  userId: string | null | undefined;
}

// The entry's words: its sentence, with who ran it.
export function getInstallationHealthActionAuditWords(
  entry: InstallationHealthActionAuditEntry,
): InstanceHealthLogWords {
  return {
    template: entry.words,
    values: {
      ...entry.values,
      who: getInstanceHealthLogWho(entry.userId),
    },
  };
}

// The entry's message, in English, as Instance Logs keeps it.
export function getInstallationHealthActionAuditMessage(
  entry: InstallationHealthActionAuditEntry,
): string {
  return getInstanceHealthLogEnglish(
    getInstallationHealthActionAuditWords(entry),
  );
}

/*
 * What the entry is about, as its metadata keeps it: each value that is a
 * name, an ID or a number, and the action that ran.
 */
const getMetadata: (entry: InstallationHealthActionAuditEntry) => JSONObject = (
  entry: InstallationHealthActionAuditEntry,
): JSONObject => {
  const metadata: JSONObject = {};

  for (const [name, value] of Object.entries(entry.values)) {
    if (typeof value === "string" || typeof value === "number") {
      metadata[name] = value;
    }
  }

  return {
    ...metadata,
    action: entry.kind,
    byUserId: entry.userId || null,
  };
};

export default class InstallationHealthActionAudit {
  /*
   * Records a run. Throws what Postgres refused: the caller logs it, and
   * the run stands.
   */
  public static async record(
    entry: InstallationHealthActionAuditEntry,
  ): Promise<void> {
    const words: InstanceHealthLogWords =
      getInstallationHealthActionAuditWords(entry);
    const message: string = getInstanceHealthLogEnglish(words);
    const columns: { messageTemplate: string; messageValues: JSONObject } =
      getInstanceHealthLogColumns(words);

    logger.info(message, OPERATOR_NOTICE);

    const log: InstanceHealthLog = new InstanceHealthLog();
    log.eventType = EVENT_TYPES[entry.kind];
    log.status = entry.isSucceeded
      ? InstanceHealthLogStatus.Succeeded
      : InstanceHealthLogStatus.Failed;
    log.message = message;
    log.messageTemplate = columns.messageTemplate;
    log.messageValues = columns.messageValues;
    log.metadata = getMetadata(entry);
    log.completedAt = new Date();

    await InstanceHealthLogService.create({
      data: log,
      props: { isRoot: true },
    });
  }
}
