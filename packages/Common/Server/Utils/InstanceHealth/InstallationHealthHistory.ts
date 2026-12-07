import InstanceHealthCheckRunService, {
  InstanceHealthCheckRunRead,
} from "../../Services/InstanceHealthCheckRunService";
import InstanceHealthFindingPeriodService from "../../Services/InstanceHealthFindingPeriodService";
import InstanceChangeEventService from "../../Services/InstanceChangeEventService";
import { readInstanceChanges } from "./InstanceChangeReader";
import OneUptimeDate from "../../../Types/Date";
import {
  INSTALLATION_HEALTH_FINDING_ID_MAX_LENGTH,
  InstallationHealthAnswer,
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  getInstallationHealthCheckGaps,
  getInstallationHealthDayScores,
  getInstallationHealthFindingKind,
  getInstallationHealthHistoryDays,
  getInstallationHealthHistoryTimezone,
  getInstallationHealthHistoryWindow,
  InstallationHealthHistoryAnswer,
  InstallationHealthHistoryPeriod,
  InstallationHealthOpenPeriod,
  InstallationHealthPeriodChanges,
  InstallationHealthRecordedCheck,
  InstallationHealthTransition,
  INSTALLATION_HEALTH_HISTORY_MAX_PERIODS,
  isInstallationHealthHistoryRecording,
  planInstallationHealthPeriodChanges,
} from "../../../Types/InstallationHealth/InstallationHealthHistory";
import { InstanceChange } from "../../../Types/InstallationHealth/InstanceChanges";

/*
 * THE RECORD OF WHAT NEEDED ATTENTION, ON THE SERVER (#12786).
 *
 * recordInstallationHealthCheck keeps one answer of the doctor: the periods
 * it opens, sees again, clears and closes (InstallationHealthHistory's
 * rules), and the check itself. The Workers call it every 5 minutes under
 * their lease (InstanceHealth:RecordFindings); nothing else writes the
 * record, so a page or a script asking for the answer changes nothing.
 *
 * It returns what the check changed: the periods it opened and closed, and
 * every period open after it. That is where a job that tells master admins
 * of a finding once when it opens and once when it clears (#12788) reads
 * its transitions, after the record has them.
 */

/*
 * A key longer than its column is kept by its start: no finding id comes
 * near. An answer is read back with ids of the same length (#13110), so a
 * reader finds the period of every finding it lists.
 */
const toStoredKey: (findingKey: string) => string = (
  findingKey: string,
): string => {
  return findingKey.length > INSTALLATION_HEALTH_FINDING_ID_MAX_LENGTH
    ? findingKey.slice(0, INSTALLATION_HEALTH_FINDING_ID_MAX_LENGTH)
    : findingKey;
};

const toTransition: (data: {
  findingKey: string;
  level: InstallationHealthLevel;
  openedAt: Date;
  closedAt: Date | null;
  checkCount: number;
  finding: InstallationHealthFinding;
}) => InstallationHealthTransition = (data: {
  findingKey: string;
  level: InstallationHealthLevel;
  openedAt: Date;
  closedAt: Date | null;
  checkCount: number;
  finding: InstallationHealthFinding;
}): InstallationHealthTransition => {
  return {
    findingKey: data.findingKey,
    kind: getInstallationHealthFindingKind(data.findingKey),
    level: data.level,
    openedAt: data.openedAt,
    closedAt: data.closedAt,
    checkCount: data.checkCount,
    finding: data.finding,
  };
};

