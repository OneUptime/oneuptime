import AIInsightType from "./AIInsightType";
import CodeFixTaskType from "./CodeFixTaskType";

/*
 * What production is watched for once an AI fix pull request merges
 * (FixProductionVerifier), by the recipe that opened it:
 *
 *   - Exception: a fix of an exception (FixException), a failing trace
 *     operation (TraceFailingOperation), or missing exception stack traces
 *     (ExceptionMissingStackTrace). The failure stops happening or stack
 *     traces begin arriving in the deployed fix.
 *   - Performance: a fix of a slow trace, a trace-latency insight
 *     (FixPerformance), or a slow trace operation (TraceSlowOperation).
 *     The operation it names gets faster: its p99 in the deployed fix
 *     against the week before the merge.
 *   - Recurrence: a fix of the root cause an investigation of an incident
 *     or an alert found (FixFromIncident). The monitor that raised it stops
 *     raising them.
 *   - Telemetry: a telemetry improvement (ImproveInstrumentation,
 *     ImproveLogging, ImproveTracing, or TraceMissingTracing). The spans,
 *     attributes and log fields it adds arrive from the deployed fix.
 *   - TelemetryLeak: a code fix of a Data Security telemetry issue (#10368)
 *     - a task in Code asked from the issue (Fix with AI, #10362), or a
 *     service's leaks fixed in one pull request (#10367). The service's
 *     new version writes no more of the data, over enough of its traffic:
 *     the scrub rules that contain it change no value in that version, or,
 *     with no rule, its records hold none of it.
 *   - StoreConfiguration: a fix of a cloud store's Data Security issue in
 *     the infrastructure code that declares it - a group's one pull request
 *     (FixInfrastructureCode, #10370), or a task asked from the issue. The
 *     store's configuration, read again, passes the issue's check; a day of
 *     failing is "merged, not applied".
 *   - Profile: a fix of slow code found in a service's profiles
 *     (ProfileHotspot). The function's own-code share of the service's
 *     profile drops in the deployed fix against the week before the merge.
 *   - LogPattern: a fix of a log issue (LogErrorPattern, LogNoisyPattern,
 *     LogMissingLogging, ErrorLogSpike). The error or noisy log pattern
 *     subsides, or the missing logging (trace context / failure logs)
 *     arrives in the deployed fix.
 *   - MetricHealth: a fix of a metric issue (MetricHighCardinality,
 *     MetricHistogramBuckets, MetricMissingMetrics,
 *     MetricMissingRequestMetrics, MetricDrift). Cardinality falls,
 *     histogram buckets fit, missing metrics arrive, or drift recovers in
 *     the deployed fix.
 *   - RumUx: a fix of a frontend UX regression (FixRumUx,
 *     RumFrustrationSpike, RumWebVitalsRegression, ProductFunnelDrop).
 *     Post-deploy frustration rate falls, p75 LCP/INP/CLS improves, or
 *     funnel step conversion recovers in the deployed release.
 *   - CostOptimization: a FinOps-to-Code right-sizing pull request
 *     (FixCostOptimization, #13211) updating Terraform, Helm, Kustomize, or
 *     Kubernetes manifests. Verifies BOTH realized cost/request reduction AND
 *     zero OOMKill, CPU-throttling, or p99-latency regression after deploy.
 *   - LlmQuality: a self-improving AI app pull request (FixLlmQuality,
 *     #13210) or a fix opened from an LlmBadAnswerSpike, LlmToolLoop, or
 *     LlmCostRegression insight (#13209). Verifies over OpenTelemetry gen_ai.*
 *     spans that bad-answer rate, tool-loop rate / turns per conversation, or
 *     cost/tokens per call dropped after deploy without regressing LLM p99
 *     latency or service health.
 *
 * Which check a CodeRequest pull request is watched with is read from its
 * task, not its recipe alone: a request in Code is watched when it names a
 * Data Security issue or a Telemetry AI insight (Server/Utils/AI/CodeFix/
 * FixProductionCheckPicker). Every other recipe changes nothing production
 * can show - a regression test, better exception handling, a review, a
 * free-form request in Code - and is not watched.
 *
 * Stored on AIAgentTaskPullRequest.productionCheck; a wire contract - do not
 * rename. A watched row without one is an exception fix: the only kind
 * watched before the column existed.
 */
enum FixProductionCheck {
  Exception = "Exception",
  Performance = "Performance",
  Recurrence = "Recurrence",
  Telemetry = "Telemetry",
  TelemetryLeak = "TelemetryLeak",
  StoreConfiguration = "StoreConfiguration",
  Profile = "Profile",
  LogPattern = "LogPattern",
  MetricHealth = "MetricHealth",
  RumUx = "RumUx",
  CostOptimization = "CostOptimization",
  LlmQuality = "LlmQuality",
}

