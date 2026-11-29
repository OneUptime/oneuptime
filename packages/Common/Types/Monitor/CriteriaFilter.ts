import MetricCriteriaContext from "./MetricMonitor/MetricCriteriaContext";
import MonitorMetricType from "./MonitorMetricType";
import MonitorType from "./MonitorType";

export enum CheckOn {
  ResponseTime = "Response Time (in ms)",
  PacketLossPercent = "Packet Loss (in %)",
  Jitter = "Jitter (in ms)",
  PortDnsLookupTime = "Port DNS Lookup Time (in ms)",
  PortTcpConnectTime = "Port TCP Connect Time (in ms)",
  ResponseStatusCode = "Response Status Code",
  ResponseHeader = "Response Header",
  ResponseHeaderValue = "Response Header Value",
  ResponseBody = "Response Body",
  IsOnline = "Is Online",
  IncomingRequest = "Incoming Request",
  CronJobRunMissed = "Cron Job Run Missed",
  CronJobRunFailed = "Cron Job Run Failed",
  CronJobRunTooLong = "Cron Job Run Too Long",
  ServerProcessName = "Server Process Name",
  ServerProcessCommand = "Server Process Command",
  ServerProcessPID = "Server Process PID",
  RequestBody = "Request Body",
  RequestHeader = "Request Header",
  RequestHeaderValue = "Request Header Value",
  JavaScriptExpression = "JavaScript Expression",
  DiskUsagePercent = "Disk Usage (in %)",
  CPUUsagePercent = "CPU Usage (in %)",
  MemoryUsagePercent = "Memory Usage (in %)",
  LoadAverage1Min = "Load Average (1 minute)",
  LoadAverage5Min = "Load Average (5 minute)",
  LoadAverage15Min = "Load Average (15 minute)",
  SwapUsagePercent = "Swap Usage (in %)",
  CPUIoWaitPercent = "CPU IO Wait (in %)",
  ExpiresInHours = "Expires In Hours",
  ExpiresInDays = "Expires In Days",
  IsSelfSignedCertificate = "Is Self Signed Certificate",
  IsExpiredCertificate = "Is Expired Certificate",
  IsValidCertificate = "Is Valid Certificate",
  IsNotAValidCertificate = "Is Not A Valid Certificate",
  IsRevokedCertificate = "Is Revoked Certificate",
  SupportsPostQuantumKeyExchange = "Supports Post-Quantum Key Exchange",
  IsRequestTimeout = "Is Request Timeout",

  // Custom code or synthetic monitor.
  ResultValue = "Result Value",
  Error = "Error",
  ExecutionTime = "Execution Time (in ms)",

  // synthetic monitors

  ScreenSizeType = "Screen Size",
  BrowserType = "Browser Type",

  // Log monitors.
  LogCount = "Log Count",

  // Security event monitors.
  SecurityEventCount = "Security Event Count",

  // Trace monitors.
  SpanCount = "Span Count",

  /*
   * AI / LLM monitors (MonitorStepLlmMonitor says what makes an answer
   * bad). Stored in monitor criteria; never rename one.
   */
  LlmBadAnswerPercent = "Bad AI Answers (in %)",
  LlmBadAnswerCount = "Bad AI Answers",
  LlmAnswerCount = "AI Answers",

  // Exception monitors.
  ExceptionCount = "Exception Count",
  /*
   * Exception groups first seen in the window; groups that came back after
   * they were resolved, in it; and how far the window's count is above the
   * usual one - the day before, per window (ExceptionMonitorCriteria).
   */
  NewExceptionCount = "New Exceptions",
  RegressedExceptionCount = "Regressed Exceptions",
  ExceptionCountIncreasePercent = "Exception Increase (in %)",
  /*
   * The share of the window's sessions a matching exception happened in,
   * and those sessions: the distinct session.id of the spans of the
   * monitor's services, as a mobile app's Sessions tile counts them. With
   * a crash's filters, a mobile app's crash rate (#9716). Stored in
   * monitor criteria; never rename one.
   */
  SessionsWithExceptionsPercent = "Sessions With Exceptions (in %)",
  SessionCount = "Sessions",
  /*
   * The share of the window's installs a matching exception happened on,
   * and those installs: the distinct install (app.installation.id, else
   * device.id) of the spans of the monitor's services (#9924). Over a day,
   * with a crash's filters, the user-perceived crash rate Android vitals
   * judges and the Play Console shows. Stored in monitor criteria; never
   * rename one.
   */
  InstallsWithExceptionsPercent = "Installs With Exceptions (in %)",
  InstallCount = "Installs",

  // Profile monitors.
  ProfileCount = "Profile Count",
  /*
   * The share of the window's time (or memory) spent in code whose frame
   * matches the monitor's function (MonitorStepProfileMonitor.functionName):
   * a function's share of CPU that jumps after a deploy. Stored in monitor
   * criteria; never rename it.
   */
  ProfileFunctionShare = "Function Share (in %)",

  // Metric Monitors.
  MetricValue = "Metric Value",

  // Incoming Email monitors.
  EmailSubject = "Email Subject",
  EmailFrom = "Email From Address",
  EmailBody = "Email Body",
  EmailTo = "Email To Address",
  EmailReceivedAt = "Email Received",

  // SNMP monitors.
  SnmpOidValue = "SNMP OID Value",
  SnmpOidExists = "SNMP OID Exists",
  /*
   * How fast a counter OID (Counter32, Counter64) grew, per second, between
   * the device's last two polls that read it. A counter only ever grows
   * until it wraps or the device restarts, so its value against a threshold
   * stays crossed once crossed: its rate is what says how busy, how lossy
   * or how full of errors something is now. Not evaluated until the device
   * has been polled twice, nor on a poll whose counter went backwards.
   */
  SnmpOidRatePerSecond = "SNMP OID Rate (per second)",
  SnmpResponseTime = "SNMP Response Time (in ms)",
  /*
   * Device reachability: true when the device answered ping OR its SNMP
   * walk succeeded. The label predates ping-first polling; the value is
   * load-bearing (stored in monitor criteria) so it stays as it is.
   */
  SnmpIsOnline = "SNMP Device Is Online",
  /*
   * The device's ping on its own (issue #11071). Its probe pings it on every
   * poll, beside the SNMP walk, so the verdicts can be judged apart: a
   * switch whose SNMP credentials broke still answers ping, and reads
   * "reachable, SNMP failing" instead of offline. Not evaluated on a poll
   * from a probe that ran no ping (one that predates ping-first polling).
   *
   *   - Reachable: an ICMP echo came back.
   *   - Response time: the echoes' average round trip, when one came back.
   *   - Packet loss: the share of the poll's echoes that did not.
   */
  IcmpIsReachable = "Device Is Reachable (ICMP)",
  IcmpResponseTime = "ICMP Response Time (in ms)",
  IcmpPacketLossPercent = "ICMP Packet Loss (in %)",
  /*
   * The SNMP walk itself. Not evaluated at all on a poll that ran no walk
   * (a device without credentials), so "is False" means "the walk was
   * attempted and failed" - credentials, agent, or an ACL - never "there
   * was nothing to walk".
   */
  SnmpWalkIsSucceeding = "SNMP Walk Is Succeeding",
  SnmpInterfaceIsDown = "SNMP Interface Is Down",
  SnmpTrapReceived = "SNMP Trap Received (Trap OID)",
  SnmpInterfaceUtilizationPercent = "SNMP Interface Utilization (in %)",
  SnmpInterfaceErrorsPerSecond = "SNMP Interface Errors (per second)",
  /*
   * A column of a walked SNMP table (snmpMonitorOptions.tableKey and
   * tableColumnOid), compared row by row: met when any in-scope row
   * matches. snmpMonitorOptions.tableRow narrows it to one row, or "*" to
   * raise one alert per row.
   */
  SnmpTableValue = "SNMP Table Value",
  // How many rows a walked SNMP table has (or how many match tableRow).
  SnmpTableRowCount = "SNMP Table Row Count",
  /*
   * True when an in-scope row has a status outside its column's healthy
   * values - the values a table definition (usually a vendor template)
   * declares as "fine". One criteria covers a whole tunnel or fan table
   * without anyone restating which numbers mean up.
   */
  SnmpTableRowIsUnhealthy = "SNMP Table Row Is Unhealthy",
  /*
   * The values carried inside a trap, not its OID. Vendors that send every
   * event under one trap OID - Sophos sends all of them as sfosNotification
   * with the event text in a varbind - can only be told apart this way.
   * snmpMonitorOptions.oid optionally narrows it to one varbind.
   */
  SnmpTrapVarbindValue = "SNMP Trap Varbind Value",
  /*
   * Transceivers (SFP, SFP+, QSFP), judged port by port and scoped like the
   * interface CheckOns: snmpMonitorOptions.interfaceName narrows them to one
   * port by name or alias, and "*" raises one alert per port.
   *
   * Not detected: a port that had an optic no longer reports one, for two
   * polls in a row, while the port is still enabled.
   */
  SnmpTransceiverNotDetected = "SNMP Transceiver Not Detected",
  /*
   * A reading at or past the device's own alarm threshold, or a fault the
   * device flags (loss of signal, transmitter fault).
   */
  SnmpTransceiverPastAlarmThreshold = "SNMP Transceiver Past Alarm Threshold",
  // A reading at or past the device's warning threshold (alarms included).
  SnmpTransceiverPastWarningThreshold = "SNMP Transceiver Past Warning Threshold",
  /*
   * One reading (snmpMonitorOptions.transceiverReading: RX or TX power,
   * temperature, voltage, bias current) against a value of your own - for
   * devices that report no thresholds. Met when any lane of any optic in
   * scope matches.
   */
  SnmpTransceiverReading = "SNMP Transceiver Reading",
  /*
   * How far the received power is below its best daily average of the last
   * 30 days, in dB. Catches a fibre or an optic degrading over weeks, before
   * the link goes down.
   */
  SnmpTransceiverRxPowerDrop = "SNMP Transceiver RX Power Drop (in dB)",
  /*
   * How fast one of a Fibre Channel port's counters grew, per second, since
   * the device's previous poll: snmpMonitorOptions.fibreChannelCounter
   * names which (a FibreChannelCounter - credit loss, discards, CRC errors
   * ...), and the port is scoped like the interface CheckOns. Met when any
   * port in scope matches. Not evaluated on a device with no Fibre Channel
   * ports, nor until it has been polled twice.
   */
  SnmpFibreChannelCounterPerSecond = "SNMP Fibre Channel Counter (per second)",

