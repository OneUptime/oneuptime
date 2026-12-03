import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import AuditLogAction from "../../../../Types/AuditLog/AuditLogAction";
import Includes from "../../../../Types/BaseDatabase/Includes";
import ObjectID from "../../../../Types/ObjectID";
import { SpanKind } from "../../../../Models/AnalyticsModels/Span";
import {
  EPHEMERAL_PORT_START,
  SWEEP_IGNORED_PORTS,
} from "../../../../Utils/SecurityEvent/TelemetryScan/FlowSignals";
import { AUDIT_SECURITY_RESOURCE_TYPES } from "../../../../Utils/SecurityEvent/TelemetryScan/AuditLogSignals";
import {
  PROMPT_INJECTION_PHRASES,
  TRACE_SCAN_ATTRIBUTES_READ,
  TRACE_SCAN_ATTRIBUTE_KEYS,
  TRACE_SCAN_URL_ATTRIBUTES,
  getTraceScanSecretFileWords,
  getTraceScanSensitiveFileWords,
  getTraceScanUrlMarkers,
} from "../../../../Utils/SecurityEvent/TelemetryScan/TraceSignals";
import { getClickhouseDatabaseName } from "../../AnalyticsDatabase/ClusterConfig";
import { getQuerySettings } from "../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement, keptOutList } from "../../AnalyticsDatabase/Statement";
import {
  ArrivalPlace,
  appendAfterArrivalPlace,
  appendArrivalOrder,
} from "../ArrivalPaging";

/*
 * THE READS OF "YOUR ONEUPTIME DATA", as statements.
 *
 * Every one is one project's (projectId is the first condition), bounded in
 * time twice - by when the data ARRIVED, the window the scan reads, and by
 * when it HAPPENED, which the tables are sorted and partitioned by - and
 * bounded in rows. Only rows that may hold a finding leave the database:
 * the trace and audit reads filter before they page, and the flow and
 * session reads return one summed row per address, pair or user.
 *
 * Built here, apart from the scans, so a test can read each statement
 * without a database (TelemetryScanStatements.test.ts).
 */

// The longest one telemetry read may run.
export const TELEMETRY_SCAN_QUERY_TIME_LIMIT_IN_SECONDS: number = 60;

export interface TelemetryScanWindow {
  projectId: ObjectID;
  // Arrived after this...
  arrivedAfter: Date;
  // ...and at or before this.
  arrivedUntil: Date;
  // Happened at or after this: what the table's sort key prunes on.
  happenedAfter: Date;
}

/*
 * One page of a paged read: its rows after `after`, the last row of the
 * page before, in the read's order (#12358) - never at an offset into the
 * window, which made ClickHouse read and sort the window up to it again.
 * `offset` only goes on from where a scan from before then stopped, which
 * kept a count of rows and not the last of them.
 */
export interface TelemetryScanPage {
  limit: number;
  after?: ArrivalPlace | null | undefined;
  offset?: number | undefined;
}

// The columns after createdAt the trace read reads a window in: a span's ids.
export const TRACE_SCAN_ORDER_COLUMNS: ReadonlyArray<string> = [
  "traceId",
  "spanId",
];

// The columns after createdAt the audit read reads a window in: a record's id.
export const AUDIT_SCAN_ORDER_COLUMNS: ReadonlyArray<string> = ["_id"];

function tableOf(tableName: AnalyticsTableName): string {
  return `${getClickhouseDatabaseName()}.${tableName}`;
}

// " AND" the rows after the page before's last, when the page has one.
function pageAfter(
  statement: Statement,
  page: TelemetryScanPage,
  columns: ReadonlyArray<string>,
): void {
  if (page.after) {
    appendAfterArrivalPlace(statement, { columns, after: page.after });
  }
}

