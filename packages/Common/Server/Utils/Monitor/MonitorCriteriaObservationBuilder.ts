import logger from "../Logger";
import OneUptimeDate from "../../../Types/Date";
import EvaluationSentenceMemo from "./EvaluationSentenceMemo";
import {
  EvaluationSentence,
  evaluationTime,
  translatableSentence,
} from "../../../Types/Monitor/EvaluationSentence";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import DataToProcess from "./DataToProcess";
import {
  CheckOn,
  CriteriaFilter,
  CriteriaFilterUtil,
} from "../../../Types/Monitor/CriteriaFilter";
import { JSONObject } from "../../../Types/JSON";
import ProbeMonitorResponse from "../../../Types/Probe/ProbeMonitorResponse";
import ServerMonitorResponse, {
  ServerProcess,
} from "../../../Types/Monitor/ServerMonitor/ServerMonitorResponse";
import IncomingMonitorRequest from "../../../Types/Monitor/IncomingMonitor/IncomingMonitorRequest";
import BasicInfrastructureMetrics, {
  BasicDiskMetrics,
} from "../../../Types/Infrastructure/BasicMetrics";
import Typeof from "../../../Types/Typeof";
import SslMonitorResponse from "../../../Types/Monitor/SSLMonitor/SslMonitorResponse";
import CertificateRevocationStatus from "../../../Types/Monitor/SSLMonitor/CertificateRevocationStatus";
import SyntheticMonitorResponse from "../../../Types/Monitor/SyntheticMonitors/SyntheticMonitorResponse";
import CustomCodeMonitorResponse from "../../../Types/Monitor/CustomCodeMonitor/CustomCodeMonitorResponse";
import LogMonitorResponse from "../../../Types/Monitor/LogMonitor/LogMonitorResponse";
import LogMonitorGroupResult, {
  LogMonitorGroupResultUtil,
} from "../../../Types/Monitor/LogMonitor/LogMonitorGroupResult";
import SecurityEventsMonitorResponse from "../../../Types/Monitor/SecurityEventsMonitor/SecurityEventsMonitorResponse";
import LlmMonitorResponse from "../../../Types/Monitor/LlmMonitor/LlmMonitorResponse";
import TraceMonitorResponse from "../../../Types/Monitor/TraceMonitor/TraceMonitorResponse";
import TraceMonitorGroupResult from "../../../Types/Monitor/TraceMonitor/TraceMonitorGroupResult";
import ExceptionMonitorResponse from "../../../Types/Monitor/ExceptionMonitor/ExceptionMonitorResponse";
import ProfileMonitorResponse, {
  ProfileFunctionShareReading,
} from "../../../Types/Monitor/ProfileMonitor/ProfileMonitorResponse";
import SnmpMonitorResponse, {
  SnmpOidResponse,
} from "../../../Types/Monitor/SnmpMonitor/SnmpMonitorResponse";
import DatabaseMonitorResponse, {
  DatabaseMetricGroupStatus,
  DatabaseMetricGroupUnavailableReason,
} from "../../../Types/Monitor/DatabaseMonitor/DatabaseMonitorResponse";
import {
  DatabaseMetricDefinition,
  getDatabaseMetricByMetricType,
} from "../../../Types/Monitor/DatabaseMetricCatalog";
import MonitorMetricType from "../../../Types/Monitor/MonitorMetricType";
import NtpMonitorResponse from "../../../Types/Monitor/NtpMonitor/NtpMonitorResponse";
import NtpMonitorUtil from "../../../Types/Monitor/NtpMonitor/NtpMonitorUtil";
import MonitorCriteriaMessageFormatter from "./MonitorCriteriaMessageFormatter";
import MonitorCriteriaDataExtractor from "./MonitorCriteriaDataExtractor";
import MonitorCriteriaExpectationBuilder from "./MonitorCriteriaExpectationBuilder";
import ProbeNetworkFailureUtil from "../../../Utils/ProbeNetworkFailureUtil";
import { collapseLineBreakRuns } from "../../../Utils/LineBreakRuns";
import MetricMonitorResponse from "../../../Types/Monitor/MetricMonitor/MetricMonitorResponse";
import MetricQueryConfigData from "../../../Types/Metrics/MetricQueryConfigData";
import MetricFormulaConfigData from "../../../Types/Metrics/MetricFormulaConfigData";
import MetricsViewConfig from "../../../Types/Metrics/MetricsViewConfig";
import MetricUnitUtil from "../../../Utils/MetricUnitUtil";
import MetricValueFormatter from "../../../Utils/Monitor/MetricValueFormatter";
import SnmpTableCriteria from "./Criteria/SnmpTableCriteria";
import SnmpMonitorCriteria from "./Criteria/SnmpMonitorCriteria";
import PingMonitorResponse from "../../../Types/Monitor/PingMonitor/PingMonitorResponse";
import SnmpOidRateUtil from "./SnmpOidRateUtil";
import SnmpOidListUtil from "../../../Types/Monitor/SnmpMonitor/SnmpOidListUtil";
import SnmpTransceiverCriteria from "./Criteria/SnmpTransceiverCriteria";
import SnmpFibreChannelCriteria from "./Criteria/SnmpFibreChannelCriteria";
import ProbeStatusMonitorCriteria from "./Criteria/ProbeStatusMonitorCriteria";
import ProbeStatusMonitorResponse from "../../../Types/Monitor/ProbeStatusMonitor/ProbeStatusMonitorResponse";
import ProbeStatusMonitorUtil from "../../../Utils/Monitor/ProbeStatusMonitorUtil";
import ServerMonitorCriteria from "./Criteria/ServerMonitorCriteria";
import SSLMonitorCriteria from "./Criteria/SSLMonitorCriteria";
import ExceptionMonitorCriteria from "./Criteria/ExceptionMonitorCriteria";
import ExceptionLearnedBaselineUtil from "./ExceptionLearnedBaseline";
import { isExceptionCountAnomaly } from "../../../Types/Monitor/ExceptionMonitor/ExceptionMonitorEvaluation";
import PerEntityCriteriaFanOut from "./PerEntityCriteriaFanOut";
import MonitorEvidenceRedaction from "./MonitorEvidenceRedaction";
import MonitorQuotedValue from "./MonitorQuotedValue";
import MonitorRecordEvidence from "./MonitorRecordEvidence";
import Dictionary from "../../../Types/Dictionary";

// A sentence's closing period, dropped where it is quoted mid-sentence.
const TRAILING_PERIOD: RegExp = /\.$/;

/*
 * How much of a body a sentence's sample is read from: the sample quotes a
 * short start of it, redacted first (MonitorEvidenceRedaction), so a secret
 * that runs past the sample's end is seen whole by the rules.
 */
const SAMPLED_BODY_CHARS: number = 2000;

/*
 * How much of a script's result, or of one of its log lines, a sentence
 * quotes; and of its error, whose first words say what went wrong.
 */
const SCRIPT_RESULT_CHARS: number = 120;
const SCRIPT_ERROR_CHARS: number = 80;

