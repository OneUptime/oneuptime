import NetworkFlowService from "./NetworkFlowService";
import AnalyticsDatabaseService, {
  DbJSONResponse,
  Results,
} from "./AnalyticsDatabaseService";
import {
  SQL,
  Statement,
  keptOutList,
} from "../Utils/AnalyticsDatabase/Statement";
import { getQuerySettings } from "../Utils/AnalyticsDatabase/QuerySettingsHelper";
import TelemetryReadScopeUtil, {
  TelemetryServiceFilter,
} from "../Utils/Telemetry/TelemetryReadScope";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import AnalyticsTableName from "../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../Types/AnalyticsDatabase/TableColumnType";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import {
  NETWORK_TRAFFIC_FIND_LIMIT,
  NETWORK_TRAFFIC_SOURCES_LIMIT,
  NETWORK_TRAFFIC_SOURCES_LOOKBACK_MINUTES,
  NETWORK_TRAFFIC_TOP_LIMIT,
  NetworkTrafficAddressRow,
  NetworkTrafficApplicationRow,
  NetworkTrafficConversationRow,
  NetworkTrafficDeviceRow,
  NetworkTrafficFilters,
  NetworkTrafficInterfaceRow,
  NetworkTrafficSeriesPoint,
  NetworkTrafficSource,
  NetworkTrafficTotals,
} from "../../Types/NetFlow/NetworkTraffic";
import ObjectID from "../../Types/ObjectID";

/*
 * THE TRAFFIC PAGES' READS, straight from the NetworkFlow table.
 *
 * Every read is bounded the same three ways:
 *
 *   - by project and time: the WHERE starts with projectId and a flowStartAt
 *     range - the table's sort key - so ClickHouse reads only that project's
 *     parts of that window (31 days at most, the retention);
 *   - by who is asking: `devices` is the caller's read scope already narrowed
 *     to the page (TelemetryReadScopeUtil.toServiceFilter), applied on
 *     networkDeviceId, so nobody sees the flows of a device they cannot read;
 *   - by time and memory: each query carries max_execution_time with
 *     timeout_overflow_mode 'throw' (under the client's own timeout), and a
 *     memory ceiling. 'break' would answer a grouped read that ran out of
 *     time with an EMPTY result - an empty page that looks like "no traffic"
 *     when there was too much. A timeout is an error the page can explain.
 *
 * Every value from the request reaches SQL as a bound parameter; the only
 * text spliced in is this file's own.
 */

const TABLE_NAME: string = AnalyticsTableName.NetworkFlow;

// Under the ClickHouse client's own 58 s request timeout.
export const NETWORK_TRAFFIC_QUERY_TIMEOUT_SECONDS: number = 45;

const QUERY_SETTINGS: string = getQuerySettings({
  maxExecutionTimeInSeconds: NETWORK_TRAFFIC_QUERY_TIMEOUT_SECONDS,
  timeoutOverflowMode: "throw",
  boundScanMemory: true,
});

/*
 * The port that names a row's service, in SQL - the rule
 * NetworkFlowApplicationUtil.getServicePort follows: a side the probe folded
 * to 0 leaves the other; otherwise the lower port. 0 for protocols without
 * ports, whatever their port fields hold (NetFlow v5 puts ICMP's type and
 * code in the destination port).
 */
export const SERVICE_PORT_SQL: string =
  "if(protocol IN (6, 17, 33, 132), if(srcPort = 0, dstPort, if(dstPort = 0, srcPort, least(srcPort, dstPort))), 0)";

/*
 * Rows stored before the probe counted summed records read 0 here: one
 * record each.
 *
 * Every aggregate below is aliased to a name no column has: ClickHouse
 * reads a column name in an expression as an alias of the same name, so
 * `sum(octets) AS octets` beside `sumIf(octets, ..)` would nest one
 * aggregate in the other.
 */
const FLOW_COUNT_SQL: string = "greatest(flowCount, 1)";

export interface NetworkTrafficQuery {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
  /*
   * The devices the page may read - the read scope narrowed to the page's
   * device or site (toServiceFilter's serviceIds / excludedServiceIds).
   */
  devices: TelemetryServiceFilter;
  filters: NetworkTrafficFilters;
}

/*
 * The newest DNS name an address's flows carried in the window (issue
 * #5340), and when that flow started: the probe that received the flows
 * looked it up then (NetworkFlow srcName / dstName).
 */