// The page's order and size, and an offset only where a scan from before #12358 left one.
function pageOrderAndLimit(
  statement: Statement,
  page: TelemetryScanPage,
  columns: ReadonlyArray<string>,
): void {
  appendArrivalOrder(statement, columns);
  statement.append(
    SQL` LIMIT ${{
      type: TableColumnType.Number,
      value: Math.max(1, Math.trunc(page.limit)),
    }}`,
  );

  const offset: number = Math.max(0, Math.trunc(page.offset || 0));

  if (offset > 0) {
    statement.append(
      SQL` OFFSET ${{
        type: TableColumnType.Number,
        value: offset,
      }}`,
    );
  }
}

function settings(): string {
  return getQuerySettings({
    maxExecutionTimeInSeconds: TELEMETRY_SCAN_QUERY_TIME_LIMIT_IN_SECONDS,
    timeoutOverflowMode: "throw",
  });
}

// Every attribute of a span's URL, as one text the prefilter reads.
function spanUrlText(statement: Statement): void {
  statement.append("concat(");

  TRACE_SCAN_URL_ATTRIBUTES.forEach((key: string, index: number): void => {
    if (index > 0) {
      statement.append(", ' ', ");
    }

    statement.append(
      SQL`attributes[${{ type: TableColumnType.Text, value: key }}]`,
    );
  });

  statement.append(")");
}

/*
 * Whether a span's answer's status starts with a digit, by any of its
 * status attributes: '4' a refusal or not found, '2' an answer (#10912).
 */
function spanStatusStartsWith(statement: Statement, digit: "2" | "4"): void {
  statement.append("(");

  TRACE_SCAN_ATTRIBUTE_KEYS.statusCode.forEach(
    (key: string, index: number): void => {
      if (index > 0) {
        statement.append(" OR ");
      }

      // The digit is this file's own, so it is appended as text.
      statement.append(
        SQL`startsWith(attributes[${{ type: TableColumnType.Text, value: key }}], `,
      );
      statement.append(`'${digit}')`);
    },
  );

  statement.append(")");
}

// Whether a span's answer was a 4xx: refused or not found, by any of its status attributes.
function spanRefusedStatus(statement: Statement): void {
  spanStatusStartsWith(statement, "4");
}

// Whether a span's answer was a 2xx: what the app sent is read for a file that holds secrets (#10912).
function spanServedStatus(statement: Statement): void {
  spanStatusStartsWith(statement, "2");
}

/*
 * The spans the trace scan reads for an attack, as a condition: a server
 * span whose URL holds an attack string or a cloud metadata address, one
 * whose URL holds a sensitive path's words and that was answered with a
 * 4xx (#10745), one whose URL holds the words of a file that holds secrets
 * and that was answered with a 2xx (#10912), or an LLM span whose prompt
 * holds a prompt-injection phrase. The scan's page reads by it, and so does the count of what a drop
 * filter would take from Security Events (Telemetry/DropFilterRecordCount,
 * #10436).
 */
