import Query from "../../BaseDatabase/Query";
import ObjectID from "../../ObjectID";
import Profile from "../../../Models/AnalyticsModels/Profile";
import MonitorEvaluationSummary from "../MonitorEvaluationSummary";

/*
 * How much of the window's time ran through the monitor's function
 * (MonitorStepProfileMonitor.functionName), for the "Function Share"
 * criteria.
 */
export interface ProfileFunctionShareReading {
  // The text the frames were matched on.
  functionName: string;
  // 0-100: the matching stacks' share of every stack in the window.
  sharePercent: number;
  // How many samples the window held (0: nothing was profiled in it).
  windowSampleCount: number;
  /*
   * The raw types the share was read from, all of one unit: nanoseconds,
   * bytes and counts cannot be added. Null when the window held no profile,
   * absent on responses recorded before the field existed.
   */
  profileTypes?: Array<string> | null | undefined;
  // The monitor's raw types with samples of another unit, so left out.
  leftOutProfileTypes?: Array<string> | null | undefined;
}

export default interface ProfileMonitorResponse {
  projectId: ObjectID;
  profileCount: number;
  profileQuery: Query<Profile>;
  monitorId: ObjectID;
  /*
   * Set when the monitor names a function; absent for a monitor that only
   * counts profiles, and on responses recorded before the field existed.
   */
  functionShare?: ProfileFunctionShareReading | undefined;
  evaluationSummary?: MonitorEvaluationSummary | undefined;
}
