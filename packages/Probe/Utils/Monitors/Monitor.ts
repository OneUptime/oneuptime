import {
  PROBE_INGEST_URL,
  PROBE_MAX_CONCURRENT_TRACEROUTES,
  PROBE_MONITOR_RETRY_LIMIT,
} from "../../Config";
import ProbeUtil from "../Probe";
import ProbeAPIRequest from "../ProbeAPIRequest";
import ProbeCapabilityCheck from "../ProbeCapabilityCheck";
import ProbeEgress from "../ProbeEgress";
import ProbeEgressTarget from "../ProbeEgressTarget";
import ProbeResponseBatcher from "./ProbeResponseBatcher";
import MonitorCheckBudget from "./MonitorCheckBudget";
import ApiMonitor, { APIResponse } from "./MonitorTypes/ApiMonitor";
import CustomCodeMonitor from "./MonitorTypes/CustomCodeMonitor";
import NetworkPathMonitor from "./MonitorTypes/NetworkPathMonitor";
import PingMonitor, { PingResponse } from "./MonitorTypes/PingMonitor";
import PortMonitor, { PortMonitorResponse } from "./MonitorTypes/PortMonitor";
import SSLMonitor, { SslResponse } from "./MonitorTypes/SslMonitor";
import SyntheticMonitor from "./MonitorTypes/SyntheticMonitor";
import TotpCodeIssuer from "Common/Utils/Monitor/MonitorSecretTotp";
import MonitorUrlInText from "Common/Utils/Monitor/MonitorUrlInText";
import MonitorLogUrl from "./MonitorLogUrl";
import WebsiteMonitor, {
  ProbeWebsiteResponse,
} from "./MonitorTypes/WebsiteMonitor";
import SnmpMonitor from "./MonitorTypes/SnmpMonitor";
import SnmpMonitorResponse from "Common/Types/Monitor/SnmpMonitor/SnmpMonitorResponse";
import MonitorStepSnmpMonitor from "Common/Types/Monitor/MonitorStepSnmpMonitor";
import DnsMonitorUtil from "./MonitorTypes/DnsMonitor";
import DnsMonitorResponse from "Common/Types/Monitor/DnsMonitor/DnsMonitorResponse";
import MonitorStepDnsMonitor from "Common/Types/Monitor/MonitorStepDnsMonitor";
import DomainMonitorUtil from "./MonitorTypes/DomainMonitor";
import DomainMonitorResponse from "Common/Types/Monitor/DomainMonitor/DomainMonitorResponse";
import MonitorStepDomainMonitor from "Common/Types/Monitor/MonitorStepDomainMonitor";
import DnssecMonitorUtil from "./MonitorTypes/DnssecMonitor";
import NtpMonitor from "./MonitorTypes/NtpMonitor";
import NtpMonitorResponse from "Common/Types/Monitor/NtpMonitor/NtpMonitorResponse";
import { DEFAULT_NTP_REQUEST_TIMEOUT_IN_MS } from "Common/Types/Monitor/NtpMonitor/NtpMonitorUtil";
import DnssecMonitorResponse from "Common/Types/Monitor/DnssecMonitor/DnssecMonitorResponse";
import MonitorStepDnssecMonitor from "Common/Types/Monitor/MonitorStepDnssecMonitor";
import SqlMonitor from "./MonitorTypes/SqlMonitor";
import SqlMonitorResponse from "Common/Types/Monitor/SqlMonitor/SqlMonitorResponse";
import MonitorStepSqlMonitor from "Common/Types/Monitor/MonitorStepSqlMonitor";
import DatabaseMonitor from "./MonitorTypes/DatabaseMonitor";
import DatabaseMonitorResponse from "Common/Types/Monitor/DatabaseMonitor/DatabaseMonitorResponse";
import MonitorStepDatabaseMonitor from "Common/Types/Monitor/MonitorStepDatabaseMonitor";
import ExternalStatusPageMonitorUtil from "./MonitorTypes/ExternalStatusPageMonitor";
import ExternalStatusPageMonitorResponse from "Common/Types/Monitor/ExternalStatusPageMonitor/ExternalStatusPageMonitorResponse";
import MonitorStepExternalStatusPageMonitor from "Common/Types/Monitor/MonitorStepExternalStatusPageMonitor";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import { CheckOn, CriteriaFilter } from "Common/Types/Monitor/CriteriaFilter";
import CustomCodeMonitorResponse from "Common/Types/Monitor/CustomCodeMonitor/CustomCodeMonitorResponse";
import MonitorCriteriaInstance from "Common/Types/Monitor/MonitorCriteriaInstance";
import MonitorStep, {
  clampMonitorRequestTimeoutInMs,
  clampMonitorRetryCount,
  DEFAULT_MONITOR_REQUEST_TIMEOUT_IN_MS,
  DEFAULT_PING_REQUEST_TIMEOUT_IN_MS,
  MonitorStepType,
} from "Common/Types/Monitor/MonitorStep";
import MonitorType from "Common/Types/Monitor/MonitorType";
import BrowserType from "Common/Types/Monitor/SyntheticMonitors/BrowserType";
import SyntheticMonitorResponse from "Common/Types/Monitor/SyntheticMonitors/SyntheticMonitorResponse";
import Port from "Common/Types/Port";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import ScreenSizeType from "Common/Types/ScreenSizeType";
import API from "Common/Utils/API";
import MonitorRequestBody from "Common/Utils/Monitor/MonitorRequestBody";
import MonitorStepRetryHints, {
  StepRetryHints,
} from "Common/Utils/Monitor/MonitorStepRetryHints";
import { StatusCodeRange } from "Common/Types/Monitor/StatusCodeRanges";
import ConfigLogLevel from "Common/Server/Types/ConfigLogLevel";
import logger from "Common/Server/Utils/Logger";
import LogSecretValues from "Common/Server/Utils/LogSecretValues";
import MonitorSecretValueRedaction, {
  HiddenSecretValues,
} from "Common/Server/Utils/Monitor/MonitorSecretValueRedaction";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import Telemetry, { Span, SpanStatusCode } from "Common/Server/Utils/Telemetry";
import TelemetryContext from "Common/Server/Utils/Telemetry/TelemetryContext";
import {
  COMPONENT_ATTRIBUTE_KEY,
  TelemetryComponent,
  UNIT_OF_WORK_ATTRIBUTE_KEY,
  UnitOfWork,
} from "Common/Types/Telemetry/UnitOfWork";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import PositiveNumber from "Common/Types/PositiveNumber";
import ObjectID from "Common/Types/ObjectID";
import MonitorTest from "Common/Models/DatabaseModels/MonitorTest";

export const TRACEROUTE_SATURATED_WARNING_EVERY_MS: number = 60 * 1000;

/*
 * The monitor types whose failed check is followed by a traceroute of the
 * path to its destination: their steps keep time for it in their check's
 * budget (MonitorCheckBudget, #12298).
 */
export const PATH_TRACED_MONITOR_TYPES: ReadonlyArray<MonitorType> = [
  MonitorType.Ping,
  MonitorType.IP,
  MonitorType.Port,
  MonitorType.NTP,
];

/*
 * How a step's result is sent again when the post fails: a 503 from
 * OneUptime (it could not queue the result; the retry waits out its
 * Retry-After), or a connection refused while OneUptime restarts. Up to
 * four more tries, and none is started once a minute has gone by since the
 * first, waits included. A result recorded twice changes nothing - the
 * second is the same check, for the same step - so a post that timed out,
 * which OneUptime may have recorded all the same, may be sent again too.
 */
export const REPORT_RESULT_RETRY_OPTIONS: {
  retries: number;
  exponentialBackoff: boolean;
  retryOnlyOnRetryableErrors: boolean;
  totalTimeoutInMs: number;
} = {
  retries: 4,
  exponentialBackoff: true,
  retryOnlyOnRetryableErrors: true,
  totalTimeoutInMs: 60 * 1000,
};

