import InstanceHealthFindingPeriodService from "../../Services/InstanceHealthFindingPeriodService";
import CaptureSpan from "../Telemetry/CaptureSpan";
import {
  InstallationHealthHistoryPeriod,
  INSTALLATION_HEALTH_HISTORY_MAX_PERIODS,
} from "../../../Types/InstallationHealth/InstallationHealthHistory";
import { FINDING_ALERT_FORGET_AFTER_MS } from "../../../Types/ServerSending/FindingAlerts";

/*
 * THE FINDINGS OUTAGE NOTIFICATIONS TELL OF, FROM THE RECORD (#12788).
 *
 * Every period of OneUptime Health's findings still open, and those that
 * closed within FINDING_ALERT_FORGET_AFTER_MS - long enough to tell one
 * that cleared while no channel could carry it - newest first, as the
 * Workers' InstanceHealth:RecordFindings keeps them (#12786). Read by the
 * job that tells master admins (Workers/Jobs/ServerAlerts); what to tell
 * is FindingAlerts' to say.
 */
export default class FindingAlertsReader {
  @CaptureSpan()
  public static async readPeriods(
    now: Date,
  ): Promise<Array<InstallationHealthHistoryPeriod>> {
    return await InstanceHealthFindingPeriodService.readPeriods({
      from: new Date(now.getTime() - FINDING_ALERT_FORGET_AFTER_MS),
      limit: INSTALLATION_HEALTH_HISTORY_MAX_PERIODS,
    });
  }
}
