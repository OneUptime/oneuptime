import {
  PROBE_CONFIG_ENV_PREFIX,
  PROBE_FLOW_NAME_DNS_SERVERS,
  PROBE_FLOW_NAME_LOOKUP_ENABLED,
  PROBE_FLOW_NAME_LOOKUP_PRIVATE_ADDRESSES,
  PROBE_FLOW_NAME_LOOKUPS_PER_MINUTE,
  PROBE_INGEST_URL,
  PROBE_IPFIX_RECEIVER_PORT,
  PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE,
  PROBE_NETFLOW_RECEIVER_ENABLED,
  PROBE_NETFLOW_RECEIVER_PORT,
  PROBE_SFLOW_RECEIVER_PORT,
} from "../Config";
import FlowAddressNamer from "../Utils/NetFlow/FlowAddressNamer";
import FlowAggregator from "../Utils/NetFlow/FlowAggregator";
import FlowDatagramDecoder, {
  FlowDatagramOutcome,
  FlowDatagramResult,
} from "../Utils/NetFlow/FlowDatagramDecoder";
import ProbeAPIRequest from "../Utils/ProbeAPIRequest";
import ProbeUploadBody from "../Utils/ProbeUploadBody";
import ReceiverPortFix from "../Utils/ReceiverPortFix";
import URL from "Common/Types/API/URL";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import { NetworkFlowCollectorPortsUtil } from "Common/Types/NetFlow/NetworkFlowCollectorPorts";
import NetworkFlowRecord from "Common/Types/NetFlow/NetworkFlowRecord";
import logger from "Common/Server/Utils/Logger";
import dgram from "dgram";

/*
 * The probe's flow collector: NetFlow v5, NetFlow v9, IPFIX and sFlow on
 * UDP 2055, 4739 and 6343 (every port reads every format).
 *
 * Each datagram is decoded (FlowDatagramDecoder) into flow records of one
 * shape. Records of the same conversation that arrive together are summed
 * (FlowAggregator) and forwarded to the ingest endpoint in batches - every
 * FLUSH_INTERVAL_MS, or as soon as FLUSH_RECORD_BATCH_SIZE conversations
 * are waiting - where the server matches them to devices and stores them.
 *
 * Each batch carries the DNS names known for its addresses (issue #5340):
 * the busiest addresses are looked up on this probe's resolver in the
 * background, never holding a forward up (FlowAddressNamer).
 */
const FLUSH_INTERVAL_MS: number = 5000;

// Upper bound on records per POST.
const FLUSH_RECORD_BATCH_SIZE: number = 1500;

/*
 * Hard cap on conversations waiting to be forwarded. If the ingest
 * endpoint is unreachable (or a forward hangs), the oldest are dropped past
 * it: flow export is lossy by design, and shedding old records under
 * back-pressure is the right trade against running the probe out of memory.
 */
const MAX_BUFFERED_RECORDS: number = FLUSH_RECORD_BATCH_SIZE * 10;

// Give a stuck forward a bounded lifetime so isFlushing can never wedge.
const FLUSH_REQUEST_TIMEOUT_MS: number = 30000;

/*
 * A forward that fails fast is sent again, twice, after waits of up to 2
 * and then 4 seconds: OneUptime answers 503 when it could not store a
 * batch, and refuses connections while it restarts, and neither lasts.
 * flush() says why a forward that timed out is not sent again.
 */
const FLUSH_REQUEST_RETRIES: number = 2;

// How often the collector says what went wrong with whom (once per minute at most).
const PROBLEM_REPORT_INTERVAL_MS: number = 60000;

// Exporters the collector keeps statistics for (the busiest stay).
const MAX_TRACKED_EXPORTERS: number = 2000;

export interface FlowExporterStatistics {
  exporterAddress: string;
  format: string | null;
  datagrams: number;
  flows: number;
  malformedDatagrams: number;
  unsupportedDatagrams: number;
  unsupportedFormat: string | null;
  dataSetsWaitingForTemplate: number;
  droppedDatagrams: number;
  lastSeenAt: number;
}

export interface FlowSource {
  address: string;
  port: number;
}

export default class NetFlowReceiver {
  private static acceptedThisMinute: number = 0;
  private static minuteWindowStartedAt: number = 0;
  private static droppedThisMinute: number = 0;