export default class MonitorCriteriaObservationBuilder {
  public static describeFilterObservation(input: {
    monitor: Monitor;
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
  }): string | null {
    const { criteriaFilter } = input;

    switch (criteriaFilter.checkOn) {
      case CheckOn.ResponseTime:
        return MonitorCriteriaObservationBuilder.describeResponseTimeObservation(
          input,
        );
      case CheckOn.ResponseStatusCode:
        return MonitorCriteriaObservationBuilder.describeResponseStatusCodeObservation(
          input,
        );
      case CheckOn.ResponseHeader:
        return MonitorCriteriaObservationBuilder.describeResponseHeaderObservation(
          input,
        );
      case CheckOn.ResponseHeaderValue:
        return MonitorCriteriaObservationBuilder.describeResponseHeaderValueObservation(
          input,
        );
      case CheckOn.ResponseBody:
        return MonitorCriteriaObservationBuilder.describeResponseBodyObservation(
          input,
        );
      case CheckOn.IsOnline:
        return MonitorCriteriaObservationBuilder.describeIsOnlineObservation(
          input,
        );
      case CheckOn.IsRequestTimeout:
        return MonitorCriteriaObservationBuilder.describeIsTimeoutObservation(
          input,
        );
      case CheckOn.IncomingRequest:
        return MonitorCriteriaObservationBuilder.describeIncomingRequestObservation(
          input,
        );
      case CheckOn.RequestBody:
        return MonitorCriteriaObservationBuilder.describeRequestBodyObservation(
          input,
        );
      case CheckOn.RequestHeader:
        return MonitorCriteriaObservationBuilder.describeRequestHeaderObservation(
          input,
        );
      case CheckOn.RequestHeaderValue:
        return MonitorCriteriaObservationBuilder.describeRequestHeaderValueObservation(
          input,
        );
      case CheckOn.JavaScriptExpression:
        return MonitorCriteriaObservationBuilder.describeJavaScriptExpressionObservation(
          input,
        );
      case CheckOn.CPUUsagePercent:
        return MonitorCriteriaObservationBuilder.describeCpuUsageObservation(
          input,
        );
      case CheckOn.MemoryUsagePercent:
        return MonitorCriteriaObservationBuilder.describeMemoryUsageObservation(
          input,
        );
      case CheckOn.DiskUsagePercent:
        return MonitorCriteriaObservationBuilder.describeDiskUsageObservation(
          input,
        );
      case CheckOn.ServerProcessName:
        return MonitorCriteriaObservationBuilder.describeServerProcessNameObservation(
          input,
        );
      case CheckOn.ServerProcessPID:
        return MonitorCriteriaObservationBuilder.describeServerProcessPidObservation(
          input,
        );
      case CheckOn.ServerProcessCommand:
        return MonitorCriteriaObservationBuilder.describeServerProcessCommandObservation(
          input,
        );
      case CheckOn.ExpiresInHours:
        return MonitorCriteriaObservationBuilder.describeCertificateExpiresInHoursObservation(
          input,
        );
      case CheckOn.ExpiresInDays:
        return MonitorCriteriaObservationBuilder.describeCertificateExpiresInDaysObservation(
          input,
        );
      case CheckOn.IsSelfSignedCertificate:
        return MonitorCriteriaObservationBuilder.describeIsSelfSignedObservation(
          input,
        );
      case CheckOn.IsExpiredCertificate:
        return MonitorCriteriaObservationBuilder.describeIsExpiredObservation(
          input,
        );
      case CheckOn.IsValidCertificate:
      case CheckOn.IsNotAValidCertificate:
        return MonitorCriteriaObservationBuilder.describeCertificateValidityObservation(
          input,
        );
      case CheckOn.IsRevokedCertificate:
        return MonitorCriteriaObservationBuilder.describeIsRevokedObservation(
          input,
        );
      case CheckOn.ResultValue:
        return MonitorCriteriaObservationBuilder.describeResultValueObservation(
          input,
        );
      case CheckOn.Error:
        return MonitorCriteriaObservationBuilder.describeErrorObservation(
          input,
        );
      case CheckOn.ExecutionTime:
        return MonitorCriteriaObservationBuilder.describeExecutionTimeObservation(
          input,
        );
      case CheckOn.ScreenSizeType:
        return MonitorCriteriaObservationBuilder.describeScreenSizeObservation(
          input,
        );
      case CheckOn.BrowserType:
        return MonitorCriteriaObservationBuilder.describeBrowserObservation(
          input,
        );
      case CheckOn.LogCount:
        return MonitorCriteriaObservationBuilder.describeLogCountObservation(
          input,
        );
      case CheckOn.SecurityEventCount:
        return MonitorCriteriaObservationBuilder.describeSecurityEventCountObservation(
          input,
        );
      case CheckOn.SpanCount:
        return MonitorCriteriaObservationBuilder.describeSpanCountObservation(
          input,
        );
      case CheckOn.LlmBadAnswerPercent:
      case CheckOn.LlmBadAnswerCount:
      case CheckOn.LlmAnswerCount:
        return MonitorCriteriaObservationBuilder.describeLlmAnswersObservation(
          input,
        );
      case CheckOn.MetricValue:
        return MonitorCriteriaObservationBuilder.describeMetricValueObservation(
          input,
        );
      case CheckOn.ExceptionCount:
      case CheckOn.NewExceptionCount:
      case CheckOn.RegressedExceptionCount:
      case CheckOn.ExceptionCountIncreasePercent:
      case CheckOn.SessionsWithExceptionsPercent:
      case CheckOn.SessionCount:
      case CheckOn.InstallsWithExceptionsPercent:
      case CheckOn.InstallCount:
        return MonitorCriteriaObservationBuilder.describeExceptionCountObservation(
          {
            dataToProcess: input.dataToProcess,
            checkOn: criteriaFilter.checkOn,
            criteriaFilter,
          },
        );
      case CheckOn.ProfileCount:
      case CheckOn.ProfileFunctionShare:
        return MonitorCriteriaObservationBuilder.describeProfileObservation(
          input,
        );
      case CheckOn.SnmpIsOnline:
        return MonitorCriteriaObservationBuilder.describeSnmpIsOnlineObservation(
          input,
        );
      case CheckOn.SnmpWalkIsSucceeding:
        return MonitorCriteriaObservationBuilder.describeSnmpWalkIsSucceedingObservation(
          input,
        );
      case CheckOn.IcmpIsReachable:
      case CheckOn.IcmpResponseTime:
      case CheckOn.IcmpPacketLossPercent:
        return MonitorCriteriaObservationBuilder.describeIcmpObservation({
          criteriaFilter: criteriaFilter,
          dataToProcess: input.dataToProcess,
        });
      case CheckOn.SnmpResponseTime:
        return MonitorCriteriaObservationBuilder.describeSnmpResponseTimeObservation(
          input,
        );
      case CheckOn.SnmpOidExists:
        return MonitorCriteriaObservationBuilder.describeSnmpOidExistsObservation(
          input,
        );
      case CheckOn.SnmpOidValue:
        return MonitorCriteriaObservationBuilder.describeSnmpOidValueObservation(
          input,
        );
      case CheckOn.SnmpOidRatePerSecond:
        return MonitorCriteriaObservationBuilder.describeSnmpOidRateObservation(
          input,
        );
      case CheckOn.SnmpTableValue:
      case CheckOn.SnmpTableRowCount:
      case CheckOn.SnmpTableRowIsUnhealthy:
        return SnmpTableCriteria.describeTableObservation({
          tables: MonitorCriteriaDataExtractor.getProbeMonitorResponse(
            input.dataToProcess,
          )?.snmpResponse?.tables,
          criteriaFilter: input.criteriaFilter,
        });
      case CheckOn.SnmpTransceiverNotDetected:
      case CheckOn.SnmpTransceiverPastAlarmThreshold:
      case CheckOn.SnmpTransceiverPastWarningThreshold:
      case CheckOn.SnmpTransceiverReading:
      case CheckOn.SnmpTransceiverRxPowerDrop:
        return SnmpTransceiverCriteria.describeObservation({
          transceivers: MonitorCriteriaDataExtractor.getProbeMonitorResponse(
            input.dataToProcess,
          )?.snmpResponse?.transceivers,
          criteriaFilter: input.criteriaFilter,
        });
      case CheckOn.SnmpFibreChannelCounterPerSecond:
        return SnmpFibreChannelCriteria.describeObservation({
          interfaces: MonitorCriteriaDataExtractor.getProbeMonitorResponse(
            input.dataToProcess,
          )?.snmpResponse?.interfaces,
          criteriaFilter: input.criteriaFilter,
        });
      case CheckOn.SnmpTrapVarbindValue:
        return SnmpTableCriteria.describeTrapVarbindObservation({
          snmpTrap: MonitorCriteriaDataExtractor.getProbeMonitorResponse(
            input.dataToProcess,
          )?.snmpTrapResponse,
          criteriaFilter: input.criteriaFilter,
        });
      case CheckOn.DatabaseIsOnline:
        return MonitorCriteriaObservationBuilder.describeDatabaseIsOnlineObservation(
          input,
        );
      case CheckOn.DatabaseMetric:
        return MonitorCriteriaObservationBuilder.describeDatabaseMetricObservation(
          input,
        );
      case CheckOn.DatabaseCollectionError:
        return MonitorCriteriaObservationBuilder.describeDatabaseCollectionErrorObservation(
          input,
        );
      case CheckOn.NtpIsOnline:
      case CheckOn.NtpIsSynchronized:
      case CheckOn.NtpStratum:
      case CheckOn.NtpClockOffset:
      case CheckOn.NtpResponseTime:
      case CheckOn.NtpRootDispersion:
        return MonitorCriteriaObservationBuilder.describeNtpObservation(input);
      case CheckOn.ConnectedProbes:
      case CheckOn.DisconnectedProbes:
      case CheckOn.ProbesBehind:
        return MonitorCriteriaObservationBuilder.describeProbeStatusObservation(
          input,
        );
      default:
        return null;
    }
  }