export interface NetworkTrafficDnsName {
  name: string;
  // The flow's start, as the database writes it: later is newer.
  at: string;
}

// The most names "find an address" reads from the flows themselves.
export const NETWORK_TRAFFIC_FIND_NAMES_LIMIT: number = 50;

export interface NetworkTrafficAggregates {
  totals: NetworkTrafficTotals;
  maxSamplingRate: number;
  bucketSeconds: number;
  series: Array<NetworkTrafficSeriesPoint>;
  topSources: Array<NetworkTrafficAddressRow>;
  topDestinations: Array<NetworkTrafficAddressRow>;
  topConversations: Array<NetworkTrafficConversationRow>;
  topApplications: Array<NetworkTrafficApplicationRow>;
  topInterfaces: Array<NetworkTrafficInterfaceRow>;
  topDevices: Array<NetworkTrafficDeviceRow>;
  /*
   * The DNS names the listed addresses' flows carried, by address (the
   * newest of each). Not a part of any row: the summary hands them to
   * NetworkAddressNamesUtil with the inventory's names, and the page gets
   * one answer per address.
   */
  dnsNames: Map<string, NetworkTrafficDnsName>;
}

/*
 * The newer of two names of one address: the later flow's. A name read
 * twice (an address that sent and received) keeps the latest.
 */
export function keepNewestDnsName(
  names: Map<string, NetworkTrafficDnsName>,
  address: string,
  name: unknown,
  at: unknown,
): void {
  const text: string = typeof name === "string" ? name : "";
  const time: string = at === undefined || at === null ? "" : String(at);

  if (!address || !text) {
    return;
  }

  const known: NetworkTrafficDnsName | undefined = names.get(address);

  if (!known || time > known.at) {
    names.set(address, { name: text, at: time });
  }
}