  private static aggregator: FlowAggregator = new FlowAggregator(
    MAX_BUFFERED_RECORDS,
  );
  private static isFlushing: boolean = false;

  /*
   * One decoder for the life of the process: NetFlow v9 and IPFIX data is
   * decoded with templates learned from earlier datagrams.
   */
  private static decoder: FlowDatagramDecoder = new FlowDatagramDecoder();

  private static exporterStatistics: Map<string, FlowExporterStatistics> =
    new Map();
  private static lastProblemReportAt: number = 0;

  // DNS names for the forwarded addresses, looked up in the background.
  private static namer: FlowAddressNamer = FlowAddressNamer.create({
    isEnabled: PROBE_FLOW_NAME_LOOKUP_ENABLED,
    isPrivateLookupAllowed: PROBE_FLOW_NAME_LOOKUP_PRIVATE_ADDRESSES,
    maxLookupsPerMinute: PROBE_FLOW_NAME_LOOKUPS_PER_MINUTE,
    servers: PROBE_FLOW_NAME_DNS_SERVERS,
  });

  // The UDP ports to listen on, from the probe's settings.
  public static getListeningPorts(): Array<number> {
    return NetworkFlowCollectorPortsUtil.getListeningPorts({
      netFlowPort: PROBE_NETFLOW_RECEIVER_PORT,
      ipfixPort: PROBE_IPFIX_RECEIVER_PORT,
      sFlowPort: PROBE_SFLOW_RECEIVER_PORT,
    });
  }

  public static start(): void {
    if (!PROBE_NETFLOW_RECEIVER_ENABLED) {
      logger.info(
        "Flow collector is off (PROBE_NETFLOW_RECEIVER_ENABLED=false): NetFlow, IPFIX and sFlow are not received.",
      );
      return;
    }

    const ports: Array<number> = NetFlowReceiver.getListeningPorts();

    if (ports.length === 0) {
      logger.info(
        "Flow collector has no port to listen on (every flow receiver port is 0).",
      );
      return;
    }

    for (const port of ports) {
      // IPv4 is the primary: a bind failure there is an error worth reading.
      NetFlowReceiver.startSocket("udp4", port);
      /*
       * IPv6 on the same port, best effort: a host without IPv6 fails this
       * bind, which is logged as a warning while IPv4 keeps receiving.
       */
      NetFlowReceiver.startSocket("udp6", port);
    }

    if (NetFlowReceiver.namer.isEnabled) {
      logger.info(
        `Flow collector looks up DNS names for the busiest ${NetFlowReceiver.namer.isPrivateLookupAllowed ? "" : "public "}addresses it forwards (at most ${PROBE_FLOW_NAME_LOOKUPS_PER_MINUTE} a minute, on ${PROBE_FLOW_NAME_DNS_SERVERS.length > 0 ? PROBE_FLOW_NAME_DNS_SERVERS.join(", ") : "this host's resolver"}); set PROBE_FLOW_NAME_LOOKUP_ENABLED=false to turn this off.`,
      );
    }

    setInterval(() => {
      NetFlowReceiver.flush().catch((err: Error) => {
        logger.error(`Flow batch forward failed: ${err}`);
      });
      NetFlowReceiver.reportProblems();
    }, FLUSH_INTERVAL_MS);
  }

  /*
   * The fix for a port the collector could not open, naming this probe's
   * own setting of that port in config.env when Docker Compose runs it
   * (#12979); null for any other probe, whose own variables the line names.
   */
  public static portFixInConfigEnv(port: number): string | null {
    return ReceiverPortFix.inConfigEnv({
      configEnvPrefix: PROBE_CONFIG_ENV_PREFIX,
      portSettings: ReceiverPortFix.flowPortSettingsOf(port, {
        netFlowPort: PROBE_NETFLOW_RECEIVER_PORT,
        ipfixPort: PROBE_IPFIX_RECEIVER_PORT,
        sFlowPort: PROBE_SFLOW_RECEIVER_PORT,
      }),
      enabledSetting: "NETFLOW_RECEIVER_ENABLED",
      receiver: "flow collector",
      zeroClosesIt: true,
    });
  }

