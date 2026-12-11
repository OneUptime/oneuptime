import LogPipelineService, { LoadedPipeline } from "./LogPipelineService";
import PatternWorkScope from "Common/Server/Utils/PatternWorkScope";
import { EventLoopBudget } from "Common/Server/Utils/EventLoop";
import { PatternWorkAllowance } from "Common/Utils/LinearRegExp/PatternWork";
import LogDropFilterService, {
  LoadedLogDropFilter,
} from "./LogDropFilterService";
import LogScrubRuleService from "./LogScrubRuleService";
import { loadProjectConfigOrNone } from "../Utils/ProjectConfigLoad";
import { isScrubRulesUnreadable } from "../Utils/ScrubRulesUnreadable";
import SecurityAddressVaultWriter, {
  SecurityAddressVaultBatch,
} from "Common/Server/Utils/SecurityEvent/AddressVault/SecurityAddressVaultWriter";
import SecurityUserVaultWriter, {
  SecurityUserVaultBatch,
} from "Common/Server/Utils/SecurityEvent/UserVault/SecurityUserVaultWriter";
import Dictionary from "Common/Types/Dictionary";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import SyslogAttribute, {
  SyslogDeviceMatchKind,
} from "Common/Types/Syslog/SyslogAttribute";
import SyslogMessage, {
  MAX_SYSLOG_RAW_LENGTH,
} from "Common/Types/Syslog/SyslogMessage";
import { resolveTelemetryRetentionInDays } from "Common/Types/Telemetry/TelemetryRetentionConfig";
import NetworkEventAttribute from "Common/Types/NetworkEvent/NetworkEventAttribute";
import { markNetworkEvent } from "Common/Utils/NetworkEvent/NetworkEventLog";
import SyslogEventNormalizer, {
  NormalizedSyslogMessage,
} from "Common/Utils/Syslog/SyslogEventNormalizer";
import {
  ParsedSyslogMessage,
  ParsedSyslogStructuredData,
  SyslogHeaderFormat,
  getSyslogHeaderFormat,
  parseSyslogMessage,
  syslogStructuredDataAttributeKey,
} from "Common/Utils/Syslog/SyslogMessageParser";
import SyslogRawCopies from "Common/Utils/Syslog/SyslogRawCopies";
import {
  DEFAULT_SYSLOG_FACILITY,
  DEFAULT_SYSLOG_SEVERITY,
  LogSeverityOfSyslog,
  getSyslogFacilityLabel,
  getSyslogSeverityLabel,
  isSyslogSeverity,
  mapSyslogSeverity,
} from "Common/Utils/Syslog/SyslogSeverity";
import LogService from "Common/Server/Services/LogService";
import TelemetryMilestones from "Common/Server/Utils/Activation/TelemetryMilestones";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import OTelIngestService, {
  TelemetryServiceMetadata,
  getScalarEntityKeyColumns,
} from "Common/Server/Services/OpenTelemetryIngestService";
import { FlowProbe } from "Common/Server/Utils/NetworkFlow/NetworkFlowDeviceMatcher";
import SyslogDeviceMatcher, {
  SyslogAttribution,
  SyslogDevice,
} from "Common/Server/Utils/Syslog/SyslogDeviceMatcher";
import TelemetryUtil, {
  AttributeType,
} from "Common/Server/Utils/Telemetry/Telemetry";
import logger from "Common/Server/Utils/Logger";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import TelemetryIngestAttribution from "Common/Server/Utils/Telemetry/TelemetryIngestAttribution";
import TelemetryIngestionBudget, {
  TelemetryIngestionBudgetAdmission,
  TelemetryIngestionBudgetAdmissionMode,
  TelemetryIngestionBudgetJobCharge,
} from "Common/Server/Utils/Telemetry/TelemetryIngestionBudget";
import TelemetryIngestionBudgetBatchMeter from "Common/Server/Utils/Telemetry/TelemetryIngestionBudgetBatchMeter";
import { TelemetryIngestBodySize } from "Common/Server/Utils/Telemetry/TelemetryIngestBodySize";

/*
 * THE SYSLOG A PROBE FORWARDS, MADE INTO LOGS.
 *
 * A probe listens for syslog where the devices are and forwards what it
 * hears in batches. For each message this:
 *
 *   1. reads it - the header with the one reader every syslog path shares,
 *      then what the message itself says: whose format it is, its fields,
 *      and whether it is something that happened on the network
 *      (SyslogEventNormalizer);
 *   2. finds whose it is (SyslogDeviceMatcher): the device at the address it
 *      came from, the device a controller sent it for, or - on a project's
 *      own probe - nobody yet;
 *   3. writes one log per device, in that device's project, under a
 *      telemetry service named after the device, through the same drop
 *      filters, scrub rules and pipelines as every other log.
 *
 * A message that is nobody's is kept for the probe's project under the
 * shared service, marked `syslog.unmatched`, the way traps and flow records
 * from an address that is no device yet are kept; a global probe has no
 * project to keep it for, and it is dropped.
 */

// Telemetry service of a device with no name, and of messages from no device.
export const DEFAULT_SERVICE_NAME: string = "network-devices";

/*
 * How far a device's clock may be from the server's before its timestamp
 * is not believed. An RFC 3164 timestamp names no time zone and no year, so
 * a device set to local time, or with a clock nobody set, writes a time
 * hours or years off - and a log stored under it is outside every "last
 * five minutes" a monitor or a person looks at.
 */