  // DNS monitors.
  DnsResponseTime = "DNS Response Time (in ms)",
  DnsIsOnline = "DNS Is Online",
  DnsRecordValue = "DNS Record Value",
  DnssecIsValid = "DNSSEC Is Valid",
  DnsRecordExists = "DNS Record Exists",

  // Domain monitors.
  DomainExpiresDaysIn = "Domain Expires In Days",
  DomainRegistrar = "Domain Registrar",
  DomainNameServer = "Domain Name Server",
  DomainStatusCode = "Domain Status Code",
  DomainIsExpired = "Domain Is Expired",

  // DNSSEC monitors.
  DnssecChainValid = "DNSSEC Chain Is Valid",
  DnssecDnskeyExists = "DNSSEC DNSKEY Record Exists",
  DnssecDsExists = "DNSSEC DS Record Exists At Parent",
  DnssecSignatureExpiresInDays = "DNSSEC Signature Expires In Days",
  DnssecResolverConsensus = "DNSSEC Resolver Consensus (AD Flag)",
  DnssecNameserverConsistent = "DNSSEC Nameservers Are Consistent",

  /*
   * NTP monitors. Online is "answered this probe's request with an NTP
   * reply"; synchronized is "and the time it serves is usable" (stratum 1 to
   * 15, no leap alarm). The offset is compared whichever way the clock is
   * off, and the stratum is the effective one - a kiss-o'-death's 0 counts
   * as 16 (NtpMonitorUtil.getEffectiveStratum).
   */
  NtpIsOnline = "NTP Is Online",
  NtpIsSynchronized = "NTP Is Synchronized",
  NtpStratum = "NTP Stratum",
  NtpClockOffset = "NTP Clock Offset (in ms)",
  NtpResponseTime = "NTP Response Time (in ms)",
  /*
   * The server's own estimate of how far its time could be from the true
   * time. ntpd stops trusting a server once half its root delay plus this
   * passes 1.5 seconds, however good its stratum looks.
   */
  NtpRootDispersion = "NTP Root Dispersion (in ms)",

  // SQL Query monitors.
  SqlIsOnline = "SQL Is Online",
  SqlQueryRowCount = "SQL Query Row Count",
  SqlQueryScalarValue = "SQL Query Scalar Value",
  SqlQueryExecutionTime = "SQL Query Execution Time (in ms)",
  SqlQueryError = "SQL Query Error",

  /*
   * Database Health monitors.
   *
   * Deliberately three CheckOns rather than one per metric. The catalog
   * carries ~40 series and grows with every engine we add; putting each in
   * this enum would flood a dropdown shared with every other monitor type
   * and force a new case in five switch statements per metric. Instead
   * DatabaseMetric names the series in databaseMonitorOptions.metricType,
   * the same way Server monitors name a disk in serverMonitorOptions and
   * SNMP monitors name an OID in snmpMonitorOptions.
   */
  DatabaseIsOnline = "Database Is Online",
  DatabaseMetric = "Database Metric",
  DatabaseCollectionError = "Database Collection Error",

  // External Status Page monitors.
  ExternalStatusPageIsOnline = "External Status Page Is Online",
  ExternalStatusPageOverallStatus = "External Status Page Overall Status",
  ExternalStatusPageComponentStatus = "External Status Page Component Status",
  ExternalStatusPageActiveIncidents = "External Status Page Active Incidents",
  ExternalStatusPageResponseTime = "External Status Page Response Time (in ms)",

  /*
   * Probe Status monitors: how many of the probes a monitor watches are
   * Connected, and how many are Disconnected - nothing heard from them for
   * three minutes (Probe:UpdateConnectionStatus). Counts rather than a
   * yes/no, so one monitor can watch several probes and alert when any of
   * them, or more than you can spare, is gone. Stored in monitor criteria;
   * never rename one.
   */
  ConnectedProbes = "Connected Probes",
  DisconnectedProbes = "Disconnected Probes",
  /*
   * How many of them are connected but behind: their monitors checked, or
   * their network devices polled, later than their interval
   * (Types/Probe/ProbeBehind, kept once a minute by Probe:UpdateBehind,
   * OneUptime issue #9501). A disconnected probe is never behind.
   */
  ProbesBehind = "Probes Behind",
}

export interface ServerMonitorOptions {
  diskPath?: string | undefined;
}

export interface SnmpMonitorOptions {
  oid?: string | undefined;
  /*
   * Optional interface scope for the interface CheckOns (down /
   * utilization / errors). When set, only interfaces whose name or alias
   * equals this value (case-insensitive) are evaluated — so "uplink Gi0/1
   * above 80%" does not fire because an access port got busy. Empty =
   * every monitored interface, the historical behavior.
   */
  interfaceName?: string | undefined;
  /*
   * For the SNMP table CheckOns: which table (its key), which column (its
   * OID), and which rows. An empty row scope means every row, combined into
   * one alert; "*" means every row with one alert per row; anything else is
   * a row name or index.
   */
  tableKey?: string | undefined;
  tableColumnOid?: string | undefined;
  tableRow?: string | undefined;
  /*
   * For CheckOn.SnmpTransceiverReading: which reading - a
   * TransceiverReadingKind value ("rxPower", "txPower", "temperature",
   * "voltage", "biasCurrent").
   */
  transceiverReading?: string | undefined;
  /*
   * For CheckOn.SnmpFibreChannelCounterPerSecond: which counter - a
   * FibreChannelCounter value ("crcErrors", "creditLoss", "discards" ...).
   */
  fibreChannelCounter?: string | undefined;
}

