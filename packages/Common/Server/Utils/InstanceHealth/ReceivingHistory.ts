import PostgresAppInstance from "../../Infrastructure/PostgresDatabase";
import InstanceIngestLossPeriodService, {
  IngestLossStretch,
} from "../../Services/InstanceIngestLossPeriodService";
import InstanceReceivingPeriodService, {
  ReceivingLedgerRead,
} from "../../Services/InstanceReceivingPeriodService";
import ReceivingHistoryUtil, {
  ReceivingHistory,
} from "../../../Types/InstallationHealth/ReceivingHistory";

/*
 * When OneUptime was not receiving, and the telemetry it accepted and lost,
 * over the last `days` (#12761): what OneUptime Health's findings, its
 * "Downtime and lost telemetry" card and the support bundle read
 * (Types/InstallationHealth/ReceivingHistory says what each shows).
 *
 * Both records are read fresh, with their counts, never through
 * ReceivingCoverage's cache, which keeps neither.
 */

const DAY_MS: number = 24 * 60 * 60 * 1000;

/*
 * The records are written with the database's clock, and the window is
 * worked out on it too (ReceivingHistoryUtil.fromLedgers). They are read a
 * day wider on either side of this process's clock, so a clock that is off
 * by less than that never leaves a stretch out.
 */
const CLOCK_MARGIN_MS: number = DAY_MS;

/*
 * The history, or null when PostgreSQL is not there to read it from. A read
 * that fails throws: a caller says it could not be read, never that there
 * was nothing.
 */
export async function readReceivingHistory(data: {
  days: number;
}): Promise<ReceivingHistory | null> {
  if (
    !PostgresAppInstance.getDataSource() ||
    !PostgresAppInstance.isConnected()
  ) {
    return null;
  }

  const days: number = ReceivingHistoryUtil.readDays(data.days, 1);
  const nowMs: number = Date.now();
  const window: { startsAt: Date; endsAt: Date } = {
    startsAt: new Date(nowMs - days * DAY_MS - CLOCK_MARGIN_MS),
    endsAt: new Date(nowMs + CLOCK_MARGIN_MS),
  };

  const [ledger, losses]: [ReceivingLedgerRead, Array<IngestLossStretch>] =
    await Promise.all([
      InstanceReceivingPeriodService.readLedger(window),
      InstanceIngestLossPeriodService.readLossStretches(window),
    ]);

  return ReceivingHistoryUtil.fromLedgers({
    days: days,
    now: ledger.now,
    periods: ledger.periods,
    latestReceivingAt: ledger.latestReceivingAt,
    losses: losses,
  });
}