export const MAX_DEVICE_CLOCK_SKEW_IN_MS: number = 5 * 60 * 1000;

/*
 * How old a timestamp that DOES name its time zone (RFC 5424) may be. A
 * sender that buffers while its link is down sends true, old times, and
 * they are kept; a clock that reads 1970 is not that.
 */
export const MAX_BUFFERED_MESSAGE_AGE_IN_MS: number = 7 * 24 * 60 * 60 * 1000;

interface LogProcessingContext {
  pipelines: Array<LoadedPipeline>;
  dropFilters: Array<LoadedLogDropFilter>;
  scrubRules: Awaited<ReturnType<typeof LogScrubRuleService.loadScrubRules>>;
  /*
   * The addresses this project's IP Address Hash rules hide in the batch,
   * kept for Security Events' address vault when Security Events reads the
   * project's logs (#10395), and written after the batch's logs: null when
   * nothing is kept.
   */
  addressVault: SecurityAddressVaultBatch | null;
  /*
   * The users this project's Hash rules hide where Security Events reads a
   * user, kept for its user vault on the same terms (#10632): null when
   * nothing is kept.
   */
  userVault: SecurityUserVaultBatch | null;
  /*
   * The work allowance of this project's patterns for the batch
   * (Common/Utils/LinearRegExp/PatternWork.ts): a probe's batch carries
   * messages of devices of many projects, and one project's patterns must
   * not spend what another's may take.
   */
  patternWork: PatternWorkAllowance;
}

// A message as it is read: the header's fields, and the text after them.
export interface ReadProbeSyslogMessage {
  sourceIpAddress: string;
  facility: number;
  severity: number;
  // False when the line had no priority: facility and severity are assumed.
  hasPriority: boolean;
  timestamp: Date;
  receivedAt: Date;
  headerFormat: SyslogHeaderFormat | null;
  hostname?: string | undefined;
  appName?: string | undefined;
  procId?: string | undefined;
  msgId?: string | undefined;
  structuredDataRaw?: string | undefined;
  structuredData?: ParsedSyslogStructuredData | undefined;
  // The log body.
  message: string;
  // Everything after the header, when that is more than the body.
  content?: string | undefined;
}

export interface ResolvedLogTime {
  time: Date;
  // The device's own time, when the log is not stored under it.
  deviceTime: Date | null;
}

export interface ProbeSyslogIngestResult {
  // Log rows written.
  written: number;
  // Messages from an address that is no device, kept for the probe's project.
  keptUnmatched: number;
  // Messages from an address that is no device, with no project to keep them.
  droppedUnmatched: number;
  // Messages that could not be read.
  malformed: number;
  // Rows a drop filter discarded.
  droppedByFilter: number;
  /*
   * Logs dropped because a budget had no room for them (#10716): their
   * project's daily logs budget, or a team's or a label's of their device.
   */
  droppedByBudget: number;
}

// One log to write: a message, the project it is for, and whose it is.
interface ProbeSyslogTarget {
  read: ReadProbeSyslogMessage;
  normalized: NormalizedSyslogMessage;
  projectId: ObjectID;
  device: SyslogDevice | null;
  relay: SyslogDevice | null;
  matchedBy: SyslogDeviceMatchKind | null;
  // What it counts against its project's logs budget (getCountedBytes).
  bytes: number;
}

// What a project's share of a batch was decided (admitProjects).
interface ProbeSyslogProjectBudget {
  // false: its daily logs budget is used up, and its share is dropped.
  isAdmitted: boolean;
  // Its teams', labels' and usage's, or null when it needs none.
  attribution: TelemetryIngestAttribution | null;
  // What the project's budget counted on arrival, to settle to stored bytes.
  gateCharge: TelemetryIngestionBudgetJobCharge | null;
  // Per-project stored ClickHouse row byte accumulator.
  meter: TelemetryIngestionBudgetBatchMeter | null;
}

function parseDateOrDefault(value: unknown, fallback: Date): Date {
  if (value instanceof Date && !isNaN(value.getTime())) {
    return value;
  }

  if (typeof value === "string" && value) {
    const parsed: Date = new Date(value);

    if (!isNaN(parsed.getTime())) {
      return parsed;
    }
  }

  return fallback;
}