export interface DatabaseMonitorOptions {
  /*
   * Which collected series this filter compares against, e.g.
   * MonitorMetricType.DatabaseConnectionsUsedPercent. Required whenever
   * checkOn is CheckOn.DatabaseMetric; a filter without it can never be
   * met and is reported as misconfigured rather than silently ignored.
   */
  metricType?: MonitorMetricType | undefined;
}

export interface CustomCodeMonitorOptions {
  /*
   * For CheckOn.ResultValue (custom code / synthetic monitors): the field
   * inside an object/array result the filter compares against. Supports dot
   * notation and [index] array brackets (e.g. "status", "cpu_busy_percent",
   * "data.items[0].value", "results[2].status"). Object keys containing a
   * literal dot are not addressable - only "[index]" reaches into arrays.
   * Empty/undefined means "compare the whole result value" - the historical
   * behavior for primitive results, so this stays backward compatible.
   */
  resultValuePath?: string | undefined;
}

export enum EvaluateOverTimeType {
  Average = "Average",
  Sum = "Sum",
  MaximumValue = "Maximum Value",
  MunimumValue = "Minimum Value",
  AllValues = "All Values",
  AnyValue = "Any Value",
  /*
   * One figure for the window, like Average: the given percentile of the
   * window's values (EvaluateOverTimeOptions.percentile, 95 when unset),
   * compared with the filter's own threshold. "The 95th percentile of the
   * response time over the last hour is above 300 ms" (#10355).
   */
  Percentile = "Percentile",
  /*
   * The window's checks, counted (#10355): the filter's own condition says
   * which checks count - "Is Online is False" counts the failed ones - and
   * countFilterType and countValue say how many it takes: "more than 30
   * failed checks in the last 8 hours". Percentage compares their share of
   * the window's checks instead, and Status Changes the number of times the
   * condition changed between matching and not matching from one check to
   * the next: how often a device went down or came back up.
   *
   * Each probe's checks are counted on their own, so a monitor checked from
   * three probes does not count three times as fast, and the probes agree
   * as for any other criteria (CheckWindowCounts on the server).
   */
  Count = "Count",
  Percentage = "Percentage",
  StatusChanges = "Status Changes",
  /*
   * This check compared with the one before it (#10821), probe by probe. A
   * measured value is compared with a threshold made from the previous
   * check's value, by the filter's own comparison: "Response Time Greater
   * Than" with a change of 50% matches when this check's response time is
   * more than 50% above the previous check's (changeType, changeValue). A
   * yes or no check - a true/false series, or a body, header or expression
   * judged from its match history - matches on the check that started to
   * meet the filter's condition: the previous check did not.
   *
   * The window is how long ago the previous check may be. With none in it -
   * the first check, or one after a gap longer than the window - If No Data
   * decides (PreviousCheckComparison on the server).
   */
  PreviousCheck = "Previous Check",
}

/*
 * How far a check must be from the previous one, for Previous Check: an
 * amount in the check's own unit (200 ms, 1 day), or a share of the
 * previous check's value, in % (50%).
 */
export enum PreviousCheckChangeType {
  Amount = "Amount",
  Percentage = "Percentage",
}

// A change written without a type: an amount, in the check's own unit.
export const DEFAULT_PREVIOUS_CHECK_CHANGE_TYPE: PreviousCheckChangeType =
  PreviousCheckChangeType.Amount;

/*
 * The change the criteria form starts a Previous Check at: more than 50%
 * above (or below) the previous check. One the API leaves out is 0, any
 * rise or fall past the previous value.
 */
export const DEFAULT_FORM_PREVIOUS_CHECK_CHANGE: {
  changeType: PreviousCheckChangeType;
  changeValue: number;
} = {
  changeType: PreviousCheckChangeType.Percentage,
  changeValue: 50,
};

/*
 * The percentiles the criteria form offers for EvaluateOverTimeType.
 * Percentile, the default first. The API takes any above 0 and below 100.
 */
export const EVALUATE_OVER_TIME_PERCENTILE_OPTIONS: ReadonlyArray<number> = [
  95, 50, 90, 99,
];

export const DEFAULT_EVALUATE_OVER_TIME_PERCENTILE: number = 95;

/*
 * The longest window a filter's checks are counted over, in minutes: a
 * week. Monitor metrics are kept 30 days by default, so the checks are
 * there; past a week a count says more about the past than about now.
 */
export const MAX_COUNTED_WINDOW_IN_MINUTES: number = 7 * 24 * 60;

export enum NoDataPolicy {
  /*
   * Do not treat missing data as a breach. The criterion simply does
   * not fire. This is the safest default and matches most SaaS tooling.
   */
  Ignore = "Ignore",
  /*
   * Treat missing data points as zero. Preserves the original behavior
   * prior to this policy being configurable — useful for counters where
   * "no events" genuinely means zero.
   */
  TreatAsZero = "Treat As Zero",
  /*
   * Trigger the criterion as a breach regardless of threshold. Use for
   * heartbeat-style metrics where the absence of data is itself the
   * problem.
   */
  Trigger = "Trigger",
}

export enum AnomalyDetectionSensitivity {
  Low = "Low",
  Medium = "Medium",
  High = "High",
}

/*
 * How many standard deviations from the baseline each sensitivity allows.
 * Tighter sensitivity = lower sigma threshold = more alerts.
 */
export const ANOMALY_SIGMA_BY_SENSITIVITY: Record<
  AnomalyDetectionSensitivity,
  number
> = {
  [AnomalyDetectionSensitivity.Low]: 4,
  [AnomalyDetectionSensitivity.Medium]: 3,
  [AnomalyDetectionSensitivity.High]: 2,
};

// The baseline windows a criteria can pick, in days, the default first.
export const ANOMALY_WINDOW_DAYS_OPTIONS: ReadonlyArray<number> = [
  14, 28, 60, 90,
];

export const DEFAULT_ANOMALY_WINDOW_DAYS: number = 14;

export enum AnomalyDetectionMethod {
  /** Rolling mean ± N × population standard deviation. Default. */
  MeanStddev = "Mean & Std Dev",
  /**
   * Rolling median ± N × MAD (Median Absolute Deviation × 1.4826).
   * Robust to skew (latency tails). Phase E — schema is already ready
   * but the evaluator wires it up later.
   */
  MedianMad = "Median & MAD",
}

export interface MetricAnomalyDetectionOptions {
  sensitivity?: AnomalyDetectionSensitivity | undefined;
  method?: AnomalyDetectionMethod | undefined;
  /** Days of history to compute the baseline over. Defaults to 14. */
  windowDays?: number | undefined;
  /** Minimum samples per (hour-of-week) cell to trust the baseline. */
  minSamples?: number | undefined;
  /**
   * Exception counts only: how many standard deviations from the baseline a
   * window must be, in place of what the sensitivity sets.
   */
  sigmaCount?: number | undefined;
  /**
   * Log, span and exception counts: the fewest a window needs to read as
   * unusually high, in place of what the sensitivity sets, so a quiet
   * service does not alert on its first few.
   */
  minimumCount?: number | undefined;
}

/*
 * How far ahead a forecast criteria looks, in hours, the default first
 * (DEFAULT_FORECAST_HORIZON_IN_HOURS): from an hour, for a queue that fills
 * up within the shift, to a month, for a disk that fills up over weeks.
 */
export const FORECAST_HORIZON_IN_HOURS_OPTIONS: ReadonlyArray<number> = [
  1, 6, 12, 24, 72, 168, 336, 720,
];

// A week: time to add a disk, or to clean one up, before it fills.
export const DEFAULT_FORECAST_HORIZON_IN_HOURS: number = 168;

export interface MetricForecastOptions {
  /*
   * How far past now the trend line is followed before it is compared with
   * the threshold, in hours. Defaults to DEFAULT_FORECAST_HORIZON_IN_HOURS.
   */
  horizonInHours?: number | undefined;
}