export default class MonitorUtil {
  private static maxConcurrentTraceroutes: number =
    PROBE_MAX_CONCURRENT_TRACEROUTES;
  private static activeTraceroutes: number = 0;
  private static skippedTraceroutes: number = 0;
  private static lastTracerouteSaturatedWarnAt: number | null = null;

  public static getMaxConcurrentTraceroutes(): number {
    return MonitorUtil.maxConcurrentTraceroutes;
  }

  public static getActiveTracerouteCount(): number {
    return MonitorUtil.activeTraceroutes;
  }

  public static getSkippedTracerouteCount(): number {
    return MonitorUtil.skippedTraceroutes;
  }

  public static setMaxConcurrentTraceroutesForTesting(max: number): void {
    MonitorUtil.maxConcurrentTraceroutes = Math.max(1, Math.floor(max) || 1);
  }

  public static resetTracerouteConcurrencyForTesting(): void {
    MonitorUtil.maxConcurrentTraceroutes = PROBE_MAX_CONCURRENT_TRACEROUTES;
    MonitorUtil.activeTraceroutes = 0;
    MonitorUtil.skippedTraceroutes = 0;
    MonitorUtil.lastTracerouteSaturatedWarnAt = null;
  }

  // Replace dynamic URL placeholders like {{timestamp}} and {{random}} with actual values.
  public static resolveUrlPlaceholders(url: URL): URL {
    let urlString: string = url.toString();

    if (
      !urlString.includes("{{timestamp}}") &&
      !urlString.includes("{{random}}")
    ) {
      return url;
    }

    const timestamp: string = Math.floor(Date.now() / 1000).toString();
    const random: string = ObjectID.generate().toString().replace(/-/g, "");

    urlString = urlString.replace(/\{\{timestamp\}\}/g, timestamp);
    urlString = urlString.replace(/\{\{random\}\}/g, random);

    return URL.fromString(urlString);
  }

  /*
   * DNS, DNSSEC, Domain, SNMP and External Status Page steps carry their own
   * timeout/retries in their type-specific config - that is what their form
   * exposes - while every other type uses the step-level settings. So the
   * resolution order is: what the user set on the step, then what they set on
   * the type-specific config, then the probe-wide default. Passing
   * PROBE_MONITOR_RETRY_LIMIT straight through (as these branches used to)
   * discarded BOTH user settings, because the monitor utils treat a supplied
   * options.retry as the winner.
   */
  public static resolveRetryCount(data: {
    stepRetryCount: number | undefined | null;
    monitorConfigRetries: number | undefined | null;
  }): number {
    if (data.stepRetryCount !== undefined && data.stepRetryCount !== null) {
      return clampMonitorRetryCount(data.stepRetryCount);
    }

    if (
      data.monitorConfigRetries !== undefined &&
      data.monitorConfigRetries !== null
    ) {
      return data.monitorConfigRetries;
    }

    return PROBE_MONITOR_RETRY_LIMIT;
  }

  // Same precedence as resolveRetryCount, for the request timeout.
  public static resolveTimeoutInMs(data: {
    stepRequestTimeoutInMs: number | undefined | null;
    monitorConfigTimeoutInMs: number | undefined | null;
    defaultTimeoutInMs: number;
  }): number {
    if (
      data.stepRequestTimeoutInMs !== undefined &&
      data.stepRequestTimeoutInMs !== null
    ) {
      return clampMonitorRequestTimeoutInMs(data.stepRequestTimeoutInMs);
    }

    if (data.monitorConfigTimeoutInMs) {
      return data.monitorConfigTimeoutInMs;
    }

    return data.defaultTimeoutInMs;
  }

  public static async probeMonitorTest(
    monitorTest: MonitorTest,
  ): Promise<Array<ProbeMonitorResponse | null>> {
    /*
     * Seed telemetry context so every span/log for this test check carries the
     * monitor + project identity.
     */
    return TelemetryContext.runWithContext(
      {
        monitorId: monitorTest.id?.toString(),
        projectId: monitorTest.projectId?.toString(),
        monitorType: monitorTest.monitorType?.toString(),
        /*
         * A probe check has no client to blame: if this code throws a
         * user-error class, WE produced the bad input, so ErrorClassResolver
         * promotes it back to code-fault. Set explicitly — runWithContext
         * inherits the enclosing scope.
         */
        [UNIT_OF_WORK_ATTRIBUTE_KEY]: UnitOfWork.ProbeCheck,
        [COMPONENT_ATTRIBUTE_KEY]: TelemetryComponent.Probe,
      },
      () => {
        /*
         * Every line logged while the test runs - its check, its report and
         * the debug line of its result - hides the values of the secrets
         * filled into its steps (#10875).
         */
        return LogSecretValues.run(
          MonitorUtil.getSecretValuesToHide(monitorTest.monitorSteps),
          () => {
            const monitorTypeAttr: string =
              monitorTest.monitorType?.toString() || "unknown";
            return Telemetry.startActiveSpan({
              name: `probe.check.test ${monitorTypeAttr}`,
              options: {
                root: true,
                attributes: {
                  "monitor.type": monitorTypeAttr,
                },
              },
              fn: async (
                span: Span,
              ): Promise<Array<ProbeMonitorResponse | null>> => {
                try {
                  const results: Array<ProbeMonitorResponse | null> =
                    await this.probeMonitorTestInternal(monitorTest);
                  span.setStatus({ code: SpanStatusCode.OK });
                  return results;
                } catch (err) {
                  Telemetry.recordExceptionOnSpan({ span, exception: err });
                  throw err;
                } finally {
                  Telemetry.endSpan(span);
                }
              },
            });
          },
        );
      },
    );
  }

  private static async probeMonitorTestInternal(
    monitorTest: MonitorTest,
  ): Promise<Array<ProbeMonitorResponse | null>> {
    const results: Array<ProbeMonitorResponse | null> = [];

    if (
      !monitorTest.monitorSteps ||
      monitorTest.monitorSteps.data?.monitorStepsInstanceArray.length === 0
    ) {
      logger.debug("No monitor steps found");
      return [];
    }

    for (const monitorStep of monitorTest.monitorSteps.data
      ?.monitorStepsInstanceArray || []) {
      if (!monitorStep) {
        continue;
      }

      /*
       * A test whose step threw posted no result at all, as a monitor's
       * check did before (probeMonitorInternal): the form waited for one
       * until it said the probe may be offline, and the person never
       * learned what went wrong. It is reported as a failed check now, with
       * the error as its cause.
       */
      let result: ProbeMonitorResponse | null = null;

      try {
        result = await this.probeMonitorStep({
          monitorType: monitorTest.monitorType!,
          monitorId: monitorTest.id!,
          monitorStep: monitorStep,
          projectId: monitorTest.projectId!,
          defaultMonitorStatusId:
            monitorTest.monitorSteps.data?.defaultMonitorStatusId,
        });
      } catch (err) {
        result = this.getStepThrewResult({
          what: "Monitor test",
          monitorType: monitorTest.monitorType,
          monitorId: monitorTest.id!,
          monitorStep: monitorStep,
          projectId: monitorTest.projectId!,
          error: err,
        });
      }

      if (result) {
        // report this back to Probe API.
        await MonitorUtil.reportResult({
          url: URL.fromString(PROBE_INGEST_URL.toString()).addRoute(
            "/probe/response/monitor-test-ingest/" + monitorTest.id?.toString(),
          ),
          result: result,
          what: `monitor test ${monitorTest.id?.toString()}`,
        });
      }

      /*
       * Its result as the debug log writes it, as a monitor's is: the
       * values of the secrets filled into the step hidden. Skip formatting
       * (and cloning/redacting large response bodies or screenshots) when
       * DEBUG logging is disabled.
       */
      if (
        typeof logger.isLevelEnabled !== "function" ||
        logger.isLevelEnabled(ConfigLogLevel.DEBUG)
      ) {
        logger.debug("Probed monitor test step:");
        logger.debug(this.writeResultForLog(result, monitorStep));
      }

      results.push(result);
    }

    return results;
  }