export function appendTraceScanCandidateCondition(statement: Statement): void {
  statement.append(
    SQL`((kind = ${{
      type: TableColumnType.Text,
      value: SpanKind.Server,
    }} AND multiSearchAnyCaseInsensitive(`,
  );
  spanUrlText(statement);
  statement.append(
    SQL`, ${{
      type: TableColumnType.ArrayText,
      value: getTraceScanUrlMarkers(),
      keepOutOfPlan: true,
    }})) OR (kind = ${{
      type: TableColumnType.Text,
      value: SpanKind.Server,
    }} AND multiSearchAnyCaseInsensitive(`,
  );
  spanUrlText(statement);
  /*
   * Kept out of the query's plan, as the scan's other words are (#6419,
   * #10571): nothing ClickHouse writes down of the query or prints of its
   * plan ever names /.env or /wp-admin.
   */
  statement.append(
    SQL`, ${{
      type: TableColumnType.ArrayText,
      value: getTraceScanSensitiveFileWords(),
      keepOutOfPlan: true,
    }}) AND `,
  );
  spanRefusedStatus(statement);
  /*
   * A file that holds secrets the app answered with a 2xx (#10912): read
   * for what it sent - a WordPress site's own admin pages are none of
   * these words, so they still never leave ClickHouse.
   */
  statement.append(
    SQL`) OR (kind = ${{
      type: TableColumnType.Text,
      value: SpanKind.Server,
    }} AND multiSearchAnyCaseInsensitive(`,
  );
  spanUrlText(statement);
  statement.append(
    SQL`, ${{
      type: TableColumnType.ArrayText,
      value: getTraceScanSecretFileWords(),
      keepOutOfPlan: true,
    }}) AND `,
  );
  spanServedStatus(statement);
  statement.append(
    SQL`) OR (isLlmSpan = 1 AND multiSearchAnyCaseInsensitive(llmUserMessagePreview, ${{
      type: TableColumnType.ArrayText,
      value: [...PROMPT_INJECTION_PHRASES],
      keepOutOfPlan: true,
    }})))`,
  );
}

/*
 * A page of the spans that arrived in a window and may hold an attack
 * (appendTraceScanCandidateCondition). Read in a fixed order - by when
 * each arrived, then by its ids - so the same window pages the same way
 * again, and each page starts after the span the page before ended at
 * (TelemetryScanPage). The bounds on createdAt are what the table's index
 * of arrival seconds (idx_created_at) reads: the read covers the granules
 * of the page's own seconds, not the hour before the window.
 */
export function buildTraceCandidatesStatement(
  data: TelemetryScanWindow & TelemetryScanPage,
): Statement {
  const statement: Statement = SQL`SELECT traceId, spanId, parentSpanId, sessionId, name, kind, durationUnixNano, startTime, createdAt, primaryEntityId, primaryEntityType, isLlmSpan, llmUserMessagePreview, llmUserId, llmSystem, llmRequestModel, llmOperation, mapFilter((key, value) -> has(${{
    type: TableColumnType.ArrayText,
    value: [...TRACE_SCAN_ATTRIBUTES_READ],
  }}, key), attributes) AS attributes FROM `;
  statement.append(tableOf(AnalyticsTableName.Span));
  statement.append(
    SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND startTime >= ${{
      type: TableColumnType.Date,
      value: data.happenedAfter,
    }} AND createdAt > ${{
      type: TableColumnType.Date,
      value: data.arrivedAfter,
    }} AND createdAt <= ${{
      type: TableColumnType.Date,
      value: data.arrivedUntil,
    }}`,
  );
  pageAfter(statement, data, TRACE_SCAN_ORDER_COLUMNS);
  statement.append(" AND retentionDate >= now() AND ");
  appendTraceScanCandidateCondition(statement);
  pageOrderAndLimit(statement, data, TRACE_SCAN_ORDER_COLUMNS);
  statement.append(settings());

  return statement;
}

function flowWhere(statement: Statement, data: TelemetryScanWindow): void {
  statement.append(
    SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND flowStartAt >= ${{
      type: TableColumnType.Date,
      value: data.happenedAfter,
    }} AND ingestedAt > ${{
      type: TableColumnType.Date,
      value: data.arrivedAfter,
    }} AND ingestedAt <= ${{
      type: TableColumnType.Date,
      value: data.arrivedUntil,
    }}`,
  );
}

// The ports below this are services'; the ones above are clients' own.
const SERVICE_PORT_CONDITION: string = `dstPort > 0 AND dstPort < ${Math.trunc(
  EPHEMERAL_PORT_START,
)}`;

/*
 * The sources a window's scan and sweep reads mark as OneUptime's own
 * probes' (#10429): their addresses, so each row says whether it is from
 * one of them. A probe's rows are kept apart from everyone's in the same
 * read (#12245) - its polls never take the places of another source's
 * sweep in a read's rows - and are held to what the probe is set to do
 * (ProbeOwnTraffic). One parameter however many addresses there are.
 */