export default class NetworkTrafficAggregationService {
  /*
   * Everything a Traffic page shows for a window, in parallel queries.
   * `includeInterfaces` on a device's page, `includeDevices` on a site's
   * and the network's.
   */
  @CaptureSpan()
  public static async getAggregates(data: {
    query: NetworkTrafficQuery;
    bucketSeconds: number;
    includeInterfaces: boolean;
    includeDevices: boolean;
  }): Promise<NetworkTrafficAggregates> {
    const query: NetworkTrafficQuery = data.query;

    const [
      totalsRows,
      seriesRows,
      sourceRows,
      destinationRows,
      conversationRows,
      applicationRows,
      interfaceRows,
      deviceRows,
    ]: Array<Array<JSONObject>> = await Promise.all([
      NetworkTrafficAggregationService.run(
        NetworkTrafficAggregationService.buildTotalsStatement(query),
      ),
      NetworkTrafficAggregationService.run(
        NetworkTrafficAggregationService.buildSeriesStatement(
          query,
          data.bucketSeconds,
        ),
      ),
      NetworkTrafficAggregationService.run(
        NetworkTrafficAggregationService.buildTopAddressStatement(
          query,
          "srcIp",
        ),
      ),
      NetworkTrafficAggregationService.run(
        NetworkTrafficAggregationService.buildTopAddressStatement(
          query,
          "dstIp",
        ),
      ),
      NetworkTrafficAggregationService.run(
        NetworkTrafficAggregationService.buildTopConversationsStatement(query),
      ),
      NetworkTrafficAggregationService.run(
        NetworkTrafficAggregationService.buildTopApplicationsStatement(query),
      ),
      data.includeInterfaces
        ? NetworkTrafficAggregationService.run(
            NetworkTrafficAggregationService.buildTopInterfacesStatement(query),
          )
        : Promise.resolve([]),
      data.includeDevices
        ? NetworkTrafficAggregationService.run(
            NetworkTrafficAggregationService.buildTopDevicesStatement(query),
          )
        : Promise.resolve([]),
    ]);

    const totals: JSONObject = totalsRows?.[0] || {};
    const hasInterfaceFilter: boolean =
      query.filters.interfaceIndex !== undefined;

    const dnsNames: Map<string, NetworkTrafficDnsName> = new Map();

    for (const row of [...(sourceRows || []), ...(destinationRows || [])]) {
      keepNewestDnsName(
        dnsNames,
        String(row["ip"] ?? ""),
        row["resolvedName"],
        row["resolvedAt"],
      );
    }

    for (const row of conversationRows || []) {
      keepNewestDnsName(
        dnsNames,
        String(row["sourceIp"] ?? ""),
        row["sourceName"],
        row["sourceNameAt"],
      );
      keepNewestDnsName(
        dnsNames,
        String(row["destinationIp"] ?? ""),
        row["destinationName"],
        row["destinationNameAt"],
      );
    }

    return {
      dnsNames: dnsNames,
      totals: {
        octets: toNumber(totals["totalOctets"]),
        packets: toNumber(totals["totalPackets"]),
        flows: toNumber(totals["totalFlows"]),
      },
      maxSamplingRate: Math.max(1, toNumber(totals["maxSamplingRate"])),
      bucketSeconds: data.bucketSeconds,
      series: (seriesRows || []).map(
        (row: JSONObject): NetworkTrafficSeriesPoint => {
          const point: NetworkTrafficSeriesPoint = {
            time: String(row["bucket"] ?? ""),
            octets: toNumber(row["bucketOctets"]),
          };

          if (hasInterfaceFilter) {
            point.inOctets = toNumber(row["inOctets"]);
            point.outOctets = toNumber(row["outOctets"]);
          }

          return point;
        },
      ),
      topSources: (sourceRows || []).map(toAddressRow),
      topDestinations: (destinationRows || []).map(toAddressRow),
      topConversations: (conversationRows || []).map(
        (row: JSONObject): NetworkTrafficConversationRow => {
          return {
            sourceIp: String(row["sourceIp"] ?? ""),
            destinationIp: String(row["destinationIp"] ?? ""),
            octets: toNumber(row["totalOctets"]),
            packets: toNumber(row["totalPackets"]),
          };
        },
      ),
      topApplications: (applicationRows || []).map(
        (row: JSONObject): NetworkTrafficApplicationRow => {
          return {
            protocolNumber: toNumber(row["protocolNumber"]),
            port: toNumber(row["servicePort"]),
            octets: toNumber(row["totalOctets"]),
            packets: toNumber(row["totalPackets"]),
          };
        },
      ),
      topInterfaces: (interfaceRows || []).map(
        (row: JSONObject): NetworkTrafficInterfaceRow => {
          return {
            interfaceIndex: toNumber(row["interfaceIndex"]),
            inOctets: toNumber(row["inOctets"]),
            outOctets: toNumber(row["outOctets"]),
          };
        },
      ),
      topDevices: (deviceRows || []).map(
        (row: JSONObject): NetworkTrafficDeviceRow => {
          return {
            networkDeviceId: String(row["networkDeviceId"] ?? ""),
            exporterIp: String(row["exporterAddress"] ?? ""),
            octets: toNumber(row["totalOctets"]),
            packets: toNumber(row["totalPackets"]),
          };
        },
      ),
    };
  }

  /*
   * Who has sent flows in the last NETWORK_TRAFFIC_SOURCES_LOOKBACK_MINUTES
   * (within the page's devices): one row per device and address it sent
   * from, newest first. The project's bucket rows are the exporters that are
   * no device yet.
   */
  @CaptureSpan()
  public static async getSources(data: {
    projectId: ObjectID;
    devices: TelemetryServiceFilter;
    now: Date;
  }): Promise<Array<NetworkTrafficSource>> {
    const rows: Array<JSONObject> = await NetworkTrafficAggregationService.run(
      NetworkTrafficAggregationService.buildSourcesStatement(data),
    );

    return rows.map((row: JSONObject): NetworkTrafficSource => {
      const probeId: string = String(row["latestProbeId"] ?? "");

      return {
        networkDeviceId: String(row["networkDeviceId"] ?? ""),
        exporterIp: String(row["exporterIp"] ?? ""),
        flowFormat: String(row["latestFormat"] ?? ""),
        samplingRate: Math.max(1, toNumber(row["maxSamplingRate"])),
        lastFlowAt: String(row["lastFlowAt"] ?? ""),
        flows: toNumber(row["totalFlows"]),
        octets: toNumber(row["totalOctets"]),
        ...(probeId ? { probeId: probeId } : {}),
      };
    });
  }

  // When the device's newest flow started, within retention; null for never.
  @CaptureSpan()
  public static async getLastFlowAt(data: {
    projectId: ObjectID;
    networkDeviceId: ObjectID;
  }): Promise<string | null> {
    const rows: Array<JSONObject> = await NetworkTrafficAggregationService.run(
      NetworkTrafficAggregationService.buildLastFlowStatement(data),
    );

    const value: unknown = rows[0]?.["flowStartAt"];

    return value ? String(value) : null;
  }

