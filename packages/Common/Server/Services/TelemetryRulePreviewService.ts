import LogService from "./LogService";
import SpanService from "./SpanService";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ExceptionMonitorExclusion, {
  ExcludedExceptions,
} from "../Utils/Monitor/ExceptionMonitorExclusion";
import TelemetryReadScopeUtil, {
  TelemetryReadScope,
} from "../Utils/Telemetry/TelemetryReadScope";
import ExceptionInstance from "../../Models/AnalyticsModels/ExceptionInstance";
import Log from "../../Models/AnalyticsModels/Log";
import Span from "../../Models/AnalyticsModels/Span";
import InBetween from "../../Types/BaseDatabase/InBetween";
import Query from "../../Types/BaseDatabase/Query";
import OneUptimeDate from "../../Types/Date";
import MonitorStepExceptionMonitor, {
  MonitorStepExceptionMonitorUtil,
} from "../../Types/Monitor/MonitorStepExceptionMonitor";
import MonitorStepLogMonitor, {
  MonitorStepLogMonitorUtil,
} from "../../Types/Monitor/MonitorStepLogMonitor";
import MonitorStepTraceMonitor, {
  MonitorStepTraceMonitorUtil,
} from "../../Types/Monitor/MonitorStepTraceMonitor";
import TelemetryRulePreviewUtil, {
  TelemetryRulePreviewAnswer,
  TelemetryRulePreviewRange,
} from "../../Types/Monitor/TelemetryRulePreview";
import ObjectID from "../../Types/ObjectID";

/*
 * The counts a Logs, Traces or Exceptions monitor's rule compares, one
 * window at a time over the hours before now (TelemetryRulePreviewUtil
 * says which windows). Each read is the monitor's own query - the one its
 * check runs (MonitorTelemetryMonitor) - with the preview's range in place
 * of the check's window, narrowed to the services the reader may read, and
 * counted per window in ClickHouse (AnalyticsDatabaseService.countPerWindow,
 * which stops at the interactive time limit). The windows are counted from
 * the range's start, so the newest ends at now: the count the monitor's
 * next check makes, a service's first minutes included (#7470).
 */
export default class TelemetryRulePreviewService {
  @CaptureSpan()
  public static async previewLogs(data: {
    projectId: ObjectID;
    logMonitor: MonitorStepLogMonitor;
    scope: TelemetryReadScope;
    now?: Date | undefined;
  }): Promise<TelemetryRulePreviewAnswer> {
    const range: TelemetryRulePreviewRange = TelemetryRulePreviewUtil.getRange({
      windowInSeconds: data.logMonitor.lastXSecondsOfLogs,
      now: data.now || OneUptimeDate.getCurrentDate(),
    });

    const query: Query<Log> = TelemetryReadScopeUtil.applyToQuery(
      MonitorStepLogMonitorUtil.toQuery(data.logMonitor),
      "primaryEntityId",
      data.scope,
    );

    query.projectId = data.projectId;
    query.time = new InBetween(range.startTime, range.endTime);

    return TelemetryRulePreviewService.toAnswer({
      range,
      windows: await LogService.countPerWindow({
        query,
        timeColumnName: "time",
        windowInSeconds: range.windowInSeconds,
        // The newest window ends at now, as the monitor's check counts.
        windowsStartAt: range.startTime,
        props: { isRoot: true },
      }),
    });
  }

  @CaptureSpan()
  public static async previewSpans(data: {
    projectId: ObjectID;
    traceMonitor: MonitorStepTraceMonitor;
    scope: TelemetryReadScope;
    now?: Date | undefined;
  }): Promise<TelemetryRulePreviewAnswer> {
    const range: TelemetryRulePreviewRange = TelemetryRulePreviewUtil.getRange({
      windowInSeconds: data.traceMonitor.lastXSecondsOfSpans,
      now: data.now || OneUptimeDate.getCurrentDate(),
    });

    const query: Query<Span> = TelemetryReadScopeUtil.applyToQuery(
      MonitorStepTraceMonitorUtil.toQuery(data.traceMonitor),
      "primaryEntityId",
      data.scope,
    );

    query.projectId = data.projectId;
    query.startTime = new InBetween(range.startTime, range.endTime);

    return TelemetryRulePreviewService.toAnswer({
      range,
      windows: await SpanService.countPerWindow({
        query,
        timeColumnName: "startTime",
        windowInSeconds: range.windowInSeconds,
        // The newest window ends at now, as the monitor's check counts.
        windowsStartAt: range.startTime,
        props: { isRoot: true },
      }),
    });
  }

  /*
   * Like the check, occurrences of exceptions marked resolved or archived
   * are not counted unless the monitor counts them too.
   */
  @CaptureSpan()
  public static async previewExceptions(data: {
    projectId: ObjectID;
    exceptionMonitor: MonitorStepExceptionMonitor;
    scope: TelemetryReadScope;
    now?: Date | undefined;
  }): Promise<TelemetryRulePreviewAnswer> {
    const range: TelemetryRulePreviewRange = TelemetryRulePreviewUtil.getRange({
      windowInSeconds: data.exceptionMonitor.lastXSecondsOfExceptions,
      now: data.now || OneUptimeDate.getCurrentDate(),
    });

    const query: Query<ExceptionInstance> = TelemetryReadScopeUtil.applyToQuery(
      MonitorStepExceptionMonitorUtil.toAnalyticsQuery(data.exceptionMonitor),
      "primaryEntityId",
      data.scope,
    );

    query.projectId = data.projectId;
    query.time = new InBetween(range.startTime, range.endTime);

    /*
     * Left out as the check leaves them out: counted per fingerprint, and
     * added up without them (ExceptionMonitorExclusion, #12264).
     */
    const excluded: ExcludedExceptions = await ExceptionMonitorExclusion.read({
      projectId: data.projectId,
      config: data.exceptionMonitor,
    });

    return TelemetryRulePreviewService.toAnswer({
      range,
      windows: await ExceptionMonitorExclusion.countKeptPerWindow({
        countQuery: query,
        excluded,
        windowInSeconds: range.windowInSeconds,
        // The newest window ends at now, as the monitor's check counts.
        windowsStartAt: range.startTime,
      }),
    });
  }

  private static toAnswer(data: {
    range: TelemetryRulePreviewRange;
    windows: Array<{ time: Date; count: number }>;
  }): TelemetryRulePreviewAnswer {
    return {
      buckets: data.windows.map((window: { time: Date; count: number }) => {
        return {
          time: OneUptimeDate.toString(window.time),
          value: window.count,
        };
      }),
      windowInSeconds: data.range.windowInSeconds,
      startTime: OneUptimeDate.toString(data.range.startTime),
      endTime: OneUptimeDate.toString(data.range.endTime),
    };
  }
}
