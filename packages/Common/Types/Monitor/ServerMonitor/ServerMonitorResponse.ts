import BasicInfrastructureMetrics from "../../Infrastructure/BasicMetrics";
import ObjectID from "../../ObjectID";
import MonitorEvaluationSummary from "../MonitorEvaluationSummary";

export interface ServerProcess {
  pid: number;
  name: string;
  command: string;

  cpuPercent?: number | undefined;
  memoryBytes?: number | undefined;
  memoryPercent?: number | undefined;
  status?: string | undefined;
  threads?: number | undefined;
  createTimeMs?: number | undefined;
  username?: string | undefined;
}

/*
 * What a monitor's process filters name, each value trimmed and in lower
 * case (ServerProcessWatch): OneUptime tells the agent, and the agent says
 * in its report what it looked for among every process it found - besides
 * the 100 it details - adding to the report a process it found with one.
 */
export interface WatchedProcesses {
  names?: Array<string> | undefined;
  commands?: Array<string> | undefined;
  pids?: Array<string> | undefined;
}

export default interface ServerMonitorResponse {
  projectId: ObjectID;
  monitorId: ObjectID;
  hostname: string; // Hostname of the server
  basicInfrastructureMetrics?: BasicInfrastructureMetrics | undefined;
  /*
   * When the report was evaluated - what the online check counts from, so
   * a backed-up queue cannot make a live server look silent.
   */
  requestReceivedAt: Date;
  onlyCheckRequestReceivedAt: boolean;
  /*
   * When OneUptime's ingest API received the report, before the queue it
   * waited in: a page its evaluation starts is timed from then
   * (OnCallPageTiming). Set by OneUptime, never by the agent.
   */
  dataReceivedAt?: Date | undefined;
  processes?: ServerProcess[] | undefined;
  /*
   * What the agent looked for among every process (#12655). Sent only by an
   * agent that OneUptime has told what its monitor's filters name.
   */
  watchedProcesses?: WatchedProcesses | undefined;
  failureCause?: string | undefined;
  timeNow?: Date | undefined; // Time when the response was generated
  agentVersion?: string | undefined;
  evaluationSummary?: MonitorEvaluationSummary | undefined;
}