  private static startSocket(socketType: "udp4" | "udp6", port: number): void {
    let hasLoggedBindFailure: boolean = false;

    try {
      const socket: dgram.Socket = dgram.createSocket({
        type: socketType,
        /*
         * The udp6 socket must be v6-only: a dual-stack [::] bind collides
         * (EADDRINUSE on Linux) with the udp4 socket already bound to
         * 0.0.0.0 on the same port.
         */
        ipv6Only: socketType === "udp6",
      });

      socket.on("error", (error: Error) => {
        const errorCode: string | undefined = (error as NodeJS.ErrnoException)
          .code;

        /*
         * Bind failures (the port is taken, no privilege, or - for udp6 -
         * no IPv6 on the host) arrive through this event. Say clearly, once,
         * what is off and how to fix it; polling is unaffected either way.
         */
        if (
          errorCode === "EACCES" ||
          errorCode === "EADDRINUSE" ||
          errorCode === "EAFNOSUPPORT" ||
          errorCode === "EADDRNOTAVAIL"
        ) {
          if (!hasLoggedBindFailure) {
            hasLoggedBindFailure = true;

            if (socketType === "udp6") {
              logger.warn(
                `Flow collector could not bind udp6 port ${port} (${errorCode}); this host may not have IPv6. IPv4 reception on port ${port} is unaffected.`,
              );
            } else {
              logger.error(
                `Flow collector could not bind UDP port ${port} (${errorCode}). Flow records sent to this port will not be received; monitoring is unaffected. ` +
                  (NetFlowReceiver.portFixInConfigEnv(port) ||
                    `Fix: free the port, or move the collector with PROBE_NETFLOW_RECEIVER_PORT / PROBE_IPFIX_RECEIVER_PORT / PROBE_SFLOW_RECEIVER_PORT (0 closes one), ` +
                      `or set PROBE_NETFLOW_RECEIVER_ENABLED=false to turn the collector off.`),
              );
            }
          }
          return;
        }

        /*
         * Per-message socket errors are routine on an open UDP port
         * (scanners, malformed senders) - log and keep listening.
         */
        logger.debug(`Flow collector socket error (${socketType}): ${error}`);
      });

      socket.on("message", (datagram: Buffer, remoteInfo: dgram.RemoteInfo) => {
        try {
          NetFlowReceiver.handleDatagram(datagram, {
            address: remoteInfo.address,
            port: remoteInfo.port,
          });
        } catch (err) {
          logger.debug(`Flow collector message error: ${err}`);
        }
      });

      socket.bind(port);

      // Bind completes asynchronously; failures surface via the error event.
      logger.info(
        `Flow collector listening for NetFlow, IPFIX and sFlow on ${socketType} port ${port}`,
      );
    } catch (err) {
      if (socketType === "udp6") {
        logger.warn(
          `Could not start the flow collector's udp6 socket on port ${port}: ${err}. Continuing with IPv4 only.`,
        );
        return;
      }

      logger.error(
        `Could not start the flow collector on port ${port}: ${err}`,
      );
    }
  }

  public static handleDatagram(
    datagram: Buffer,
    source: FlowSource | string,
  ): void {
    const from: FlowSource =
      typeof source === "string" ? { address: source, port: 0 } : source;

    const result: FlowDatagramResult = NetFlowReceiver.decoder.decode(
      datagram,
      from,
    );

    const statistics: FlowExporterStatistics =
      NetFlowReceiver.getExporterStatistics(result.exporterAddress);

    statistics.datagrams++;
    statistics.lastSeenAt = Date.now();
    statistics.dataSetsWaitingForTemplate += result.dataSetsWaitingForTemplate;

    if (result.format) {
      statistics.format = result.format;
    }

    if (result.outcome === FlowDatagramOutcome.Unsupported) {
      statistics.unsupportedDatagrams++;
      statistics.unsupportedFormat = result.unsupportedFormat;
      return;
    }

    if (result.outcome === FlowDatagramOutcome.Malformed) {
      statistics.malformedDatagrams++;
    }

    /*
     * Templates and option records were learned by decoding; a datagram
     * with no flows in it (templates only, or data still waiting for its
     * template) spends no rate-limit slot.
     */
    if (result.records.length === 0) {
      return;
    }

    // The rate limit counts DATAGRAMS (one export), not flow records.
    if (!NetFlowReceiver.consumeRateLimitSlot()) {
      statistics.droppedDatagrams++;
      return;
    }

    statistics.flows += result.records.length;

    for (const record of result.records) {
      NetFlowReceiver.aggregator.add(record);
    }

    const shed: number = NetFlowReceiver.aggregator.takeDroppedCount();

    if (shed > 0) {
      logger.warn(
        `Flow collector holds more than ${MAX_BUFFERED_RECORDS} conversations waiting to be forwarded; dropped the ${shed} oldest (OneUptime may be unreachable).`,
      );
    }

    if (NetFlowReceiver.aggregator.size >= FLUSH_RECORD_BATCH_SIZE) {
      NetFlowReceiver.flush().catch((err: Error) => {
        logger.error(`Flow batch forward failed: ${err}`);
      });
    }
  }

