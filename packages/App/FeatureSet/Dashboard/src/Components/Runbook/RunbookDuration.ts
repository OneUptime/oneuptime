import RunbookExecutionStatus from "Common/Types/Runbook/RunbookExecutionStatus";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  formatCompactDuration,
  formatMilliseconds,
} from "../../Utils/Milliseconds";

/*
 * Adaptive live-polling intervals for a runbook execution page:
 *  - 2s while steps are actively queued or running so progress feels live;
 *  - 15s while waiting on a human (manual step or approval) to avoid chatter;
 *  - null once the run reaches a terminal status.
 */
export const RUNBOOK_ACTIVE_POLL_INTERVAL_MS: number = 2_000;
export const RUNBOOK_WAITING_POLL_INTERVAL_MS: number = 15_000;

export function getExecutionPollIntervalMs(
  status: RunbookExecutionStatus | undefined,
): number | null {
  switch (status) {
    case RunbookExecutionStatus.Scheduled:
    case RunbookExecutionStatus.Running:
      return RUNBOOK_ACTIVE_POLL_INTERVAL_MS;
    case RunbookExecutionStatus.WaitingForManualStep:
      return RUNBOOK_WAITING_POLL_INTERVAL_MS;
    case RunbookExecutionStatus.Completed:
    case RunbookExecutionStatus.Failed:
    case RunbookExecutionStatus.Cancelled:
      return null;
    default:
      return RUNBOOK_ACTIVE_POLL_INTERVAL_MS;
  }
}

export function getDurationBetweenMs(
  startedAt: Date | string | undefined,
  completedAt: Date | string | undefined,
): number | null {
  if (!startedAt || !completedAt) {
    return null;
  }

  const startMs: number = new Date(startedAt).getTime();
  const endMs: number = new Date(completedAt).getTime();

  if (!Number.isFinite(startMs) || !Number.isFinite(endMs) || endMs < startMs) {
    return null;
  }

  return endMs - startMs;
}

/*
 * Formats a step or execution duration in the reader's language using the
 * shared duration formatters (formatMilliseconds / formatCompactDuration).
 */
export function formatRunbookDuration(
  translator: Translator,
  durationInMs: number,
): string {
  const safeMs: number = Math.max(0, durationInMs);

  if (safeMs < 1_000) {
    return formatMilliseconds(translator, Math.round(safeMs), {
      maximumFractionDigits: 0,
    });
  }

  if (safeMs < 60_000) {
    return formatCompactDuration(
      translator,
      { seconds: safeMs / 1_000 },
      { decimals: 1, dropTrailingZeros: true },
    );
  }

  const totalSeconds: number = Math.floor(safeMs / 1_000);

  if (totalSeconds < 3_600) {
    const minutes: number = Math.floor(totalSeconds / 60);
    const seconds: number = totalSeconds % 60;

    return seconds > 0
      ? formatCompactDuration(
          translator,
          { minutes, seconds },
          { padsAfterTheFirst: true },
        )
      : formatCompactDuration(translator, { minutes });
  }

  const totalMinutes: number = Math.floor(totalSeconds / 60);
  const hours: number = Math.floor(totalMinutes / 60);
  const minutes: number = totalMinutes % 60;

  return minutes > 0
    ? formatCompactDuration(
        translator,
        { hours, minutes },
        { padsAfterTheFirst: true },
      )
    : formatCompactDuration(translator, { hours });
}