export interface MetricMonitorOptions {
  metricAlias?: string | undefined;
  metricAggregationType?: EvaluateOverTimeType | undefined;
  /*
   * A query of the monitor that reports as often as this one's source does, for a criteria whose
   * own series come and go: one per status word exists only while something has that status. With
   * nothing else to go by, one data point in the window is taken to mean the time range is no
   * longer than the metric's reporting interval, and is judged on its value, so something seen
   * once on its way to something else would fire. This says how often they report instead, so it
   * waits for a full window like any new series (MetricWindowCoverage).
   */
  cadenceMetricAlias?: string | undefined;
  /*
   * Governs how the evaluator handles the case where the metric query
   * returned zero samples in the evaluation window. Defaults to Ignore
   * when unset.
   */
  onNoDataPolicy?: NoDataPolicy | undefined;
  /*
   * Unit the user entered the threshold value in (e.g. "MB", "sec").
   * The evaluator converts the threshold into the metric's native unit
   * before comparison. When unset, the threshold is assumed to already
   * be in the metric's native unit (backward compatible).
   */
  thresholdUnit?: string | undefined;
  /*
   * Configuration for anomaly-based filter types (AnomalouslyHigh /
   * AnomalouslyLow / Anomalous). Ignored for static-threshold filters.
   */
  anomalyDetection?: MetricAnomalyDetectionOptions | undefined;
  /*
   * Configuration for the forecast filter types (ForecastAbove /
   * ForecastBelow). Ignored by every other filter type.
   */
  forecast?: MetricForecastOptions | undefined;
}

export enum EvaluateOverTimeMinutes {
  TwoMinutes = "2",
  ThreeMinutes = "3",
  FiveMinutes = "5",
  TenMinutes = "10",
  FifteenMinutes = "15",
  TwentyMinutes = "20",
  ThirtyMinutes = "30",
  FortyFiveMinutes = "45",
  SixtyMinutes = "60",
  /*
   * Hours, for the windows a count is judged over (#10355): "more than 30
   * failed checks in the last 8 hours". Offered for every kind of window.
   */
  TwoHours = "120",
  FourHours = "240",
  SixHours = "360",
  EightHours = "480",
  TwelveHours = "720",
  TwentyFourHours = "1440",
}

export interface EvaluateOverTimeOptions {
  timeValueInMinutes: number | undefined;
  evaluateOverTimeType: EvaluateOverTimeType | undefined;
  /*
   * Governs what happens when the evaluation window cannot back the filter -
   * either nothing was recorded in it, or the monitor has not been running
   * long enough to cover it yet. Defaults to Ignore when unset, so a filter
   * asked to look at the last N minutes waits for N minutes of data instead
   * of firing off the reading that happens to have just arrived.
   */
  onNoDataPolicy?: NoDataPolicy | undefined;
  /*
   * Percentile only: which one, above 0 and below 100. 95 when unset
   * (DEFAULT_EVALUATE_OVER_TIME_PERCENTILE).
   */
  percentile?: number | undefined;
  /*
   * Count, Percentage and Status Changes only: how the window's number of
   * matching checks - their share of its checks, in %, for Percentage; the
   * times the condition changed, for Status Changes - is compared, and with
   * what: Greater Than 30. Greater Than 0 when unset.
   */
  countFilterType?: FilterType | undefined;
  countValue?: number | undefined;
  /*
   * Previous Check only, on a measured value: how far from the previous
   * check's value this check must be, in the direction of the filter's own
   * comparison - above it for Greater Than, below it for Less Than - as an
   * amount in the check's unit, or a share of the previous value in %.
   * Equal To and Not Equal To compare with the previous value itself. An
   * amount of 0 when unset: any rise or fall.
   */
  changeType?: PreviousCheckChangeType | undefined;
  changeValue?: number | undefined;
}

export interface CriteriaFilter {
  checkOn: CheckOn;
  serverMonitorOptions?: ServerMonitorOptions | undefined;
  metricMonitorOptions?: MetricMonitorOptions | undefined;
  snmpMonitorOptions?: SnmpMonitorOptions | undefined;
  databaseMonitorOptions?: DatabaseMonitorOptions | undefined;
  customCodeMonitorOptions?: CustomCodeMonitorOptions | undefined;
  filterType: FilterType | undefined;
  value: string | number | undefined;
  evaluateOverTime?: boolean | undefined;
  evaluateOverTimeOptions?: EvaluateOverTimeOptions | undefined;
  /*
   * Populated at evaluation time for metric monitors so downstream code
   * (e.g. the root cause builder) can include metric-specific context
   * like metric name, unit, filter/group-by attributes, and the series
   * that actually breached. Not persisted.
   */
  metricCriteriaContext?: MetricCriteriaContext | undefined;
}

export enum FilterType {
  EqualTo = "Equal To",
  NotEqualTo = "Not Equal To",
  GreaterThan = "Greater Than",
  LessThan = "Less Than",
  GreaterThanOrEqualTo = "Greater Than Or Equal To",
  LessThanOrEqualTo = "Less Than Or Equal To",
  Contains = "Contains",
  NotContains = "Not Contains",
  StartsWith = "Starts With",
  EndsWith = "Ends With",
  IsEmpty = "Is Empty",
  IsNotEmpty = "Is Not Empty",
  True = "True",
  False = "False",
  NotRecievedInMinutes = "Not Recieved In Minutes",
  RecievedInMinutes = "Recieved In Minutes",
  EvaluatesToTrue = "Evaluates To True",
  IsExecuting = "Is Executing",
  IsNotExecuting = "Is Not Executing",
  /*
   * Anomaly-detection filter types. The "value" field is unused —
   * sensitivity and method live in metricMonitorOptions.anomalyDetection.
   * The evaluator compares the aggregated metric to the same-hour-of-
   * week baseline computed by the MetricBaselineHourly MV.
   */
  AnomalouslyHigh = "Anomalously High",
  AnomalouslyLow = "Anomalously Low",
  Anomalous = "Anomalous",
  /*
   * Forecast filter types, for metrics. The "value" field is the threshold
   * and the horizon lives in metricMonitorOptions.forecast. The evaluator
   * fits a straight line to each series' data points in the time window
   * and compares where that line is at the end of the horizon with the
   * threshold (MetricForecast): a disk that fills up a little every day
   * matches days before it is full.
   */
  ForecastAbove = "Forecast Above",
  ForecastBelow = "Forecast Below",
}

export class CriteriaFilterUtil {
  /**
   * Whether the filter is anomaly-based. Anomaly filters skip the
   * static threshold value/unit fields and instead read sensitivity
   * from metricMonitorOptions.anomalyDetection.
   */
  public static isAnomalyFilterType(
    filterType: FilterType | undefined,
  ): boolean {
    return (
      filterType === FilterType.AnomalouslyHigh ||
      filterType === FilterType.AnomalouslyLow ||
      filterType === FilterType.Anomalous
    );
  }

  /**
   * Whether the filter forecasts: it compares where the metric's trend is
   * headed with its threshold, not the values it has had. Its threshold is
   * the `value` field, as for a static comparison, and its horizon is in
   * metricMonitorOptions.forecast.
   */
  public static isForecastFilterType(
    filterType: FilterType | undefined,
  ): boolean {
    return (
      filterType === FilterType.ForecastAbove ||
      filterType === FilterType.ForecastBelow
    );
  }

  // How far ahead a forecast filter looks, in hours: its own, or the default.
  public static getForecastHorizonInHours(
    criteriaFilter: CriteriaFilter | undefined,
  ): number {
    const horizonInHours: number | undefined =
      criteriaFilter?.metricMonitorOptions?.forecast?.horizonInHours;

    return typeof horizonInHours === "number" &&
      Number.isFinite(horizonInHours) &&
      horizonInHours > 0
      ? horizonInHours
      : DEFAULT_FORECAST_HORIZON_IN_HOURS;
  }