  /*
   * Posts a step's result to OneUptime. A post that fails is thrown on, as
   * it always was, so the steps after it wait for the next check - but as
   * an error that says why, never as the client's own error: that holds
   * the request it sent, the result itself, which can say a secret's value
   * back, and the probe's key, and the line that logs it would write them
   * all (#10875).
   *
   * A post that fails fast is sent again (REPORT_RESULT_RETRY_OPTIONS), and
   * an error answer counts as a failure: OneUptime answers 503 when it
   * could not queue the result, and API.fetch returns that answer instead of
   * throwing it - so it used to pass for a result OneUptime had recorded,
   * and the result was lost without a word.
   */
  private static async reportResult(data: {
    url: URL;
    result: ProbeMonitorResponse;
    // Whose result: "monitor <id>" or "monitor test <id>".
    what: string;
  }): Promise<void> {
    let response: HTTPResponse<JSONObject> | HTTPErrorResponse;

    try {
      response = await API.fetch<JSONObject>({
        method: HTTPMethod.POST,
        url: data.url,
        data: {
          ...ProbeAPIRequest.getDefaultRequestBody(),
          probeMonitorResponse: data.result as any,
        },
        headers: {},
        options: {
          // Default options last so sameServerRedirectsOnly: true always wins.
          ...REPORT_RESULT_RETRY_OPTIONS,
          ...ProbeAPIRequest.getDefaultRequestOptions(data.url),
        },
      });
    } catch (err) {
      throw new Error(
        `Reporting the check of ${data.what} step ${data.result.monitorStepId?.toString()} to OneUptime failed: ${API.getFriendlyErrorMessage(err as Error)}`,
      );
    }

    if (response instanceof HTTPErrorResponse) {
      throw new Error(
        `Reporting the check of ${data.what} step ${data.result.monitorStepId?.toString()} to OneUptime failed: OneUptime answered HTTP ${response.statusCode}${response.message ? ` (${response.message})` : ""}, so it did not record the result.`,
      );
    }
  }

  /*
   * The values of the Text secrets the server filled into a monitor's
   * steps, which it hands a probe that hides them in its log
   * (MonitorStep.secretValuesToHide, #10875): every step's, since a line
   * logged between two steps is logged during the check too.
   */
  public static getSecretValuesToHide(
    monitorSteps: MonitorSteps | undefined | null,
  ): Array<string> {
    const values: Array<string> = [];

    for (const monitorStep of monitorSteps?.data?.monitorStepsInstanceArray ||
      []) {
      for (const value of monitorStep?.data?.secretValuesToHide || []) {
        if (!values.includes(value)) {
          values.push(value);
        }
      }
    }

    return values;
  }

  public static async probeMonitor(monitor: Monitor): Promise<void> {
    /*
     * Seed telemetry context so every span/log for this check carries the
     * monitor + project identity.
     */
    return TelemetryContext.runWithContext(
      {
        monitorId: monitor.id?.toString(),
        projectId: monitor.projectId?.toString(),
        monitorType: monitor.monitorType?.toString(),
        /*
         * A probe check has no client to blame: if this code throws a
         * user-error class, WE produced the bad input, so ErrorClassResolver
         * promotes it back to code-fault. Set explicitly — runWithContext
         * inherits the enclosing scope.
         */
        [UNIT_OF_WORK_ATTRIBUTE_KEY]: UnitOfWork.ProbeCheck,
        [COMPONENT_ATTRIBUTE_KEY]: TelemetryComponent.Probe,
      },
      () => {
        /*
         * Every line logged while the monitor is checked - its steps'
         * checks, their reports and the debug line of each result - hides
         * the values of the secrets filled into its steps (#10875).
         */
        return LogSecretValues.run(
          MonitorUtil.getSecretValuesToHide(monitor.monitorSteps),
          () => {
            const monitorTypeAttr: string =
              monitor.monitorType?.toString() || "unknown";
            return Telemetry.startActiveSpan({
              name: `probe.check ${monitorTypeAttr}`,
              options: {
                root: true,
                attributes: {
                  "monitor.type": monitorTypeAttr,
                },
              },
              fn: async (span: Span): Promise<void> => {
                try {
                  await this.probeMonitorInternal(monitor);
                  span.setStatus({ code: SpanStatusCode.OK });
                } catch (err) {
                  Telemetry.recordExceptionOnSpan({ span, exception: err });
                  throw err;
                } finally {
                  Telemetry.endSpan(span);
                }
              },
            });
          },
        );
      },
    );
  }

  private static async probeMonitorInternal(monitor: Monitor): Promise<void> {
    if (
      !monitor.monitorSteps ||
      monitor.monitorSteps.data?.monitorStepsInstanceArray.length === 0
    ) {
      logger.debug("No monitor steps found");
      if (
        typeof Telemetry.isMetricsEnabled === "function" &&
        Telemetry.isMetricsEnabled() &&
        typeof AppMetrics.getProbeCheckCounter === "function"
      ) {
        try {
          AppMetrics.getProbeCheckCounter().add(1, {
            "monitor.type": monitor.monitorType?.toString() || "unknown",
            outcome: "no_step",
          });
        } catch {
          // Ignore metrics errors.
        }
      }
      return;
    }

    const monitorSteps: Array<MonitorStep> =
      monitor.monitorSteps.data?.monitorStepsInstanceArray || [];

    for (const monitorStep of monitorSteps) {
      if (!monitorStep) {
        continue;
      }

      /*
       * The step's time in its check's budget (#12298): what is left of it,
       * and at least the step's share, some kept for the traceroute a
       * failed network check is followed by.
       */
      MonitorCheckBudget.startStep({
        stepCount: monitorSteps.length,
        keepTimeForPathTrace: PATH_TRACED_MONITOR_TYPES.includes(
          monitor.monitorType!,
        ),
      });

      /*
       * A throw from any monitor-type handler used to escape all the way to
       * Promise.allSettled in the FetchList job, where it was logged and
       * dropped - BEFORE the ingest POST below. The monitor then produced no
       * result at all, on every cycle, and the only symptom was a monitor
       * that silently never changed state.
       *
       * Converting the throw into a reportable offline result keeps that
       * class of bug visible: the check is recorded as failed, with the
       * error as its cause, and criteria can act on it.
       */
      let result: ProbeMonitorResponse | null = null;

      try {
        /*
         * Run on schedule: while this probe has lost the internet access
         * it had, a failed check of a public address is held (ProbeEgress,
         * #12957) - never one of a Test Monitor run.
         */
        result = await ProbeEgress.runForCheck(
          ProbeEgressTarget.getTarget({
            monitorId: monitor.id!.toString(),
            monitorType: monitor.monitorType!,
            monitorStep: monitorStep,
          }),
          () => {
            return this.probeMonitorStep({
              monitorType: monitor.monitorType!,
              monitorId: monitor.id!,
              monitorStep: monitorStep,
              projectId: monitor.projectId!,
              defaultMonitorStatusId:
                monitor.monitorSteps!.data?.defaultMonitorStatusId,
            });
          },
        );
      } catch (err) {
        result = this.getStepThrewResult({
          what: "Monitor",
          monitorType: monitor.monitorType,
          monitorId: monitor.id!,
          monitorStep: monitorStep,
          projectId: monitor.projectId!,
          error: err,
        });
      }

      if (result) {
        // Batch periodic monitor results into POST /probe/response/ingest-batch (#11744).
        await ProbeResponseBatcher.enqueue({
          result: result,
          what: `monitor ${monitor.id?.toString()}`,
        });
      }

      /*
       * The response has already been ingested. Log it now and release it
       * before the next step, rather than keeping every body/screenshot in
       * an array until the slowest monitor in the worker's batch finishes.
       * Skip deep redaction/cloning when DEBUG logging is disabled.
       */
      if (
        typeof logger.isLevelEnabled !== "function" ||
        logger.isLevelEnabled(ConfigLogLevel.DEBUG)
      ) {
        logger.debug("Probed monitor step:");
        logger.debug(this.writeResultForLog(result, monitorStep));
      }
    }
  }