export interface FlowProbeSources {
  addresses: Array<string>;
}

// Whether a row's source is one of the probes' addresses: never, with none.
function appendIsProbeSource(
  statement: Statement,
  sources: FlowProbeSources | undefined,
): void {
  if (!sources || sources.addresses.length === 0) {
    statement.append("0");

    return;
  }

  statement.append("srcIp IN (");
  statement.append(
    SQL`${{
      type: TableColumnType.Text,
      value: new Includes(sources.addresses),
    }})`,
  );
}

// What a pair of a window's flows - a source and a destination - is, as its read names it.
export enum FlowPairSignal {
  // At least the threshold of the destination's service ports, from anyone.
  PortScan = "portScan",
  // The same, from one of OneUptime's own probes' addresses (#10429).
  ProbePortScan = "probePortScan",
  // At least the threshold of bytes, from any source.
  LargeTransfer = "largeTransfer",
}

/*
 * The window's pairs - a source and a destination - that are a port scan
 * or a large transfer, summed in one read of the window (#12245), where
 * each kind was a read of its own: a row for each kind a pair is, its
 * `signal` saying which, and the `limit` largest of each kind - scans by
 * service ports, everyone's and the probes' apart, and transfers by bytes.
 *
 * A port scan counts the service ports of the destination the source
 * reached. A pair's flows, bytes and packets, and the port and protocol
 * that carried the most of its bytes, are of all its traffic.
 */
export function buildFlowPairsStatement(
  data: TelemetryScanWindow & {
    minPorts: number;
    minBytes: number;
    limit: number;
    probes?: FlowProbeSources | undefined;
  },
): Statement {
  // The conditions and the kinds are this file's own constants, so they are appended as text.
  const statement: Statement = SQL`SELECT srcIp, dstIp, signal, ports, samplePorts, flows, bytes, packets, topPort, topProtocol, firstSeen, lastSeen, deviceId FROM (SELECT srcIp, dstIp, `;
  appendIsProbeSource(statement, data.probes);
  statement.append(
    ` AS isProbe, uniqExactIf(dstPort, ${SERVICE_PORT_CONDITION}) AS ports, groupUniqArrayIf(10)(dstPort, ${SERVICE_PORT_CONDITION}) AS samplePorts, `,
  );
  statement.append(
    "count() AS flows, sum(octets) AS bytes, sum(packets) AS packets, argMax(dstPort, octets) AS topPort, argMax(protocol, octets) AS topProtocol, min(flowStartAt) AS firstSeen, max(flowEndAt) AS lastSeen, any(toString(networkDeviceId)) AS deviceId, ",
  );
  statement.append(
    SQL`ports >= ${{
      type: TableColumnType.Number,
      value: Math.max(1, Math.trunc(data.minPorts)),
    }} AS isPortScan, bytes >= ${{
      type: TableColumnType.BigNumber,
      value: Math.max(1, Math.trunc(data.minBytes)),
    }} AS isLargeTransfer FROM `,
  );
  statement.append(tableOf(AnalyticsTableName.NetworkFlow));
  flowWhere(statement, data);
  statement.append(
    ` GROUP BY srcIp, dstIp HAVING isPortScan OR isLargeTransfer) ARRAY JOIN arrayConcat(if(isPortScan, [if(isProbe, '${FlowPairSignal.ProbePortScan}', '${FlowPairSignal.PortScan}')], []), if(isLargeTransfer, ['${FlowPairSignal.LargeTransfer}'], [])) AS signal ORDER BY signal ASC, if(signal = '${FlowPairSignal.LargeTransfer}', bytes, ports) DESC, srcIp ASC, dstIp ASC`,
  );
  statement.append(
    SQL` LIMIT ${{
      type: TableColumnType.Number,
      value: Math.max(1, Math.trunc(data.limit)),
    }} BY signal`,
  );
  statement.append(settings());

  return statement;
}

