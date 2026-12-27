/*
 * Which deterministic AI detector produced an insight. Detectors are
 * statistical sensors over the project's telemetry — no LLM is involved in
 * detection. These strings are stored on AIInsight.insightType and
 * rendered/filtered in the dashboard, so they are a wire contract — do not
 * rename them.
 */
enum AIInsightType {
  /*
   * A telemetry exception first seen within the last 48 hours that recurs
   * and still occurs (not resolved, not archived): a new failure mode in the
   * code. Of a service known for less than a day only a frequent one is
   * told, as nobody can say yet what is new in it.
   */
  NewException = "NewException",
  /*
   * An established telemetry exception whose recent hourly occurrence rate
   * spiked well above its own 24-hour baseline (including dormant
   * exceptions suddenly waking up).
   */
  ExceptionSpike = "ExceptionSpike",
  /*
   * A service, a host or another resource wrote far more Error/Fatal lines in
   * the last hour than its own hourly average of the 24 hours before. Told
   * once some hours of its logs were seen.
   */
  ErrorLogSpike = "ErrorLogSpike",
  /*
   * A service's recent p99 span latency regressed to a multiple of its own
   * 24-hour baseline, with span-tree findings drilled from a representative
   * slow trace.
   */
  TraceLatencyRegression = "TraceLatencyRegression",
  /*
   * A metric's mean over the last 7 days drifted substantially from its
   * mean over the prior 7 days (week-over-week comparison per metric name
   * and entity).
   */
  MetricDrift = "MetricDrift",
  /*
   * A table's rows, or a data check's value, moved week over week by more than
   * a slow change should, too slowly for any alert to fire (DataDriftDetector).
   */
  DataDrift = "DataDrift",
  /*
   * A service that got measurably worse in the 30 minutes after a recorded
   * deploy (or another recorded change of it) than in the 30 minutes
   * before: more failing spans, a slower p99, more exceptions, or exception
   * types first seen in the version it shipped (ChangeImpact's thresholds).
   */
  DeployRegression = "DeployRegression",
  /*
   * A feature flag variant whose cohort regressed measurably against its
   * baseline/control variant in span error rate, p99 latency, exception rate,
   * or RUM error session rate (extracted from OpenTelemetry feature_flag.*
   * attributes and span events).
   */
  FeatureFlagRegression = "FeatureFlagRegression",
  /*
   * Slow code: a function of a service's own code that takes a large share
   * of the service's time in its profiles, or whose share grew well beyond
   * what it took at the same time the day before (Utils/Profiles/
   * ProfileInsight's gates). Filed for the Profiles product's AI section
   * (Types/AI/TelemetryAi), with the profile as its evidence.
   */
  ProfileHotspot = "ProfileHotspot",
  /*
   * A slow operation in a service's traces: its slowest requests over the
   * last hour repeat a known pattern that costs them real time - the same
   * call made again and again, calls made one after another that could run
   * together, or one call that takes most of the request - by the rule the
   * trace page's "Fix performance with AI" follows (Utils/Traces/
   * TraceInsight's gates). Filed for the Traces product's AI section
   * (Types/AI/TelemetryAi), with the request's findings as its evidence.
   */
  TraceSlowOperation = "TraceSlowOperation",
  /*
   * A failing operation: many of its spans in a service failed over the
   * last hour (an error status), and they said why - the exception or the
   * error message they recorded is the evidence.
   */
  TraceFailingOperation = "TraceFailingOperation",
  /*
   * Missing tracing: a service or an operation whose traces cannot say why
   * it is slow or why it fails - requests with no spans inside them, slow
   * time no span accounts for, or failures that record neither an error
   * message nor an exception.
   */
  TraceMissingTracing = "TraceMissingTracing",
  /*
   * Exceptions without a stack trace: a service whose exceptions over the
   * last day were recorded with no stack trace at all, so nobody - and no
   * AI - can tell which of its code raised them (Utils/Exceptions/
   * ExceptionInsight's gates). Filed for the Exceptions product's AI
   * section (Types/AI/TelemetryAi), whose pull request makes the service
   * record a stack trace with each exception.
   */
  ExceptionMissingStackTrace = "ExceptionMissingStackTrace",
  /*
   * An error log: one message a service logged again and again at Error or
   * Fatal severity over the last hour (Utils/Logs/LogInsight's gates) that
   * carries no exception - an error that does is the Exceptions product's.
   * Filed for the Logs product's AI section (Types/AI/TelemetryAi), with the
   * message's pattern as its evidence.
   */
  LogErrorPattern = "LogErrorPattern",
  /*
   * Missing logging: what a service's logs do not say - requests that fail
   * without writing a single log line, or logs that carry no trace context,
   * so a request's logs cannot be read beside its trace.
   */
  LogMissingLogging = "LogMissingLogging",
  /*
   * A noisy log: one message below Error severity that makes up a large
   * share of a service's logs - it costs storage and buries the lines that
   * matter.
   */
  LogNoisyPattern = "LogNoisyPattern",
  /*
   * A high-cardinality metric: an attribute a service's code puts on one of
   * its metrics took so many values over the last hour (ids, full URLs,
   * timestamps) that every value is a series of its own - or a service's
   * metric names carry an id, so each id is a metric of its own (Utils/
   * Metrics/MetricInsight's gates). Filed for the Metrics product's AI
   * section (Types/AI/TelemetryAi), with the attribute or the name pattern
   * as its evidence.
   */
  MetricHighCardinality = "MetricHighCardinality",
  /*
   * A histogram whose buckets do not fit the values it records: nearly all
   * of them fall in its smallest bucket or above its largest one (or it
   * has no buckets at all), so none of its percentiles can be read.
   */
  MetricHistogramBuckets = "MetricHistogramBuckets",
  /*
   * Missing metrics: a busy service that sends traces but has never sent a
   * metric, so nothing charts or alerts on its request rate, errors or
   * latency over time without reading every span.
   */
  MetricMissingMetrics = "MetricMissingMetrics",
  /*
   * Missing request metrics: a busy service that sends metrics - its
   * runtime's, its own - but has never sent one of the request metrics
   * OpenTelemetry's semantic conventions name for what its spans serve
   * (http.server.request.duration for the HTTP requests it handles, and
   * the like), so its requests are charted and alerted on only by reading
   * every span.
   */
  MetricMissingRequestMetrics = "MetricMissingRequestMetrics",
  /*
   * A service, model, or operation whose AI/LLM bad-answer rate (Failed,
   * Refused, Cut off, Empty, or failing gen_ai.evaluation.result) spiked
   * sharply above its own baseline over OpenTelemetry gen_ai.* spans.
   */
  LlmBadAnswerSpike = "LlmBadAnswerSpike",
  /*
   * An AI/LLM agent service or conversation exhibiting repeated identical
   * tool calls or a sharp spike in turns per conversation above baseline.
   */
  LlmToolLoop = "LlmToolLoop",
  /*
   * A service, model, or operation whose average AI/LLM USD cost or token
   * usage per call or per conversation regressed sharply above its prior
   * baseline or following a deploy.
   */
  LlmCostRegression = "LlmCostRegression",
  /*
   * A RUM application route where user frustration signals (rage clicks,
   * dead clicks, error clicks, refresh rage, or custom frustration signals)
   * jumped sharply above its 24-hour per-session baseline over the last hour
   * or following a release.
   */
  RumFrustrationSpike = "RumFrustrationSpike",
  /*
   * A RUM application or route whose Core Web Vitals p75 (LCP, INP, or CLS)
   * crossed into the Poor threshold or regressed significantly compared to
   * its prior baseline.
   */
  RumWebVitalsRegression = "RumWebVitalsRegression",
  /*
   * A product analytics funnel step whose conversion rate dropped sharply
   * compared to its prior baseline, optionally correlated with client errors,
   * slow/failing network calls, or a recent release/deploy.
   */
  ProductFunnelDrop = "ProductFunnelDrop",
}

export default AIInsightType;
