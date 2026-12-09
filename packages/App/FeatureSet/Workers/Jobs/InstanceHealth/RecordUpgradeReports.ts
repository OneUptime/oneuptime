import {
  createInstanceHealthLog,
  getAdminDashboardHealthLink,
  getErrorMessage,
} from "./InstanceHealthNotification";
import { sendResolvedEmailToMasterAdmins } from "./InstanceHealthResolvedEmail";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "Common/Models/DatabaseModels/InstanceHealthLog";
import PostgresAppInstance, {
  DatabaseSource,
} from "Common/Server/Infrastructure/PostgresDatabase";
import InstanceHealthFindingPeriodService from "Common/Server/Services/InstanceHealthFindingPeriodService";
import { readInstanceChanges } from "Common/Server/Utils/InstanceHealth/InstanceChangeReader";
import logger from "Common/Server/Utils/Logger";
import {
  BackupRunKind,
  BackupRunTrigger,
} from "Common/Types/Backup/BackupRunTypes";
import OneUptimeDate from "Common/Types/Date";
import {
  INSTALLATION_HEALTH_HISTORY_MAX_PERIODS,
  InstallationHealthHistoryPeriod,
} from "Common/Types/InstallationHealth/InstallationHealthHistory";
import { InstanceChange } from "Common/Types/InstallationHealth/InstanceChanges";
import {
  getUpgradeReport,
  getUpgradeReportMessage,
  getUpgradeReportSubject,
  hasUpgradeReportNewFix,
  isUpgradeReportDue,
  UPGRADE_REPORT_LOOKBACK_DAYS,
  UPGRADE_REPORT_STARTED_WITHIN_HOURS,
  UpgradeReport,
  UpgradeReportStart,
  UpgradeReportStartedBy,
} from "Common/Types/InstallationHealth/UpgradeReport";
import { JSONObject } from "Common/Types/JSON";
import SafeHtml from "Common/Types/SafeHtml";

/*
 * THE UPGRADE REPORT, WRITTEN ONCE THE NEW RELEASE HAS SETTLED (#12894).
 *
 * After each check of OneUptime Health (RecordFindings), under its lease:
 * each version change of the last UPGRADE_REPORT_LOOKBACK_DAYS that has run
 * for UPGRADE_REPORT_SETTLE_MINUTES and has no report yet gets one - an
 * Upgrade entry in the instance health log, with what Types/
 * InstallationHealth/UpgradeReport says - and every master admin an email
 * of it. Partial when something to fix came with it.
 *
 * Read from what the server keeps anyway: the changes (InstanceChangeEvent),
 * the record of findings (InstanceHealthFindingPeriod), the runs of the
 * migrations (MigrationRun) and the backups taken before upgrades
 * (BackupRun). A read that fails leaves its part out; a report that cannot
 * be written is tried again at the next check. An email that cannot be sent
 * is logged: the entry is the report.
 */

export const UPGRADE_REPORT_HEALTH_ROUTE: string = "/health/instance-logs";

// The most runs of migrations and backups one read takes: a few each upgrade.
const STARTS_READ: number = 500;

const MIGRATION_RUN_STARTS_QUERY: string = `SELECT "appVersion", "startedAt"
  FROM "MigrationRun"
 WHERE "startedAt" >= $1 AND "startedAt" <= $2
 ORDER BY "startedAt" ASC
 LIMIT ${STARTS_READ}`;

const BACKUP_STARTS_QUERY: string = `SELECT "createdAt", "runnerState" -> 'beforeUpgrade' ->> 'toVersion' AS "toVersion"
  FROM "BackupRun"
 WHERE "kind" = '${BackupRunKind.Backup}' AND "trigger" = '${BackupRunTrigger.BeforeUpgrade}'
   AND "deletedAt" IS NULL AND "createdAt" >= $1 AND "createdAt" <= $2
 ORDER BY "createdAt" ASC
 LIMIT ${STARTS_READ}`;

const REPORTED_QUERY: string = `SELECT "metadata" ->> 'versionChangeId' AS "versionChangeId"
  FROM "InstanceHealthLog"
 WHERE "eventType" = '${InstanceHealthLogEventType.Upgrade}'
   AND "deletedAt" IS NULL AND "createdAt" >= $1`;

const toIso: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  const date: Date =
    value instanceof Date ? value : new Date(String(value || ""));

  return Number.isFinite(date.getTime()) ? date.toISOString() : null;
};

// Rows of a query, or none when it cannot run: before the table is there, or a read that failed.
const readRows: (data: {
  dataSource: DatabaseSource | null;
  query: string;
  parameters: Array<unknown>;
  what: string;
}) => Promise<Array<Record<string, unknown>>> = async (data: {
  dataSource: DatabaseSource | null;
  query: string;
  parameters: Array<unknown>;
  what: string;
}): Promise<Array<Record<string, unknown>>> => {
  if (!data.dataSource || !data.dataSource.isInitialized) {
    return [];
  }

  try {
    const rows: unknown = await data.dataSource.query(
      data.query,
      data.parameters,
    );

    return Array.isArray(rows) ? (rows as Array<Record<string, unknown>>) : [];
  } catch (error) {
    logger.warn(
      `OneUptime Health could not read ${data.what} for an upgrade report: ${getErrorMessage(error)}`,
    );
    return [];
  }
};

