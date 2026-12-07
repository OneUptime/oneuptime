import {
  getInstallationHealthAnswerAgeInSeconds,
  readStoredInstallationHealthAnswer,
} from "./StoredInstallationHealthAnswer";
import OneUptimeDate from "../../../Types/Date";
import {
  InstallationHealthAnswer,
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { ServerHealthFindingCounts } from "../../../Types/ServerSending/ServerSendingStatus";

/*
 * WHAT ONEUPTIME HEALTH FOUND LAST, COUNTED (#12790).
 *
 * The Workers check the server every 5 minutes and keep the answer
 * (InstanceHealth:RecordFindings, #12786). A master admin's pages read how
 * many things it found to fix and to watch, and the first to fix, beside
 * the sending status (GET /global-config/sending-status): the banner on
 * every page, the count on the navigation's OneUptime Health, and where
 * /admin lands. Counted as OneUptime Health counts them, from the kept
 * answer: never a check of its own, so a page load costs one read of
 * Valkey.
 *
 * An answer older than 15 minutes - three checks missed: the Workers
 * stopped, or Valkey lost it - says nothing, so a finding that cleared is
 * never shown as still there.
 */
export const INSTALLATION_HEALTH_COUNTS_MAX_AGE_IN_SECONDS: number = 15 * 60;

// A clock a little ahead of this one: as fresh as now (StoredInstallationHealthAnswer).
const CLOCK_SKEW_ALLOWED_IN_SECONDS: number = 60;

// The findings of an answer by level, and the first to fix, as listed.
export function countInstallationHealthFindings(
  answer: InstallationHealthAnswer,
): ServerHealthFindingCounts {
  const toFix: Array<InstallationHealthFinding> = answer.findings.filter(
    (finding: InstallationHealthFinding): boolean => {
      return finding.level === InstallationHealthLevel.Fix;
    },
  );
  const toWatch: number = answer.findings.filter(
    (finding: InstallationHealthFinding): boolean => {
      return finding.level === InstallationHealthLevel.Warn;
    },
  ).length;

  return {
    fixCount: toFix.length,
    warnCount: toWatch,
    worstTitle: toFix[0]?.title || null,
    checkedAt: answer.checkedAt,
  };
}

// The counts of the kept answer, or null: none kept, too old, or Valkey away.
export async function readInstallationHealthCounts(
  now?: Date | undefined,
): Promise<ServerHealthFindingCounts | null> {
  const answer: InstallationHealthAnswer | null =
    await readStoredInstallationHealthAnswer();

  if (!answer) {
    return null;
  }

  const age: number | null = getInstallationHealthAnswerAgeInSeconds({
    answer: answer,
    now: now || OneUptimeDate.getCurrentDate(),
  });

  if (
    age === null ||
    age > INSTALLATION_HEALTH_COUNTS_MAX_AGE_IN_SECONDS ||
    age < -CLOCK_SKEW_ALLOWED_IN_SECONDS
  ) {
    return null;
  }

  return countInstallationHealthFindings(answer);
}