  // ---- Statements ------------------------------------------------------------

  /*
   * ` WHERE projectId = .. AND flowStartAt in [start, end) AND <devices>
   * AND <filters>` - the part every page read shares.
   */
  public static buildWhere(query: NetworkTrafficQuery): Statement {
    const statement: Statement = SQL`
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: query.projectId,
      }}
        AND flowStartAt >= ${{
          type: TableColumnType.DateTime64,
          value: query.startTime,
        }}
        AND flowStartAt < ${{
          type: TableColumnType.DateTime64,
          value: query.endTime,
        }}`;

    TelemetryReadScopeUtil.appendServiceFilter(
      statement,
      query.devices,
      "networkDeviceId",
    );

    NetworkTrafficAggregationService.appendFilters(statement, query.filters);

    return statement;
  }

  public static appendFilters(
    statement: Statement,
    filters: NetworkTrafficFilters,
  ): void {
    if (filters.sourceIp) {
      statement.append(
        SQL` AND srcIp = ${{ type: TableColumnType.Text, value: filters.sourceIp }}`,
      );
    }

    if (filters.destinationIp) {
      statement.append(
        SQL` AND dstIp = ${{
          type: TableColumnType.Text,
          value: filters.destinationIp,
        }}`,
      );
    }

    if (filters.hostIp) {
      statement.append(
        SQL` AND (srcIp = ${{ type: TableColumnType.Text, value: filters.hostIp }} OR dstIp = ${{
          type: TableColumnType.Text,
          value: filters.hostIp,
        }})`,
      );
    }

    if (filters.protocolNumber !== undefined) {
      statement.append(
        SQL` AND protocol = ${{
          type: TableColumnType.Number,
          value: filters.protocolNumber,
        }}`,
      );
    }

    if (filters.port !== undefined) {
      statement.append(
        SQL` AND (srcPort = ${{ type: TableColumnType.Number, value: filters.port }} OR dstPort = ${{
          type: TableColumnType.Number,
          value: filters.port,
        }})`,
      );
    }

    if (filters.interfaceIndex !== undefined) {
      statement.append(
        SQL` AND (inputInterfaceIndex = ${{
          type: TableColumnType.BigNumber,
          value: filters.interfaceIndex,
        }} OR outputInterfaceIndex = ${{
          type: TableColumnType.BigNumber,
          value: filters.interfaceIndex,
        }})`,
      );
    }

    if (filters.networkDeviceId) {
      statement.append(
        SQL` AND networkDeviceId = ${{
          type: TableColumnType.ObjectID,
          value: filters.networkDeviceId,
        }}`,
      );
    }

    if (filters.exporterIp) {
      statement.append(
        SQL` AND exporterIp = ${{
          type: TableColumnType.Text,
          value: filters.exporterIp,
        }}`,
      );
    }
  }

  public static buildTotalsStatement(query: NetworkTrafficQuery): Statement {
    return SQL`
      SELECT
        sum(octets) AS totalOctets,
        sum(packets) AS totalPackets,
        sum(`
      .append(FLOW_COUNT_SQL)
      .append(
        SQL`) AS totalFlows,
        max(greatest(samplingRate, 1)) AS maxSamplingRate
      FROM ${TABLE_NAME}`,
      )
      .append(NetworkTrafficAggregationService.buildWhere(query))
      .append(QUERY_SETTINGS);
  }

  public static buildSeriesStatement(
    query: NetworkTrafficQuery,
    bucketSeconds: number,
  ): Statement {
    if (!Number.isInteger(bucketSeconds) || bucketSeconds < 60) {
      throw new BadDataException("bucketSeconds must be at least 60");
    }

    const statement: Statement = SQL`
      SELECT
        toStartOfInterval(flowStartAt, INTERVAL ${{
          type: TableColumnType.Number,
          value: bucketSeconds,
        }} SECOND) AS bucket,
        sum(octets) AS bucketOctets`;

    if (query.filters.interfaceIndex !== undefined) {
      statement.append(
        SQL`,
        sumIf(octets, inputInterfaceIndex = ${{
          type: TableColumnType.BigNumber,
          value: query.filters.interfaceIndex,
        }}) AS inOctets,
        sumIf(octets, outputInterfaceIndex = ${{
          type: TableColumnType.BigNumber,
          value: query.filters.interfaceIndex,
        }}) AS outOctets`,
      );
    }

    return statement
      .append(SQL` FROM ${TABLE_NAME}`)
      .append(NetworkTrafficAggregationService.buildWhere(query))
      .append(" GROUP BY bucket ORDER BY bucket ASC")
      .append(QUERY_SETTINGS);
  }