export async function recordInstallationHealthCheck(
  answer: InstallationHealthAnswer,
): Promise<InstallationHealthRecordedCheck> {
  const parsedCheckedAt: Date = new Date(answer.checkedAt);
  const checkedAt: Date = Number.isFinite(parsedCheckedAt.getTime())
    ? parsedCheckedAt
    : OneUptimeDate.getCurrentDate();

  const storedAnswer: InstallationHealthAnswer = {
    ...answer,
    findings: answer.findings.map(
      (finding: InstallationHealthFinding): InstallationHealthFinding => {
        const key: string = toStoredKey(finding.id);
        return key === finding.id ? finding : { ...finding, id: key };
      },
    ),
  };

  const openPeriods: Array<InstallationHealthOpenPeriod> =
    await InstanceHealthFindingPeriodService.readOpenPeriods();

  const changes: InstallationHealthPeriodChanges =
    planInstallationHealthPeriodChanges({
      openPeriods: openPeriods,
      answer: storedAnswer,
      checkedAt: checkedAt,
    });

  const openByKey: Map<string, InstallationHealthOpenPeriod> = new Map<
    string,
    InstallationHealthOpenPeriod
  >(
    openPeriods.map(
      (
        period: InstallationHealthOpenPeriod,
      ): [string, InstallationHealthOpenPeriod] => {
        return [period.findingKey, period];
      },
    ),
  );

  const recorded: InstallationHealthRecordedCheck = {
    checkedAt: checkedAt,
    isComplete: changes.isComplete,
    opened: [],
    closed: [],
    open: [],
  };

  for (const toOpen of changes.toOpen) {
    const isOpened: boolean =
      await InstanceHealthFindingPeriodService.openPeriod({
        findingKey: toOpen.findingKey,
        kind: toOpen.kind,
        finding: toOpen.finding,
        checkedAt: checkedAt,
      });

    if (!isOpened) {
      // Another writer opened it first: it is theirs to record.
      continue;
    }

    const transition: InstallationHealthTransition = toTransition({
      findingKey: toOpen.findingKey,
      level: toOpen.finding.level,
      openedAt: checkedAt,
      closedAt: null,
      checkCount: 1,
      finding: toOpen.finding,
    });

    recorded.opened.push(transition);
    recorded.open.push(transition);
  }

  for (const seen of changes.seen) {
    await InstanceHealthFindingPeriodService.markSeen({
      id: seen.id,
      finding: seen.finding,
      level: seen.level,
      isWorse: seen.isWorse,
      checkedAt: checkedAt,
    });

    recorded.open.push(
      toTransition({
        findingKey: seen.findingKey,
        level: seen.level,
        openedAt: openByKey.get(seen.findingKey)?.openedAt || checkedAt,
        closedAt: null,
        checkCount: seen.checkCount,
        finding: seen.finding,
      }),
    );
  }

  for (const notSeen of changes.notSeen) {
    await InstanceHealthFindingPeriodService.markNotSeen({
      id: notSeen.id,
      clearCheckCount: notSeen.clearCheckCount,
      clearedAt: notSeen.clearedAt,
      isClosed: notSeen.isClosed,
    });

    const period: InstallationHealthOpenPeriod | undefined = openByKey.get(
      notSeen.findingKey,
    );

    if (!period?.lastFinding) {
      continue;
    }

    const transition: InstallationHealthTransition = toTransition({
      findingKey: notSeen.findingKey,
      level: period.level,
      openedAt: period.openedAt,
      closedAt: notSeen.isClosed ? notSeen.clearedAt : null,
      checkCount: period.checkCount,
      finding: period.lastFinding,
    });

    if (notSeen.isClosed) {
      recorded.closed.push(transition);
    } else {
      recorded.open.push(transition);
    }
  }

  await InstanceHealthCheckRunService.recordRun({
    checkedAt: checkedAt,
    fixCount: storedAnswer.findings.filter(
      (finding: InstallationHealthFinding): boolean => {
        return finding.level === InstallationHealthLevel.Fix;
      },
    ).length,
    warnCount: storedAnswer.findings.filter(
      (finding: InstallationHealthFinding): boolean => {
        return finding.level === InstallationHealthLevel.Warn;
      },
    ).length,
    isComplete: changes.isComplete,
  });

  return recorded;
}

/*
 * The record of the last `days` days, its days counted in `timezone` (the
 * reader's): GET /admin/health/findings-history and the support bundle.
 * With what changed on the server (#12800): who saved settings named for
 * the Admin Dashboard, and only by id in the support bundle
 * (withActorNames false).
 */
export async function readInstallationHealthHistory(data: {
  days?: unknown;
  timezone?: unknown;
  now?: Date | undefined;
  withActorNames?: boolean | undefined;
}): Promise<InstallationHealthHistoryAnswer> {
  const now: Date = data.now || OneUptimeDate.getCurrentDate();
  const timezone: string = getInstallationHealthHistoryTimezone(data.timezone);
  const window: { from: Date; to: Date } = getInstallationHealthHistoryWindow({
    now: now,
    days: getInstallationHealthHistoryDays(data.days),
    timezone: timezone,
  });

  const [periods, runs, changes]: [
    Array<InstallationHealthHistoryPeriod>,
    InstanceHealthCheckRunRead,
    Array<InstanceChange>,
  ] = await Promise.all([
    InstanceHealthFindingPeriodService.readPeriods({
      from: window.from,
      limit: INSTALLATION_HEALTH_HISTORY_MAX_PERIODS,
    }),
    InstanceHealthCheckRunService.readRuns({
      from: window.from,
      to: window.to,
    }),
    // None when they cannot be read: the rest of the record still answers.
    readInstanceChanges({
      from: window.from,
      to: window.to,
      withActorNames: data.withActorNames !== false,
    }),
  ]);

  return {
    from: window.from.toISOString(),
    to: window.to.toISOString(),
    timezone: timezone,
    firstCheckAt: runs.firstCheckAt?.toISOString() || null,
    lastCheckAt: runs.lastCheckAt?.toISOString() || null,
    isRecording: isInstallationHealthHistoryRecording({
      lastCheckAt: runs.lastCheckAt,
      now: now,
    }),
    periods: periods,
    days: getInstallationHealthDayScores({
      samples: runs.samples,
      from: window.from,
      to: window.to,
      timezone: timezone,
    }),
    gaps: getInstallationHealthCheckGaps({
      samples: runs.samples,
      from: window.from,
      to: window.to,
      firstCheckAt: runs.firstCheckAt,
    }),
    changes: changes,
  };
}

/*
 * Drops what is older than the record keeps, and the changes to the server
 * older than they are kept (#12800). Returns how many of each.
 */
export async function pruneInstallationHealthHistory(): Promise<{
  periods: number;
  checks: number;
  changes: number;
}> {
  return {
    periods: await InstanceHealthFindingPeriodService.pruneOldPeriods(),
    checks: await InstanceHealthCheckRunService.pruneOldRuns(),
    changes: await InstanceChangeEventService.pruneOldEvents(),
  };
}