/*
 * The window's sweeps: a row per source and service port that reached at
 * least `minHosts` hosts on it - the ports clients reach many hosts on
 * every day left out - in one read of the window (#12245): the `limit`
 * widest of everyone's, and of the probes' (`isProbe`), apart.
 */
export function buildNetworkSweepsStatement(
  data: TelemetryScanWindow & {
    minHosts: number;
    limit: number;
    probes?: FlowProbeSources | undefined;
  },
): Statement {
  const ignoredPorts: string = SWEEP_IGNORED_PORTS.map((port: number) => {
    return String(Math.trunc(port));
  }).join(", ");

  const statement: Statement = SQL`SELECT srcIp, dstPort, `;
  appendIsProbeSource(statement, data.probes);
  statement.append(
    " AS isProbe, uniqExact(dstIp) AS hosts, groupUniqArray(10)(dstIp) AS sampleHosts, count() AS flows, sum(octets) AS bytes, sum(packets) AS packets, min(flowStartAt) AS firstSeen, max(flowEndAt) AS lastSeen, any(toString(networkDeviceId)) AS deviceId FROM ",
  );
  statement.append(tableOf(AnalyticsTableName.NetworkFlow));
  flowWhere(statement, data);
  statement.append(
    ` AND ${SERVICE_PORT_CONDITION} AND dstPort NOT IN (${ignoredPorts})`,
  );
  statement.append(
    SQL` GROUP BY srcIp, dstPort HAVING hosts >= ${{
      type: TableColumnType.Number,
      value: Math.max(1, Math.trunc(data.minHosts)),
    }} ORDER BY isProbe ASC, hosts DESC, srcIp ASC, dstPort ASC LIMIT ${{
      type: TableColumnType.Number,
      value: Math.max(1, Math.trunc(data.limit)),
    }} BY isProbe`,
  );
  statement.append(settings());

  return statement;
}

// A sweep from one of OneUptime's own probes' addresses: its source, and the port it swept.
export interface ProbeSweepKey {
  srcIp: string;
  dstPort: number;
}

// A port scan from one of them: its source, and the host it scanned.
export interface ProbeScanKey {
  srcIp: string;
  dstIp: string;
}

// How a sweep's rows of destinations name it: its source and port.
export function getProbeSweepKey(key: ProbeSweepKey): string {
  return `${key.srcIp} ${Math.trunc(key.dstPort)}`;
}

// How a port scan's rows of destinations name it: its source and host.
export function getProbeScanKey(key: ProbeScanKey): string {
  return `${key.srcIp} ${key.dstIp}`;
}

// What a row of probe destinations is of: a sweep's host, or a port scan's port.
export enum ProbeDestinationKind {
  Sweep = "sweep",
  Scan = "scan",
}

function uniqueTexts(values: Array<string>): Array<string> {
  return Array.from(new Set(values));
}

/*
 * The destinations of sweeps and port scans from OneUptime's own probes'
 * addresses, read again to hold each to what the probe is set to do
 * (ProbeOwnTraffic, #10429): many in one read (#12245), where each was a
 * read of the window of its own.
 *
 *   sweep  the hosts the source reached on the port, a row per host and
 *          protocol;
 *   scan   the service ports the source reached on the host, a row per
 *          port and protocol.
 *
 * Each row names the host as the collecting probe looked it up, and says
 * which it is of (`examined`, and its source and port, or source and
 * host). At most `limit` rows of each, in host or port order, so a read
 * cut at its limit stops at a whole host or port but the last. The
 * sources and hosts are kept out of ClickHouse's records (#11623), as sets
 * the bloom filters over srcIp and dstIp prune by. Null with nothing to
 * read.
 */