  /*
   * The busiest sources (or destinations), each with the newest DNS name
   * its flows carried in the window and when that flow started (issue
   * #5340) - read in the same pass as the bytes, never one lookup a row.
   */
  public static buildTopAddressStatement(
    query: NetworkTrafficQuery,
    column: "srcIp" | "dstIp",
  ): Statement {
    // The column is one of two of this file's own names, never a caller's.
    const columnSql: string = column === "srcIp" ? "srcIp" : "dstIp";
    const nameSql: string = column === "srcIp" ? "srcName" : "dstName";

    return SQL`SELECT `
      .append(columnSql)
      .append(
        ` AS ip, argMaxIf(${nameSql}, flowStartAt, ${nameSql} != '') AS resolvedName, maxIf(flowStartAt, ${nameSql} != '') AS resolvedAt,`,
      )
      .append(
        SQL` sum(octets) AS totalOctets, sum(packets) AS totalPackets FROM ${TABLE_NAME}`,
      )
      .append(NetworkTrafficAggregationService.buildWhere(query))
      .append(
        ` GROUP BY ip ORDER BY totalOctets DESC LIMIT ${NETWORK_TRAFFIC_TOP_LIMIT}`,
      )
      .append(QUERY_SETTINGS);
  }

  public static buildTopConversationsStatement(
    query: NetworkTrafficQuery,
  ): Statement {
    return SQL`
      SELECT
        srcIp AS sourceIp,
        dstIp AS destinationIp,
        argMaxIf(srcName, flowStartAt, srcName != '') AS sourceName,
        maxIf(flowStartAt, srcName != '') AS sourceNameAt,
        argMaxIf(dstName, flowStartAt, dstName != '') AS destinationName,
        maxIf(flowStartAt, dstName != '') AS destinationNameAt,
        sum(octets) AS totalOctets,
        sum(packets) AS totalPackets
      FROM ${TABLE_NAME}`
      .append(NetworkTrafficAggregationService.buildWhere(query))
      .append(
        ` GROUP BY sourceIp, destinationIp ORDER BY totalOctets DESC LIMIT ${NETWORK_TRAFFIC_TOP_LIMIT}`,
      )
      .append(QUERY_SETTINGS);
  }

  public static buildTopApplicationsStatement(
    query: NetworkTrafficQuery,
  ): Statement {
    return SQL`SELECT protocol AS protocolNumber, `
      .append(SERVICE_PORT_SQL)
      .append(
        SQL` AS servicePort, sum(octets) AS totalOctets, sum(packets) AS totalPackets FROM ${TABLE_NAME}`,
      )
      .append(NetworkTrafficAggregationService.buildWhere(query))
      .append(
        ` GROUP BY protocolNumber, servicePort ORDER BY totalOctets DESC LIMIT ${NETWORK_TRAFFIC_TOP_LIMIT}`,
      )
      .append(QUERY_SETTINGS);
  }

  /*
   * A device's busiest interfaces, in and out, from one scan: each row is
   * counted once for the interface it came in through and once for the one
   * it left through (ARRAY JOIN over the two), and an unknown interface (0)
   * is left out.
   */
  public static buildTopInterfacesStatement(
    query: NetworkTrafficQuery,
  ): Statement {
    return SQL`
      SELECT
        tupleElement(direction, 1) AS interfaceIndex,
        sumIf(octets, tupleElement(direction, 2) = 1) AS inOctets,
        sumIf(octets, tupleElement(direction, 2) = 2) AS outOctets
      FROM ${TABLE_NAME}
      ARRAY JOIN [(toUInt64(inputInterfaceIndex), 1), (toUInt64(outputInterfaceIndex), 2)] AS direction`
      .append(NetworkTrafficAggregationService.buildWhere(query))
      .append(
        ` GROUP BY interfaceIndex HAVING interfaceIndex > 0 ORDER BY (inOctets + outOctets) DESC LIMIT ${NETWORK_TRAFFIC_TOP_LIMIT}`,
      )
      .append(QUERY_SETTINGS);
  }