  /*
   * The URLs a step's check is sent to, as the server handed it over: the
   * monitor's secrets filled in (#10785).
   */
  public static getStepUrls(monitorStep: MonitorStep): Array<string> {
    const urls: Array<string> = [];
    const destination: unknown = monitorStep.data?.monitorDestination;

    if (destination instanceof URL) {
      urls.push(destination.toString());
    }

    const statusPageUrl: unknown =
      monitorStep.data?.externalStatusPageMonitor?.statusPageUrl;

    if (typeof statusPageUrl === "string" && statusPageUrl) {
      urls.push(statusPageUrl);
    }

    return urls;
  }

  /*
   * A step's result as the debug log writes it (#10782, #10785, #10875):
   * whole - a response's body and headers, a script's error, log lines and
   * result, the timings, each attempt - with the values of the secrets the
   * server filled into the step (MonitorStep.secretValuesToHide) hidden
   * wherever they stand, in any form, as the server hides them in what it
   * takes in (MonitorSecretValueRedaction). Its destination, when that is a
   * URL, is named by its scheme, host and port, and every URL in what it
   * reports the same way. The result reported is not changed.
   */
  public static writeResultForLog(
    result: ProbeMonitorResponse | null,
    monitorStep: MonitorStep,
  ): ProbeMonitorResponse | JSONObject | null {
    if (!result) {
      return result;
    }

    const values: HiddenSecretValues | null =
      MonitorSecretValueRedaction.compile(
        monitorStep.data?.secretValuesToHide || [],
      );

    const written: ProbeMonitorResponse = MonitorUrlInText.writeProbeResponse(
      result,
      this.getStepUrls(monitorStep),
    );

    const destination: unknown = written.monitorDestination;

    // A host or an address that is a secret's value is hidden too.
    const forLog: ProbeMonitorResponse =
      destination instanceof URL || (values && destination)
        ? ({
            ...written,
            monitorDestination: MonitorSecretValueRedaction.redactText(
              destination instanceof URL
                ? MonitorLogUrl.write(destination)
                : String(destination),
              values,
            ),
          } as unknown as ProbeMonitorResponse)
        : written;

    return MonitorSecretValueRedaction.redactCheck(forLog, values);
  }

  /*
   * The result of a step whose check threw: offline, the error its cause,
   * so it is recorded and judged like any failed check - a monitor's
   * (probeMonitorInternal) and a test's (probeMonitorTestInternal) alike.
   * The error may name the step's URL, which the server filled the
   * monitor's secrets into (a URL that is no URL is quoted whole): the
   * cause and the log name it by its scheme, host and port (#10785).
   */
  private static getStepThrewResult(data: {
    what: string;
    monitorType: MonitorType | undefined;
    monitorId: ObjectID;
    monitorStep: MonitorStep;
    projectId: ObjectID;
    error: unknown;
  }): ProbeMonitorResponse {
    const stepUrls: Array<string> = this.getStepUrls(data.monitorStep);

    logger.error(
      `${data.what} ${data.monitorId?.toString()} (${data.monitorType}) step ${data.monitorStep.id?.toString()} threw while probing:`,
    );
    logger.error(MonitorUtil.withUrlsWritten(data.error, stepUrls));

    return {
      monitorStepId: data.monitorStep.id,
      projectId: data.projectId,
      monitorId: data.monitorId,
      probeId: ProbeUtil.getProbeId(),
      isOnline: false,
      failureCause: MonitorUrlInText.writeUrls(
        API.getFriendlyErrorMessage(data.error as Error),
        stepUrls,
      ),
      monitoredAt: OneUptimeDate.getCurrentDate(),
    };
  }

  /*
   * An error for the log, every URL in its message and stack written by
   * its scheme, host and port: the error itself, so the log still reads
   * it as an error, of the class it was thrown as.
   */
  private static withUrlsWritten(
    error: unknown,
    urls: ReadonlyArray<string>,
  ): unknown {
    if (!(error instanceof Error)) {
      return MonitorLogUrl.scrub(String(error), urls);
    }

    try {
      error.message = MonitorLogUrl.scrub(error.message, urls);

      if (typeof error.stack === "string") {
        error.stack = MonitorLogUrl.scrub(error.stack, urls);
      }

      return error;
    } catch {
      // A message that cannot be written to: its text, written so.
      return MonitorLogUrl.scrub(String(error), urls);
    }
  }

  /*
   * What a Website or API check of this step tries again (#12305,
   * MonitorRetry): the hints the server worked out from its criteria before
   * it took them out - or, for a step that still carries them (a Test
   * Monitor run), worked out here the same way (MonitorStepRetryHints). A
   * step with neither - stripped by an older server - tries every error and
   * slow answer again, as before: its empty criteria are not read as a step
   * whose criteria no answer could meet.
   */
  public static getRetryHints(
    monitorStep: MonitorStep,
    defaultMonitorStatusId?: ObjectID | undefined,
  ): {
    healthyErrorStatusCodes?: Array<StatusCodeRange> | undefined;
    retrySlowResponses?: boolean | undefined;
  } {
    const step: MonitorStepType | undefined = monitorStep.data;
    const hasCriteria: boolean =
      (step?.monitorCriteria?.data?.monitorCriteriaInstanceArray?.length || 0) >
      0;
    let fromCriteria: StepRetryHints | undefined = undefined;
    const getFromCriteria: () => StepRetryHints = (): StepRetryHints => {
      if (!fromCriteria) {
        fromCriteria = MonitorStepRetryHints.of({
          monitorStep: monitorStep,
          defaultMonitorStatusId: defaultMonitorStatusId,
        });
      }

      return fromCriteria;
    };

    return {
      healthyErrorStatusCodes: Array.isArray(step?.healthyErrorStatusCodes)
        ? step!.healthyErrorStatusCodes
        : hasCriteria
          ? getFromCriteria().healthyErrorStatusCodes
          : undefined,
      retrySlowResponses:
        typeof step?.retrySlowResponses === "boolean"
          ? step.retrySlowResponses
          : hasCriteria
            ? getFromCriteria().readsResponseTime
            : undefined,
    };
  }

  public static isHeadRequest(
    monitorStep: MonitorStep,
    defaultMonitorStatusId?: ObjectID | undefined,
  ): boolean {
    /*
     * Prefer the precomputed flag set by /monitor/list when monitorCriteria
     * was stripped on the wire (#11745); fall back to inspecting
     * monitorCriteria for older servers or direct unit-test steps.
     */
    if (typeof monitorStep.data?.useHeadRequest === "boolean") {
      return monitorStep.data.useHeadRequest;
    }

    // If its not GET requestm it cannot be a head request
    if (
      monitorStep.data?.requestType &&
      monitorStep.data?.requestType !== HTTPMethod.GET
    ) {
      return false;
    }

    // check if monitor step has any criteria with needs request body. If no, then return true otherwise return false.

    if (
      monitorStep.data?.monitorCriteria.data?.monitorCriteriaInstanceArray &&
      monitorStep.data?.monitorCriteria.data?.monitorCriteriaInstanceArray
        .length > 0
    ) {
      const criteriaArray: Array<MonitorCriteriaInstance> =
        monitorStep.data?.monitorCriteria.data?.monitorCriteriaInstanceArray;

      for (const criteria of criteriaArray) {
        if (criteria.data?.filters && criteria.data?.filters.length > 0) {
          const filters: Array<CriteriaFilter> = criteria.data?.filters;

          for (const filter of filters) {
            if (
              filter.checkOn === CheckOn.ResponseBody ||
              filter.checkOn === CheckOn.JavaScriptExpression
            ) {
              return false;
            }
          }
        }
      }

      /*
       * Criteria that take only error answers as healthy are asked with
       * GET, as the server decides it (ClaimedMonitor.computeUseHeadRequest).
       */
      return !MonitorStepRetryHints.expectsErrorStatus(
        MonitorStepRetryHints.of({
          monitorStep: monitorStep,
          defaultMonitorStatusId: defaultMonitorStatusId,
        }),
      );
    }

    return true;
  }