  public static hasValueField(data: {
    checkOn: CheckOn;
    filterType: FilterType | undefined;
  }): boolean {
    const { checkOn } = data;

    /*
     * Anomaly filters carry sensitivity in metricMonitorOptions
     * (not in `value`), so suppress the threshold input.
     */
    if (CriteriaFilterUtil.isAnomalyFilterType(data.filterType)) {
      return false;
    }

    if (
      checkOn === CheckOn.IsOnline ||
      checkOn === CheckOn.SnmpIsOnline ||
      checkOn === CheckOn.IcmpIsReachable ||
      checkOn === CheckOn.SnmpWalkIsSucceeding ||
      checkOn === CheckOn.SnmpInterfaceIsDown ||
      checkOn === CheckOn.SnmpTableRowIsUnhealthy ||
      checkOn === CheckOn.SnmpTransceiverNotDetected ||
      checkOn === CheckOn.SnmpTransceiverPastAlarmThreshold ||
      checkOn === CheckOn.SnmpTransceiverPastWarningThreshold ||
      checkOn === CheckOn.DnsIsOnline ||
      checkOn === CheckOn.DomainIsExpired ||
      checkOn === CheckOn.DnssecChainValid ||
      checkOn === CheckOn.DnssecDnskeyExists ||
      checkOn === CheckOn.DnssecDsExists ||
      checkOn === CheckOn.DnssecResolverConsensus ||
      checkOn === CheckOn.DnssecNameserverConsistent ||
      checkOn === CheckOn.NtpIsOnline ||
      checkOn === CheckOn.NtpIsSynchronized ||
      checkOn === CheckOn.SqlIsOnline ||
      checkOn === CheckOn.DatabaseIsOnline ||
      checkOn === CheckOn.ExternalStatusPageIsOnline
    ) {
      return false;
    }

    if (checkOn === CheckOn.IsRequestTimeout) {
      return false;
    }

    if (
      checkOn === CheckOn.SnmpOidExists ||
      checkOn === CheckOn.DnssecIsValid ||
      checkOn === CheckOn.DnsRecordExists
    ) {
      return false;
    }

    if (
      checkOn === CheckOn.IsValidCertificate ||
      checkOn === CheckOn.IsSelfSignedCertificate ||
      checkOn === CheckOn.IsExpiredCertificate ||
      checkOn === CheckOn.IsNotAValidCertificate ||
      checkOn === CheckOn.IsRevokedCertificate ||
      checkOn === CheckOn.SupportsPostQuantumKeyExchange
    ) {
      return false;
    }

    if (
      FilterType.IsEmpty === data.filterType ||
      FilterType.IsNotEmpty === data.filterType ||
      FilterType.True === data.filterType ||
      FilterType.False === data.filterType
    ) {
      return false;
    }

    return true;
  }

  /**
   * Whether this CheckOn reads a series whose samples are 1 (true) or
   * 0 (false), such as the online series every probe writes.
   *
   * Such a series can only be judged one sample at a time. Its average, sum,
   * maximum or minimum is a number (0.6, say), and the True / False
   * comparators never match a number, so EvaluateOverTime turns its samples
   * and its Treat As Zero substitute into booleans instead.
   *
   * Keep this the only list. The dashboard dropdown and the server evaluator
   * both read it; separate copies drifted before, which left Database Is
   * Online samples as raw numbers and aggregates on offer for DNS, SNMP and
   * External Status Page.
   */
  public static isBooleanSeries(checkOn: CheckOn | undefined): boolean {
    return (
      checkOn === CheckOn.IsOnline ||
      // No series records this one yet, but it is a true/false value too.
      checkOn === CheckOn.IsRequestTimeout ||
      checkOn === CheckOn.DnsIsOnline ||
      checkOn === CheckOn.SnmpIsOnline ||
      checkOn === CheckOn.IcmpIsReachable ||
      checkOn === CheckOn.ExternalStatusPageIsOnline ||
      checkOn === CheckOn.DatabaseIsOnline ||
      checkOn === CheckOn.NtpIsOnline ||
      checkOn === CheckOn.NtpIsSynchronized
    );
  }

  // The checks of a response a Website or an API monitor gets, alike.
  private static readonly HTTP_MATCH_HISTORY_CHECK_ONS: ReadonlyArray<CheckOn> =
    [
      CheckOn.ResponseBody,
      CheckOn.ResponseHeader,
      CheckOn.ResponseHeaderValue,
      CheckOn.JavaScriptExpression,
      CheckOn.IsRequestTimeout,
    ];

  /*
   * The checks that keep a match history, per monitor type - see
   * hasMatchHistory. Read through getMatchHistoryCheckOns, never directly,
   * so a copy cannot drift from it.
   */
  private static readonly MATCH_HISTORY_CHECK_ONS: Partial<
    Record<MonitorType, ReadonlyArray<CheckOn>>
  > = {
    [MonitorType.Website]: CriteriaFilterUtil.HTTP_MATCH_HISTORY_CHECK_ONS,
    [MonitorType.API]: CriteriaFilterUtil.HTTP_MATCH_HISTORY_CHECK_ONS,
    [MonitorType.Ping]: [CheckOn.IsRequestTimeout],
    [MonitorType.IP]: [CheckOn.IsRequestTimeout],
    [MonitorType.Port]: [CheckOn.IsRequestTimeout],
  };

  /**
   * Whether this filter, evaluated over a period of time, is judged from
   * its match history: whether it matched, check by check.
   *
   * Nothing records a response body, a header or a JavaScript expression as
   * a series, so there is no value to look back over the way Response Time
   * has one. What can be recorded is whether the filter matched: on every
   * check of such a filter OneUptime writes 1 or 0 for it
   * (CriteriaFilterMatchHistory on the server), and All Values / Any Value
   * then judge the window from that record. That is how "the body has not
   * contained 'App Title' for 5 minutes" is told apart from a restarting
   * app's one placeholder page (issue #4686).
   *
   * Per monitor type, because "every check over the last N minutes" needs a
   * schedule to measure against: these are monitors a probe checks on their
   * monitoring interval. The criteria form offers the checkbox from this and
   * the evaluator decides how to judge the filter from it, so the two cannot
   * disagree.
   */
  public static hasMatchHistory(data: {
    checkOn: CheckOn | undefined;
    monitorType: MonitorType | undefined;
  }): boolean {
    if (!data.checkOn) {
      return false;
    }

    return CriteriaFilterUtil.getMatchHistoryCheckOns(
      data.monitorType,
    ).includes(data.checkOn);
  }

  // The checks of a monitor type that keep a match history, in form order.
  public static getMatchHistoryCheckOns(
    monitorType: MonitorType | undefined,
  ): Array<CheckOn> {
    if (!monitorType) {
      return [];
    }

    return [...(CriteriaFilterUtil.MATCH_HISTORY_CHECK_ONS[monitorType] || [])];
  }

  /**
   * Whether an over-time window of this check is judged one check at a
   * time: a 1 / 0 series (isBooleanSeries), or a check judged from its
   * match history (hasMatchHistory). Either way every check is a yes or a
   * no, so the window is offered All Values and Any Value only - an average
   * of "contained the text" means nothing - and an aggregate saved on it
   * through the API or Terraform is judged as All Values
   * (getEffectiveEvaluateOverTimeType).
   *
   * Pass the monitor type whenever it is known: a JavaScript Expression
   * keeps a match history on an API monitor but not on a SQL Query monitor,
   * whose window the server does not judge check by check. Without one, a
   * check that keeps a match history on any monitor type counts.
   */
  public static isJudgedCheckByCheck(
    checkOn: CheckOn | undefined,
    monitorType?: MonitorType | undefined,
  ): boolean {
    return (
      CriteriaFilterUtil.isBooleanSeries(checkOn) ||
      CriteriaFilterUtil.keepsMatchHistory(checkOn, monitorType)
    );
  }

  /*
   * A window's length in minutes, 0 when it has none. The dashboard has
   * saved it as a string, the API and Terraform send a number.
   */
  public static getEvaluateOverTimeMinutes(
    criteriaFilter: CriteriaFilter | undefined,
  ): number {
    const minutes: number = Number(
      criteriaFilter?.evaluateOverTimeOptions?.timeValueInMinutes,
    );

    return Number.isFinite(minutes) && minutes > 0 ? minutes : 0;
  }