export function buildProbeDestinationsStatement(
  data: TelemetryScanWindow & {
    sweeps: Array<ProbeSweepKey>;
    scans: Array<ProbeScanKey>;
    limit: number;
  },
): Statement | null {
  const reads: Array<Statement> = [];

  if (data.sweeps.length > 0) {
    const read: Statement = SQL`(SELECT `;
    read.append(`'${ProbeDestinationKind.Sweep}'`);
    read.append(
      " AS examined, srcIp, dstPort, dstIp, protocol, any(dstName) AS dstName, count() AS flows FROM ",
    );
    read.append(tableOf(AnalyticsTableName.NetworkFlow));
    flowWhere(read, data);
    read.append(
      SQL` AND srcIp IN ${keptOutList(
        uniqueTexts(
          data.sweeps.map((key: ProbeSweepKey): string => {
            return key.srcIp;
          }),
        ),
      )} AND concat(srcIp, ' ', toString(dstPort)) IN ${keptOutList(
        uniqueTexts(data.sweeps.map(getProbeSweepKey)),
      )} GROUP BY srcIp, dstPort, dstIp, protocol ORDER BY srcIp ASC, dstPort ASC, dstIp ASC, protocol ASC LIMIT ${{
        type: TableColumnType.Number,
        value: Math.max(1, Math.trunc(data.limit)),
      }} BY srcIp, dstPort)`,
    );
    reads.push(read);
  }

  if (data.scans.length > 0) {
    const read: Statement = SQL`(SELECT `;
    read.append(`'${ProbeDestinationKind.Scan}'`);
    read.append(
      " AS examined, srcIp, dstPort, dstIp, protocol, any(dstName) AS dstName, count() AS flows FROM ",
    );
    read.append(tableOf(AnalyticsTableName.NetworkFlow));
    flowWhere(read, data);
    read.append(
      SQL` AND srcIp IN ${keptOutList(
        uniqueTexts(
          data.scans.map((key: ProbeScanKey): string => {
            return key.srcIp;
          }),
        ),
      )} AND dstIp IN ${keptOutList(
        uniqueTexts(
          data.scans.map((key: ProbeScanKey): string => {
            return key.dstIp;
          }),
        ),
      )} AND concat(srcIp, ' ', dstIp) IN ${keptOutList(
        uniqueTexts(data.scans.map(getProbeScanKey)),
      )}`,
    );
    read.append(` AND ${SERVICE_PORT_CONDITION}`);
    read.append(
      SQL` GROUP BY srcIp, dstIp, dstPort, protocol ORDER BY srcIp ASC, dstIp ASC, dstPort ASC, protocol ASC LIMIT ${{
        type: TableColumnType.Number,
        value: Math.max(1, Math.trunc(data.limit)),
      }} BY srcIp, dstIp)`,
    );
    reads.push(read);
  }

  if (reads.length === 0) {
    return null;
  }

  /*
   * In one order for both: a sweep's rows by host, then protocol, and a
   * scan's by port, then protocol, as each read cut them.
   */
  const statement: Statement = SQL`SELECT examined, srcIp, dstPort, dstIp, protocol, dstName, flows FROM (`;

  reads.forEach((read: Statement, index: number): void => {
    if (index > 0) {
      statement.append(" UNION ALL ");
    }

    statement.append(read);
  });

  statement.append(
    ") ORDER BY examined ASC, srcIp ASC, dstIp ASC, dstPort ASC, protocol ASC",
  );
  statement.append(settings());

  return statement;
}

// The addresses of a window, the busiest first: what threat intel is asked about.
export function buildFlowAddressesStatement(
  data: TelemetryScanWindow & { limit: number },
): Statement {
  const statement: Statement = SQL`SELECT address, count() AS flows FROM (SELECT arrayJoin([srcIp, dstIp]) AS address FROM `;
  statement.append(tableOf(AnalyticsTableName.NetworkFlow));
  flowWhere(statement, data);
  statement.append(
    SQL`) GROUP BY address ORDER BY flows DESC, address ASC LIMIT ${{
      type: TableColumnType.Number,
      value: Math.max(1, Math.trunc(data.limit)),
    }}`,
  );
  statement.append(settings());

  return statement;
}