  public static needsDnssecCheck(monitorStep: MonitorStep): boolean {
    if (typeof monitorStep.data?.checkDnssec === "boolean") {
      return monitorStep.data.checkDnssec;
    }

    const criteriaArray: Array<MonitorCriteriaInstance> =
      monitorStep.data?.monitorCriteria?.data?.monitorCriteriaInstanceArray ||
      [];

    for (const criteria of criteriaArray) {
      for (const filter of criteria.data?.filters || []) {
        if (filter.checkOn === CheckOn.DnssecIsValid) {
          return true;
        }
      }
    }

    return false;
  }

  public static async probeMonitorStep(data: {
    monitorStep: MonitorStep;
    monitorType: MonitorType;
    monitorId: ObjectID;
    projectId: ObjectID;
    /*
     * The monitor's default status (MonitorSteps.defaultMonitorStatusId):
     * what a step that still carries its criteria - a Test Monitor run's -
     * has its retry hints worked out with (getRetryHints, #12305).
     */
    defaultMonitorStatusId?: ObjectID | undefined;
  }): Promise<ProbeMonitorResponse | null> {
    const startNs: bigint = process.hrtime.bigint();
    const monitorTypeAttr: string = data.monitorType?.toString() || "unknown";
    let outcome:
      | "online"
      | "offline"
      | "timeout"
      | "no_step"
      | "error"
      | "skipped" = "online";

    try {
      const result: ProbeMonitorResponse | null =
        await this.probeMonitorStepInternal(data);

      if (!data.monitorStep.data) {
        outcome = "no_step";
      } else if (!result) {
        outcome = "skipped";
      } else if (result.isTimeout) {
        outcome = "timeout";
      } else if (result.isOnline === false) {
        outcome = "offline";
      } else if (result.isOnline === true) {
        outcome = "online";
      } else {
        /*
         * No isOnline determined (e.g. monitor types that report a value
         * but no boolean status — synthetic, custom code).
         */
        outcome = "online";
      }

      return result;
    } catch (err) {
      outcome = "error";
      throw err;
    } finally {
      const elapsedNs: bigint = process.hrtime.bigint() - startNs;
      const durationMs: number = Number(elapsedNs) / 1e6;
      const attributes: Record<string, string> = {
        "monitor.type": monitorTypeAttr,
        outcome,
      };

      AppMetrics.getProbeCheckCounter().add(1, attributes);
      AppMetrics.getProbeCheckDuration().record(durationMs, attributes);
    }
  }