export class FixProductionCheckHelper {
  /*
   * The check a merged fix of this recipe is watched with, or null for
   * none. A Data Security fix or a Telemetry AI insight fix opened as a
   * CodeRequest is told apart by what its task names
   * (FixProductionCheckPicker): its recipe alone picks the infrastructure
   * fix of a group (#10370), whose task is always a store's.
   */
  public static forTaskType(
    taskType: CodeFixTaskType,
  ): FixProductionCheck | null {
    switch (taskType) {
      case CodeFixTaskType.FixException:
        return FixProductionCheck.Exception;
      case CodeFixTaskType.FixPerformance:
        return FixProductionCheck.Performance;
      case CodeFixTaskType.FixFromIncident:
        return FixProductionCheck.Recurrence;
      case CodeFixTaskType.ImproveInstrumentation:
      case CodeFixTaskType.ImproveLogging:
      case CodeFixTaskType.ImproveTracing:
        return FixProductionCheck.Telemetry;
      case CodeFixTaskType.FixInfrastructureCode:
        return FixProductionCheck.StoreConfiguration;
      // A service's telemetry leaks, fixed in its code (#10367).
      case CodeFixTaskType.FixSensitiveDataInTelemetry:
        return FixProductionCheck.TelemetryLeak;
      // A frontend RUM UX regression fix (#13208).
      case CodeFixTaskType.FixRumUx:
        return FixProductionCheck.RumUx;
      // IaC / Kubernetes right-sizing pull request (#13211).
      case CodeFixTaskType.FixCostOptimization:
        return FixProductionCheck.CostOptimization;
      // Self-improving AI app golden-eval & prompt/tool/routing fix (#13210).
      case CodeFixTaskType.FixLlmQuality:
        return FixProductionCheck.LlmQuality;
      default:
        return null;
    }
  }

  /*
   * The check a merged pull request opened for an AI insight is watched
   * with (FixProductionCheckPicker, #13177), or null when no production
   * check fits that insight type.
   */
  public static forInsightType(
    insightType: AIInsightType | string | undefined,
  ): FixProductionCheck | null {
    switch (insightType) {
      case AIInsightType.ProfileHotspot:
        return FixProductionCheck.Profile;
      case AIInsightType.TraceLatencyRegression:
      case AIInsightType.TraceSlowOperation:
        return FixProductionCheck.Performance;
      case AIInsightType.TraceFailingOperation:
      case AIInsightType.NewException:
      case AIInsightType.ExceptionSpike:
      case AIInsightType.ExceptionMissingStackTrace:
        return FixProductionCheck.Exception;
      case AIInsightType.TraceMissingTracing:
        return FixProductionCheck.Telemetry;
      case AIInsightType.LogErrorPattern:
      case AIInsightType.LogNoisyPattern:
      case AIInsightType.LogMissingLogging:
      case AIInsightType.ErrorLogSpike:
        return FixProductionCheck.LogPattern;
      case AIInsightType.MetricHighCardinality:
      case AIInsightType.MetricHistogramBuckets:
      case AIInsightType.MetricMissingMetrics:
      case AIInsightType.MetricMissingRequestMetrics:
      case AIInsightType.MetricDrift:
        return FixProductionCheck.MetricHealth;
      case AIInsightType.LlmBadAnswerSpike:
      case AIInsightType.LlmToolLoop:
      case AIInsightType.LlmCostRegression:
        return FixProductionCheck.LlmQuality;
      case AIInsightType.RumFrustrationSpike:
      case AIInsightType.RumWebVitalsRegression:
      case AIInsightType.ProductFunnelDrop:
        return FixProductionCheck.RumUx;
      default:
        return null;
    }
  }

  /*
   * A stored value as a check: none is Exception (rows watched before the
   * column existed), and one this server does not know is undefined.
   */
  public static fromDatabaseValue(
    value: unknown,
  ): FixProductionCheck | undefined {
    if (value === null || value === undefined || value === "") {
      return FixProductionCheck.Exception;
    }

    return Object.values(FixProductionCheck).includes(
      value as FixProductionCheck,
    )
      ? (value as FixProductionCheck)
      : undefined;
  }

  // A check of a Data Security fix (#10368): its issue is resolved by it.
  public static isDataSecurityCheck(
    check: FixProductionCheck | undefined,
  ): boolean {
    return (
      check === FixProductionCheck.TelemetryLeak ||
      check === FixProductionCheck.StoreConfiguration
    );
  }
}

export default FixProductionCheck;