// The window's traffic with the given addresses, one row per pair and port.
export function buildFlowsOfAddressesStatement(
  data: TelemetryScanWindow & { addresses: Array<string>; limit: number },
): Statement {
  const statement: Statement = SQL`SELECT srcIp, dstIp, dstPort AS topPort, protocol AS topProtocol, sum(octets) AS bytes, sum(packets) AS packets, count() AS flows, min(flowStartAt) AS firstSeen, max(flowEndAt) AS lastSeen, any(toString(networkDeviceId)) AS deviceId FROM `;
  statement.append(tableOf(AnalyticsTableName.NetworkFlow));
  flowWhere(statement, data);
  /*
   * The window's addresses of interest - a network's hosts and people -
   * kept out of ClickHouse's records (#11623): sets built from a subquery,
   * which the bloom filters over srcIp and dstIp prune by as by the list.
   */
  statement.append(
    SQL` AND (srcIp IN (${keptOutList(data.addresses)}) OR dstIp IN (${keptOutList(
      data.addresses,
    )})) GROUP BY srcIp, dstIp, dstPort, protocol ORDER BY bytes DESC, srcIp ASC, dstIp ASC LIMIT ${{
      type: TableColumnType.Number,
      value: Math.max(1, Math.trunc(data.limit)),
    }}`,
  );
  statement.append(settings());

  return statement;
}

/*
 * A page of the audit records that arrived in a window and are about
 * something security cares for (AUDIT_SECURITY_RESOURCE_TYPES), in a fixed
 * order, each page from the record after the page before's last
 * (TelemetryScanPage).
 */
export function buildAuditRecordsStatement(
  data: Omit<TelemetryScanWindow, "happenedAfter"> & TelemetryScanPage,
): Statement {
  const statement: Statement = SQL`SELECT _id, createdAt, resourceType, resourceId, resourceName, action, userId, userName, userEmail, userType, apiKeyId, apiKeyName, mcpClientName, workflowId, workflowName, workflowRunAs, workflowRunAsCustomRoleName, workflowRunAsGiverApiKeyId, workflowRunAsGiverName FROM `;
  statement.append(tableOf(AnalyticsTableName.AuditLog));
  statement.append(
    SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND createdAt > ${{
      type: TableColumnType.Date,
      value: data.arrivedAfter,
    }} AND createdAt <= ${{
      type: TableColumnType.Date,
      value: data.arrivedUntil,
    }}`,
  );
  pageAfter(statement, data, AUDIT_SCAN_ORDER_COLUMNS);
  statement.append(
    SQL` AND resourceType IN (${{
      type: TableColumnType.Text,
      value: new Includes([...AUDIT_SECURITY_RESOURCE_TYPES]),
    }}) AND retentionDate >= now()`,
  );
  pageOrderAndLimit(statement, data, AUDIT_SCAN_ORDER_COLUMNS);
  statement.append(settings());

  return statement;
}

/*
 * One row per actor that deleted at least `minDeletes` records in the
 * window. An actor is its kind and its id (#10430): a person (userId), a
 * project API key (apiKeyId), one of the project's workflows (workflowId)
 * or OneUptime itself (userType System, no id). Summed by userId and
 * apiKeyId alone, every workflow's deletes and OneUptime's own fell into
 * one group with no id, and two workflows deleting 15 records each read as
 * one actor deleting 30. A workflow is named as the latest of its entries
 * in the window name it, with what it ran as.
 */
export function buildMassDeleteStatement(
  data: Omit<TelemetryScanWindow, "happenedAfter"> & {
    minDeletes: number;
    limit: number;
  },
): Statement {
  const statement: Statement = SQL`SELECT ifNull(userType, '') AS actorUserType, toString(userId) AS actorUserId, any(userName) AS actorUserName, any(userEmail) AS actorUserEmail, toString(apiKeyId) AS actorApiKeyId, any(apiKeyName) AS actorApiKeyName, toString(workflowId) AS actorWorkflowId, argMax(ifNull(workflowName, ''), createdAt) AS actorWorkflowName, argMax(ifNull(workflowRunAs, ''), createdAt) AS actorWorkflowRunAs, argMax(ifNull(workflowRunAsCustomRoleName, ''), createdAt) AS actorWorkflowRunAsRole, argMax(ifNull(workflowRunAsGiverName, ''), createdAt) AS actorWorkflowRunAsGivenBy, argMax(ifNull(toString(workflowRunAsGiverApiKeyId), ''), createdAt) AS actorWorkflowRunAsGiverApiKeyId, count() AS deletes, groupUniqArray(5)(resourceType) AS sampleResourceTypes, min(createdAt) AS firstAt, max(createdAt) AS lastAt FROM `;
  statement.append(tableOf(AnalyticsTableName.AuditLog));
  statement.append(
    SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND createdAt > ${{
      type: TableColumnType.Date,
      value: data.arrivedAfter,
    }} AND createdAt <= ${{
      type: TableColumnType.Date,
      value: data.arrivedUntil,
    }} AND action = ${{
      type: TableColumnType.Text,
      value: AuditLogAction.Delete,
    }} AND retentionDate >= now() GROUP BY userType, userId, apiKeyId, workflowId HAVING deletes >= ${{
      type: TableColumnType.Number,
      value: Math.max(1, Math.trunc(data.minDeletes)),
    }} ORDER BY deletes DESC LIMIT ${{
      type: TableColumnType.Number,
      value: Math.max(1, Math.trunc(data.limit)),
    }}`,
  );
  statement.append(settings());

  return statement;
}