  private static getExporterStatistics(
    exporterAddress: string,
  ): FlowExporterStatistics {
    let statistics: FlowExporterStatistics | undefined =
      NetFlowReceiver.exporterStatistics.get(exporterAddress);

    if (!statistics) {
      statistics = {
        exporterAddress: exporterAddress,
        format: null,
        datagrams: 0,
        flows: 0,
        malformedDatagrams: 0,
        unsupportedDatagrams: 0,
        unsupportedFormat: null,
        dataSetsWaitingForTemplate: 0,
        droppedDatagrams: 0,
        lastSeenAt: 0,
      };

      NetFlowReceiver.exporterStatistics.set(exporterAddress, statistics);

      // Keep the map bounded: forget the exporter heard from longest ago.
      if (NetFlowReceiver.exporterStatistics.size > MAX_TRACKED_EXPORTERS) {
        let oldestAddress: string | null = null;
        let oldestSeenAt: number = Infinity;

        for (const [address, entry] of NetFlowReceiver.exporterStatistics) {
          if (address !== exporterAddress && entry.lastSeenAt < oldestSeenAt) {
            oldestSeenAt = entry.lastSeenAt;
            oldestAddress = address;
          }
        }

        if (oldestAddress !== null) {
          NetFlowReceiver.exporterStatistics.delete(oldestAddress);
        }
      }
    }

    return statistics;
  }

  // What the collector has heard from each exporter (for the probe's report).
  public static getExporterStatisticsSnapshot(): Array<FlowExporterStatistics> {
    return Array.from(NetFlowReceiver.exporterStatistics.values()).map(
      (statistics: FlowExporterStatistics): FlowExporterStatistics => {
        return { ...statistics };
      },
    );
  }

  /*
   * Once a minute at most, says in the probe's log what kept flows out:
   * formats it does not read, datagrams it could not read, data still
   * waiting for a template, and what the rate limit dropped.
   */
  private static reportProblems(): void {
    const now: number = Date.now();

    if (
      now - NetFlowReceiver.lastProblemReportAt <
      PROBLEM_REPORT_INTERVAL_MS
    ) {
      return;
    }

    NetFlowReceiver.lastProblemReportAt = now;

    for (const statistics of NetFlowReceiver.exporterStatistics.values()) {
      if (statistics.unsupportedDatagrams > 0) {
        logger.warn(
          `Flow collector: ${statistics.exporterAddress} sends ${statistics.unsupportedFormat || "a flow format"} (${statistics.unsupportedDatagrams} datagram(s)), which is not supported. Configure it to export NetFlow v9, IPFIX or sFlow v5.`,
        );
      }

      if (statistics.malformedDatagrams > 0) {
        logger.warn(
          `Flow collector: ${statistics.malformedDatagrams} datagram(s) from ${statistics.exporterAddress} could not be read (cut short or not flow export).`,
        );
      }

      if (statistics.dataSetsWaitingForTemplate > 0 && statistics.flows === 0) {
        logger.info(
          `Flow collector: ${statistics.exporterAddress} sends ${statistics.format || "flow"} data, but not yet the templates to read it. They arrive with the device's next template refresh; set its template timeout to 60 seconds so that is soon.`,
        );
      }

      statistics.unsupportedDatagrams = 0;
      statistics.malformedDatagrams = 0;
      statistics.dataSetsWaitingForTemplate = 0;
      statistics.droppedDatagrams = 0;
    }
  }