  /*
   * The devices sending the most, on a site's or the network's page. Rows
   * of the project's bucket (exporters that are no device yet) are told
   * apart by exporter address; a device's rows sum whatever address it sent
   * from.
   */
  public static buildTopDevicesStatement(
    query: NetworkTrafficQuery,
  ): Statement {
    return SQL`
      SELECT
        networkDeviceId,
        any(exporterIp) AS exporterAddress,
        sum(octets) AS totalOctets,
        sum(packets) AS totalPackets
      FROM ${TABLE_NAME}`
      .append(NetworkTrafficAggregationService.buildWhere(query))
      .append(
        SQL` GROUP BY networkDeviceId, if(networkDeviceId = ${{
          type: TableColumnType.ObjectID,
          value: query.projectId,
        }}, exporterIp, '') ORDER BY totalOctets DESC LIMIT `,
      )
      .append(`${NETWORK_TRAFFIC_TOP_LIMIT}`)
      .append(QUERY_SETTINGS);
  }

  public static buildSourcesStatement(data: {
    projectId: ObjectID;
    devices: TelemetryServiceFilter;
    now: Date;
  }): Statement {
    const since: Date = OneUptimeDate.addRemoveMinutes(
      data.now,
      -NETWORK_TRAFFIC_SOURCES_LOOKBACK_MINUTES,
    );

    /*
     * The newest format a row recorded: rows from a probe older than formats
     * carry none (''), and one of those - written later, or in the same
     * batch - must not hide it. probeId needs no guard: argMax skips NULLs.
     */
    const statement: Statement = SQL`
      SELECT
        networkDeviceId,
        exporterIp,
        argMaxIf(flowFormat, ingestedAt, flowFormat != '') AS latestFormat,
        max(greatest(samplingRate, 1)) AS maxSamplingRate,
        argMax(probeId, ingestedAt) AS latestProbeId,
        max(ingestedAt) AS lastFlowAt,
        sum(`
      .append(FLOW_COUNT_SQL)
      .append(
        SQL`) AS totalFlows,
        sum(octets) AS totalOctets
      FROM ${TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
        AND flowStartAt >= ${{
          type: TableColumnType.DateTime64,
          value: since,
        }}`,
      );

    TelemetryReadScopeUtil.appendServiceFilter(
      statement,
      data.devices,
      "networkDeviceId",
    );

    return statement
      .append(
        ` GROUP BY networkDeviceId, exporterIp ORDER BY lastFlowAt DESC LIMIT ${NETWORK_TRAFFIC_SOURCES_LIMIT}`,
      )
      .append(QUERY_SETTINGS);
  }

  /*
   * "Find an address" by name (issue #5340): the addresses on either side
   * of the page's flows whose DNS name holds the text, with the newest such
   * name - at most NETWORK_TRAFFIC_FIND_NAMES_LIMIT. The text is a bound
   * parameter, matched without case and literally (positionCaseInsensitive:
   * no pattern characters).
   */
  public static buildNameSearchStatement(
    query: NetworkTrafficQuery,
    text: string,
  ): Statement {
    const side: (address: string, name: string) => Statement = (
      address: string,
      name: string,
    ): Statement => {
      return SQL`SELECT `
        .append(
          `${address} AS ip, argMax(${name}, flowStartAt) AS resolvedName, max(flowStartAt) AS resolvedAt FROM `,
        )
        .append(TABLE_NAME)
        .append(NetworkTrafficAggregationService.buildWhere(query))
        .append(SQL` AND positionCaseInsensitive(`)
        .append(name)
        .append(SQL`, ${{ type: TableColumnType.Text, value: text }}) > 0`)
        .append(` GROUP BY ip`);
    };

    return SQL`SELECT ip, argMax(resolvedName, resolvedAt) AS foundName, max(resolvedAt) AS foundAt FROM (`
      .append(side("srcIp", "srcName"))
      .append(" UNION ALL ")
      .append(side("dstIp", "dstName"))
      .append(
        `) GROUP BY ip ORDER BY foundAt DESC LIMIT ${NETWORK_TRAFFIC_FIND_NAMES_LIMIT}`,
      )
      .append(QUERY_SETTINGS);
  }