  /**
   * Whether a filter is judged over a window, for everything that describes
   * it. A check that keeps a match history (keepsMatchHistory) is judged
   * from it only with a window of some minutes; with the box ticked and no
   * minutes - through the API, or a cleared dropdown - it is judged on the
   * latest check, as it always was, so nothing should describe a window for
   * it. Every other filter is evaluated over time whenever its box is
   * ticked.
   */
  public static isEvaluatedOverTime(
    criteriaFilter: CriteriaFilter | undefined,
    monitorType?: MonitorType | undefined,
  ): boolean {
    if (!criteriaFilter?.evaluateOverTime) {
      return false;
    }

    if (
      CriteriaFilterUtil.keepsMatchHistory(criteriaFilter.checkOn, monitorType)
    ) {
      return CriteriaFilterUtil.getEvaluateOverTimeMinutes(criteriaFilter) > 0;
    }

    return true;
  }

  /**
   * hasMatchHistory for a caller that may not know the monitor type: with
   * one, whether the check keeps a match history on that monitor; without
   * one, whether it does on any.
   */
  public static keepsMatchHistory(
    checkOn: CheckOn | undefined,
    monitorType?: MonitorType | undefined,
  ): boolean {
    if (!checkOn) {
      return false;
    }

    if (monitorType) {
      return CriteriaFilterUtil.hasMatchHistory({
        checkOn: checkOn,
        monitorType: monitorType,
      });
    }

    return Object.values(CriteriaFilterUtil.MATCH_HISTORY_CHECK_ONS).some(
      (checkOns: ReadonlyArray<CheckOn> | undefined): boolean => {
        return Boolean(checkOns?.includes(checkOn));
      },
    );
  }

  /**
   * The evaluation type a filter is actually judged with.
   *
   * This only differs from the saved type on a check judged check by check
   * (isJudgedCheckByCheck) that was saved with Average, Sum, Maximum Value
   * or Minimum Value. The dashboard does not offer those there, but older
   * filters, and filters sent through the API or Terraform, can still carry
   * them. They are judged as All Values: the stricter of the two choices, so
   * the filter fires only when the whole window agrees rather than off a
   * single sample.
   */
  public static getEffectiveEvaluateOverTimeType(
    criteriaFilter: CriteriaFilter | undefined,
    monitorType?: MonitorType | undefined,
  ): EvaluateOverTimeType | undefined {
    const evaluateOverTimeType: EvaluateOverTimeType | undefined =
      criteriaFilter?.evaluateOverTimeOptions?.evaluateOverTimeType;

    /*
     * A count of the window's checks reads every check as a yes or a no
     * (CheckWindowCounts), so it is what it says on any check that can be
     * counted at all. On one that cannot, it is judged as All Values. So is a
     * comparison with the previous check (#10821): it reads the same record
     * of the checks, a series or a match history.
     */
    if (
      evaluateOverTimeType &&
      (CriteriaFilterUtil.isCountedWindowType(evaluateOverTimeType) ||
        evaluateOverTimeType === EvaluateOverTimeType.PreviousCheck)
    ) {
      // A DNS answer is compared with the previous one (#10905).
      if (
        evaluateOverTimeType === EvaluateOverTimeType.PreviousCheck &&
        CriteriaFilterUtil.isComparedOnlyWithPreviousCheck(
          criteriaFilter?.checkOn,
        )
      ) {
        return evaluateOverTimeType;
      }

      return CriteriaFilterUtil.canCountChecks(
        criteriaFilter?.checkOn,
        monitorType,
      )
        ? evaluateOverTimeType
        : EvaluateOverTimeType.AllValues;
    }

    if (
      !evaluateOverTimeType ||
      evaluateOverTimeType === EvaluateOverTimeType.AllValues ||
      evaluateOverTimeType === EvaluateOverTimeType.AnyValue ||
      !CriteriaFilterUtil.isJudgedCheckByCheck(
        criteriaFilter?.checkOn,
        monitorType,
      )
    ) {
      return evaluateOverTimeType;
    }

    return EvaluateOverTimeType.AllValues;
  }

  /*
   * Whether a window type counts the window's checks (#10355): how many
   * matched, their share, or how often the condition changed. The filter's
   * own condition says which checks count; countFilterType and countValue
   * say how many it takes.
   */
  public static isCountedWindowType(
    evaluateOverTimeType: EvaluateOverTimeType | undefined,
  ): boolean {
    return (
      evaluateOverTimeType === EvaluateOverTimeType.Count ||
      evaluateOverTimeType === EvaluateOverTimeType.Percentage ||
      evaluateOverTimeType === EvaluateOverTimeType.StatusChanges
    );
  }

  /*
   * Whether a window type reduces the window's values to one figure that the
   * filter's own threshold is compared with: Average, Sum, Maximum Value,
   * Minimum Value and Percentile.
   */
  public static isValueAggregateWindowType(
    evaluateOverTimeType: EvaluateOverTimeType | undefined,
  ): boolean {
    return (
      evaluateOverTimeType === EvaluateOverTimeType.Average ||
      evaluateOverTimeType === EvaluateOverTimeType.Sum ||
      evaluateOverTimeType === EvaluateOverTimeType.MaximumValue ||
      evaluateOverTimeType === EvaluateOverTimeType.MunimumValue ||
      evaluateOverTimeType === EvaluateOverTimeType.Percentile
    );
  }

  /*
   * Whether a check's checks can be counted over a window on this monitor
   * type: every check that is offered a window is, since each of them has a
   * series or a match history to count (isEvaluateOverTimeFilter), except on
   * the monitors that receive rather than check - an Incoming Request or an
   * Incoming Email monitor has no checks at a cadence to count. Without a
   * monitor type, a check counts that can be counted on any monitor.
   */
  public static canCountChecks(
    checkOn: CheckOn | undefined,
    monitorType?: MonitorType | undefined,
  ): boolean {
    if (!checkOn) {
      return false;
    }

    // A DNS answer is compared with the previous one, never counted.
    if (CriteriaFilterUtil.isComparedOnlyWithPreviousCheck(checkOn)) {
      return false;
    }

    if (
      monitorType === MonitorType.IncomingRequest ||
      monitorType === MonitorType.IncomingEmail
    ) {
      return false;
    }

    /*
     * A Server monitor's Is Online is written only when its agent reports,
     * so its series holds no failed check to count: a server that stops
     * reporting writes nothing. Its offline criteria waits on the time since
     * the last report instead (ServerMonitorCriteria).
     */
    if (monitorType === MonitorType.Server && checkOn === CheckOn.IsOnline) {
      return false;
    }

    if (monitorType) {
      return CriteriaFilterUtil.isEvaluateOverTimeFilter(checkOn, monitorType);
    }

    return (
      CriteriaFilterUtil.isEvaluateOverTimeFilter(checkOn) ||
      CriteriaFilterUtil.keepsMatchHistory(checkOn)
    );
  }

  /*
   * Whether this filter counts its window's checks: it is evaluated over a
   * window of some minutes, its type is a count (isCountedWindowType), and
   * its check can be counted on the monitor (canCountChecks).
   */
  public static isCountedOverChecks(
    criteriaFilter: CriteriaFilter | undefined,
    monitorType?: MonitorType | undefined,
  ): boolean {
    if (
      !criteriaFilter?.evaluateOverTime ||
      CriteriaFilterUtil.getEvaluateOverTimeMinutes(criteriaFilter) <= 0
    ) {
      return false;
    }

    return CriteriaFilterUtil.isCountedWindowType(
      CriteriaFilterUtil.getEffectiveEvaluateOverTimeType(
        criteriaFilter,
        monitorType,
      ),
    );
  }

  /*
   * Whether this filter compares this check with the previous one (#10821):
   * it is evaluated over a window of some minutes - how long ago the
   * previous check may be - its type is Previous Check, and its check keeps
   * a record of its checks on the monitor to read the previous one from
   * (canCountChecks).
   */
  public static isComparedWithPreviousCheck(
    criteriaFilter: CriteriaFilter | undefined,
    monitorType?: MonitorType | undefined,
  ): boolean {
    if (
      !criteriaFilter?.evaluateOverTime ||
      CriteriaFilterUtil.getEvaluateOverTimeMinutes(criteriaFilter) <= 0
    ) {
      return false;
    }

    return (
      CriteriaFilterUtil.getEffectiveEvaluateOverTimeType(
        criteriaFilter,
        monitorType,
      ) === EvaluateOverTimeType.PreviousCheck
    );
  }

