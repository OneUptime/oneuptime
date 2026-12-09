import GlobalConfigService from "../../Services/GlobalConfigService";
import CaptureSpan from "../Telemetry/CaptureSpan";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import HostChecksUtil, {
  HostChecksFact,
  HostChecksReport,
  HostChecksSource,
  HostChecksState,
} from "../../../Types/InstallationHealth/HostChecks";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

/*
 * WHAT THE SCHEDULED DOCTOR REPORTED (#12820), KEPT WHERE ONEUPTIME HEALTH
 * READS IT.
 *
 * The routes the doctors call (POST /api/admin/health/host-checks, and
 * .../host-checks/stopped when DOCTOR_SCHEDULE is turned off, behind the
 * cluster key) hand this a report, as HostChecksUtil.readPost read it: it
 * replaces the last report of its source in GlobalConfig.hostChecks, and the
 * other source's stays. OneUptime Health reads them through readFacts every
 * time it checks (AdminHealth's hostChecks reader), and the Workers' record
 * keeps what it says.
 *
 * Two reports that come at once may each keep the other source's report as
 * it was before: each doctor reports again at its next run.
 */
export default class HostChecksStore {
  // The reports kept, read strictly: those that cannot be read are none.
  @CaptureSpan()
  public static async readState(): Promise<HostChecksState> {
    const config: GlobalConfig | null = await GlobalConfigService.findOneById({
      id: ObjectID.getZeroObjectID(),
      select: {
        hostChecks: true,
      },
      props: {
        isRoot: true,
      },
    });

    return HostChecksUtil.readState(config?.hostChecks);
  }

  // The reports OneUptime Health says at `now`, and whether each one's reports stopped.
  @CaptureSpan()
  public static async readFacts(now: Date): Promise<Array<HostChecksFact>> {
    return HostChecksUtil.getFacts(await HostChecksStore.readState(), now);
  }

  // Keeps a report in place of the last one of its source.
  @CaptureSpan()
  public static async record(report: HostChecksReport): Promise<void> {
    const state: HostChecksState = await HostChecksStore.readState();

    await GlobalConfigService.writeHostChecks(
      HostChecksUtil.withReport(state, report) as unknown as JSONObject,
    );
  }

  /*
   * Forgets the last report of a source, whose schedule was turned off:
   * false when there was none to forget.
   */
  @CaptureSpan()
  public static async forget(source: HostChecksSource): Promise<boolean> {
    const state: HostChecksState = await HostChecksStore.readState();

    if (!state[source]) {
      return false;
    }

    await GlobalConfigService.writeHostChecks(
      HostChecksUtil.withoutSource(state, source) as unknown as JSONObject,
    );

    return true;
  }
}
