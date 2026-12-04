import Hostname from "../API/Hostname";
import URL from "../API/URL";
import Dictionary from "../Dictionary";
import IP from "../IP/IP";
import { JSONObject } from "../JSON";
import CustomCodeMonitorResponse from "../Monitor/CustomCodeMonitor/CustomCodeMonitorResponse";
import SslMonitorResponse from "../Monitor/SSLMonitor/SslMonitorResponse";
import SyntheticMonitorResponse from "../Monitor/SyntheticMonitors/SyntheticMonitorResponse";
import SnmpMonitorResponse from "../Monitor/SnmpMonitor/SnmpMonitorResponse";
import SnmpTrap from "../Monitor/SnmpMonitor/SnmpTrap";
import DnsMonitorResponse from "../Monitor/DnsMonitor/DnsMonitorResponse";
import PingMonitorResponse from "../Monitor/PingMonitor/PingMonitorResponse";
import DomainMonitorResponse from "../Monitor/DomainMonitor/DomainMonitorResponse";
import DnssecMonitorResponse from "../Monitor/DnssecMonitor/DnssecMonitorResponse";
import NtpMonitorResponse from "../Monitor/NtpMonitor/NtpMonitorResponse";
import SqlMonitorResponse from "../Monitor/SqlMonitor/SqlMonitorResponse";
import DatabaseMonitorResponse from "../Monitor/DatabaseMonitor/DatabaseMonitorResponse";
import ExternalStatusPageMonitorResponse from "../Monitor/ExternalStatusPageMonitor/ExternalStatusPageMonitorResponse";
import HttpPhaseTimings from "../Monitor/HttpPhaseTimings";
import MonitorEvaluationSummary from "../Monitor/MonitorEvaluationSummary";
import NetworkPathTrace from "../Monitor/NetworkMonitor/NetworkPathTrace";
import PortMonitorTimings from "../Monitor/PortMonitor/PortMonitorTimings";
import ObjectID from "../ObjectID";
import Port from "../Port";
import PingFallback from "./PingFallback";
import ProbeAttempt from "./ProbeAttempt";
import RequestFailedDetails from "./RequestFailedDetails";

export default interface ProbeMonitorResponse {
  projectId: ObjectID;
  isOnline?: boolean | undefined;
  monitorDestination?: URL | IP | Hostname | undefined;
  monitorDestinationPort?: Port | undefined;
  responseTimeInMs?: number | undefined;
  responseCode?: number | undefined;
  responseHeaders?: Dictionary<string> | undefined;
  responseBody?: string | JSONObject | undefined;
  monitorStepId: ObjectID;
  monitorId: ObjectID;
  probeId: ObjectID;
  failureCause: string;
  requestFailedDetails?: RequestFailedDetails | undefined;
  sslResponse?: SslMonitorResponse | undefined;
  syntheticMonitorResponse?: Array<SyntheticMonitorResponse> | undefined;
  customCodeMonitorResponse?: CustomCodeMonitorResponse | undefined;
  /*
   * For Network Device monitors this is the REAL walk when one ran (success
   * or failure) and undefined when the poll ran no walk - a device with no
   * usable SNMP credentials is only pinged. It is never synthesized from the
   * ping: walk-dependent criteria treat undefined as "not evaluated", and
   * `isOnline` above carries device reachability (ping OR walk) on its own.
   * `responseTimeInMs` is the walk's time only; ping RTT and packet loss
   * travel in `pingResponse`.
   */
  snmpResponse?: SnmpMonitorResponse | undefined;
  /*
   * Present ONLY on event-driven responses generated when a probe's trap
   * receiver forwards an SNMP trap matching this monitor. Trap responses
   * carry no check data: they are evaluated exclusively against
   * trap-received criteria and never change monitor state on their own.
   */
  snmpTrapResponse?: SnmpTrap | undefined;
  pingResponse?: PingMonitorResponse | undefined;
  /*
   * Traceroute + DNS lookup captured by the probe when a Ping/IP/Port check
   * fails — path evidence from the moment of failure.
   */
  networkPathTrace?: NetworkPathTrace | undefined;
  /*
   * DNS / TCP / TLS / TTFB / download phase breakdown for Website and API
   * checks. Absent when the request went through a proxy.
   */
  httpTimings?: HttpPhaseTimings | undefined;
  /*
   * DNS / TCP / total connection timing for Port checks. DNS is absent for
   * IP literals. Also present when Ping/IP checks use the Port fallback.
   */
  portTimings?: PortMonitorTimings | undefined;
  /*
   * Set on a Ping or IP check made with a TCP connection to port 80
   * because the probe cannot send ICMP pings, saying why (#12955).
   * Absent when the check was a ping.
   */
  pingFallback?: PingFallback | undefined;
  dnsResponse?: DnsMonitorResponse | undefined;
  domainResponse?: DomainMonitorResponse | undefined;
  dnssecResponse?: DnssecMonitorResponse | undefined;
  /*
   * NTP monitor payload: whether the time server answered, its stratum,
   * leap indicator and reference, and its clock offset from the probe.
   */
  ntpResponse?: NtpMonitorResponse | undefined;
  sqlQueryMonitorResponse?: SqlMonitorResponse | undefined;
  /*
   * Database Health monitor payload: normalized metric values plus the
   * groups that could not be collected. Partial collection is normal here -
   * see DatabaseMonitorResponse for why it never implies an outage.
   */
  databaseMonitorResponse?: DatabaseMonitorResponse | undefined;
  externalStatusPageResponse?: ExternalStatusPageMonitorResponse | undefined;
  monitoredAt: Date;
  isTimeout?: boolean | undefined;
  // When a worker took the report off the queue to evaluate it.
  ingestedAt?: Date | undefined;
  /*
   * When OneUptime's ingest API received the report - of a check, an SNMP
   * trap, a network device's poll - before the queue it waited in: a page
   * its evaluation starts is timed from then (OnCallPageTiming). Set by
   * OneUptime, never by the probe, whose own clock (monitoredAt) can be
   * off.
   */
  dataReceivedAt?: Date | undefined;
  evaluationSummary?: MonitorEvaluationSummary | undefined;
  probeAttempts?: Array<ProbeAttempt> | undefined;
  totalAttempts?: number | undefined;
}