  private static async flush(): Promise<void> {
    if (NetFlowReceiver.isFlushing || NetFlowReceiver.aggregator.size === 0) {
      return;
    }

    NetFlowReceiver.isFlushing = true;

    try {
      while (NetFlowReceiver.aggregator.size > 0) {
        const batch: Array<NetworkFlowRecord> =
          NetFlowReceiver.aggregator.drain(FLUSH_RECORD_BATCH_SIZE);

        /*
         * The names already known go with the batch; the batch's other
         * addresses wait for a lookup by the bytes they carried, and are
         * named from a later batch on.
         */
        NetFlowReceiver.namer.note(batch);
        const addressNames: Record<string, string> =
          NetFlowReceiver.namer.namesFor(batch);

        /*
         * A batch that still fails after its retries - an error answer, or
         * no answer at all - is logged and dropped rather than re-buffered:
         * flow export is lossy by design (UDP), and re-queueing would grow
         * memory without bound while the server is unreachable.
         */
        try {
          /*
           * Build the URL from a fresh copy of PROBE_INGEST_URL - Route
           * .addRoute mutates in place, so calling it on the shared global
           * would permanently append "/probe/network-flow" to the base URL
           * used by every probe request.
           */
          const ingestUrl: URL = URL.fromString(
            PROBE_INGEST_URL.toString(),
          ).addRoute("/probe/network-flow");

          // gzip-compressed from 8 KB, off the event loop (ProbeUploadBody).
          const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
            await ProbeUploadBody.post({
              url: ingestUrl,
              body: {
                ...ProbeAPIRequest.getDefaultRequestBody(),
                flowRecords: batch as unknown as Array<JSONObject>,
                ...(Object.keys(addressNames).length > 0
                  ? { addressNames: addressNames }
                  : {}),
              },
              holds: "flow records",
              options: {
                ...ProbeAPIRequest.getDefaultRequestOptions(ingestUrl, {
                  timeout: FLUSH_REQUEST_TIMEOUT_MS,
                }),
                retries: FLUSH_REQUEST_RETRIES,
                exponentialBackoff: true,
                retryOnlyOnRetryableErrors: true,
                /*
                 * The retries get no more time, waits included, than one
                 * attempt does. An attempt that timed out may have been
                 * stored all the same - OneUptime stored the batch and was
                 * slow to say so - and sending it again would count every
                 * conversation in it twice. Such an attempt has used up the
                 * budget by itself, so it is never sent again. A failure
                 * that comes back fast - a 503, a connection refused while
                 * OneUptime restarts - leaves nearly all of the budget, and
                 * is retried. One that is slow to come back is not.
                 */
                totalTimeoutInMs: FLUSH_REQUEST_TIMEOUT_MS,
              },
            });

          /*
           * An error answer is returned, not thrown: OneUptime did not
           * store the batch. Before this was checked, a 503 passed for a
           * stored batch and its flows were lost without a word.
           */
          if (response instanceof HTTPErrorResponse) {
            logger.error(
              `Flow collector failed to forward a batch of ${batch.length} flow record(s): OneUptime answered HTTP ${response.statusCode}${response.message ? ` - ${response.message}` : ""}.`,
            );
          }
        } catch (err) {
          logger.error(
            `Flow collector failed to forward a batch of ${batch.length} flow record(s): ${err}`,
          );
        }
      }
    } finally {
      NetFlowReceiver.isFlushing = false;
    }

    // The busiest addresses waiting are looked up now, without holding the collector up.
    NetFlowReceiver.namer.pump().catch((err: Error) => {
      logger.debug(`Flow collector name lookups failed: ${err}`);
    });
  }

  private static consumeRateLimitSlot(): boolean {
    const now: number = Date.now();

    if (now - NetFlowReceiver.minuteWindowStartedAt >= 60000) {
      if (NetFlowReceiver.droppedThisMinute > 0) {
        logger.warn(
          `Flow collector dropped ${NetFlowReceiver.droppedThisMinute} datagram(s) in the last minute (limit ${PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE} a minute): the Traffic pages are missing that traffic. Raise PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE if this probe has the room.`,
        );
      }
      NetFlowReceiver.minuteWindowStartedAt = now;
      NetFlowReceiver.acceptedThisMinute = 0;
      NetFlowReceiver.droppedThisMinute = 0;
    }

    if (
      NetFlowReceiver.acceptedThisMinute >= PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE
    ) {
      NetFlowReceiver.droppedThisMinute++;
      return false;
    }

    NetFlowReceiver.acceptedThisMinute++;
    return true;
  }
}