  private static async probeMonitorStepInternal(data: {
    monitorStep: MonitorStep;
    monitorType: MonitorType;
    monitorId: ObjectID;
    projectId: ObjectID;
    defaultMonitorStatusId?: ObjectID | undefined;
  }): Promise<ProbeMonitorResponse | null> {
    const monitorStep: MonitorStep = data.monitorStep;
    const monitorType: MonitorType = data.monitorType;
    const monitorId: ObjectID = data.monitorId;

    const result: ProbeMonitorResponse = {
      monitorStepId: monitorStep.id,
      projectId: data.projectId,
      monitorId: monitorId!,
      probeId: ProbeUtil.getProbeId(),
      failureCause: "",
      monitoredAt: OneUptimeDate.getCurrentDate(),
    };

    if (!monitorStep.data) {
      return result;
    }

    /*
     * Per-step request timeout (capped at the user-facing max). Falls back
     * to the global default when the user hasn't configured one.
     */
    const requestTimeoutInMs: number = MonitorUtil.resolveTimeoutInMs({
      stepRequestTimeoutInMs: monitorStep.data.requestTimeoutInMs,
      monitorConfigTimeoutInMs: undefined,
      defaultTimeoutInMs: DEFAULT_MONITOR_REQUEST_TIMEOUT_IN_MS,
    });

    /*
     * Per-step retry count (capped at the user-facing max). Falls back to
     * the probe-wide default (env var) when the user hasn't configured one.
     */
    const retryCount: number = MonitorUtil.resolveRetryCount({
      stepRetryCount: monitorStep.data.retryCount,
      monitorConfigRetries: undefined,
    });

    if (monitorType === MonitorType.Ping || monitorType === MonitorType.IP) {
      if (!monitorStep.data?.monitorDestination) {
        return result;
      }

      result.monitorDestination = monitorStep.data.monitorDestination;

      /*
       * Ping and IP wait 5 seconds for a reply unless the step sets its own
       * timeout (#12301), and the port-80 check that stands in for them
       * when the probe cannot ping waits as long: it is the same field.
       */
      const pingRequestTimeoutInMs: number = MonitorUtil.resolveTimeoutInMs({
        stepRequestTimeoutInMs: monitorStep.data.requestTimeoutInMs,
        monitorConfigTimeoutInMs: undefined,
        defaultTimeoutInMs: DEFAULT_PING_REQUEST_TIMEOUT_IN_MS,
      });

      if (ProbeCapabilityCheck.isIcmpFallbackActive()) {
        // ICMP is currently degraded or blocked; temporarily fall back to TCP port 80 monitoring until ProbeCapabilityCheck recovers.

        const response: PortMonitorResponse | null = await PortMonitor.ping(
          monitorStep.data?.monitorDestination,
          new Port(80), // use port 80 by default.
          {
            retry: retryCount,
            monitorId: monitorId,
            timeout: new PositiveNumber(pingRequestTimeoutInMs),
          },
        );

        if (!response) {
          return null;
        }

        result.isOnline = response.isOnline;
        result.isTimeout = response.isTimeout;
        result.responseTimeInMs = response.responseTimeInMS?.toNumber();
        result.failureCause = response.failureCause;
        result.probeAttempts = response.probeAttempts;
        result.totalAttempts = response.totalAttempts;
        result.portTimings = response.portTimings;
        result.requestFailedDetails = response.requestFailedDetails;
        // Says it was a TCP connection to port 80, and why (#12955).
        result.pingFallback = ProbeCapabilityCheck.getPingFallback();
      } else {
        const response: PingResponse | null = await PingMonitor.ping(
          monitorStep.data?.monitorDestination,
          {
            retry: retryCount,
            monitorId: monitorId,
            timeout: new PositiveNumber(pingRequestTimeoutInMs),
          },
        );

        if (!response) {
          return null;
        }

        result.isOnline = response.isOnline;
        result.isTimeout = response.isTimeout;
        result.responseTimeInMs = response.responseTimeInMS?.toNumber();
        result.failureCause = response.failureCause;
        result.probeAttempts = response.probeAttempts;
        result.totalAttempts = response.totalAttempts;
        result.pingResponse = response.pingResponse;
      }
    }

    if (monitorType === MonitorType.Port) {
      if (!monitorStep.data?.monitorDestination) {
        return result;
      }

      result.monitorDestination = monitorStep.data.monitorDestination;

      if (!monitorStep.data?.monitorDestinationPort) {
        result.isOnline = false;
        result.responseTimeInMs = 0;
        result.failureCause = "Port is not specified";

        return result;
      }

      result.monitorDestinationPort = monitorStep.data.monitorDestinationPort;

      const response: PortMonitorResponse | null = await PortMonitor.ping(
        monitorStep.data?.monitorDestination,
        monitorStep.data.monitorDestinationPort,
        {
          retry: retryCount,
          monitorId: monitorId,
          timeout: new PositiveNumber(requestTimeoutInMs),
        },
      );

      if (!response) {
        return null;
      }

      result.isOnline = response.isOnline;
      result.responseTimeInMs = response.responseTimeInMS?.toNumber();
      result.failureCause = response.failureCause;
      result.isTimeout = response.isTimeout;
      result.probeAttempts = response.probeAttempts;
      result.totalAttempts = response.totalAttempts;
      result.portTimings = response.portTimings;
      result.requestFailedDetails = response.requestFailedDetails;
    }

    if (monitorType === MonitorType.NTP) {
      /*
       * A step with no server is a misconfiguration, and it has to produce
       * a verdict criteria can act on - a bare result would leave isOnline
       * undefined, which matches nothing and reads as healthy.
       */
      if (!monitorStep.data?.monitorDestination) {
        result.isOnline = false;
        result.failureCause = "NTP server is not specified.";

        return result;
      }

      result.monitorDestination = monitorStep.data.monitorDestination;

      const target: { host: string; port: number } = NtpMonitor.getTarget({
        host: monitorStep.data.monitorDestination,
        port: monitorStep.data.monitorDestinationPort,
      });

      result.monitorDestinationPort = new Port(target.port);

      const response: NtpMonitorResponse | null = await NtpMonitor.query({
        host: monitorStep.data.monitorDestination,
        port: monitorStep.data.monitorDestinationPort,
        options: {
          retry: retryCount,
          monitorId: monitorId,
          /*
           * Five seconds per attempt unless the step says otherwise - not the
           * 60-second default of the TCP and HTTP checks. An NTP reply that
           * has not come in five seconds is not coming.
           */
          timeout: MonitorUtil.resolveTimeoutInMs({
            stepRequestTimeoutInMs: monitorStep.data.requestTimeoutInMs,
            monitorConfigTimeoutInMs: undefined,
            defaultTimeoutInMs: DEFAULT_NTP_REQUEST_TIMEOUT_IN_MS,
          }),
        },
      });

      if (!response) {
        return null;
      }

      result.isOnline = response.isOnline;
      result.isTimeout = response.isTimeout;
      result.responseTimeInMs = response.isOnline
        ? response.responseTimeInMs
        : undefined;
      result.failureCause = response.failureCause;
      result.requestFailedDetails = response.requestFailedDetails;
      result.ntpResponse = response;
      result.probeAttempts = response.probeAttempts;
      result.totalAttempts = response.totalAttempts;
    }

    /*
     * When a network check fails, capture the path (traceroute + DNS lookup)
     * at the moment of failure. It is attached to the response as diagnostic
     * evidence, so whoever gets paged sees where the route broke — not just
     * that the target is down.
     *
     * For NTP that is a server that did not answer at all. One that answered
     * with a bad clock is reachable, so there is no path to blame.
     */
    if (
      PATH_TRACED_MONITOR_TYPES.includes(monitorType) &&
      result.isOnline === false &&
      monitorStep.data?.monitorDestination
    ) {
      /*
       * Its usual 20 seconds, or what is left of the step's time in its
       * check's budget (#12298): null when too little is left to start one.
       */
      const pathTraceTimeoutInMs: number | null =
        MonitorCheckBudget.getPathTraceTimeoutInMs();

      /*
       * Bound concurrent traceroute child processes (#12027): during an
       * egress outage hundreds of checks fail simultaneously, and forking a
       * 20-second traceroute for each would exhaust PIDs/FDs/CPU. When the
       * semaphore is saturated, skip traceroute immediately with a clear note.
       */
      if (pathTraceTimeoutInMs === null) {
        logger.debug(
          `Skipped network path traceroute for monitor ${monitorId.toString()}: its check has used its time.`,
        );

        result.networkPathTrace = {
          timestamp: new Date(),
          traceRoute: {
            hops: [],
            destinationAddress: monitorStep.data.monitorDestination.toString(),
            destinationHostName: undefined,
            isComplete: false,
            totalHops: 0,
            failedHop: undefined,
            failureMessage:
              "Network path trace skipped: the check used the time it has within the monitor's interval. Lower the step's timeout or retries to leave time for it.",
          },
        };
      } else if (
        MonitorUtil.activeTraceroutes >= MonitorUtil.maxConcurrentTraceroutes
      ) {
        MonitorUtil.skippedTraceroutes++;

        if (
          typeof Telemetry.isMetricsEnabled === "function" &&
          Telemetry.isMetricsEnabled() &&
          typeof AppMetrics.getProbeTracerouteSkippedCounter === "function"
        ) {
          try {
            AppMetrics.getProbeTracerouteSkippedCounter().add(1);
          } catch {
            // Ignore metrics errors.
          }
        }

        const nowMs: number = Date.now();
        if (
          MonitorUtil.lastTracerouteSaturatedWarnAt === null ||
          nowMs - MonitorUtil.lastTracerouteSaturatedWarnAt >=
            TRACEROUTE_SATURATED_WARNING_EVERY_MS
        ) {
          MonitorUtil.lastTracerouteSaturatedWarnAt = nowMs;
          logger.warn(
            `Skipping network path traceroute: probe already has ${MonitorUtil.activeTraceroutes}/${MonitorUtil.maxConcurrentTraceroutes} concurrent traceroutes in flight (${MonitorUtil.skippedTraceroutes} skipped). Raise PROBE_MAX_CONCURRENT_TRACEROUTES if needed.`,
          );
        } else {
          logger.debug(
            `Skipped network path traceroute for monitor ${monitorId.toString()}: concurrency limit (${MonitorUtil.maxConcurrentTraceroutes}) reached.`,
          );
        }

        result.networkPathTrace = {
          timestamp: new Date(),
          traceRoute: {
            hops: [],
            destinationAddress: monitorStep.data.monitorDestination.toString(),
            destinationHostName: undefined,
            isComplete: false,
            totalHops: 0,
            failedHop: undefined,
            failureMessage: `Network path trace skipped: probe reached its limit of ${MonitorUtil.maxConcurrentTraceroutes} concurrent traceroutes.`,
          },
        };
      } else {
        MonitorUtil.activeTraceroutes++;
        try {
          result.networkPathTrace = await NetworkPathMonitor.trace(
            monitorStep.data.monitorDestination,
            {
              timeout: pathTraceTimeoutInMs,
              maxHops: 20,
            },
          );
        } catch (err) {
          // Diagnostics must never turn a completed check into a failed one.
          logger.error(
            `Failed to capture network path for monitor ${monitorId.toString()}: ${err}`,
          );
        } finally {
          MonitorUtil.activeTraceroutes = Math.max(
            0,
            MonitorUtil.activeTraceroutes - 1,
          );
        }
      }
    }

    if (monitorType === MonitorType.SyntheticMonitor) {
      if (!monitorStep.data?.customCode) {
        result.failureCause =
          "Code not specified. Please add playwright script.";
        return result;
      }

      const response: Array<SyntheticMonitorResponse> | null =
        await SyntheticMonitor.execute({
          script: monitorStep.data.customCode,
          monitorId: monitorId,
          screenSizeTypes: monitorStep.data
            .screenSizeTypes as Array<ScreenSizeType>,
          browserTypes: monitorStep.data.browserTypes as Array<BrowserType>,
          retryCountOnError: monitorStep.data.retryCountOnError || 0,
          totpSecrets: monitorStep.data.totpSecrets,
        });

      if (!response) {
        return null;
      }

      result.syntheticMonitorResponse = response;
    }

    if (monitorType === MonitorType.CustomJavaScriptCode) {
      if (!monitorStep.data?.customCode) {
        result.failureCause =
          "Code not specified. Please add playwright script.";
        return result;
      }

      const response: CustomCodeMonitorResponse | null =
        await CustomCodeMonitor.execute({
          script: monitorStep.data.customCode,
          monitorId: monitorId,
          totpSecrets: monitorStep.data.totpSecrets,
        });

      if (!response) {
        return null;
      }

      result.customCodeMonitorResponse = response;
    }

    if (monitorType === MonitorType.SSLCertificate) {
      /*
       * A step with no destination is a misconfiguration, and it has to
       * produce a verdict criteria can act on. Returning a bare result left
       * isOnline undefined, which matches nothing and reads as "healthy".
       */
      if (!monitorStep.data?.monitorDestination) {
        result.isOnline = false;
        result.failureCause =
          "SSL Certificate Monitor - destination URL is not specified.";

        return result;
      }

      result.monitorDestination = monitorStep.data.monitorDestination;

      const response: SslResponse | null = await SSLMonitor.ping(
        monitorStep.data?.monitorDestination as URL,
        {
          retry: retryCount,
          monitorId: monitorId,
          timeout: new PositiveNumber(requestTimeoutInMs),
        },
      );

      if (!response) {
        return null;
      }

      result.isOnline = response.isOnline;
      result.failureCause = response.failureCause;
      result.isTimeout = response.isTimeout;
      /*
       * Without this the ResponseTime metric is never written for SSL
       * monitors, so their metrics chart stays permanently empty.
       */
      result.responseTimeInMs = response.responseTimeInMs;
      result.sslResponse = {
        ...response,
      };
      result.probeAttempts = response.probeAttempts;
      result.totalAttempts = response.totalAttempts;
    }

    if (monitorType === MonitorType.Website) {
      if (!monitorStep.data?.monitorDestination) {
        return result;
      }

      result.monitorDestination = monitorStep.data.monitorDestination;

      const websiteUrl: URL = MonitorUtil.resolveUrlPlaceholders(
        monitorStep.data?.monitorDestination as URL,
      );

      const retryHints: ReturnType<typeof MonitorUtil.getRetryHints> =
        MonitorUtil.getRetryHints(monitorStep, data.defaultMonitorStatusId);

      const response: ProbeWebsiteResponse | null = await WebsiteMonitor.ping(
        websiteUrl,
        {
          isHeadRequest: MonitorUtil.isHeadRequest(
            monitorStep,
            data.defaultMonitorStatusId,
          ),
          monitorId: monitorId,
          retry: retryCount,
          healthyErrorStatusCodes: retryHints.healthyErrorStatusCodes,
          retrySlowResponses: retryHints.retrySlowResponses,
          timeout: new PositiveNumber(requestTimeoutInMs),
          doNotFollowRedirects: monitorStep.data?.doNotFollowRedirects || false,
          allowSelfSignedCertificates:
            monitorStep.data?.allowSelfSignedCertificates || false,
          tlsClientCertificate:
            monitorStep.data?.tlsClientCertificate || undefined,
          tlsClientKey: monitorStep.data?.tlsClientKey || undefined,
          tlsClientKeyPassphrase:
            monitorStep.data?.tlsClientKeyPassphrase || undefined,
        },
      );

      if (!response) {
        return null;
      }

      result.isOnline = response.isOnline;
      result.responseTimeInMs = response.responseTimeInMS?.toNumber();
      result.responseBody = response.responseBody?.toString();
      result.responseHeaders = response.responseHeaders;
      result.responseCode = response.statusCode;
      result.failureCause = response.failureCause;
      result.isTimeout = response.isTimeout;
      result.requestFailedDetails = response.requestFailedDetails;
      result.probeAttempts = response.probeAttempts;
      result.totalAttempts = response.totalAttempts;
      result.httpTimings = response.httpTimings;
    }

    if (monitorType === MonitorType.API) {
      if (!monitorStep.data?.monitorDestination) {
        return result;
      }

      result.monitorDestination = monitorStep.data.monitorDestination;

      const apiUrl: URL = MonitorUtil.resolveUrlPlaceholders(
        monitorStep.data?.monitorDestination as URL,
      );

      const retryHints: ReturnType<typeof MonitorUtil.getRetryHints> =
        MonitorUtil.getRetryHints(monitorStep, data.defaultMonitorStatusId);

      const response: APIResponse | null = await ApiMonitor.ping(apiUrl, {
        healthyErrorStatusCodes: retryHints.healthyErrorStatusCodes,
        retrySlowResponses: retryHints.retrySlowResponses,
        requestHeaders: monitorStep.data?.requestHeaders || {},
        /*
         * The body as written: any JSON value - an object, an array or a
         * single value - read and sent by each attempt (#9737). It was read
         * here as an object only, so an array threw before any request
         * went out, and the check failed on every run.
         */
        requestBody: MonitorRequestBody.getText(monitorStep.data?.requestBody),
        // JSON unless the step says text, as no step said before #10736.
        requestBodyFormat: monitorStep.data?.requestBodyFormat,
        monitorId: monitorId,
        requestType: monitorStep.data?.requestType || HTTPMethod.GET,
        retry: retryCount,
        timeout: new PositiveNumber(requestTimeoutInMs),
        doNotFollowRedirects: monitorStep.data?.doNotFollowRedirects || false,
        allowSelfSignedCertificates:
          monitorStep.data?.allowSelfSignedCertificates || false,
        tlsClientCertificate:
          monitorStep.data?.tlsClientCertificate || undefined,
        tlsClientKey: monitorStep.data?.tlsClientKey || undefined,
        tlsClientKeyPassphrase:
          monitorStep.data?.tlsClientKeyPassphrase || undefined,
        // One-time codes are made per attempt, at the moment it is sent.
        totpCodes: new TotpCodeIssuer({
          secrets: monitorStep.data?.totpSecrets || {},
        }),
      });

      if (!response) {
        return null;
      }

      result.isOnline = response.isOnline;
      result.isTimeout = response.isTimeout;
      result.responseTimeInMs = response.responseTimeInMS?.toNumber();
      result.responseBody = response.responseBody;
      result.responseHeaders = response.responseHeaders;
      result.responseCode = response.statusCode;
      result.failureCause = response.failureCause;
      result.requestFailedDetails = response.requestFailedDetails;
      result.probeAttempts = response.probeAttempts;
      result.totalAttempts = response.totalAttempts;
      result.httpTimings = response.httpTimings;
    }

    if (monitorType === MonitorType.NetworkDevice) {
      /*
       * The server hydrates the referenced NetworkDevice's SNMP config into
       * snmpMonitor before handing out work; if it's absent the device was
       * deleted or the reference is broken.
       */
      if (!monitorStep.data?.snmpMonitor) {
        result.failureCause =
          "Network Device configuration not available. The referenced device may have been deleted.";
        return result;
      }

      const snmpConfig: MonitorStepSnmpMonitor = monitorStep.data.snmpMonitor;

      if (!snmpConfig.hostname) {
        result.failureCause = "SNMP hostname not specified";
        return result;
      }

      if (
        (!snmpConfig.oids || snmpConfig.oids.length === 0) &&
        !snmpConfig.monitorInterfaces
      ) {
        result.failureCause =
          "No OIDs configured for SNMP monitor. Configure OIDs or enable interface monitoring.";
        return result;
      }

      const response: SnmpMonitorResponse | null = await SnmpMonitor.query(
        snmpConfig,
        {
          retry: MonitorUtil.resolveRetryCount({
            stepRetryCount: monitorStep.data.retryCount,
            monitorConfigRetries: snmpConfig.retries,
          }),
          monitorId: monitorId,
          timeout: MonitorUtil.resolveTimeoutInMs({
            stepRequestTimeoutInMs: monitorStep.data.requestTimeoutInMs,
            monitorConfigTimeoutInMs: snmpConfig.timeout,
            defaultTimeoutInMs: 5000,
          }),
          /*
           * ARP/FDB endpoint collection rides the interface walk. Strictly
           * OPT-IN: it adds SNMP table walks per poll and an endpoint write
           * per discovered MAC, so a step that never asked for it — every
           * step saved before the flag existed included — must not start
           * paying for it on upgrade. Only an explicit true enables it.
           */
          collectEndpoints:
            monitorStep.data?.networkDeviceMonitor?.collectEndpoints === true,
        },
      );

      if (!response) {
        return null;
      }

      result.isOnline = response.isOnline;
      result.isTimeout = response.isTimeout;
      result.responseTimeInMs = response.responseTimeInMs;
      result.failureCause = response.failureCause;
      result.snmpResponse = response;
      result.probeAttempts = response.probeAttempts;
      result.totalAttempts = response.totalAttempts;
    }

    if (monitorType === MonitorType.DNS) {
      if (!monitorStep.data?.dnsMonitor) {
        result.failureCause = "DNS configuration not specified";
        return result;
      }

      const dnsConfig: MonitorStepDnsMonitor = monitorStep.data.dnsMonitor;

      if (!dnsConfig.queryName) {
        result.failureCause = "DNS query name (domain) not specified";
        return result;
      }

      const response: DnsMonitorResponse | null = await DnsMonitorUtil.query(
        dnsConfig,
        {
          retry: MonitorUtil.resolveRetryCount({
            stepRetryCount: monitorStep.data.retryCount,
            monitorConfigRetries: dnsConfig.retries,
          }),
          monitorId: monitorId,
          timeout: MonitorUtil.resolveTimeoutInMs({
            stepRequestTimeoutInMs: monitorStep.data.requestTimeoutInMs,
            monitorConfigTimeoutInMs: dnsConfig.timeout,
            defaultTimeoutInMs: 5000,
          }),
          checkDnssec: MonitorUtil.needsDnssecCheck(monitorStep),
        },
      );

      if (!response) {
        return null;
      }

      result.isOnline = response.isOnline;
      result.isTimeout = response.isTimeout;
      result.responseTimeInMs = response.responseTimeInMs;
      result.failureCause = response.failureCause;
      result.dnsResponse = response;
      result.probeAttempts = response.probeAttempts;
      result.totalAttempts = response.totalAttempts;
    }

    if (monitorType === MonitorType.Domain) {
      if (!monitorStep.data?.domainMonitor) {
        result.failureCause = "Domain configuration not specified";
        return result;
      }

      const domainConfig: MonitorStepDomainMonitor =
        monitorStep.data.domainMonitor;

      if (!domainConfig.domainName) {
        result.failureCause = "Domain name not specified";
        return result;
      }

      const response: DomainMonitorResponse | null =
        await DomainMonitorUtil.query(domainConfig, {
          retry: MonitorUtil.resolveRetryCount({
            stepRetryCount: monitorStep.data.retryCount,
            monitorConfigRetries: domainConfig.retries,
          }),
          monitorId: monitorId,
          timeout: MonitorUtil.resolveTimeoutInMs({
            stepRequestTimeoutInMs: monitorStep.data.requestTimeoutInMs,
            monitorConfigTimeoutInMs: domainConfig.timeout,
            defaultTimeoutInMs: 10000,
          }),
        });

      if (!response) {
        return null;
      }

      result.isOnline = response.isOnline;
      result.isTimeout = response.isTimeout;
      result.responseTimeInMs = response.responseTimeInMs;
      result.failureCause = response.failureCause;
      result.domainResponse = response;
      result.probeAttempts = response.probeAttempts;
      result.totalAttempts = response.totalAttempts;
    }

    if (monitorType === MonitorType.DNSSEC) {
      if (!monitorStep.data?.dnssecMonitor) {
        result.failureCause = "DNSSEC configuration not specified";
        return result;
      }

      const dnssecConfig: MonitorStepDnssecMonitor =
        monitorStep.data.dnssecMonitor;

      if (!dnssecConfig.domainName) {
        result.failureCause = "DNSSEC domain name not specified";
        return result;
      }

      const response: DnssecMonitorResponse | null =
        await DnssecMonitorUtil.query(dnssecConfig, {
          retry: MonitorUtil.resolveRetryCount({
            stepRetryCount: monitorStep.data.retryCount,
            monitorConfigRetries: dnssecConfig.retries,
          }),
          monitorId: monitorId,
          timeout: MonitorUtil.resolveTimeoutInMs({
            stepRequestTimeoutInMs: monitorStep.data.requestTimeoutInMs,
            monitorConfigTimeoutInMs: dnssecConfig.timeout,
            defaultTimeoutInMs: 10000,
          }),
        });

      if (!response) {
        return null;
      }

      result.isOnline = response.isOnline;
      result.isTimeout = response.isTimeout;
      result.responseTimeInMs = response.responseTimeInMs;
      result.failureCause = response.failureCause;
      result.dnssecResponse = response;
      result.probeAttempts = response.probeAttempts;
      result.totalAttempts = response.totalAttempts;
    }

    if (monitorType === MonitorType.SQLQuery) {
      if (!monitorStep.data?.sqlMonitor) {
        result.failureCause = "SQL monitor configuration not specified";
        return result;
      }

      const sqlConfig: MonitorStepSqlMonitor = monitorStep.data.sqlMonitor;

      if (!sqlConfig.host) {
        result.failureCause = "Database host not specified";
        return result;
      }

      if (!sqlConfig.query) {
        result.failureCause = "SQL query not specified";
        return result;
      }

      const response: SqlMonitorResponse | null = await SqlMonitor.execute(
        sqlConfig,
        {
          retry: retryCount,
          monitorId: monitorId,
          timeout: requestTimeoutInMs,
        },
      );

      if (!response) {
        return null;
      }

      result.isOnline = response.isOnline;
      result.isTimeout = response.isTimeout;
      result.responseTimeInMs = response.responseTimeInMs;
      result.failureCause = response.failureCause;
      result.sqlQueryMonitorResponse = response;
      result.probeAttempts = response.probeAttempts;
      result.totalAttempts = response.totalAttempts;
    }

    if (monitorType === MonitorType.Database) {
      if (!monitorStep.data?.databaseMonitor) {
        result.failureCause = "Database monitor configuration not specified";
        return result;
      }

      const databaseConfig: MonitorStepDatabaseMonitor =
        monitorStep.data.databaseMonitor;

      if (!databaseConfig.host) {
        result.failureCause = "Database host not specified";
        return result;
      }

      const response: DatabaseMonitorResponse | null =
        await DatabaseMonitor.execute(databaseConfig, {
          retry: retryCount,
          monitorId: monitorId,
          timeout: requestTimeoutInMs,
        });

      if (!response) {
        return null;
      }

      result.isOnline = response.isOnline;
      result.isTimeout = response.isTimeout;
      result.responseTimeInMs = response.responseTimeInMs;
      result.failureCause = response.failureCause;
      result.databaseMonitorResponse = response;
      result.probeAttempts = response.probeAttempts;
      result.totalAttempts = response.totalAttempts;
    }

    if (monitorType === MonitorType.ExternalStatusPage) {
      if (!monitorStep.data?.externalStatusPageMonitor) {
        result.failureCause =
          "External status page configuration not specified";
        return result;
      }

      const externalStatusPageConfig: MonitorStepExternalStatusPageMonitor =
        monitorStep.data.externalStatusPageMonitor;

      if (!externalStatusPageConfig.statusPageUrl) {
        result.failureCause = "Status page URL not specified";
        return result;
      }

      const response: ExternalStatusPageMonitorResponse | null =
        await ExternalStatusPageMonitorUtil.fetch(externalStatusPageConfig, {
          retry: MonitorUtil.resolveRetryCount({
            stepRetryCount: monitorStep.data.retryCount,
            monitorConfigRetries: externalStatusPageConfig.retries,
          }),
          monitorId: monitorId,
          timeout: MonitorUtil.resolveTimeoutInMs({
            stepRequestTimeoutInMs: monitorStep.data.requestTimeoutInMs,
            monitorConfigTimeoutInMs: externalStatusPageConfig.timeout,
            defaultTimeoutInMs: 10000,
          }),
        });

      if (!response) {
        return null;
      }

      result.isOnline = response.isOnline;
      result.isTimeout = response.isTimeout;
      result.responseTimeInMs = response.responseTimeInMs;
      result.failureCause = response.failureCause;
      result.externalStatusPageResponse = response;
      result.probeAttempts = response.probeAttempts;
      result.totalAttempts = response.totalAttempts;
    }

    // update the monitoredAt time to the current time.
    result.monitoredAt = OneUptimeDate.getCurrentDate();

    return result;
  }
}