// Where upgrades began: their runs of migrations, and the backups taken before them.
export async function readUpgradeStarts(data: {
  dataSource: DatabaseSource | null;
  from: Date;
  to: Date;
}): Promise<Array<UpgradeReportStart>> {
  const starts: Array<UpgradeReportStart> = [];

  for (const row of await readRows({
    dataSource: data.dataSource,
    query: MIGRATION_RUN_STARTS_QUERY,
    parameters: [data.from, data.to],
    what: "the runs of the migrations",
  })) {
    const at: string | null = toIso(row["startedAt"]);

    if (at && typeof row["appVersion"] === "string") {
      starts.push({
        toVersion: row["appVersion"],
        at: at,
        startedBy: UpgradeReportStartedBy.Migrations,
      });
    }
  }

  for (const row of await readRows({
    dataSource: data.dataSource,
    query: BACKUP_STARTS_QUERY,
    parameters: [data.from, data.to],
    what: "the backups taken before upgrades",
  })) {
    const at: string | null = toIso(row["createdAt"]);

    if (at && typeof row["toVersion"] === "string") {
      starts.push({
        toVersion: row["toVersion"],
        at: at,
        startedBy: UpgradeReportStartedBy.Backup,
      });
    }
  }

  return starts;
}

// The body of the email: the report in sentences, then the page that keeps it.
export function getUpgradeReportEmailHtml(data: {
  report: UpgradeReport;
  link: string;
}): string {
  const text: string = SafeHtml.escape(getUpgradeReportMessage(data.report));

  if (!data.link) {
    return text;
  }

  const link: string = SafeHtml.escape(data.link);

  return `${text} <br/> <br/> <a href="${link}">${link}</a>`;
}

/*
 * Writes the report of each version change that is due and has none.
 * Returns how many it wrote. `dataSource` and `now` for the tests.
 */
export async function recordUpgradeReports(data?: {
  now?: Date | undefined;
  dataSource?: DatabaseSource | null | undefined;
}): Promise<number> {
  const now: Date = data?.now || OneUptimeDate.getCurrentDate();
  const dataSource: DatabaseSource | null =
    data?.dataSource !== undefined
      ? data.dataSource
      : PostgresAppInstance.getDataSource();
  const from: Date = new Date(
    now.getTime() -
      UPGRADE_REPORT_LOOKBACK_DAYS * 24 * 60 * 60 * 1000 -
      UPGRADE_REPORT_STARTED_WITHIN_HOURS * 60 * 60 * 1000,
  );

  const changes: Array<InstanceChange> = await readInstanceChanges({
    from: from,
    to: now,
    withActorNames: false,
  });
  const due: Array<InstanceChange> = changes.filter(
    (change: InstanceChange): boolean => {
      return isUpgradeReportDue({ change: change, now: now });
    },
  );

  if (due.length === 0) {
    return 0;
  }

  const reported: Set<string> = new Set<string>(
    (
      await readRows({
        dataSource: dataSource,
        query: REPORTED_QUERY,
        parameters: [from],
        what: "the upgrade reports written",
      })
    )
      .map((row: Record<string, unknown>): string => {
        return String(row["versionChangeId"] || "");
      })
      .filter(Boolean),
  );
  const toReport: Array<InstanceChange> = due
    .filter((change: InstanceChange): boolean => {
      return !reported.has(change.id);
    })
    // The oldest first, as they happened.
    .reverse();

  if (toReport.length === 0) {
    return 0;
  }

  const starts: Array<UpgradeReportStart> = await readUpgradeStarts({
    dataSource: dataSource,
    from: from,
    to: now,
  });
  let periods: Array<InstallationHealthHistoryPeriod> = [];

  try {
    periods = await InstanceHealthFindingPeriodService.readPeriods({
      from: from,
      limit: INSTALLATION_HEALTH_HISTORY_MAX_PERIODS,
    });
  } catch (error) {
    logger.warn(
      `OneUptime Health could not read its record of findings for an upgrade report: ${getErrorMessage(error)}`,
    );
  }

  let written: number = 0;

  for (const change of toReport) {
    const report: UpgradeReport = getUpgradeReport({
      change: change,
      changes: changes,
      starts: starts,
      periods: periods,
      now: now,
    });

    const log: InstanceHealthLog = await createInstanceHealthLog({
      eventType: InstanceHealthLogEventType.Upgrade,
      status: hasUpgradeReportNewFix(report)
        ? InstanceHealthLogStatus.Partial
        : InstanceHealthLogStatus.Succeeded,
      message: getUpgradeReportMessage(report),
      completedAt: now,
      metadata: { ...report } as unknown as JSONObject,
    });

    written++;
    logger.info(`OneUptime Health: ${log.message}`);

    try {
      await sendResolvedEmailToMasterAdmins({
        subject: getUpgradeReportSubject(report),
        html: getUpgradeReportEmailHtml({
          report: report,
          link: getAdminDashboardHealthLink(UPGRADE_REPORT_HEALTH_ROUTE),
        }),
      });
    } catch (error) {
      logger.error(
        `OneUptime Health could not email master admins the upgrade report: ${getErrorMessage(error)}`,
      );
    }
  }

  return written;
}