  /*
   * Whether a comparison with the previous check compares a measured value -
   * by a change, in the direction of the filter's comparison - rather than
   * asking whether a yes or no check started to meet its condition
   * (isJudgedCheckByCheck). A body, header or expression judged from its
   * match history, and a true/false series, are yes or no checks.
   */
  public static comparesValueWithPreviousCheck(
    criteriaFilter: CriteriaFilter | undefined,
    monitorType?: MonitorType | undefined,
  ): boolean {
    return (
      CriteriaFilterUtil.isComparedWithPreviousCheck(
        criteriaFilter,
        monitorType,
      ) &&
      !CriteriaFilterUtil.isJudgedCheckByCheck(
        criteriaFilter?.checkOn,
        monitorType,
      )
    );
  }

  /*
   * How far from the previous check a measured value must be: its own, or
   * an amount of 0 - any rise past the previous value for Greater Than, any
   * fall for Less Than.
   */
  public static getPreviousCheckChange(
    criteriaFilter: CriteriaFilter | undefined,
  ): { type: PreviousCheckChangeType; value: number } {
    const type: PreviousCheckChangeType | undefined =
      criteriaFilter?.evaluateOverTimeOptions?.changeType;
    const value: number = Number(
      criteriaFilter?.evaluateOverTimeOptions?.changeValue,
    );

    return {
      type:
        type === PreviousCheckChangeType.Percentage
          ? PreviousCheckChangeType.Percentage
          : DEFAULT_PREVIOUS_CHECK_CHANGE_TYPE,
      value: Number.isFinite(value) && value >= 0 ? value : 0,
    };
  }

  /*
   * Whether a comparison of a measured value with the previous check takes
   * a change: Greater Than, Less Than and their "Or Equal To"s, which say
   * above or below the previous value. Equal To and Not Equal To compare
   * with the previous value itself: unchanged, or changed.
   */
  public static isPreviousCheckChangeComparison(
    filterType: FilterType | undefined,
  ): boolean {
    return (
      filterType === FilterType.GreaterThan ||
      filterType === FilterType.GreaterThanOrEqualTo ||
      filterType === FilterType.LessThan ||
      filterType === FilterType.LessThanOrEqualTo
    );
  }

  /*
   * The threshold this check's value is compared with, made from the
   * previous check's (#10821), and the comparison it is read with: the
   * filter's own, so every check compares as it always has and needs no
   * comparison of its own. The previous value plus the change for Greater
   * Than (Or Equal To), minus it for Less Than (Or Equal To), the previous
   * value itself for Equal To and Not Equal To.
   *
   * A share is of the previous value's size, so "50% above" a reading below
   * zero (an optic's dBm) is still above it. Any rise from 0 is an endless
   * share of it, and no rise none: from a previous value of 0, "at least 50%
   * above" needs a rise, so Greater Than Or Equal To reads as Greater Than
   * (and "at least 50% below" as Less Than).
   *
   * Null for a comparison that reads no number.
   */
  public static getPreviousCheckComparison(data: {
    previousValue: number;
    filterType: FilterType | undefined;
    change: { type: PreviousCheckChangeType; value: number };
  }): { filterType: FilterType; threshold: number } | null {
    const previousValue: number = data.previousValue;

    if (!Number.isFinite(previousValue) || !data.filterType) {
      return null;
    }

    if (
      data.filterType === FilterType.EqualTo ||
      data.filterType === FilterType.NotEqualTo
    ) {
      return { filterType: data.filterType, threshold: previousValue };
    }

    if (!CriteriaFilterUtil.isPreviousCheckChangeComparison(data.filterType)) {
      return null;
    }

    const isShare: boolean =
      data.change.type === PreviousCheckChangeType.Percentage;
    const changeValue: number =
      Number.isFinite(data.change.value) && data.change.value > 0
        ? data.change.value
        : 0;
    const amount: number = isShare
      ? (Math.abs(previousValue) * changeValue) / 100
      : changeValue;

    const isAbove: boolean =
      data.filterType === FilterType.GreaterThan ||
      data.filterType === FilterType.GreaterThanOrEqualTo;

    let filterType: FilterType = data.filterType;

    if (isShare && changeValue > 0 && previousValue === 0) {
      filterType = isAbove ? FilterType.GreaterThan : FilterType.LessThan;
    }

    return {
      filterType: filterType,
      threshold: isAbove ? previousValue + amount : previousValue - amount,
    };
  }

  // The percentile a Percentile window reads: its own, or 95.
  public static getPercentile(
    criteriaFilter: CriteriaFilter | undefined,
  ): number {
    const percentile: number = Number(
      criteriaFilter?.evaluateOverTimeOptions?.percentile,
    );

    return Number.isFinite(percentile) && percentile > 0 && percentile < 100
      ? percentile
      : DEFAULT_EVALUATE_OVER_TIME_PERCENTILE;
  }

  /*
   * How a counted window's number is compared, and with what: its own, or
   * "Greater Than 0" - at least one check matched, changed or failed.
   */
  public static getCountComparison(
    criteriaFilter: CriteriaFilter | undefined,
  ): { filterType: FilterType; value: number } {
    const filterType: FilterType | undefined =
      criteriaFilter?.evaluateOverTimeOptions?.countFilterType;
    const value: number = Number(
      criteriaFilter?.evaluateOverTimeOptions?.countValue,
    );

    return {
      filterType:
        filterType && CriteriaFilterUtil.isCountComparison(filterType)
          ? filterType
          : FilterType.GreaterThan,
      value: Number.isFinite(value) ? value : 0,
    };
  }

  // The comparisons a count, a share or a number of changes is read with.
  public static readonly COUNT_COMPARISONS: ReadonlyArray<FilterType> = [
    FilterType.GreaterThan,
    FilterType.GreaterThanOrEqualTo,
    FilterType.LessThan,
    FilterType.LessThanOrEqualTo,
    FilterType.EqualTo,
    FilterType.NotEqualTo,
  ];

  public static isCountComparison(filterType: FilterType | undefined): boolean {
    return Boolean(
      filterType && CriteriaFilterUtil.COUNT_COMPARISONS.includes(filterType),
    );
  }

  public static getEvaluateOverTimeTypeByCriteriaFilter(
    criteriaFilter: CriteriaFilter | undefined,
    monitorType?: MonitorType | undefined,
  ): Array<EvaluateOverTimeType> {
    if (!criteriaFilter) {
      return [];
    }

    /*
     * A DNS answer is a set of records (#10905): no average, count or share
     * of one means anything, and what it can be asked is whether it is the
     * same as the previous check's.
     */
    if (
      CriteriaFilterUtil.isComparedOnlyWithPreviousCheck(criteriaFilter.checkOn)
    ) {
      return [EvaluateOverTimeType.PreviousCheck];
    }

    /*
     * Counting the window's checks, where they can be counted (#10355), and
     * comparing a check with the one before it, read from the same record
     * of the checks (#10821).
     */
    const counts: Array<EvaluateOverTimeType> =
      CriteriaFilterUtil.canCountChecks(criteriaFilter.checkOn, monitorType)
        ? [
            EvaluateOverTimeType.Count,
            EvaluateOverTimeType.Percentage,
            EvaluateOverTimeType.StatusChanges,
            EvaluateOverTimeType.PreviousCheck,
          ]
        : [];

    if (
      CriteriaFilterUtil.isJudgedCheckByCheck(
        criteriaFilter.checkOn,
        monitorType,
      )
    ) {
      return [
        EvaluateOverTimeType.AllValues,
        EvaluateOverTimeType.AnyValue,
        ...counts,
      ];
    }

    return [
      EvaluateOverTimeType.Average,
      EvaluateOverTimeType.Sum,
      EvaluateOverTimeType.MaximumValue,
      EvaluateOverTimeType.MunimumValue,
      EvaluateOverTimeType.Percentile,
      EvaluateOverTimeType.AllValues,
      EvaluateOverTimeType.AnyValue,
      ...counts,
    ];
  }