function trimmedOrUndefined(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

export default class ProbeSyslogIngestService {
  public static async processSyslogMessages(
    probeId: ObjectID,
    rawMessages: Array<JSONObject>,
  ): Promise<ProbeSyslogIngestResult> {
    const result: ProbeSyslogIngestResult = {
      written: 0,
      keptUnmatched: 0,
      droppedUnmatched: 0,
      malformed: 0,
      droppedByFilter: 0,
      droppedByBudget: 0,
    };

    const serviceCache: Dictionary<TelemetryServiceMetadata> = {};
    const processingContextCache: Dictionary<LogProcessingContext> = {};
    const dbLogs: Array<JSONObject> = [];
    // The logs to write, in the order their messages came: one per device.
    const targets: Array<ProbeSyslogTarget> = [];

    let probe: FlowProbe | null = null;

    try {
      probe = await SyslogDeviceMatcher.getProbe(probeId);
    } catch (probeError) {
      logger.error("Probe syslog ingest: error reading the probe:");
      logger.error(probeError);
    }

    /*
     * A probe row that cannot be read still has its devices: they are
     * found by the probe's id alone. Only "kept for the probe's project"
     * needs the row.
     */
    const matcherProbe: FlowProbe = probe || { id: probeId, projectId: null };

    /*
     * A probe's batch can hold thousands of messages, each read by its
     * project's drop filters, scrub rules and pipelines, and the lookups
     * between them are mostly answered from memory: the event loop is
     * handed back by the time the work took (Common/Server/Utils/EventLoop.ts).
     */
    const eventLoopBudget: EventLoopBudget = new EventLoopBudget();

    // Each message, read, and found whose it is.
    for (const rawMessage of rawMessages) {
      if (eventLoopBudget.isSpent()) {
        await eventLoopBudget.handBack();
      }

      try {
        const syslogMessage: SyslogMessage | null =
          ProbeSyslogIngestService.deserializeSyslogMessage(rawMessage);

        if (!syslogMessage) {
          result.malformed++;
          continue;
        }

        const read: ReadProbeSyslogMessage =
          ProbeSyslogIngestService.readMessage(syslogMessage);

        const normalized: NormalizedSyslogMessage =
          SyslogEventNormalizer.normalize({
            message: read.message,
            content: read.content,
            hostname: read.hostname,
            appName: read.appName,
          });

        const attribution: SyslogAttribution =
          await SyslogDeviceMatcher.attribute(matcherProbe, {
            sourceIpAddress: read.sourceIpAddress,
            identity: normalized.identity,
            headerHostname: normalized.headerHostname,
          });

        const bytes: number =
          ProbeSyslogIngestService.getCountedBytes(syslogMessage);

        if (attribution.devices.length === 0) {
          if (!attribution.unmatchedProjectId) {
            result.droppedUnmatched++;
            continue;
          }

          /*
           * An open port hears more than syslog. Text with no priority
           * that no vendor parser knows, from an address that is no
           * device, has nothing that says it is a log: it is not kept.
           */
          if (!read.hasPriority && !normalized.parserId) {
            result.droppedUnmatched++;
            continue;
          }

          targets.push({
            read: read,
            normalized: normalized,
            projectId: attribution.unmatchedProjectId,
            device: null,
            relay: null,
            matchedBy: null,
            bytes: bytes,
          });

          continue;
        }

        for (const target of attribution.devices) {
          /*
           * A format with no mark of its own is read again now that the
           * device, and so who made it, is known.
           */
          const normalizedForDevice: NormalizedSyslogMessage =
            !normalized.parserId && target.device.vendorText
              ? SyslogEventNormalizer.normalize(
                  {
                    message: read.message,
                    content: read.content,
                    hostname: read.hostname,
                    appName: read.appName,
                  },
                  { deviceVendor: target.device.vendorText },
                )
              : normalized;

          targets.push({
            read: read,
            normalized: normalizedForDevice,
            projectId: target.device.projectId,
            device: target.device,
            relay: target.relay,
            matchedBy: target.matchedBy,
            bytes: bytes,
          });
        }
      } catch (processingError) {
        logger.error("Probe syslog ingest: error processing message:");
        logger.error(processingError);
      }
    }

    /*
     * Each project's drop filters, scrub rules and pipelines, read before
     * its share is counted: a project whose scrub rules cannot be read
     * (#12550) fails the whole batch - answered 503, for the probe to send
     * again - before anything of it is counted or written.
     */
    await ProbeSyslogIngestService.prepareLogProcessing(
      targets,
      processingContextCache,
    );

    // Each project's share of the batch, against its budgets (#10716).
    const budgets: Map<string, ProbeSyslogProjectBudget> =
      await ProbeSyslogIngestService.admitProjects(targets);

    // The logs each project has room for.
    for (const target of targets) {
      if (eventLoopBudget.isSpent()) {
        await eventLoopBudget.handBack();
      }

      try {
        const budget: ProbeSyslogProjectBudget | undefined = budgets.get(
          target.projectId.toString(),
        );

        if (budget && !budget.isAdmitted) {
          result.droppedByBudget++;
          continue;
        }

        const serviceName: string = target.device?.name || DEFAULT_SERVICE_NAME;
        const serviceMetadata: TelemetryServiceMetadata =
          await ProbeSyslogIngestService.getServiceMetadata({
            projectId: target.projectId,
            serviceName: serviceName,
            serviceCache: serviceCache,
          });

        /*
         * Whose log this is (TelemetryIngestAttribution): offered with its
         * device's service, message by message - a service already offered
         * adds the message to its count, as syslog's lines are. A used-up
         * budget of its team or a label drops it; the rest of the batch is
         * stored.
         */
        if (
          budget?.attribution &&
          !(await budget.attribution.admitResource({
            primaryEntityId: serviceMetadata.primaryEntityId,
            primaryEntityType: serviceMetadata.primaryEntityType,
            name: serviceName,
            records: 1,
          }))
        ) {
          budget.meter?.recordDroppedRows();
          result.droppedByBudget++;
          continue;
        }

        const row: JSONObject | null =
          await ProbeSyslogIngestService.buildLogRow({
            read: target.read,
            normalized: target.normalized,
            probeId: probeId,
            projectId: target.projectId,
            device: target.device,
            relay: target.relay,
            matchedBy: target.matchedBy,
            serviceCache: serviceCache,
            processingContextCache: processingContextCache,
          });

        if (!row) {
          budget?.meter?.recordDroppedRows();
          result.droppedByFilter++;
          continue;
        }

        dbLogs.push(row);
        budget?.meter?.recordRow({
          tableName: AnalyticsTableName.Log,
          row: row,
        });

        if (!target.device) {
          result.keptUnmatched++;
        }
      } catch (processingError) {
        logger.error("Probe syslog ingest: error processing message:");
        logger.error(processingError);
      }
    }

    // Each project's attribution, counted in one round trip, before its logs are stored.
    for (const budget of budgets.values()) {
      await budget.attribution?.settle();
    }

    if (dbLogs.length > 0) {
      await LogService.insertJsonRows(dbLogs);
      /*
       * The project's first logs, once ClickHouse took them, as the fan-in
       * writer keeps them for every other log (#6897): a network device's
       * syslog is in the Logs explorer like any app's.
       */
      TelemetryMilestones.markInserted(AnalyticsTableName.Log, dbLogs);
    }

    /*
     * Reconcile each project's arrival charge to the billable ClickHouse row
     * bytes actually stored (or 0 when filters / team budgets dropped all
     * rows), so probe syslog budgets match billed ClickHouse bytes too.
     */
    for (const budget of budgets.values()) {
      if (budget.gateCharge && budget.meter?.hasStoredBytesMeasurement()) {
        await TelemetryIngestionBudget.reconcile({
          charge: budget.gateCharge,
          storedBytes: budget.meter.getTotalStoredBytes(),
        });
      }
    }

    // The logs are stored: each project's hashed addresses go to the vault, on their own.
    for (const context of Object.values(processingContextCache)) {
      context.addressVault?.write();
      context.userVault?.write();
    }

    result.written = dbLogs.length;

    logger.debug(
      `Probe syslog ingest: wrote ${result.written} log(s) for probe ${probeId.toString()} (${result.keptUnmatched} from addresses that are no device yet, ${result.droppedUnmatched} dropped with no project to keep them, ${result.malformed} malformed, ${result.droppedByFilter} dropped by a filter, ${result.droppedByBudget} dropped by a used-up budget).`,
    );

    return result;
  }

  /*
   * What a forwarded message counts against its project's logs budget: the
   * line as the device sent it (raw), or - from a probe older than raw - its
   * text. A message for several devices counts in each one's project: each
   * stores a log of it.
   */
  public static getCountedBytes(message: SyslogMessage): number {
    return Buffer.byteLength(message.raw || message.message || "", "utf8");
  }

  /*
   * EACH PROJECT'S SHARE OF A PROBE'S BATCH, AGAINST ITS BUDGETS (#10716).
   *
   * The probe forwards what a network hears, for devices of any number of
   * projects, so a batch is decided project by project: each project's share
   * - the lines of its devices, and those from no device kept for the
   * probe's project - against its daily logs budget, as every other log is
   * counted. In Drop mode, as MQTT and the cloud streams are
   * (TelemetryQueueService.admitToTelemetryIngestionBudget): a probe cannot
   * usefully be refused, so a project over its budget has its share dropped,
   * and counted as dropped, and no per-second rate applies. No ingestion key
   * sent it, so only the project's budget counts it.
   *
   * Then its attribution (TelemetryIngestAttribution): the teams' and labels'
   * budgets of the devices' services, and the usage metrics. What a team's or
   * a label's budget drops is taken back off the project's day, as it is for
   * every log.
   *
   * A project with no budget in force and no team or label budget or usage
   * metrics costs a few lookups in in-process caches, and nothing is read
   * from Valkey. Never throws: a budget that cannot be read admits its
   * share, uncounted.
   */
  private static async admitProjects(
    targets: Array<ProbeSyslogTarget>,
  ): Promise<Map<string, ProbeSyslogProjectBudget>> {
    const shares: Map<string, { projectId: ObjectID; bytes: number }> =
      new Map();

    for (const target of targets) {
      const key: string = target.projectId.toString();
      const share: { projectId: ObjectID; bytes: number } = shares.get(key) || {
        projectId: target.projectId,
        bytes: 0,
      };

      share.bytes += target.bytes;
      shares.set(key, share);
    }

    const budgets: Map<string, ProbeSyslogProjectBudget> = new Map();
    const now: Date = OneUptimeDate.getCurrentDate();

    for (const [key, share] of shares) {
      const admission: TelemetryIngestionBudgetAdmission =
        await TelemetryIngestionBudget.admit({
          projectId: share.projectId,
          signal: ProductType.Logs,
          ingestionKeyPolicy: null,
          mode: TelemetryIngestionBudgetAdmissionMode.Drop,
          measure: (): TelemetryIngestBodySize => {
            return { bytes: share.bytes, isExact: true };
          },
          now: now,
        });

      if (admission.refusal) {
        budgets.set(key, {
          isAdmitted: false,
          attribution: null,
          gateCharge: null,
          meter: null,
        });
        continue;
      }

      const gateCharge: TelemetryIngestionBudgetJobCharge | null =
        admission.charge
          ? TelemetryIngestionBudget.toJobCharge(admission.charge)
          : null;
      const entry: ProbeSyslogProjectBudget = {
        isAdmitted: true,
        attribution: await TelemetryIngestAttribution.forBatch({
          projectId: share.projectId,
          signal: ProductType.Logs,
          bytes: share.bytes,
          receivedAt: now,
          gateCharge: gateCharge,
          now: now,
        }),
        gateCharge: gateCharge,
        meter: null,
      };

      if (gateCharge || entry.attribution) {
        entry.meter = new TelemetryIngestionBudgetBatchMeter({
          attribution: entry.attribution,
          reconcilesGateCharge: Boolean(gateCharge),
        });
      }

      budgets.set(key, entry);
    }

    return budgets;
  }

  // The telemetry service a device's logs are filed under, once a batch.
  private static async getServiceMetadata(data: {
    projectId: ObjectID;
    serviceName: string;
    serviceCache: Dictionary<TelemetryServiceMetadata>;
  }): Promise<TelemetryServiceMetadata> {
    const serviceCacheKey: string = `${data.projectId.toString()}:${data.serviceName}`;

    if (!data.serviceCache[serviceCacheKey]) {
      data.serviceCache[serviceCacheKey] =
        await OTelIngestService.telemetryServiceFromName({
          serviceName: data.serviceName,
          projectId: data.projectId,
        });
    }

    return data.serviceCache[serviceCacheKey]!;
  }

  /*
   * Rebuilds a SyslogMessage from the JSON the probe POSTed. Dates arrive
   * as ISO strings; a missing or unparseable timestamp falls back to
   * receivedAt, and a missing receivedAt falls back to now.
   */
  public static deserializeSyslogMessage(
    raw: JSONObject | null | undefined,
  ): SyslogMessage | null {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return null;
    }

    const sourceIpAddress: string =
      typeof raw["sourceIpAddress"] === "string"
        ? raw["sourceIpAddress"].trim()
        : "";

    const facility: number = Number(raw["facility"]);
    const severity: number = Number(raw["severity"]);

    if (
      !sourceIpAddress ||
      typeof raw["message"] !== "string" ||
      raw["facility"] === null ||
      raw["severity"] === null ||
      isNaN(facility) ||
      isNaN(severity)
    ) {
      return null;
    }

    const receivedAt: Date = parseDateOrDefault(
      raw["receivedAt"],
      OneUptimeDate.getCurrentDate(),
    );

    const message: SyslogMessage = {
      sourceIpAddress: sourceIpAddress,
      facility: facility,
      severity: severity,
      timestamp: parseDateOrDefault(raw["timestamp"], receivedAt),
      hostname: trimmedOrUndefined(raw["hostname"]),
      appName: trimmedOrUndefined(raw["appName"]),
      message: raw["message"],
      receivedAt: receivedAt,
    };

    if (typeof raw["raw"] === "string" && raw["raw"].trim()) {
      message.raw = raw["raw"].slice(0, MAX_SYSLOG_RAW_LENGTH);
    }

    return message;
  }

  /*
   * A message's header and text. A probe that sends the line as it arrived
   * has it read here, by the reader the HTTP syslog path uses, so both keep
   * the same fields (structured data, process and message id) and vendor
   * parsers get the text with its tag. An older probe sends what it read
   * itself, and that is used as it is.
   *
   * The time is the probe's reading either way: an RFC 3164 timestamp has
   * no zone, and the probe sits where the device does.
   */
  public static readMessage(message: SyslogMessage): ReadProbeSyslogMessage {
    const parsed: ParsedSyslogMessage | null = message.raw
      ? parseSyslogMessage(message.raw)
      : null;

    if (!parsed) {
      const read: ReadProbeSyslogMessage = {
        sourceIpAddress: message.sourceIpAddress,
        facility: message.facility,
        severity: message.severity,
        hasPriority: true,
        timestamp: message.timestamp,
        receivedAt: message.receivedAt,
        headerFormat: null,
        hostname: message.hostname,
        appName: message.appName,
        message: message.message,
      };

      /*
       * The probe split "tag: text" into the app name and the message; a
       * vendor whose format starts at the tag needs them together again.
       */
      if (message.appName) {
        read.content = `${message.appName}: ${message.message}`;
      }

      return read;
    }

    const hasPriority: boolean =
      parsed.priority !== undefined &&
      parsed.facility !== undefined &&
      parsed.severity !== undefined;

    return {
      sourceIpAddress: message.sourceIpAddress,
      facility: hasPriority ? parsed.facility! : DEFAULT_SYSLOG_FACILITY,
      severity: hasPriority ? parsed.severity! : DEFAULT_SYSLOG_SEVERITY,
      hasPriority: hasPriority,
      timestamp: message.timestamp,
      receivedAt: message.receivedAt,
      headerFormat: getSyslogHeaderFormat(parsed),
      hostname: parsed.hostname,
      appName: parsed.appName,
      procId: parsed.procId,
      msgId: parsed.msgId,
      structuredDataRaw: parsed.structuredDataRaw,
      structuredData: parsed.structuredData,
      message: parsed.message,
      content: parsed.content,
    };
  }

  /*
   * The time a log is stored under.
   *
   * A message that arrives as it is written - the device's time and the
   * probe's agree to within five minutes - is stored at the time the probe
   * received it. The probe's clock is one clock for every device it
   * hears; it has milliseconds where most devices' timestamps have whole
   * seconds; and it runs in the order things arrived. So a link that goes
   * down and comes back within a second is stored in that order, and a
   * device whose clock is four minutes behind does not file its events
   * where a monitor's last five minutes are about to move on from.
   *
   * A message older than that was held back before it was sent: a sender
   * that buffered while its link was down. Its own time is the only record
   * of when it happened, and is believed when it names its zone (RFC 5424)
   * and is no older than a buffer can be.
   *
   * Anything else is a clock that cannot be believed - hours off with no
   * zone (a device in another time zone), in the future, or older than a
   * week. The log is stored at the time it was received, and the device's
   * time is kept beside it.
   *
   * The time it was received is the probe's, unless the probe's own clock
   * disagrees with the server's: then it is the server's.
   */
  public static resolveLogTime(data: {
    timestamp: Date;
    receivedAt: Date;
    headerFormat: SyslogHeaderFormat | null;
    now: Date;
  }): ResolvedLogTime {
    const now: number = data.now.getTime();
    const deviceTime: number = data.timestamp.getTime();

    const received: Date =
      Math.abs(data.receivedAt.getTime() - now) <= MAX_DEVICE_CLOCK_SKEW_IN_MS
        ? data.receivedAt
        : data.now;

    // The probe had no time to read: the timestamp IS the time it received.
    if (deviceTime === data.receivedAt.getTime()) {
      return { time: received, deviceTime: null };
    }

    const behind: number = received.getTime() - deviceTime;

    if (Math.abs(behind) <= MAX_DEVICE_CLOCK_SKEW_IN_MS) {
      return { time: received, deviceTime: null };
    }

    if (
      data.headerFormat === SyslogHeaderFormat.Rfc5424 &&
      behind > 0 &&
      behind <= MAX_BUFFERED_MESSAGE_AGE_IN_MS
    ) {
      return { time: data.timestamp, deviceTime: null };
    }

    return { time: received, deviceTime: data.timestamp };
  }

  /*
   * The log row of one message for one device (or, with no device, for
   * the project that keeps it), after drop filters, scrub rules and
   * pipelines. Null when a drop filter discards it.
   */
  private static async buildLogRow(data: {
    read: ReadProbeSyslogMessage;
    normalized: NormalizedSyslogMessage;
    probeId: ObjectID;
    projectId: ObjectID;
    device: SyslogDevice | null;
    relay: SyslogDevice | null;
    matchedBy: SyslogDeviceMatchKind | null;
    serviceCache: Dictionary<TelemetryServiceMetadata>;
    processingContextCache: Dictionary<LogProcessingContext>;
  }): Promise<JSONObject | null> {
    const read: ReadProbeSyslogMessage = data.read;
    const projectId: ObjectID = data.projectId;
    const serviceName: string = data.device?.name || DEFAULT_SERVICE_NAME;

    const serviceMetadata: TelemetryServiceMetadata =
      await ProbeSyslogIngestService.getServiceMetadata({
        projectId: projectId,
        serviceName: serviceName,
        serviceCache: data.serviceCache,
      });

    /*
     * A line without a priority says nothing about its severity itself;
     * a vendor's format may (RouterOS's topics, a CEF severity).
     */
    const severity: number =
      !read.hasPriority && isSyslogSeverity(data.normalized.severity)
        ? data.normalized.severity
        : read.severity;

    const severityInfo: LogSeverityOfSyslog = mapSyslogSeverity(severity);
    const ingestionDate: Date = OneUptimeDate.getCurrentDate();

    const logTime: ResolvedLogTime = ProbeSyslogIngestService.resolveLogTime({
      timestamp: read.timestamp,
      receivedAt: read.receivedAt,
      headerFormat: read.headerFormat,
      now: ingestionDate,
    });

    const attributes: Dictionary<AttributeType | Array<AttributeType>> =
      ProbeSyslogIngestService.buildAttributes({
        read: read,
        severity: severity,
        normalized: data.normalized,
        probeId: data.probeId,
        device: data.device,
        relay: data.relay,
        matchedBy: data.matchedBy,
        serviceMetadata: serviceMetadata,
        serviceName: serviceName,
        deviceTime: logTime.deviceTime,
      });

    /*
     * Which device an event is about, in words: its name here, else the
     * name it gives itself, else its address. Set on every event, so one
     * device's can be told from another's - and alerted on apart - before
     * the device has been added.
     */
    const eventDevice: string =
      data.device?.name ||
      data.normalized.identity.hostname ||
      data.normalized.headerHostname ||
      read.sourceIpAddress;

    markNetworkEvent(attributes as JSONObject, { device: eventDevice });

    const retentionDays: number = resolveTelemetryRetentionInDays({
      pillar: "logs",
      bucketKey: severityInfo.text,
      serviceConfig: serviceMetadata.serviceRetentionConfig,
      serviceRetentionInDays: serviceMetadata.serviceRetentionInDays,
      projectConfig: serviceMetadata.projectRetentionConfig,
      projectRetentionInDays: serviceMetadata.projectRetentionInDays,
    });

    const retentionDate: Date = OneUptimeDate.addRemoveDurationInDays(
      ingestionDate,
      retentionDays,
    );

    let logRow: JSONObject = {
      _id: ObjectID.generateTimeOrdered().toString(),
      createdAt: OneUptimeDate.toClickhouseDateTime(ingestionDate),
      projectId: projectId.toString(),
      primaryEntityId: serviceMetadata.primaryEntityId.toString(),
      primaryEntityType: serviceMetadata.primaryEntityType,
      entityKeys: serviceMetadata.entityKeys || [],
      ...getScalarEntityKeyColumns(serviceMetadata),
      time: OneUptimeDate.toClickhouseDateTime64(logTime.time),
      timeUnixNano: Math.trunc(
        OneUptimeDate.toUnixNano(logTime.time),
      ).toString(),
      severityNumber: severityInfo.number,
      severityText: severityInfo.text,
      attributes: attributes,
      attributeKeys: TelemetryUtil.getAttributeKeys(attributes),
      traceId: "",
      spanId: "",
      body: read.message,
      retentionDate: OneUptimeDate.toClickhouseDateTime(retentionDate),
    } satisfies JSONObject;

    /*
     * Same log-processing stage as the OTLP / HTTP-syslog paths, in the
     * same order: drop filter (skip the row entirely), then sensitive
     * data scrubbing, then pipeline processors. What the parsers read is
     * already on the row, so a filter, a scrub rule and a pipeline can all
     * use it - and a pipeline can name an event the parsers do not know.
     */
    const processingContext: LogProcessingContext =
      await ProbeSyslogIngestService.getLogProcessingContext(
        projectId,
        data.processingContextCache,
      );

    const processed: JSONObject | null = PatternWorkScope.run(
      processingContext.patternWork,
      (): JSONObject | null => {
        if (
          processingContext.dropFilters.length > 0 &&
          LogDropFilterService.shouldDropLog(
            logRow,
            processingContext.dropFilters,
          )
        ) {
          return null;
        }

        /*
         * syslog.structured.raw is put together again from what the rules
         * left of each parameter (Common/Utils/Syslog/SyslogRawCopies,
         * #9039).
         */
        if (processingContext.scrubRules.length > 0) {
          logRow = SyslogRawCopies.scrubLog({
            logRow: logRow,
            scrub: (row: JSONObject): JSONObject => {
              return LogScrubRuleService.scrubLog(
                row,
                processingContext.scrubRules,
                processingContext.addressVault,
                { hashedUsers: processingContext.userVault },
              );
            },
          });
        }

        if (processingContext.pipelines.length > 0) {
          logRow = LogPipelineService.processLog(
            logRow,
            processingContext.pipelines,
          );
        }

        return logRow;
      },
    );

    if (processed === null) {
      return null;
    }

    logRow = processed;

    // An event a pipeline named is a network event like a built-in one.
    const finalAttributes: JSONObject | undefined = logRow["attributes"] as
      | JSONObject
      | undefined;

    if (markNetworkEvent(finalAttributes, { device: eventDevice })) {
      logRow["attributeKeys"] = TelemetryUtil.getAttributeKeys(finalAttributes);
    }

    return logRow;
  }

  private static buildAttributes(data: {
    read: ReadProbeSyslogMessage;
    severity: number;
    normalized: NormalizedSyslogMessage;
    probeId: ObjectID;
    device: SyslogDevice | null;
    relay: SyslogDevice | null;
    matchedBy: SyslogDeviceMatchKind | null;
    serviceMetadata: TelemetryServiceMetadata;
    serviceName: string;
    deviceTime: Date | null;
  }): Dictionary<AttributeType | Array<AttributeType>> {
    const read: ReadProbeSyslogMessage = data.read;

    /*
     * What the message says goes in first, and what ingest knows goes in
     * over it: nothing a line carries can replace where it came from or
     * which device it was matched to.
     */
    const attributes: Dictionary<AttributeType | Array<AttributeType>> = {
      ...data.normalized.attributes,
    };

    if (read.structuredDataRaw) {
      attributes[SyslogAttribute.StructuredRaw] = read.structuredDataRaw;
    }

    for (const [sdId, params] of Object.entries(read.structuredData || {})) {
      for (const [key, value] of Object.entries(params)) {
        attributes[syslogStructuredDataAttributeKey(sdId, key)] = value;
      }
    }

    Object.assign(
      attributes,
      TelemetryUtil.getAttributesForServiceIdAndServiceName({
        serviceId: data.serviceMetadata.primaryEntityId,
        serviceName: data.serviceName,
      }),
    );

    attributes[SyslogAttribute.SourceIp] = read.sourceIpAddress;
    attributes[SyslogAttribute.FacilityCode] = read.facility;
    attributes[SyslogAttribute.FacilityName] = getSyslogFacilityLabel(
      read.facility,
    );
    attributes[SyslogAttribute.SeverityCode] = data.severity;
    attributes[SyslogAttribute.SeverityName] = getSyslogSeverityLabel(
      data.severity,
    );
    attributes["probe.id"] = data.probeId.toString();

    if (read.hostname) {
      attributes[SyslogAttribute.Hostname] = read.hostname;
    }

    if (read.appName) {
      attributes[SyslogAttribute.AppName] = read.appName;
    }

    if (read.procId) {
      attributes[SyslogAttribute.ProcessId] = read.procId;
    }

    if (read.msgId) {
      attributes[SyslogAttribute.MessageId] = read.msgId;
    }

    if (data.deviceTime) {
      attributes[SyslogAttribute.DeviceTime] = data.deviceTime.toISOString();
    }

    // Whatever the message said under these names, ingest decides them.
    for (const key of [
      "networkDevice.id",
      "networkDevice.name",
      NetworkEventAttribute.Device,
      SyslogAttribute.MatchedBy,
      SyslogAttribute.RelayId,
      SyslogAttribute.RelayName,
      SyslogAttribute.Unmatched,
    ]) {
      delete attributes[key];
    }

    if (!data.device) {
      attributes[SyslogAttribute.Unmatched] = true;

      return attributes;
    }

    attributes["networkDevice.id"] = data.device.id.toString();

    if (data.device.name) {
      attributes["networkDevice.name"] = data.device.name;
    }

    if (
      data.matchedBy &&
      data.matchedBy !== SyslogDeviceMatchKind.SourceAddress
    ) {
      attributes[SyslogAttribute.MatchedBy] = data.matchedBy;
    }

    if (data.relay) {
      attributes[SyslogAttribute.RelayId] = data.relay.id.toString();

      if (data.relay.name) {
        attributes[SyslogAttribute.RelayName] = data.relay.name;
      }
    }

    return attributes;
  }

  /*
   * The log processing of every project with a share of the batch, loaded
   * into `cache` at once, each project's on its own. Rejects with
   * ScrubRulesUnreadableError when one project's scrub rules cannot be
   * read (#12550).
   */
  private static async prepareLogProcessing(
    targets: Array<ProbeSyslogTarget>,
    cache: Dictionary<LogProcessingContext>,
  ): Promise<void> {
    const projectIds: Map<string, ObjectID> = new Map<string, ObjectID>();

    for (const target of targets) {
      projectIds.set(target.projectId.toString(), target.projectId);
    }

    await Promise.all(
      Array.from(projectIds.values()).map(
        (projectId: ObjectID): Promise<LogProcessingContext> => {
          return ProbeSyslogIngestService.getLogProcessingContext(
            projectId,
            cache,
          );
        },
      ),
    );
  }

  /*
   * Per-project log-processing rules (drop filters, scrub rules,
   * pipelines), loaded once per project per batch so probe-forwarded
   * syslog goes through the same processing stage as the OTLP and
   * HTTP-syslog paths.
   */
  private static async getLogProcessingContext(
    projectId: ObjectID,
    cache: Dictionary<LogProcessingContext>,
  ): Promise<LogProcessingContext> {
    const cacheKey: string = projectId.toString();

    if (cache[cacheKey]) {
      return cache[cacheKey]!;
    }

    // Compiling the project's patterns counts against its allowance too.
    const patternWork: PatternWorkAllowance =
      PatternWorkAllowance.forTelemetryBatch();

    let context: LogProcessingContext = {
      pipelines: [],
      dropFilters: [],
      scrubRules: [],
      addressVault: null,
      userVault: null,
      patternWork: patternWork,
    };

    try {
      context = await PatternWorkScope.run(
        patternWork,
        async (): Promise<LogProcessingContext> => {
          // All at once, each on its own (#12281).
          const [pipelines, dropFilters, scrubRules]: [
            Array<LoadedPipeline>,
            Array<LoadedLogDropFilter>,
            Awaited<ReturnType<typeof LogScrubRuleService.loadScrubRules>>,
          ] = await Promise.all([
            loadProjectConfigOrNone({
              surface: "Probe syslog ingest",
              what: "log pipelines",
              projectId: projectId,
              load: (): Promise<Array<LoadedPipeline>> => {
                return LogPipelineService.loadPipelines(projectId);
              },
              none: [],
            }),
            loadProjectConfigOrNone({
              surface: "Probe syslog ingest",
              what: "log drop filters",
              projectId: projectId,
              load: (): Promise<Array<LoadedLogDropFilter>> => {
                return LogDropFilterService.loadDropFilters(projectId);
              },
              none: [],
            }),
            loadProjectConfigOrNone({
              surface: "Probe syslog ingest",
              what: "log scrub rules",
              projectId: projectId,
              load: (): Promise<
                Awaited<ReturnType<typeof LogScrubRuleService.loadScrubRules>>
              > => {
                return LogScrubRuleService.loadScrubRules(projectId);
              },
              none: [],
            }),
          ]);

          // The two vaults are independent: started at once, as OTLP logs' are.
          const [addressVault, userVault]: [
            SecurityAddressVaultBatch | null,
            SecurityUserVaultBatch | null,
          ] = await Promise.all([
            SecurityAddressVaultWriter.startBatch({
              projectId: projectId,
              signal: "log",
              scrubRules: scrubRules,
            }),
            SecurityUserVaultWriter.startBatch({
              projectId: projectId,
              signal: "log",
              scrubRules: scrubRules,
            }),
          ]);

          return {
            pipelines: pipelines,
            dropFilters: dropFilters,
            scrubRules: scrubRules,
            addressVault: addressVault,
            userVault: userVault,
            patternWork: patternWork,
          };
        },
      );
    } catch (loadError) {
      /*
       * Scrub rules the project is known to have, never read on this
       * server and unreadable now: the batch is not stored without them
       * (#12550).
       */
      if (isScrubRulesUnreadable(loadError)) {
        throw loadError;
      }

      /*
       * Any other config lookup error must never fail ingest. Each
       * configuration already answers none on its own when it cannot be
       * read.
       */
      logger.error(
        `Probe syslog ingest: could not prepare the log processing of project ${projectId.toString()}:`,
      );
      logger.error(loadError);
    }

    cache[cacheKey] = context;

    return context;
  }
}