/*
 * The identified users with sessions from two or more countries that
 * started since `startedAfter`, one of which arrived in the window - each
 * with the sessions, newest version of each read (the table keeps every
 * version of a session; argMax by version is the latest).
 */
export function buildRumUserCountriesStatement(
  data: Omit<TelemetryScanWindow, "happenedAfter"> & {
    startedAfter: Date;
    sessionsPerUser: number;
    limit: number;
  },
): Statement {
  // An aggregate's own parameter is a literal: a number of this file's, as text.
  const statement: Statement = SQL`SELECT userKey, `;
  statement.append(
    `groupArray(${Math.max(2, Math.trunc(data.sessionsPerUser))})(tuple(sessionId, applicationId, country, sessionStart, browser, os)) AS sessions `,
  );
  statement.append(
    "FROM (SELECT sessionId, toString(rumApplicationId) AS applicationId, argMax(identifiedUserKey, version) AS userKey, argMax(countryCode, version) AS country, min(startTime) AS sessionStart, argMax(browserName, version) AS browser, argMax(osName, version) AS os, max(createdAt) AS arrivedAt FROM ",
  );
  statement.append(tableOf(AnalyticsTableName.RumSession));
  statement.append(
    SQL` WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND startTime >= ${{
      type: TableColumnType.Date,
      value: data.startedAfter,
    }} AND startTime <= ${{
      type: TableColumnType.Date,
      value: data.arrivedUntil,
    }} AND retentionDate >= now() GROUP BY rumApplicationId, sessionId) WHERE userKey != '' AND country != '' GROUP BY userKey HAVING uniqExact(country) >= 2 AND max(arrivedAt) > ${{
      type: TableColumnType.Date,
      value: data.arrivedAfter,
    }} ORDER BY max(arrivedAt) DESC LIMIT ${{
      type: TableColumnType.Number,
      value: Math.max(1, Math.trunc(data.limit)),
    }}`,
  );
  statement.append(settings());

  return statement;
}