  /*
   * The aggregations a metric criteria reduces its series' data points with
   * (MetricMonitorOptions.metricAggregationType). Not the window types that
   * count checks or read a percentile: a metric query's own aggregation
   * reads percentiles, and a metric monitor's window is its query's.
   */
  public static getMetricAggregationTypes(): Array<EvaluateOverTimeType> {
    return [
      EvaluateOverTimeType.Average,
      EvaluateOverTimeType.Sum,
      EvaluateOverTimeType.MaximumValue,
      EvaluateOverTimeType.MunimumValue,
      EvaluateOverTimeType.AllValues,
      EvaluateOverTimeType.AnyValue,
    ];
  }

  public static getInverseFilterType(filterType: FilterType): FilterType {
    switch (filterType) {
      case FilterType.GreaterThan:
        return FilterType.LessThanOrEqualTo;
      case FilterType.LessThan:
        return FilterType.GreaterThanOrEqualTo;
      case FilterType.GreaterThanOrEqualTo:
        return FilterType.LessThan;
      case FilterType.LessThanOrEqualTo:
        return FilterType.GreaterThan;
      case FilterType.EqualTo:
        return FilterType.NotEqualTo;
      case FilterType.NotEqualTo:
        return FilterType.EqualTo;
      default:
        return filterType;
    }
  }

  /*
   * The checks of a network device's ping on its own (issue #11071): judged
   * on every poll, a ping-only one included, and on none from a probe that
   * ran no ping. One list, read by the form and the evaluator alike.
   */
  public static isIcmpCheckOn(checkOn: CheckOn | undefined): boolean {
    return (
      checkOn === CheckOn.IcmpIsReachable ||
      checkOn === CheckOn.IcmpResponseTime ||
      checkOn === CheckOn.IcmpPacketLossPercent
    );
  }

  // The transceiver CheckOns.
  public static isTransceiverCheckOn(checkOn: CheckOn | undefined): boolean {
    return (
      checkOn === CheckOn.SnmpTransceiverNotDetected ||
      checkOn === CheckOn.SnmpTransceiverPastAlarmThreshold ||
      checkOn === CheckOn.SnmpTransceiverPastWarningThreshold ||
      checkOn === CheckOn.SnmpTransceiverReading ||
      checkOn === CheckOn.SnmpTransceiverRxPowerDrop
    );
  }

  /*
   * The CheckOns scoped by snmpMonitorOptions.interfaceName - a name, an
   * alias, empty for every interface as one alert, or "*" for one alert per
   * interface. One list, read by the criteria form and the evaluator alike.
   */
  public static isInterfaceScopedCheckOn(
    checkOn: CheckOn | undefined,
  ): boolean {
    return (
      checkOn === CheckOn.SnmpInterfaceIsDown ||
      checkOn === CheckOn.SnmpInterfaceUtilizationPercent ||
      checkOn === CheckOn.SnmpInterfaceErrorsPerSecond ||
      checkOn === CheckOn.SnmpFibreChannelCounterPerSecond ||
      CriteriaFilterUtil.isTransceiverCheckOn(checkOn)
    );
  }

  /**
   * Whether the criteria form offers "Evaluate this criteria over a period
   * of time" for this check.
   *
   * Every check with a recorded series is offered it, whatever the monitor.
   * The checks judged from their match history (hasMatchHistory) are
   * offered it only when the monitor type is known and keeps that history,
   * so a caller that does not pass one sees the series-backed list alone.
   */
  public static isEvaluateOverTimeFilter(
    checkOn: CheckOn,
    monitorType?: MonitorType | undefined,
  ): boolean {
    if (
      CriteriaFilterUtil.hasMatchHistory({
        checkOn: checkOn,
        monitorType: monitorType,
      })
    ) {
      return true;
    }

    return (
      checkOn === CheckOn.ResponseStatusCode ||
      checkOn === CheckOn.ResponseTime ||
      checkOn === CheckOn.PacketLossPercent ||
      checkOn === CheckOn.Jitter ||
      checkOn === CheckOn.PortDnsLookupTime ||
      checkOn === CheckOn.PortTcpConnectTime ||
      checkOn === CheckOn.DiskUsagePercent ||
      checkOn === CheckOn.CPUUsagePercent ||
      checkOn === CheckOn.MemoryUsagePercent ||
      checkOn === CheckOn.LoadAverage1Min ||
      checkOn === CheckOn.LoadAverage5Min ||
      checkOn === CheckOn.LoadAverage15Min ||
      checkOn === CheckOn.SwapUsagePercent ||
      checkOn === CheckOn.CPUIoWaitPercent ||
      checkOn === CheckOn.IsOnline ||
      checkOn === CheckOn.SnmpResponseTime ||
      checkOn === CheckOn.SnmpIsOnline ||
      /*
       * Every poll pings, so a window is the hold-down a fleet needs:
       * "unreachable by ping for 5 minutes" rides out one lost burst of
       * echoes (issue #11071).
       */
      checkOn === CheckOn.IcmpIsReachable ||
      checkOn === CheckOn.IcmpResponseTime ||
      checkOn === CheckOn.IcmpPacketLossPercent ||
      checkOn === CheckOn.DnsResponseTime ||
      checkOn === CheckOn.DnsIsOnline ||
      checkOn === CheckOn.ExternalStatusPageResponseTime ||
      checkOn === CheckOn.ExternalStatusPageIsOnline ||
      /*
       * Each NTP check is one sample, and a clock that is off for one check
       * is often a slow path rather than a bad server: an offset averaged
       * over five minutes is the steadier alert.
       */
      checkOn === CheckOn.NtpIsOnline ||
      checkOn === CheckOn.NtpIsSynchronized ||
      checkOn === CheckOn.NtpStratum ||
      checkOn === CheckOn.NtpClockOffset ||
      checkOn === CheckOn.NtpResponseTime ||
      checkOn === CheckOn.NtpRootDispersion ||
      /*
       * Over time is the most useful shape for database thresholds: a single
       * sample of "connections above 90%" is a spike, five minutes of it is
       * an incident.
       */
      checkOn === CheckOn.DatabaseIsOnline ||
      checkOn === CheckOn.DatabaseMetric ||
      /*
       * Recorded every minute, so a window is the hold-down: "a probe has
       * been disconnected for 5 minutes" rides out a slow restart that the
       * three-minute connection cutoff alone would call an outage.
       */
      checkOn === CheckOn.ConnectedProbes ||
      checkOn === CheckOn.DisconnectedProbes ||
      checkOn === CheckOn.ProbesBehind ||
      /*
       * Written each check since #10905, so a certificate's days left can be
       * compared with the previous check: down by more than one is a
       * certificate replaced by one that expires sooner, up is a renewal.
       */
      checkOn === CheckOn.ExpiresInDays ||
      // Its answer's fingerprint, compared with the previous check alone.
      CriteriaFilterUtil.isComparedOnlyWithPreviousCheck(checkOn)
    );
  }

  /*
   * Whether a check's window can only compare it with the previous check: a
   * DNS answer (#10905), which each check that gets one writes as a
   * fingerprint of its records (DnsAnswer). It is the same as the previous
   * answer or not, so Equal To and Not Equal To are its comparisons
   * (getPreviousCheckFilterTypes), and nothing else of a window applies.
   */
  public static isComparedOnlyWithPreviousCheck(
    checkOn: CheckOn | undefined,
  ): boolean {
    return checkOn === CheckOn.DnsRecordValue;
  }

  /*
   * The conditions a filter compared with the previous check can take, when
   * fewer than its own: Equal To and Not Equal To for a DNS answer, the same
   * as the previous one or different from it. Null when every condition the
   * check takes applies.
   */
  public static getPreviousCheckFilterTypes(
    checkOn: CheckOn | undefined,
  ): Array<FilterType> | null {
    return CriteriaFilterUtil.isComparedOnlyWithPreviousCheck(checkOn)
      ? [FilterType.NotEqualTo, FilterType.EqualTo]
      : null;
  }
}