  /*
   * Of these addresses, the ones the page's window has traffic of, busiest
   * first (sent and received together): "find an address" answers only
   * with what the page can show. Every address is a bound parameter.
   */
  public static buildAddressTrafficStatement(
    query: NetworkTrafficQuery,
    addresses: Array<string>,
  ): Statement {
    if (addresses.length === 0) {
      throw new BadDataException("No addresses to read the traffic of");
    }

    const side: (column: "srcIp" | "dstIp") => Statement = (
      column: "srcIp" | "dstIp",
    ): Statement => {
      return SQL`SELECT `
        .append(column === "srcIp" ? "srcIp" : "dstIp")
        .append(` AS ip, sum(octets) AS sideOctets FROM `)
        .append(TABLE_NAME)
        .append(NetworkTrafficAggregationService.buildWhere(query))
        .append(` AND `)
        .append(column === "srcIp" ? "srcIp" : "dstIp")
        .append(
          /*
           * A network's hosts, its people's among them: kept out of
           * ClickHouse's records (#11623), a set built from a subquery
           * the bloom filters over srcIp and dstIp prune by as by the list.
           */
          SQL` IN (${keptOutList(addresses)}) GROUP BY ip`,
        );
    };

    return SQL`SELECT ip, sum(sideOctets) AS totalOctets FROM (`
      .append(side("srcIp"))
      .append(" UNION ALL ")
      .append(side("dstIp"))
      .append(
        `) GROUP BY ip ORDER BY totalOctets DESC LIMIT ${NETWORK_TRAFFIC_FIND_LIMIT}`,
      )
      .append(QUERY_SETTINGS);
  }

  /*
   * The DNS names of the page's flows that hold the text: { address: name },
   * newest name of each address (buildNameSearchStatement).
   */
  @CaptureSpan()
  public static async findAddressesByDnsName(data: {
    query: NetworkTrafficQuery;
    text: string;
  }): Promise<Map<string, string>> {
    const rows: Array<JSONObject> = await NetworkTrafficAggregationService.run(
      NetworkTrafficAggregationService.buildNameSearchStatement(
        data.query,
        data.text,
      ),
    );

    const found: Map<string, string> = new Map();

    for (const row of rows) {
      const ip: string = String(row["ip"] ?? "");
      const name: string = String(row["foundName"] ?? "");

      if (ip && name && !found.has(ip)) {
        found.set(ip, name);
      }
    }

    return found;
  }

  // Of these addresses, those with traffic in the page's window: { address: bytes }.
  @CaptureSpan()
  public static async getAddressTraffic(data: {
    query: NetworkTrafficQuery;
    addresses: Array<string>;
  }): Promise<Map<string, number>> {
    const traffic: Map<string, number> = new Map();

    if (data.addresses.length === 0) {
      return traffic;
    }

    const rows: Array<JSONObject> = await NetworkTrafficAggregationService.run(
      NetworkTrafficAggregationService.buildAddressTrafficStatement(
        data.query,
        data.addresses,
      ),
    );

    for (const row of rows) {
      const ip: string = String(row["ip"] ?? "");

      if (ip) {
        traffic.set(ip, toNumber(row["totalOctets"]));
      }
    }

    return traffic;
  }

  /*
   * The device's newest flow: the sort key ends in flowStartAt, so reading
   * the key backwards stops at the first row.
   */
  public static buildLastFlowStatement(data: {
    projectId: ObjectID;
    networkDeviceId: ObjectID;
  }): Statement {
    return SQL`
      SELECT flowStartAt
      FROM ${TABLE_NAME}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
        AND networkDeviceId = ${{
          type: TableColumnType.ObjectID,
          value: data.networkDeviceId,
        }}
      ORDER BY flowStartAt DESC
      LIMIT 1`.append(QUERY_SETTINGS);
  }

  private static async run(statement: Statement): Promise<Array<JSONObject>> {
    const result: Results = await NetworkFlowService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();

    return (response.data || []) as Array<JSONObject>;
  }

  /*
   * Whether a failure is ClickHouse refusing to finish in time - what the
   * API answers with "pick a shorter range" rather than a database error.
   */
  public static isTimeout(error: unknown): boolean {
    return AnalyticsDatabaseService.isQueryTimeoutError(error);
  }
}

function toNumber(value: unknown): number {
  const parsed: number = Number(value);
  return Number.isFinite(parsed) ? parsed : 0;
}

function toAddressRow(row: JSONObject): NetworkTrafficAddressRow {
  return {
    ip: String(row["ip"] ?? ""),
    octets: toNumber(row["totalOctets"]),
    packets: toNumber(row["totalPackets"]),
  };
}