  /*
   * What a Probe Status evaluation found, for the check being explained:
   * the count it compared, and which probes it counted, so "Disconnected
   * Probes was 1" also says which one. The names follow a colon, not
   * parentheses: probe names often carry their own ("Singapore
   * (ap-southeast-1)").
   */
  public static describeProbeStatusObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): string | null {
    const response: ProbeStatusMonitorResponse | null =
      ProbeStatusMonitorCriteria.getResponse(input.dataToProcess);

    if (!response) {
      return null;
    }

    const total: number =
      response.connectedProbeCount + response.disconnectedProbeCount;

    if (input.criteriaFilter.checkOn === CheckOn.ConnectedProbes) {
      const connected: string = ProbeStatusMonitorUtil.joinProbeNames(
        ProbeStatusMonitorUtil.getConnectedProbes(response),
      );

      return `${response.connectedProbeCount} of ${ProbeStatusMonitorUtil.getProbeCountLabel(
        total,
      )} connected${connected ? `: ${connected}` : ""}.`;
    }

    if (input.criteriaFilter.checkOn === CheckOn.ProbesBehind) {
      const behind: string = ProbeStatusMonitorUtil.joinProbeNames(
        ProbeStatusMonitorUtil.getBehindProbes(response),
      );

      return `${ProbeStatusMonitorUtil.getBehindProbeCount(response)} of ${ProbeStatusMonitorUtil.getProbeCountLabel(
        total,
      )} behind${behind ? `: ${behind}` : ""}.`;
    }

    const disconnected: string = ProbeStatusMonitorUtil.joinProbeNames(
      ProbeStatusMonitorUtil.getDisconnectedProbes(response),
    );

    return `${response.disconnectedProbeCount} of ${ProbeStatusMonitorUtil.getProbeCountLabel(
      total,
    )} disconnected${disconnected ? `: ${disconnected}` : ""}.`;
  }

  /*
   * What an NTP check found, for the filter being explained. A server that
   * did not answer has no stratum, offset or synchronized state, and says so
   * rather than reading as a zero.
   */
  public static describeNtpObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): string | null {
    const probeResponse: ProbeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getProbeMonitorResponse(input.dataToProcess);

    if (!probeResponse) {
      return null;
    }

    const ntpResponse: NtpMonitorResponse | undefined =
      probeResponse.ntpResponse;
    const isAnswered: boolean = Boolean(ntpResponse?.isOnline);
    const failureCause: string =
      ntpResponse?.failureCause || probeResponse.failureCause || "";

    const evaluationWindow: string | null =
      MonitorCriteriaExpectationBuilder.getEvaluationWindowDescription(
        input.criteriaFilter,
      );
    const windowSuffix: string = evaluationWindow ? ` ${evaluationWindow}` : "";

    const notAnswered: string = failureCause
      ? `The NTP server did not answer: ${failureCause.replace(TRAILING_PERIOD, "")}`
      : "The NTP server did not answer";

    switch (input.criteriaFilter.checkOn) {
      case CheckOn.NtpIsOnline:
        return isAnswered
          ? `The NTP server answered${windowSuffix}`
          : `${notAnswered}${windowSuffix}`;

      case CheckOn.NtpIsSynchronized:
        if (!isAnswered || !ntpResponse) {
          return `${notAnswered}, so its synchronization was not checked`;
        }

        return ntpResponse.isSynchronized
          ? `The NTP server is synchronized, at stratum ${ntpResponse.stratum}${windowSuffix}`
          : `The NTP server is not synchronized: ${(ntpResponse.failureCause || "").replace(TRAILING_PERIOD, "")}${windowSuffix}`;

      case CheckOn.NtpStratum:
        if (!isAnswered || !ntpResponse) {
          return `${notAnswered}, so it reported no stratum`;
        }

        return `NTP Stratum was ${NtpMonitorUtil.describeStratum(
          ntpResponse.stratum,
          ntpResponse.kissCode,
        )}${windowSuffix}`;

      case CheckOn.NtpClockOffset: {
        if (!isAnswered || !ntpResponse) {
          return `${notAnswered}, so no clock offset was measured`;
        }

        if (ntpResponse.clockOffsetInMs === undefined) {
          return "The NTP reply carried no usable time, so no clock offset was measured";
        }

        return `NTP Clock Offset (in ms) was ${NtpMonitorUtil.formatMilliseconds(
          Math.abs(ntpResponse.clockOffsetInMs),
        )}: the server's clock is ${NtpMonitorUtil.describeClockOffset(
          ntpResponse.clockOffsetInMs,
        )}${windowSuffix}`;
      }

      case CheckOn.NtpRootDispersion: {
        if (!isAnswered || !ntpResponse) {
          return `${notAnswered}, so it reported no root dispersion`;
        }

        if (ntpResponse.rootDispersionInMs === undefined) {
          return "The NTP reply carried no root dispersion";
        }

        return `NTP Root Dispersion (in ms) was ${NtpMonitorUtil.formatMilliseconds(
          ntpResponse.rootDispersionInMs,
        )}${windowSuffix}`;
      }

      case CheckOn.NtpResponseTime: {
        if (!isAnswered || !ntpResponse) {
          return `${notAnswered}, so there is no response time`;
        }

        return `NTP Response Time (in ms) was ${NtpMonitorUtil.formatMilliseconds(
          ntpResponse.responseTimeInMs,
        )}${windowSuffix}`;
      }

      default:
        return null;
    }
  }

  private static describeResponseTimeObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): string | null {
    const probeResponse: ProbeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getProbeMonitorResponse(input.dataToProcess);

    if (!probeResponse) {
      return null;
    }

    const responseTime: number | undefined =
      probeResponse.responseTimeInMs ?? undefined;

    if (responseTime === undefined || responseTime === null) {
      return EvaluationSentenceMemo.write(
        translatableSentence("Response time metric was not recorded"),
      );
    }

    const formatted: string | null =
      MonitorCriteriaMessageFormatter.formatNumber(responseTime, {
        maximumFractionDigits: 2,
      });

    const evaluationWindow: EvaluationSentence | null =
      MonitorCriteriaExpectationBuilder.getEvaluationWindowSentence(
        input.criteriaFilter,
      );

    const observation: EvaluationSentence = translatableSentence(
      "Response Time (in ms) was {{value}} ms",
      { value: `${formatted ?? responseTime}` },
    );

    return EvaluationSentenceMemo.write(
      evaluationWindow
        ? translatableSentence("{{observation}} {{window}}", {
            observation: observation,
            window: evaluationWindow,
          })
        : observation,
    );
  }

  private static describeResponseStatusCodeObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const probeResponse: ProbeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getProbeMonitorResponse(input.dataToProcess);

    if (!probeResponse) {
      return null;
    }

    if (probeResponse.responseCode === undefined) {
      return EvaluationSentenceMemo.write(
        translatableSentence("Response status code was not recorded"),
      );
    }

    return EvaluationSentenceMemo.write(
      translatableSentence("Response Status Code was {{code}}.", {
        code: `${probeResponse.responseCode}`,
      }),
    );
  }

  private static describeResponseHeaderObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const probeResponse: ProbeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getProbeMonitorResponse(input.dataToProcess);

    if (!probeResponse) {
      return null;
    }

    const headers: Array<string> = Object.keys(
      probeResponse.responseHeaders || {},
    ).map((header: string) => {
      return header.toLowerCase();
    });

    if (!headers.length) {
      return "Response headers were empty.";
    }

    return `Response headers present: ${MonitorCriteriaMessageFormatter.formatList(headers)}.`;
  }

  private static describeResponseHeaderValueObservation(input: {
    monitor: Monitor;
    dataToProcess: DataToProcess;
  }): string | null {
    const probeResponse: ProbeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getProbeMonitorResponse(input.dataToProcess);

    if (!probeResponse) {
      return null;
    }

    const headerValues: Array<string> =
      MonitorCriteriaObservationBuilder.getQuotableHeaderValues(
        probeResponse.responseHeaders,
      );

    if (!headerValues.length) {
      return "Response header values were empty.";
    }

    // A monitor that keeps no response content quotes none of it.
    if (!MonitorRecordEvidence.keepsResponseContent(input.monitor)) {
      return null;
    }

    return `Response header values: ${MonitorCriteriaMessageFormatter.formatList(headerValues)}.`;
  }

  /*
   * Header values as a sentence may quote them, lowercased as the filter
   * compares them: a credential header's value masked, any other swept for
   * credential-shaped text.
   */
  private static getQuotableHeaderValues(
    headers: Dictionary<string> | undefined,
  ): Array<string> {
    const redacted: Dictionary<string> =
      MonitorEvidenceRedaction.redactHeaders(headers) || {};

    return Object.values(redacted).map((value: string) => {
      return value === MonitorEvidenceRedaction.REDACTED
        ? value
        : String(value).toLowerCase();
    });
  }

  /*
   * The start of a body as a sentence may quote it: redacted, and nothing
   * for a monitor that keeps no response content.
   */
  private static getQuotableBodySample(input: {
    monitor: Monitor;
    body: string;
  }): string | null {
    if (!MonitorRecordEvidence.keepsResponseContent(input.monitor)) {
      return null;
    }

    return MonitorCriteriaMessageFormatter.formatSnippet(
      MonitorEvidenceRedaction.redactText(
        input.body.slice(0, SAMPLED_BODY_CHARS),
      ),
    );
  }

  private static describeResponseBodyObservation(input: {
    monitor: Monitor;
    dataToProcess: DataToProcess;
  }): string | null {
    const probeResponse: ProbeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getProbeMonitorResponse(input.dataToProcess);

    if (!probeResponse) {
      return null;
    }

    if (!probeResponse.responseBody) {
      return "Response body was empty.";
    }

    let bodyAsString: string;

    if (typeof probeResponse.responseBody === Typeof.Object) {
      try {
        bodyAsString = JSON.stringify(probeResponse.responseBody);
      } catch (err) {
        logger.error(err);
        bodyAsString = "[object]";
      }
    } else {
      bodyAsString = probeResponse.responseBody as string;
    }

    const sample: string | null =
      MonitorCriteriaObservationBuilder.getQuotableBodySample({
        monitor: input.monitor,
        body: bodyAsString,
      });

    return sample ? `Response body sample: ${sample}.` : null;
  }

  private static describeIsOnlineObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): string | null {
    const probeResponse: ProbeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getProbeMonitorResponse(input.dataToProcess);

    if (probeResponse && probeResponse.isOnline !== undefined) {
      const monitoredAt: Date | null = probeResponse.monitoredAt
        ? OneUptimeDate.fromString(probeResponse.monitoredAt)
        : null;

      // A check with no time of its own is said as it always was, in English.
      if (!monitoredAt || Number.isNaN(monitoredAt.getTime())) {
        return `Monitor reported ${
          probeResponse.isOnline ? "online" : "offline"
        } status at ${OneUptimeDate.getDateAsLocalFormattedString(
          probeResponse.monitoredAt,
        )}.`;
      }

      /*
       * The time is written where the sentence is read: in the reader's
       * time zone and language on the Dashboard, as the server writes it in
       * the English.
       */
      return EvaluationSentenceMemo.write(
        probeResponse.isOnline
          ? translatableSentence(
              "Monitor reported online status at {{time}}.",
              {
                time: evaluationTime(monitoredAt),
              },
            )
          : translatableSentence(
              "Monitor reported offline status at {{time}}.",
              { time: evaluationTime(monitoredAt) },
            ),
      );
    }

    const serverResponse: ServerMonitorResponse | null =
      MonitorCriteriaDataExtractor.getServerMonitorResponse(
        input.dataToProcess,
      );

    if (serverResponse) {
      const lastHeartbeat: Date = serverResponse.requestReceivedAt;
      const timeNow: Date =
        serverResponse.timeNow || OneUptimeDate.getCurrentDate();
      const minutesSinceHeartbeat: number =
        OneUptimeDate.getDifferenceInMinutes(lastHeartbeat, timeNow);

      const formattedMinutes: string | null =
        MonitorCriteriaMessageFormatter.formatNumber(minutesSinceHeartbeat, {
          maximumFractionDigits: 2,
        });

      return EvaluationSentenceMemo.write(
        translatableSentence(
          "Server heartbeat last received {{minutes}} minutes ago.",
          { minutes: `${formattedMinutes ?? minutesSinceHeartbeat}` },
        ),
      );
    }

    return null;
  }

  private static describeIsTimeoutObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const probeResponse: ProbeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getProbeMonitorResponse(input.dataToProcess);

    if (probeResponse && probeResponse.isTimeout !== undefined) {
      return EvaluationSentenceMemo.write(
        probeResponse.isTimeout
          ? translatableSentence("Request timed out.")
          : translatableSentence("Request completed before timeout."),
      );
    }

    return EvaluationSentenceMemo.write(
      translatableSentence("Timeout information was unavailable."),
    );
  }

  private static describeIncomingRequestObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): string | null {
    const incomingRequest: IncomingMonitorRequest | null =
      MonitorCriteriaDataExtractor.getIncomingMonitorRequest(
        input.dataToProcess,
      );

    if (!incomingRequest) {
      return null;
    }

    const lastHeartbeat: Date = incomingRequest.incomingRequestReceivedAt;
    const checkedAt: Date =
      incomingRequest.checkedAt || OneUptimeDate.getCurrentDate();

    const minutesSinceHeartbeat: number = OneUptimeDate.getDifferenceInMinutes(
      lastHeartbeat,
      checkedAt,
    );

    const formattedMinutes: string | null =
      MonitorCriteriaMessageFormatter.formatNumber(minutesSinceHeartbeat, {
        maximumFractionDigits: 2,
      });

    return `Last incoming request was ${
      formattedMinutes ?? minutesSinceHeartbeat
    } minutes ago (checked at ${OneUptimeDate.getDateAsLocalFormattedString(
      checkedAt,
    )}).`;
  }

  private static describeRequestBodyObservation(input: {
    monitor: Monitor;
    dataToProcess: DataToProcess;
  }): string | null {
    const incomingRequest: IncomingMonitorRequest | null =
      MonitorCriteriaDataExtractor.getIncomingMonitorRequest(
        input.dataToProcess,
      );

    if (!incomingRequest) {
      return null;
    }

    const requestBody: string | JSONObject | undefined =
      incomingRequest.requestBody;

    if (!requestBody) {
      return "Request body was empty.";
    }

    let requestBodyAsString: string;

    if (typeof requestBody === Typeof.Object) {
      try {
        requestBodyAsString = JSON.stringify(requestBody);
      } catch (err) {
        logger.error(err);
        requestBodyAsString = "[object]";
      }
    } else {
      requestBodyAsString = requestBody as string;
    }

    const sample: string | null =
      MonitorCriteriaObservationBuilder.getQuotableBodySample({
        monitor: input.monitor,
        body: requestBodyAsString,
      });

    return sample ? `Request body sample: ${sample}.` : null;
  }

  private static describeRequestHeaderObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const incomingRequest: IncomingMonitorRequest | null =
      MonitorCriteriaDataExtractor.getIncomingMonitorRequest(
        input.dataToProcess,
      );

    if (!incomingRequest) {
      return null;
    }

    const headers: Array<string> = Object.keys(
      incomingRequest.requestHeaders || {},
    ).map((header: string) => {
      return header.toLowerCase();
    });

    if (!headers.length) {
      return "Request headers were empty.";
    }

    return `Request headers present: ${MonitorCriteriaMessageFormatter.formatList(headers)}.`;
  }

  private static describeRequestHeaderValueObservation(input: {
    monitor: Monitor;
    dataToProcess: DataToProcess;
  }): string | null {
    const incomingRequest: IncomingMonitorRequest | null =
      MonitorCriteriaDataExtractor.getIncomingMonitorRequest(
        input.dataToProcess,
      );

    if (!incomingRequest) {
      return null;
    }

    const headerValues: Array<string> =
      MonitorCriteriaObservationBuilder.getQuotableHeaderValues(
        incomingRequest.requestHeaders,
      );

    if (!headerValues.length) {
      return "Request header values were empty.";
    }

    // A monitor that keeps no request content quotes none of it.
    if (!MonitorRecordEvidence.keepsResponseContent(input.monitor)) {
      return null;
    }

    return `Request header values: ${MonitorCriteriaMessageFormatter.formatList(headerValues)}.`;
  }

  private static describeJavaScriptExpressionObservation(input: {
    criteriaFilter: CriteriaFilter;
  }): string | null {
    if (!input.criteriaFilter.value) {
      return "JavaScript expression evaluated to false.";
    }

    return `JavaScript expression "${input.criteriaFilter.value}" evaluated to false.`;
  }

  private static describeCpuUsageObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const serverResponse: ServerMonitorResponse | null =
      MonitorCriteriaDataExtractor.getServerMonitorResponse(
        input.dataToProcess,
      );

    if (!serverResponse) {
      return null;
    }

    const cpuMetrics: BasicInfrastructureMetrics | undefined =
      serverResponse.basicInfrastructureMetrics;

    if (!cpuMetrics || !cpuMetrics.cpuMetrics) {
      return "CPU usage metrics were unavailable.";
    }

    const cpuPercent: string | null =
      MonitorCriteriaMessageFormatter.formatPercentage(
        cpuMetrics.cpuMetrics.percentUsed,
      );

    const coreInfo: string = cpuMetrics.cpuMetrics.cores
      ? ` across ${cpuMetrics.cpuMetrics.cores} core${
          cpuMetrics.cpuMetrics.cores > 1 ? "s" : ""
        }`
      : "";

    return `CPU Usage (in %) was ${cpuPercent ?? "unavailable"}${coreInfo}.`;
  }

  private static describeMemoryUsageObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const serverResponse: ServerMonitorResponse | null =
      MonitorCriteriaDataExtractor.getServerMonitorResponse(
        input.dataToProcess,
      );

    if (!serverResponse) {
      return null;
    }

    const memoryMetrics: BasicInfrastructureMetrics | undefined =
      serverResponse.basicInfrastructureMetrics;

    if (!memoryMetrics || !memoryMetrics.memoryMetrics) {
      return "Memory usage metrics were unavailable.";
    }

    const percentUsed: string | null =
      MonitorCriteriaMessageFormatter.formatPercentage(
        memoryMetrics.memoryMetrics.percentUsed,
      );

    const used: string | null = MonitorCriteriaMessageFormatter.formatBytes(
      memoryMetrics.memoryMetrics.used,
    );
    const total: string | null = MonitorCriteriaMessageFormatter.formatBytes(
      memoryMetrics.memoryMetrics.total,
    );

    return `Memory Usage (in %) was ${percentUsed ?? "unavailable"} (${used ?? "?"} used of ${total ?? "?"}).`;
  }

  private static describeDiskUsageObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): string | null {
    const serverResponse: ServerMonitorResponse | null =
      MonitorCriteriaDataExtractor.getServerMonitorResponse(
        input.dataToProcess,
      );

    if (!serverResponse) {
      return null;
    }

    const diskPath: string =
      input.criteriaFilter.serverMonitorOptions?.diskPath || "/";

    const diskMetrics: Array<BasicDiskMetrics> = (
      serverResponse.basicInfrastructureMetrics?.diskMetrics || []
    ).filter((disk: BasicDiskMetrics | null | undefined): boolean => {
      return Boolean(disk);
    });

    if (diskMetrics.length === 0) {
      return `Disk metrics for path ${diskPath} were unavailable.`;
    }

    // "*" names every disk: say how full the fullest one was.
    if (PerEntityCriteriaFanOut.isWildcard(diskPath)) {
      return MonitorCriteriaObservationBuilder.describeFullestDisk(diskMetrics);
    }

    // The disk the criteria judged: the one the path or device names.
    const matchedDisk: BasicDiskMetrics | undefined =
      ServerMonitorCriteria.findDiskMetric({
        diskMetrics: diskMetrics,
        diskPath: diskPath,
      });

    if (!matchedDisk) {
      return `Disk metrics did not include path ${diskPath}: no disk the agent reported is mounted there or is that device. It reported ${MonitorCriteriaObservationBuilder.listDiskPaths(diskMetrics)}.`;
    }

    const percentUsedValue: number | null =
      MonitorCriteriaMessageFormatter.computeDiskUsagePercent(matchedDisk);
    const percentUsed: string | null =
      MonitorCriteriaMessageFormatter.formatPercentage(
        percentUsedValue ?? undefined,
      );

    const used: string | null = MonitorCriteriaMessageFormatter.formatBytes(
      matchedDisk.used,
    );
    const total: string | null = MonitorCriteriaMessageFormatter.formatBytes(
      matchedDisk.total,
    );
    const free: string | null = MonitorCriteriaMessageFormatter.formatBytes(
      matchedDisk.free,
    );

    return `Disk Usage (in %) on disk ${diskPath} was ${
      percentUsed ?? "unavailable"
    } (${used ?? "?"} used of ${total ?? "?"}, free ${free ?? "?"}).`;
  }

  // The most disks an observation names before it says how many more.
  private static readonly MAX_LISTED_DISKS: number = 10;

  // The paths of the disks a report has, for an observation to name.
  private static listDiskPaths(diskMetrics: Array<BasicDiskMetrics>): string {
    const paths: Array<string> = diskMetrics.map(
      (disk: BasicDiskMetrics): string => {
        return disk.diskPath;
      },
    );
    const listed: Array<string> = paths.slice(
      0,
      MonitorCriteriaObservationBuilder.MAX_LISTED_DISKS,
    );
    const more: number = paths.length - listed.length;

    return more > 0
      ? `${listed.join(", ")} and ${more} more`
      : listed.join(", ");
  }

  // How full the fullest disk of a report was, for a "*" Disk Path.
  private static describeFullestDisk(
    diskMetrics: Array<BasicDiskMetrics>,
  ): string {
    let fullestDisk: BasicDiskMetrics | undefined = undefined;
    let fullestUsage: number | null = null;

    for (const disk of diskMetrics) {
      const usage: number | null =
        MonitorCriteriaMessageFormatter.computeDiskUsagePercent(disk);

      if (usage !== null && (fullestUsage === null || usage > fullestUsage)) {
        fullestDisk = disk;
        fullestUsage = usage;
      }
    }

    if (!fullestDisk || fullestUsage === null) {
      return `Disk usage was unavailable for the ${diskMetrics.length} disk(s) the agent reported.`;
    }

    return `Disk Usage (in %) of the fullest of the ${diskMetrics.length} disk(s) the agent reported, ${fullestDisk.diskPath}, was ${
      MonitorCriteriaMessageFormatter.formatPercentage(fullestUsage) ??
      "unavailable"
    }.`;
  }

  /*
   * What a process criteria observed when the report had no process list:
   * the agent could not list the processes, so nothing is known about any.
   */
  private static describeMissingProcesses(subject: string): string {
    return `The agent's report had no process list, so whether ${subject} was running is not known.`;
  }

  private static describeServerProcessNameObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): string | null {
    const serverResponse: ServerMonitorResponse | null =
      MonitorCriteriaDataExtractor.getServerMonitorResponse(
        input.dataToProcess,
      );

    if (!serverResponse) {
      return null;
    }

    const thresholdName: string = (input.criteriaFilter.value ?? "")
      .toString()
      .trim()
      .toLowerCase();

    const processes: Array<ServerProcess> | undefined =
      ServerMonitorCriteria.reportedProcesses(serverResponse);

    if (!processes) {
      return MonitorCriteriaObservationBuilder.describeMissingProcesses(
        `process ${input.criteriaFilter.value}`,
      );
    }

    const matchingProcesses: Array<ServerProcess> = processes.filter(
      (process: ServerProcess) => {
        return (process.name || "").trim().toLowerCase() === thresholdName;
      },
    );

    if (matchingProcesses.length > 0) {
      const summary: string = matchingProcesses
        .map((process: ServerProcess) => {
          return `${process.name} (pid ${process.pid})`;
        })
        .join(", ");

      return `Process ${input.criteriaFilter.value} is running (${summary}).`;
    }

    const processSummary: string | null =
      MonitorCriteriaMessageFormatter.describeProcesses(processes);

    if (processSummary) {
      return `Process ${input.criteriaFilter.value} was not running. Active processes: ${processSummary}.`;
    }

    return `Process ${input.criteriaFilter.value} was not running.`;
  }

  private static describeServerProcessPidObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): string | null {
    const serverResponse: ServerMonitorResponse | null =
      MonitorCriteriaDataExtractor.getServerMonitorResponse(
        input.dataToProcess,
      );

    if (!serverResponse) {
      return null;
    }

    const thresholdPid: string = (input.criteriaFilter.value ?? "")
      .toString()
      .trim()
      .toLowerCase();

    const processes: Array<ServerProcess> | undefined =
      ServerMonitorCriteria.reportedProcesses(serverResponse);

    if (!processes) {
      return MonitorCriteriaObservationBuilder.describeMissingProcesses(
        `the process with PID ${input.criteriaFilter.value}`,
      );
    }

    const matchingProcesses: Array<ServerProcess> = processes.filter(
      (process: ServerProcess) => {
        return (
          String(process.pid ?? "")
            .trim()
            .toLowerCase() === thresholdPid
        );
      },
    );

    if (matchingProcesses.length > 0) {
      const summary: string = matchingProcesses
        .map((process: ServerProcess) => {
          return `${process.name} (pid ${process.pid})`;
        })
        .join(", ");

      return `Process with PID ${input.criteriaFilter.value} is running (${summary}).`;
    }

    const processSummary: string | null =
      MonitorCriteriaMessageFormatter.describeProcesses(processes);

    if (processSummary) {
      return `Process with PID ${input.criteriaFilter.value} was not running. Active processes: ${processSummary}.`;
    }

    return `Process with PID ${input.criteriaFilter.value} was not running.`;
  }

  private static describeServerProcessCommandObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): string | null {
    const serverResponse: ServerMonitorResponse | null =
      MonitorCriteriaDataExtractor.getServerMonitorResponse(
        input.dataToProcess,
      );

    if (!serverResponse) {
      return null;
    }

    const thresholdCommand: string = (input.criteriaFilter.value ?? "")
      .toString()
      .trim()
      .toLowerCase();

    const processes: Array<ServerProcess> | undefined =
      ServerMonitorCriteria.reportedProcesses(serverResponse);

    if (!processes) {
      return MonitorCriteriaObservationBuilder.describeMissingProcesses(
        `the process with command ${input.criteriaFilter.value}`,
      );
    }

    const matchingProcesses: Array<ServerProcess> = processes.filter(
      (process: ServerProcess) => {
        return (
          (process.command || "").trim().toLowerCase() === thresholdCommand
        );
      },
    );

    if (matchingProcesses.length > 0) {
      const summary: string = matchingProcesses
        .map((process: ServerProcess) => {
          return `${process.command} (pid ${process.pid})`;
        })
        .join(", ");

      return `Process with command ${input.criteriaFilter.value} is running (${summary}).`;
    }

    const processSummary: string | null =
      MonitorCriteriaMessageFormatter.describeProcesses(processes);

    if (processSummary) {
      return `Process with command ${input.criteriaFilter.value} was not running. Active processes: ${processSummary}.`;
    }

    return `Process with command ${input.criteriaFilter.value} was not running.`;
  }

  private static describeCertificateExpiresInHoursObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const sslResponse: SslMonitorResponse | null =
      MonitorCriteriaDataExtractor.getSslResponse(input.dataToProcess);

    if (!sslResponse || !sslResponse.expiresAt) {
      return "SSL certificate expiration time was unavailable.";
    }

    const hoursRemaining: number = OneUptimeDate.getHoursBetweenTwoDates(
      OneUptimeDate.getCurrentDate(),
      sslResponse.expiresAt,
    );

    const formattedHours: string | null =
      MonitorCriteriaMessageFormatter.formatNumber(hoursRemaining, {
        maximumFractionDigits: 2,
      });

    return `SSL certificate expires at ${OneUptimeDate.getDateAsLocalFormattedString(
      sslResponse.expiresAt,
    )} (${formattedHours ?? hoursRemaining} hours remaining).`;
  }

  private static describeCertificateExpiresInDaysObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const sslResponse: SslMonitorResponse | null =
      MonitorCriteriaDataExtractor.getSslResponse(input.dataToProcess);

    if (!sslResponse || !sslResponse.expiresAt) {
      return "SSL certificate expiration time was unavailable.";
    }

    const daysRemaining: number = OneUptimeDate.getWholeDaysOfTimeBetween(
      OneUptimeDate.getCurrentDate(),
      sslResponse.expiresAt,
    );

    const formattedDays: string | null =
      MonitorCriteriaMessageFormatter.formatNumber(daysRemaining, {
        maximumFractionDigits: 2,
      });

    return `SSL certificate expires at ${OneUptimeDate.getDateAsLocalFormattedString(
      sslResponse.expiresAt,
    )} (${formattedDays ?? daysRemaining} days remaining).`;
  }

  private static describeIsSelfSignedObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const sslResponse: SslMonitorResponse | null =
      MonitorCriteriaDataExtractor.getSslResponse(input.dataToProcess);

    if (!sslResponse || sslResponse.isSelfSigned === undefined) {
      return "SSL certificate self-signed status was unavailable.";
    }

    return sslResponse.isSelfSigned
      ? "SSL certificate is self signed."
      : "SSL certificate is not self signed.";
  }

  private static describeIsExpiredObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const sslResponse: SslMonitorResponse | null =
      MonitorCriteriaDataExtractor.getSslResponse(input.dataToProcess);

    if (!sslResponse || !sslResponse.expiresAt) {
      return "SSL certificate expiration time was unavailable.";
    }

    const isExpired: boolean = OneUptimeDate.isBefore(
      sslResponse.expiresAt,
      OneUptimeDate.getCurrentDate(),
    );

    return isExpired
      ? "SSL certificate is expired."
      : "SSL certificate is not expired.";
  }

  /*
   * What IsValidCertificate and IsNotAValidCertificate found, judged as the
   * criteria judge it (SSLMonitorCriteria.isValidCertificate): the probe's
   * own verdict, and the old inference from the expiry date and the
   * self-signed flag only for a response written before the probe recorded
   * one.
   *
   * Both used to infer validity from those two alone, so a certificate the
   * criteria called not valid - revoked by its issuer, issued for another
   * host name, from an authority browsers do not trust - was described as
   * valid while the monitor went offline. A certificate that is not valid is
   * described with the root cause the criteria give, which says why.
   */
  private static describeCertificateValidityObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const probeResponse: ProbeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getProbeMonitorResponse(input.dataToProcess);

    if (
      !probeResponse ||
      (probeResponse.isOnline && !probeResponse.sslResponse)
    ) {
      return "SSL certificate details were unavailable.";
    }

    if (SSLMonitorCriteria.isValidCertificate(probeResponse)) {
      return "SSL certificate is valid.";
    }

    return SSLMonitorCriteria.invalidCertificateReason(probeResponse);
  }

  /*
   * Whether the certificate's issuer has revoked it, as the probe found out
   * from the issuer's signed OCSP response or CRL. Unknown - no signed answer
   * could be had - is said with the probe's reason; no status at all means
   * the check did not run (the certificate failed validation for another
   * reason, the probe has the check turned off, or it is older than the
   * check).
   */
  private static describeIsRevokedObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const sslResponse: SslMonitorResponse | null =
      MonitorCriteriaDataExtractor.getSslResponse(input.dataToProcess);

    if (!sslResponse) {
      return "SSL certificate revocation status was unavailable.";
    }

    if (SSLMonitorCriteria.isRevokedCertificate(sslResponse)) {
      return SSLMonitorCriteria.revokedCertificateReason(sslResponse);
    }

    if (
      sslResponse.revocationStatus === CertificateRevocationStatus.NotRevoked
    ) {
      return "SSL certificate is not revoked.";
    }

    if (sslResponse.revocationStatus === CertificateRevocationStatus.Unknown) {
      const problem: string =
        typeof sslResponse.revocationCheckError === "string"
          ? sslResponse.revocationCheckError.trim()
          : "";

      return problem
        ? `SSL certificate revocation status could not be checked: ${problem}`
        : "SSL certificate revocation status could not be checked.";
    }

    return "SSL certificate revocation status was unavailable.";
  }

  private static describeExecutionTimeObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const syntheticResponses: Array<SyntheticMonitorResponse> =
      MonitorCriteriaDataExtractor.getSyntheticMonitorResponses(
        input.dataToProcess,
      );

    const executionTimes: Array<number> = syntheticResponses
      .map((response: SyntheticMonitorResponse) => {
        return response.executionTimeInMS;
      })
      .filter((value: number) => {
        return typeof value === "number" && !isNaN(value);
      });

    if (executionTimes.length > 0) {
      const summary: string | null =
        MonitorCriteriaMessageFormatter.summarizeNumericSeries(executionTimes);

      if (summary) {
        return `Execution Time (in ms) recorded ${summary}.`;
      }
    }

    const customCodeResponse: CustomCodeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getCustomCodeMonitorResponse(
        input.dataToProcess,
      );

    if (customCodeResponse) {
      const formatted: string | null =
        MonitorCriteriaMessageFormatter.formatNumber(
          customCodeResponse.executionTimeInMS,
          { maximumFractionDigits: 2 },
        );

      return `Execution Time (in ms) was ${
        formatted ?? customCodeResponse.executionTimeInMS
      } ms.`;
    }

    return "Execution time was unavailable.";
  }

  private static describeResultValueObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const syntheticResponses: Array<SyntheticMonitorResponse> =
      MonitorCriteriaDataExtractor.getSyntheticMonitorResponses(
        input.dataToProcess,
      );

    /*
     * What a script returned, printed or threw is quoted as a root cause
     * may quote it: redacted, on one line and bounded (MonitorQuotedValue).
     */
    const resultValues: Array<string> = syntheticResponses
      .filter((response: SyntheticMonitorResponse) => {
        return response.result !== undefined && response.result !== null;
      })
      .map((response: SyntheticMonitorResponse) => {
        return MonitorCriteriaObservationBuilder.quoteResult(response.result);
      });

    if (resultValues.length > 0) {
      const uniqueResults: Array<string> = Array.from(new Set(resultValues));

      return `Result Value samples: ${MonitorCriteriaMessageFormatter.formatList(uniqueResults)}.`;
    }

    const customCodeResponse: CustomCodeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getCustomCodeMonitorResponse(
        input.dataToProcess,
      );

    if (customCodeResponse && customCodeResponse.result !== undefined) {
      return `Result Value was ${MonitorCriteriaObservationBuilder.quoteResult(customCodeResponse.result)}.`;
    }

    return "Result value was unavailable.";
  }

  // A script's result, quoted: a result of null reads as null.
  private static quoteResult(result: unknown): string {
    return result === null
      ? "null"
      : MonitorQuotedValue.quote(result, SCRIPT_RESULT_CHARS);
  }

  private static describeErrorObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const syntheticResponses: Array<SyntheticMonitorResponse> =
      MonitorCriteriaDataExtractor.getSyntheticMonitorResponses(
        input.dataToProcess,
      );

    const errors: Array<string> = syntheticResponses
      .map((response: SyntheticMonitorResponse) => {
        return response.scriptError;
      })
      .filter((value: string | undefined): value is string => {
        return Boolean(value);
      })
      .map((error: string) => {
        return MonitorQuotedValue.quote(error, SCRIPT_ERROR_CHARS);
      });

    if (errors.length > 0) {
      return `Script errors: ${MonitorCriteriaMessageFormatter.formatList(errors)}.`;
    }

    const customCodeResponse: CustomCodeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getCustomCodeMonitorResponse(
        input.dataToProcess,
      );

    if (customCodeResponse?.scriptError) {
      return `Script error: ${MonitorQuotedValue.quote(customCodeResponse.scriptError, SCRIPT_ERROR_CHARS)}.`;
    }

    if (customCodeResponse?.logMessages?.length) {
      const logMessages: Array<string> = customCodeResponse.logMessages.map(
        (message: string) => {
          return MonitorQuotedValue.quote(message, SCRIPT_RESULT_CHARS);
        },
      );

      return `Script log messages: ${MonitorCriteriaMessageFormatter.formatList(logMessages)}.`;
    }

    return "No script errors were reported.";
  }

  private static describeScreenSizeObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const syntheticResponses: Array<SyntheticMonitorResponse> =
      MonitorCriteriaDataExtractor.getSyntheticMonitorResponses(
        input.dataToProcess,
      );

    if (!syntheticResponses.length) {
      return "Synthetic monitor results were unavailable.";
    }

    const screenSizes: Array<string> = Array.from(
      new Set(
        syntheticResponses.map((response: SyntheticMonitorResponse) => {
          return response.screenSizeType;
        }),
      ),
    );

    return `Synthetic monitor screen sizes: ${MonitorCriteriaMessageFormatter.formatList(screenSizes)}.`;
  }

  private static describeBrowserObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const syntheticResponses: Array<SyntheticMonitorResponse> =
      MonitorCriteriaDataExtractor.getSyntheticMonitorResponses(
        input.dataToProcess,
      );

    if (!syntheticResponses.length) {
      return "Synthetic monitor results were unavailable.";
    }

    const browsers: Array<string> = Array.from(
      new Set(
        syntheticResponses.map((response: SyntheticMonitorResponse) => {
          return response.browserType;
        }),
      ),
    );

    return `Synthetic monitor browsers: ${MonitorCriteriaMessageFormatter.formatList(browsers)}.`;
  }

  private static describeLogCountObservation(input: {
    dataToProcess: DataToProcess;
    criteriaFilter: CriteriaFilter;
  }): string | null {
    const logResponse: LogMonitorResponse | null =
      MonitorCriteriaDataExtractor.getLogMonitorResponse(input.dataToProcess);

    if (!logResponse) {
      return null;
    }

    // One group, judged alone by the per-group pass.
    if (logResponse.evaluatedGroup) {
      return `Log count for ${LogMonitorGroupResultUtil.describeGroup(
        logResponse.evaluatedGroup.labels,
      )} was ${logResponse.logCount}.`;
    }

    const groups: Array<LogMonitorGroupResult> | undefined =
      logResponse.groupBreakdown;

    if (!groups) {
      return `Log count was ${logResponse.logCount}.`;
    }

    if (
      CriteriaFilterUtil.isAnomalyFilterType(input.criteriaFilter.filterType)
    ) {
      return "Anomaly detection is not evaluated per group - the baseline covers the whole monitor, not each group.";
    }

    if (groups.length === 0) {
      return "No logs matched, so there was no group to evaluate.";
    }

    const busiest: LogMonitorGroupResult = groups[0]!;
    const groupCount: number = Math.max(
      logResponse.totalGroupCount || 0,
      groups.length,
    );

    let observation: string = `Log count was ${logResponse.logCount} across ${groupCount} ${
      groupCount === 1 ? "group" : "groups"
    }; the most was ${busiest.logCount}, for ${LogMonitorGroupResultUtil.describeGroup(
      busiest.labels,
    )}`;

    if (groupCount > groups.length) {
      observation +=
        groups.length === 1
          ? ". Only the group with the most logs was evaluated"
          : `. Only the ${groups.length} groups with the most logs were evaluated`;
    }

    return `${observation}.`;
  }

  private static describeSecurityEventCountObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const securityEventsResponse: SecurityEventsMonitorResponse | null =
      MonitorCriteriaDataExtractor.getSecurityEventsMonitorResponse(
        input.dataToProcess,
      );

    if (!securityEventsResponse) {
      return null;
    }

    return `Security event count was ${securityEventsResponse.securityEventCount}.`;
  }

  /*
   * The same sentence for every AI / LLM check-on: how many answers there
   * were and how many of them were bad, so a reader of the root cause sees
   * both the count and the share whichever one the criteria compared.
   */
  public static describeLlmAnswersObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const llmResponse: LlmMonitorResponse | null =
      MonitorCriteriaDataExtractor.getLlmMonitorResponse(input.dataToProcess);

    if (!llmResponse) {
      return null;
    }

    const answers: number = Number(llmResponse.llmAnswerCount) || 0;
    const bad: number = Number(llmResponse.llmBadAnswerCount) || 0;

    if (answers === 0) {
      return "The AI gave no answers in the window.";
    }

    return `${bad} of ${answers} AI ${answers === 1 ? "answer was" : "answers were"} bad (${Number(llmResponse.llmBadAnswerPercent) || 0}%).`;
  }

  private static describeSpanCountObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const traceResponse: TraceMonitorResponse | null =
      MonitorCriteriaDataExtractor.getTraceMonitorResponse(input.dataToProcess);

    if (!traceResponse) {
      return null;
    }

    // One group, judged alone by the per-group pass (#9711).
    if (traceResponse.evaluatedGroup) {
      return `Span count for ${LogMonitorGroupResultUtil.describeGroup(
        traceResponse.evaluatedGroup.labels,
      )} was ${traceResponse.spanCount}${
        traceResponse.evaluatedGroup.isQuiet
          ? ": it sent spans in the week before the window, and none in it"
          : ""
      }.`;
    }

    const groups: Array<TraceMonitorGroupResult> | undefined =
      traceResponse.groupBreakdown;

    if (!groups) {
      return `Span count was ${traceResponse.spanCount}.`;
    }

    if (traceResponse.isQuietWindow) {
      return "No span matched in the window, from any group: the whole app went quiet, so no group was evaluated.";
    }

    if (groups.length === 0) {
      return "No spans matched, so there was no group to evaluate.";
    }

    const quiet: number = groups.filter(
      (group: TraceMonitorGroupResult): boolean => {
        return group.isQuiet === true;
      },
    ).length;
    const groupCount: number = Math.max(
      traceResponse.totalGroupCount || 0,
      groups.length,
    );

    return `Span count was ${traceResponse.spanCount} across ${groupCount} ${
      groupCount === 1 ? "group" : "groups"
    }${
      quiet > 0
        ? `; ${quiet} of them sent no span in the window, after sending spans in the week before it`
        : ""
    }.`;
  }

  /*
   * What a Profiles monitor read: how many profiles it counted, or how much
   * of the window ran through its function ("parseOrder was 34.2% of the
   * window (1,234 samples)").
   */
  public static describeProfileObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): string | null {
    const response: ProfileMonitorResponse | null =
      MonitorCriteriaDataExtractor.getProfileMonitorResponse(
        input.dataToProcess,
      );

    if (!response) {
      return null;
    }

    if (input.criteriaFilter.checkOn === CheckOn.ProfileCount) {
      return `Profile count was ${response.profileCount}.`;
    }

    const reading: ProfileFunctionShareReading | undefined =
      response.functionShare;

    if (!reading) {
      return "No function is set on this monitor, so there is no share to compare.";
    }

    if (!(reading.windowSampleCount > 0)) {
      return `Nothing was profiled in the window, so ${JSON.stringify(
        reading.functionName,
      )} has no share to compare.`;
    }

    return `${JSON.stringify(reading.functionName)} was ${reading.sharePercent}% of the window (${reading.windowSampleCount} samples).`;
  }

  public static describeExceptionCountObservation(input: {
    dataToProcess: DataToProcess;
    checkOn?: CheckOn | undefined;
    criteriaFilter?: CriteriaFilter | undefined;
  }): string | null {
    const exceptionResponse: ExceptionMonitorResponse | null =
      MonitorCriteriaDataExtractor.getExceptionMonitorResponse(
        input.dataToProcess,
      );

    if (!exceptionResponse) {
      return null;
    }

    // The range the count was judged against, or that it is still learning.
    if (input.criteriaFilter && isExceptionCountAnomaly(input.criteriaFilter)) {
      return ExceptionLearnedBaselineUtil.describeObservation(
        ExceptionMonitorCriteria.judgeAnomaly({
          response: exceptionResponse,
          criteriaFilter: input.criteriaFilter,
        }),
      );
    }

    const plural: (count: number, one: string, other: string) => string = (
      count: number,
      one: string,
      other: string,
    ): string => {
      return `${count} ${count === 1 ? one : other}`;
    };

    switch (input.checkOn) {
      case CheckOn.NewExceptionCount:
        return `${plural(
          exceptionResponse.newExceptionCount || 0,
          "exception was",
          "exceptions were",
        )} seen for the first time in the window.`;
      case CheckOn.RegressedExceptionCount:
        return `${plural(
          exceptionResponse.regressedExceptionCount || 0,
          "resolved exception",
          "resolved exceptions",
        )} came back in the window.`;
      case CheckOn.ExceptionCountIncreasePercent:
        return `Exception count was ${exceptionResponse.exceptionCount}, ${
          exceptionResponse.exceptionCountIncreasePercent || 0
        }% above the usual ${exceptionResponse.exceptionCountBaseline || 0} per window over the day before.`;
      case CheckOn.SessionsWithExceptionsPercent:
        if (
          typeof exceptionResponse.sessionsWithExceptionsPercent !== "number"
        ) {
          return "No session in the window to take a share of: the spans named no session.id, or none arrived.";
        }

        return `${exceptionResponse.sessionsWithExceptionsPercent}% of the window's sessions had a matching exception: ${
          exceptionResponse.sessionsWithExceptionsCount || 0
        } of ${plural(exceptionResponse.sessionCount || 0, "session", "sessions")}.`;
      case CheckOn.SessionCount:
        return `${plural(
          exceptionResponse.sessionCount || 0,
          "session was",
          "sessions were",
        )} in the window.`;
      case CheckOn.InstallsWithExceptionsPercent:
        if (
          typeof exceptionResponse.installsWithExceptionsPercent !== "number"
        ) {
          return "No install in the window to take a share of: the spans named no app.installation.id or device.id, or none arrived.";
        }

        return `${exceptionResponse.installsWithExceptionsPercent}% of the window's installs had a matching exception: ${
          exceptionResponse.installsWithExceptionsCount || 0
        } of ${plural(exceptionResponse.installCount || 0, "install", "installs")}.`;
      case CheckOn.InstallCount:
        return `${plural(
          exceptionResponse.installCount || 0,
          "install was",
          "installs were",
        )} in the window.`;
      default:
        return `Exception count was ${exceptionResponse.exceptionCount}.`;
    }
  }

  private static describeMetricValueObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
  }): string | null {
    const metricValues: {
      alias: string | null;
      values: Array<number>;
    } | null = MonitorCriteriaDataExtractor.extractMetricValues({
      criteriaFilter: input.criteriaFilter,
      dataToProcess: input.dataToProcess,
      monitorStep: input.monitorStep,
    });

    if (!metricValues) {
      return null;
    }

    if (!metricValues.values.length) {
      return `Metric Value${
        metricValues.alias ? ` (${metricValues.alias})` : ""
      } returned no data points.`;
    }

    /*
     * Render the observation in the threshold's unit. The raw samples
     * arrive in the metric's legendUnit (or its native unit when no
     * legendUnit was set). If the user picked a different threshold
     * unit — e.g. "%" against a ratio metric whose native unit is the
     * dimensionless "1" — convert here so the message reads
     * "latest 5.85% expected to equal 2" rather than the confusing
     * "latest 0.0585 expected to equal 2".
     */
    const displayValues: Array<number> =
      MonitorCriteriaObservationBuilder.convertMetricValuesToThresholdUnit({
        values: metricValues.values,
        criteriaFilter: input.criteriaFilter,
        dataToProcess: input.dataToProcess,
        monitorStep: input.monitorStep,
        alias: metricValues.alias,
      });

    /*
     * The display values are expressed in the threshold's unit (or the
     * metric's native/legend unit when no threshold unit was set). Surface
     * that unit alongside the numbers so the message reads "latest 0.06 sec"
     * instead of the unitless "latest 0.06".
     */
    const resolvedUnits: {
      displayUnit: string | undefined;
      metricName: string | undefined;
    } = MonitorCriteriaObservationBuilder.resolveMetricUnits({
      criteriaFilter: input.criteriaFilter,
      dataToProcess: input.dataToProcess,
      monitorStep: input.monitorStep,
      alias: metricValues.alias,
    });

    /*
     * The same renderer the fired-alert email uses. Before this, a breach
     * that CompareCriteria wrote into the email as "1.07 GB" appeared in
     * the monitor's own evaluation log as "1073741824.00 By" — one sample,
     * two descriptions, on two screens a reader compares.
     */
    const summary: string | null =
      MonitorCriteriaMessageFormatter.summarizeNumericSeries(
        displayValues,
        resolvedUnits.displayUnit,
        (value: number): string => {
          return MetricValueFormatter.format({
            value: value,
            unit: resolvedUnits.displayUnit,
            metricName: resolvedUnits.metricName,
          });
        },
      );

    if (!summary) {
      return null;
    }

    return `Metric Value${
      metricValues.alias ? ` (${metricValues.alias})` : ""
    } recorded ${summary}.`;
  }

  /*
   * Best-effort unit conversion for observation text. Mirrors the
   * sample→thresholdUnit conversion in MetricMonitorCriteria so the
   * "recorded" message and the breach comparison speak the same unit.
   * Returns the input array unchanged when units are missing or
   * incompatible — never throws.
   */
  private static convertMetricValuesToThresholdUnit(input: {
    values: Array<number>;
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    alias: string | null;
  }): Array<number> {
    const { sampleUnit, thresholdUnit } =
      MonitorCriteriaObservationBuilder.resolveMetricUnits({
        criteriaFilter: input.criteriaFilter,
        dataToProcess: input.dataToProcess,
        monitorStep: input.monitorStep,
        alias: input.alias,
      });

    if (!thresholdUnit) {
      return input.values;
    }

    if (!sampleUnit || sampleUnit === thresholdUnit) {
      return input.values;
    }

    return input.values.map((v: number) => {
      return MetricUnitUtil.convertToMetricUnit({
        value: v,
        fromUnit: sampleUnit,
        metricUnit: thresholdUnit,
      });
    });
  }

  /*
   * Resolve the units involved in a metric-value observation:
   *   - sampleUnit:    the unit the raw samples arrive in (legendUnit, or
   *                    the metric's native unit when no legend was set).
   *   - thresholdUnit: the unit the user entered the threshold in, if any.
   *   - displayUnit:   the unit the rendered numbers (samples + threshold)
   *                    are actually expressed in. This mirrors the
   *                    MetricMonitorCriteria evaluator: the threshold unit
   *                    wins when present (samples are converted into it),
   *                    otherwise the samples stay in their native unit.
   * Every field is best-effort — undefined when the metric response or
   * config isn't available. Never throws.
   */
  private static resolveMetricUnits(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
    alias: string | null;
  }): {
    sampleUnit: string | undefined;
    thresholdUnit: string | undefined;
    displayUnit: string | undefined;
    /**
     * The metric NAME, for the two decisions MetricValueFormatter cannot
     * make from a unit alone: whether a "1"-unit value is a fraction to
     * render as a percent, and whether a "seconds"-unit value is really an
     * epoch that must skip the duration ladder.
     *
     * Undefined for a formula. A formula's "name" is its expression, and an
     * expression ending in `_ratio` would trip the fraction heuristic into
     * reporting every value at 100x — the same guard
     * MonitorCriteriaEvaluator.metricNameForUnitHeuristics applies.
     */
    metricName: string | undefined;
  } {
    const thresholdUnit: string | undefined =
      input.criteriaFilter.metricMonitorOptions?.thresholdUnit || undefined;

    const metricResponse: MetricMonitorResponse | null =
      MonitorCriteriaDataExtractor.getMetricMonitorResponse(
        input.dataToProcess,
      );
    if (!metricResponse) {
      return {
        sampleUnit: undefined,
        thresholdUnit,
        displayUnit: thresholdUnit,
        metricName: undefined,
      };
    }

    const metricViewConfig: MetricsViewConfig | undefined =
      MonitorStep.getMetricsViewConfig(input.monitorStep);

    const queryConfigs: Array<MetricQueryConfigData> =
      metricViewConfig?.queryConfigs || [];
    const formulaConfigs: Array<MetricFormulaConfigData> =
      metricViewConfig?.formulaConfigs || [];

    const alias: string | null = input.alias;
    const matchedQuery: MetricQueryConfigData | undefined = alias
      ? queryConfigs.find((q: MetricQueryConfigData) => {
          return q.metricAliasData?.metricVariable === alias;
        })
      : queryConfigs[0];
    const matchedFormula: MetricFormulaConfigData | undefined =
      !matchedQuery && alias
        ? formulaConfigs.find((f: MetricFormulaConfigData) => {
            return f.metricAliasData?.metricVariable === alias;
          })
        : undefined;

    const rawMetricName: string | undefined =
      (matchedQuery?.metricQueryData?.filterData?.metricName as
        | string
        | undefined) || undefined;
    const nativeUnitFromMap: string | undefined = rawMetricName
      ? metricResponse.nativeUnitsByMetricName?.[rawMetricName.toLowerCase()]
      : undefined;

    const sampleUnit: string | undefined =
      (matchedQuery?.metricAliasData?.legendUnit as string | undefined) ||
      (matchedFormula?.metricAliasData?.legendUnit as string | undefined) ||
      nativeUnitFromMap ||
      undefined;

    const displayUnit: string | undefined = thresholdUnit || sampleUnit;

    return {
      sampleUnit,
      thresholdUnit,
      displayUnit: MonitorCriteriaObservationBuilder.normalizeDisplayUnit(
        displayUnit,
        rawMetricName,
      ),
      metricName: rawMetricName,
    };
  }

  /*
   * Suppress units that name no dimension, so they never reach a reader
   * next to a number.
   *
   * This used to be a hand-rolled rule that dropped only the literal "1",
   * and it drifted from the one CompareCriteria applies to the very same
   * sample: a ratio metric's evaluation log read a bare "latest 0.06"
   * while the alert email for the identical value said "6.00%". It also
   * let UCUM's "{restarts}" and the platform catalogs' "count" / "ratio"
   * through, none of which mean anything to a reader.
   *
   * MetricValueFormatter owns that rule now. Note it is name-AWARE where
   * the old one was not: "1" on a `.utilization` metric is a real
   * dimension (a fraction to be shown as a percent), so it survives here
   * and the formatter turns it into "%".
   */
  private static normalizeDisplayUnit(
    unit: string | undefined,
    metricName?: string | undefined,
  ): string | undefined {
    return MetricValueFormatter.hasDisplayableUnit(unit, metricName)
      ? unit
      : undefined;
  }

  /*
   * Public accessor for the unit that a metric-value criteria's observed
   * samples and threshold are displayed in. Returns undefined for
   * non-metric criteria or when no unit can be resolved, so callers can
   * safely append it as a suffix. Used by the message builder to label the
   * threshold in the "expected to be greater than 5 sec" clause so it
   * matches the "recorded latest 0.06 sec" observation.
   */
  public static getMetricValueDisplayUnit(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
  }): string | undefined {
    return MonitorCriteriaObservationBuilder.getMetricValueDisplayContext(input)
      .unit;
  }

  /**
   * The unit AND the metric name a criteria's values are displayed in.
   *
   * The expectation clause needs both, not just the unit: it renders the
   * threshold through the same MetricValueFormatter as the observation, and
   * the formatter's fraction and epoch-timestamp rules are keyed on the
   * name. Without it, "recorded latest 6.00%" would be followed by
   * "(expected to be greater than 0.9)".
   */
  public static getMetricValueDisplayContext(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
    monitorStep: MonitorStep;
  }): { unit: string | undefined; metricName: string | undefined } {
    /*
     * Database Health thresholds are typed in the metric's own unit, which
     * only the catalog knows - without this the expectation clause reads
     * "greater than 90" next to an observation of "95.0%".
     */
    if (input.criteriaFilter.checkOn === CheckOn.DatabaseMetric) {
      const metricType: MonitorMetricType | undefined =
        input.criteriaFilter.databaseMonitorOptions?.metricType;

      const definition: DatabaseMetricDefinition | null = metricType
        ? getDatabaseMetricByMetricType(metricType)
        : null;

      return {
        unit: MonitorCriteriaObservationBuilder.normalizeDisplayUnit(
          definition?.unit,
        ),
        // Catalog units are explicit; no name-based heuristic is wanted.
        metricName: undefined,
      };
    }

    if (input.criteriaFilter.checkOn !== CheckOn.MetricValue) {
      return { unit: undefined, metricName: undefined };
    }

    const metricValues: {
      alias: string | null;
      values: Array<number>;
    } | null = MonitorCriteriaDataExtractor.extractMetricValues({
      criteriaFilter: input.criteriaFilter,
      dataToProcess: input.dataToProcess,
      monitorStep: input.monitorStep,
    });

    const resolved: {
      displayUnit: string | undefined;
      metricName: string | undefined;
    } = MonitorCriteriaObservationBuilder.resolveMetricUnits({
      criteriaFilter: input.criteriaFilter,
      dataToProcess: input.dataToProcess,
      monitorStep: input.monitorStep,
      alias: metricValues?.alias ?? null,
    });

    return { unit: resolved.displayUnit, metricName: resolved.metricName };
  }

  private static getSnmpResponse(input: {
    dataToProcess: DataToProcess;
  }): SnmpMonitorResponse | null {
    const probeResponse: ProbeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getProbeMonitorResponse(input.dataToProcess);

    return probeResponse?.snmpResponse || null;
  }

  private static findSnmpOidResponse(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): {
    snmpResponse: SnmpMonitorResponse | null;
    oid: string | undefined;
    oidResponse: SnmpOidResponse | undefined;
  } {
    const snmpResponse: SnmpMonitorResponse | null =
      MonitorCriteriaObservationBuilder.getSnmpResponse({
        dataToProcess: input.dataToProcess,
      });

    const oid: string | undefined =
      input.criteriaFilter.snmpMonitorOptions?.oid;

    /*
     * Canonical forms, as the criteria compares them: ".1.3.6.1" and
     * "1.3.6.1" are one object, so the summary must not call an OID the
     * criteria matched "not returned by the device".
     */
    const normalizedOid: string = SnmpOidListUtil.normalizeOid(oid);

    const oidResponse: SnmpOidResponse | undefined = normalizedOid
      ? snmpResponse?.oidResponses?.find((response: SnmpOidResponse) => {
          return SnmpOidListUtil.normalizeOid(response.oid) === normalizedOid;
        })
      : undefined;

    return { snmpResponse, oid, oidResponse };
  }

  /*
   * "Is Online" is device reachability - ping OR a successful walk - which
   * is the top-level isOnline the walk pipeline stamps, not the walk's own
   * verdict. A device with no credentials is only pinged, so reading the
   * walk here would describe every such device as "SNMP response was
   * unavailable" on a poll that found it perfectly reachable.
   */
  private static describeSnmpIsOnlineObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const probeResponse: ProbeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getProbeMonitorResponse(input.dataToProcess);

    if (!probeResponse || probeResponse.isOnline === undefined) {
      return "Device reachability was not recorded.";
    }

    if (probeResponse.isOnline) {
      return "Device is reachable (answered ping or SNMP).";
    }

    /*
     * A probe that could not send at all (no IPv6 on the probe, say) never
     * contacted the device, so "unreachable" would be a verdict on a device
     * nobody checked, and would contradict the cause that follows it.
     */
    if (ProbeNetworkFailureUtil.isProbeSideCause(probeResponse.failureCause)) {
      return `Device could not be checked from this probe: ${probeResponse.failureCause}`;
    }

    if (probeResponse.failureCause) {
      return `Device is unreachable by ping and SNMP: ${probeResponse.failureCause}`;
    }

    return "Device is unreachable by ping and SNMP.";
  }

  /*
   * The walk itself, separately from reachability. No walk on this poll is
   * a distinct, non-failure state: it is what a ping-only device looks like
   * every cycle, and the criterion is not evaluated for it.
   */
  private static describeSnmpWalkIsSucceedingObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const snmpResponse: SnmpMonitorResponse | null =
      MonitorCriteriaObservationBuilder.getSnmpResponse(input);

    if (!snmpResponse) {
      return "No SNMP walk ran on this poll (the device is only pinged).";
    }

    if (snmpResponse.isOnline) {
      return "SNMP walk succeeded.";
    }

    if (snmpResponse.failureCause) {
      return `SNMP walk failed: ${snmpResponse.failureCause}`;
    }

    return "SNMP walk failed.";
  }

  /*
   * The device's ping on its own (issue #11071): what this poll's echoes
   * found, beside whatever the walk did. A probe that ran no ping (one that
   * predates ping-first polling) recorded nothing to judge.
   */
  private static describeIcmpObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): string | null {
    const probeResponse: ProbeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getProbeMonitorResponse(input.dataToProcess);
    const ping: PingMonitorResponse | undefined = probeResponse?.pingResponse;

    if (!ping) {
      return "The device's ping was not recorded on this poll.";
    }

    const isReachable: boolean = SnmpMonitorCriteria.isIcmpReachable(ping);

    if (input.criteriaFilter.checkOn === CheckOn.IcmpIsReachable) {
      if (isReachable) {
        return "Device answered ping (ICMP).";
      }

      /*
       * Prefer the ping's own cause (carried on pingResponse even beside a
       * successful or failed SNMP walk). Fall back to the poll's cause only
       * when no walk ran beside it (a ping-only poll, or no poll at all -
       * NetworkDeviceStalePoll): a walk's cause, when there was a walk, is
       * about SNMP.
       */
      const cause: string | undefined =
        ping.failureCause?.trim() ||
        (probeResponse?.snmpResponse
          ? undefined
          : probeResponse?.failureCause || undefined);

      if (cause && ProbeNetworkFailureUtil.isProbeSideCause(cause)) {
        return `The device's ping could not be sent from this probe: ${cause}`;
      }

      return cause
        ? `Device did not answer ping (ICMP): ${cause}`
        : "Device did not answer ping (ICMP).";
    }

    if (input.criteriaFilter.checkOn === CheckOn.IcmpPacketLossPercent) {
      const loss: string | null = MonitorCriteriaMessageFormatter.formatNumber(
        ping.packetLossPercent,
        { maximumFractionDigits: 2 },
      );

      return `ICMP packet loss was ${loss ?? ping.packetLossPercent}%.`;
    }

    if (
      !isReachable ||
      ping.avgRoundTripTimeInMs === null ||
      ping.avgRoundTripTimeInMs === undefined
    ) {
      return "No echo came back, so the ping has no response time.";
    }

    const time: string | null = MonitorCriteriaMessageFormatter.formatNumber(
      ping.avgRoundTripTimeInMs,
      { maximumFractionDigits: 2 },
    );

    return `ICMP response time was ${time ?? ping.avgRoundTripTimeInMs}ms.`;
  }

  private static describeSnmpResponseTimeObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const snmpResponse: SnmpMonitorResponse | null =
      MonitorCriteriaObservationBuilder.getSnmpResponse(input);

    if (
      !snmpResponse ||
      snmpResponse.responseTimeInMs === null ||
      snmpResponse.responseTimeInMs === undefined
    ) {
      return "SNMP response time was not recorded.";
    }

    const formatted: string | null =
      MonitorCriteriaMessageFormatter.formatNumber(
        snmpResponse.responseTimeInMs,
        { maximumFractionDigits: 2 },
      );

    return `SNMP response time was ${formatted ?? snmpResponse.responseTimeInMs}ms.`;
  }

  private static describeSnmpOidExistsObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): string | null {
    const { snmpResponse, oid, oidResponse } =
      MonitorCriteriaObservationBuilder.findSnmpOidResponse(input);

    if (!oid) {
      return "No OID is configured on this criteria.";
    }

    if (!snmpResponse) {
      return `SNMP response for OID ${oid} was unavailable.`;
    }

    if (!oidResponse || oidResponse.value === null) {
      return `SNMP OID ${oid} did not return a value.`;
    }

    return `SNMP OID ${oid} returned ${MonitorCriteriaObservationBuilder.formatSnmpValue(
      oidResponse.value,
    )} (${oidResponse.type}).`;
  }

  private static describeSnmpOidValueObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): string | null {
    const { snmpResponse, oid, oidResponse } =
      MonitorCriteriaObservationBuilder.findSnmpOidResponse(input);

    if (!oid) {
      return "No OID is configured on this criteria. Pick one from the OID dropdown in the criteria editor.";
    }

    if (!snmpResponse) {
      return `SNMP response for OID ${oid} was unavailable.`;
    }

    if (!oidResponse) {
      return `SNMP OID ${oid} was not returned by the device.`;
    }

    if (oidResponse.value === null) {
      return `SNMP OID ${oid} returned no value (${oidResponse.type}).`;
    }

    const formattedValue: string =
      MonitorCriteriaObservationBuilder.formatSnmpValue(oidResponse.value);

    const label: string = oidResponse.name
      ? `${oidResponse.name} (${oid})`
      : oid;

    return `SNMP OID ${label} value was ${formattedValue} (${oidResponse.type})`;
  }

  /*
   * What a counter's rate was, or why it has none yet: a rate needs two
   * polls of the counter, and a counter that went backwards (it wrapped, or
   * the device restarted) has none until the next poll.
   */
  private static describeSnmpOidRateObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): string | null {
    const { snmpResponse, oid, oidResponse } =
      MonitorCriteriaObservationBuilder.findSnmpOidResponse(input);

    if (!oid) {
      return "No OID is configured on this criteria. Pick one from the OID dropdown in the criteria editor.";
    }

    if (!snmpResponse) {
      return `SNMP response for OID ${oid} was unavailable.`;
    }

    if (!oidResponse) {
      return `SNMP OID ${oid} was not returned by the device.`;
    }

    const label: string = oidResponse.name
      ? `${oidResponse.name} (${oid})`
      : oid;

    if (!SnmpOidRateUtil.isCounter(oidResponse.type)) {
      return `SNMP OID ${label} is not a counter (${oidResponse.type}), so it has no rate.`;
    }

    if (
      typeof oidResponse.ratePerSecond !== "number" ||
      !Number.isFinite(oidResponse.ratePerSecond)
    ) {
      return `SNMP OID ${label} has no rate yet: it needs two polls, and a counter that went back (wrapped, or the device restarted) starts again.`;
    }

    return `SNMP OID ${label} grew ${MonitorCriteriaObservationBuilder.formatSnmpValue(
      oidResponse.ratePerSecond,
    )} per second.`;
  }

  /*
   * A number as the device reports it, to two decimals at most and without
   * trailing zeros: a counter at 1200 reads "1200", not "1200.00", and a
   * rate of 4.5 a second reads "4.5".
   */
  private static formatSnmpValue(value: string | number): string {
    if (typeof value === Typeof.Number) {
      const number: number = value as number;

      if (!Number.isFinite(number)) {
        return String(value);
      }

      return Number.isInteger(number)
        ? String(number)
        : String(Math.round(number * 100) / 100);
    }

    return String(value);
  }

  private static describeDatabaseIsOnlineObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const probeResponse: ProbeMonitorResponse | null =
      MonitorCriteriaDataExtractor.getProbeMonitorResponse(input.dataToProcess);

    if (!probeResponse) {
      return null;
    }

    const databaseResponse: DatabaseMonitorResponse | null =
      MonitorCriteriaDataExtractor.getDatabaseMonitorResponse(
        input.dataToProcess,
      );

    if (databaseResponse?.isOnline ?? probeResponse.isOnline) {
      return "The database was reachable.";
    }

    /*
     * Both of these are sanitized by the collector before they leave the
     * probe - the connection string, the password and the login never reach
     * an operator-facing sentence.
     */
    const failureCause: string =
      databaseResponse?.connectionError ||
      databaseResponse?.failureCause ||
      probeResponse.failureCause ||
      "";

    if (failureCause) {
      return `The database was not reachable: ${failureCause}`;
    }

    return "The database was not reachable.";
  }

  private static describeDatabaseMetricObservation(input: {
    criteriaFilter: CriteriaFilter;
    dataToProcess: DataToProcess;
  }): string | null {
    const metricType: MonitorMetricType | undefined =
      input.criteriaFilter.databaseMonitorOptions?.metricType;

    if (!metricType) {
      return "No database metric is configured on this criteria. Pick one from the metric dropdown in the criteria editor.";
    }

    const definition: DatabaseMetricDefinition | null =
      getDatabaseMetricByMetricType(metricType);

    if (!definition) {
      return `${metricType} is not a metric the Database Health monitor collects.`;
    }

    const databaseResponse: DatabaseMonitorResponse | null =
      MonitorCriteriaDataExtractor.getDatabaseMonitorResponse(
        input.dataToProcess,
      );

    const value: number | undefined = databaseResponse?.metrics[metricType];

    /*
     * An absent metric is the normal outcome of partial collection, and the
     * operator's next action depends entirely on why: a grant to run, an
     * engine that has no such counter, or a group that timed out. Saying so -
     * rather than declining to describe the check at all - is what turns a
     * blank chart into something fixable.
     */
    if (value === undefined || value === null) {
      return MonitorCriteriaObservationBuilder.describeUncollectedDatabaseMetric(
        {
          definition: definition,
          databaseResponse: databaseResponse,
        },
      );
    }

    return `${definition.friendlyName} was ${MonitorCriteriaObservationBuilder.formatDatabaseMetricValue(
      value,
      definition.unit,
    )}.`;
  }

  private static describeUncollectedDatabaseMetric(input: {
    definition: DatabaseMetricDefinition;
    databaseResponse: DatabaseMonitorResponse | null;
  }): string {
    const status: DatabaseMetricGroupStatus | undefined =
      input.databaseResponse?.unavailableGroups?.find(
        (groupStatus: DatabaseMetricGroupStatus) => {
          return groupStatus.group === input.definition.group;
        },
      );

    if (!status) {
      return `${input.definition.friendlyName} was not collected on this check.`;
    }

    let message: string = `${input.definition.friendlyName} was not collected on this check: ${MonitorCriteriaObservationBuilder.describeDatabaseGroupUnavailableReason(
      status.reason,
    )}`;

    if (status.remediation) {
      /*
       * A remediation can span lines - Azure SQL Database's names two
       * statements for two databases - but this is one sentence. It is what
       * the probe reported, so each run of white space is read once
       * (collapseLineBreakRuns).
       */
      message += ` (${collapseLineBreakRuns(status.remediation)})`;
    }

    return `${message}.`;
  }

  private static describeDatabaseGroupUnavailableReason(
    reason: DatabaseMetricGroupUnavailableReason,
  ): string {
    switch (reason) {
      case DatabaseMetricGroupUnavailableReason.MissingPermission:
        return "the monitoring login is missing a grant";
      case DatabaseMetricGroupUnavailableReason.NotSupportedByEngine:
        return "the connected engine does not report it";
      case DatabaseMetricGroupUnavailableReason.Timeout:
        return "its metric group timed out";
      default:
        return "its metric group could not be collected";
    }
  }

  /*
   * A Database Health metric carries an explicit catalog unit, and
   * DatabaseMonitorCriteria already hands that same unit to CompareCriteria
   * for the fired-alert email. Rendering it here through anything else made
   * one byte count read three ways in one product: the email said
   * "1.07 GB" (decimal, via MetricValueFormatter), this observation said
   * "1.00 GB" (formatBytes divides by 1024 but labels the rungs SI), and
   * the expectation clause beside it said "1000000000 bytes".
   *
   * formatBytes stays for the server-monitor memory and disk observations,
   * where the values come from BasicMetrics with no unit metadata at all
   * and 1024 is the right convention for RAM and volumes.
   */
  private static formatDatabaseMetricValue(
    value: number,
    unit: string,
  ): string {
    return MetricValueFormatter.format({ value: value, unit: unit });
  }

  private static describeDatabaseCollectionErrorObservation(input: {
    dataToProcess: DataToProcess;
  }): string | null {
    const databaseResponse: DatabaseMonitorResponse | null =
      MonitorCriteriaDataExtractor.getDatabaseMonitorResponse(
        input.dataToProcess,
      );

    if (!databaseResponse) {
      return null;
    }

    const statuses: Array<DatabaseMetricGroupStatus> =
      databaseResponse.unavailableGroups || [];

    if (!statuses.length) {
      return "All metric groups were collected.";
    }

    return `Collection issues: ${statuses
      .map((status: DatabaseMetricGroupStatus) => {
        return `${status.group}: ${status.message}`;
      })
      .join("; ")}.`;
  }
}
