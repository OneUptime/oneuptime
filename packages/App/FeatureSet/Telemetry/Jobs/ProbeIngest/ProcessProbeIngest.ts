import TelemetryQueueService, {
  ProbeIngestJobData,
  IncomingEmailJobData,
} from "../../Services/Queue/TelemetryQueueService";
import logger, { LogAttributes } from "Common/Server/Utils/Logger";
import BadDataException from "Common/Types/Exception/BadDataException";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import {
  isNonActionableIngestError,
  logMonitorEvaluationError,
} from "Common/Server/Utils/Monitor/NonActionableIngestError";
import OneUptimeDate from "Common/Types/Date";
import MonitorTestService, {
  MONITOR_TEST_NOT_HANDED_TO_PROBE_MESSAGE,
} from "Common/Server/Services/MonitorTestService";
import MonitorTest from "Common/Models/DatabaseModels/MonitorTest";
import MonitorRecordEvidence from "Common/Server/Utils/Monitor/MonitorRecordEvidence";
import MonitorCheckSecretValues from "Common/Server/Utils/Monitor/MonitorCheckSecretValues";
import MonitorTestEvaluation from "Common/Server/Utils/Monitor/MonitorTestEvaluation";
import MonitorEvaluationSummary from "Common/Types/Monitor/MonitorEvaluationSummary";
import ProbeReportIdentity, {
  NamedProbe,
} from "Common/Server/Utils/Probe/ProbeReportIdentity";
import MonitorService from "Common/Server/Services/MonitorService";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import MonitorUrlInText from "Common/Utils/Monitor/MonitorUrlInText";
import { ProbeCapabilityUtil } from "Common/Types/Probe/ProbeCapability";
import IncomingEmailMonitorRequest from "Common/Types/Monitor/IncomingEmailMonitor/IncomingEmailMonitorRequest";
import MonitorType from "Common/Types/Monitor/MonitorType";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import SnmpTrap from "Common/Types/Monitor/SnmpMonitor/SnmpTrap";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorPauseState, {
  MONITOR_PAUSE_FLAGS_SELECT,
  MonitorPauseReason,
} from "Common/Utils/Monitor/MonitorPauseState";
import { MONITOR_NOT_EVALUATED_SELECT } from "Common/Server/Utils/Monitor/MonitorNotEvaluated";
import { MonitorStepProbeResponse } from "Common/Models/DatabaseModels/MonitorProbe";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import SnmpTrapInterfaceName from "Common/Server/Utils/Monitor/SnmpTrapInterfaceName";
import SnmpTrapContextRouting from "Common/Server/Utils/Monitor/SnmpTrapContextRouting";
import SnmpTrapDeviceSelection, {
  SnmpTrapSourceTiers,
} from "Common/Server/Utils/Monitor/SnmpTrapDeviceSelection";
import SnmpTrapUnmatchedHome, {
  SnmpTrapUnmatchedHomeResult,
} from "Common/Server/Utils/Monitor/SnmpTrapUnmatchedHome";
import NetworkDeviceHydrationUtil, {
  NetworkDevicePollMode,
} from "Common/Server/Utils/Monitor/NetworkDeviceHydrationUtil";
import NetworkDeviceWalkUtil, {
  NetworkDevicePingResult,
} from "Common/Server/Utils/Monitor/NetworkDeviceWalkUtil";
import SnmpMonitorResponse from "Common/Types/Monitor/SnmpMonitor/SnmpMonitorResponse";
import SnmpTrapLogWriter from "../../Services/SnmpTrapLogWriter";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import { JSONObject } from "Common/Types/JSON";
import ExceptionMessages from "Common/Types/Exception/ExceptionMessages";
import {
  redactGeneratedInboundAddressKeys,
  redactMonitorEmailAddress,
  redactMonitorSecret,
} from "Common/Server/Utils/Monitor/MonitorPayloadRedaction";
import { toStorableJson } from "Common/Server/Utils/Database/PostgresStorableValue";
import InboundEmailProviderFactory from "Common/Server/Services/InboundEmail/InboundEmailProviderFactory";
import Select from "Common/Server/Types/Database/Select";
import IncomingEmailWorkflowDelivery from "../../Services/IncomingEmailWorkflowDelivery";
import OnCallPageTiming from "Common/Server/Utils/OnCall/OnCallPageTiming";
import { PingFallbackUtil } from "Common/Types/Probe/PingFallback";
import GlobalProbeReader from "Common/Server/Utils/Probe/GlobalProbeReader";

/*
 * A RESULT HELD TO ITS SENDER, OR REFUSED ONCE (issue #8424).
 *
 * A queued result that names another probe than the one that sent it
 * (PROBE_REPORTS_ONLY_ITS_OWN_RESULTS_MESSAGE), or a job that does not say
 * which probe sent it (REPORTING_PROBE_NOT_KNOWN_MESSAGE), is refused the
 * same way on every attempt: the job's data does not change between them.
 * So the telemetry worker completes the job (isNonActionableIngestError)
 * rather than failing it three times with an error and a stack each, and
 * the refusal is logged once, here, at warn: a probe that reports another
 * probe's results is misbehaving or tampered with, and this line is where
 * someone sees it. The line names the probe that sent the result and the
 * probe the result named - ids only, never the probe's key, which a job
 * queued before the routes wrote the sender down still carries.
 */

// An id a queued job holds, as a log line may print it: a uuid, or nothing.
function printableId(value: unknown): string | undefined {
  const named: NamedProbe = ProbeReportIdentity.readNamedProbe(value);

  return named.kind === "probe" && ObjectID.isValidUUID(named.probeId)
    ? named.probeId
    : undefined;
}

// The fields of a queued result, as the probe put it on the wire.
function queuedResultFields(jobData: ProbeIngestJobData): JSONObject {
  const result: unknown =
    jobData.probeMonitorResponse?.["probeMonitorResponse"];

  return result && typeof result === "object" && !Array.isArray(result)
    ? (result as JSONObject)
    : {};
}

// What a refused result was, for the log line and its attributes.
function describeQueuedResult(jobData: ProbeIngestJobData): {
  what: string;
  attributes: LogAttributes;
} {
  const resultFields: JSONObject = queuedResultFields(jobData);

  if (jobData.jobType === "monitor-test") {
    const testId: string | undefined = printableId(jobData.testId);

    return {
      what: `a result for monitor test ${testId || "(no test named)"}`,
      attributes: { monitorTestId: testId },
    };
  }

  const monitorId: string | undefined = printableId(resultFields["monitorId"]);

  return {
    what: `a check result for monitor ${monitorId || "(no monitor named)"}`,
    attributes: { monitorId: monitorId },
  };
}

/*
 * The probe that sent a queued result, as the route wrote it down. A job
 * that does not say is refused, never guessed from the result - logged
 * once, naming what the result itself names.
 */
function readSenderOfResult(jobData: ProbeIngestJobData): ObjectID {
  const queuedResult: JSONObject | undefined = jobData.probeMonitorResponse;

  try {
    return ProbeReportIdentity.readSender(queuedResult?.["probeId"]);
  } catch (err) {
    const { what, attributes } = describeQueuedResult(jobData);
    const named: string | undefined = printableId(
      queuedResultFields(jobData)["probeId"],
    );

    logger.warn(
      `${what.charAt(0).toUpperCase()}${what.slice(1)} was queued without the probe that sent it${
        named ? ` (the result names probe ${named})` : ""
      }. No probe can be held to it, so the result was refused.`,
      { ...attributes, resultProbeId: named } as LogAttributes,
    );

    throw err;
  }
}

/*
 * Holds a queued result to the probe that sent it
 * (ProbeReportIdentity.bindResultToSender). A result that names another
 * probe, or a probe id that cannot be read, is refused - logged once,
 * naming the probe that sent it and the probe it named.
 */
function bindResultToSender(data: {
  jobData: ProbeIngestJobData;
  probeResponse: ProbeMonitorResponse;
  reportingProbeId: ObjectID;
}): void {
  try {
    ProbeReportIdentity.bindResultToSender(
      data.probeResponse,
      data.reportingProbeId,
    );
  } catch (err) {
    const { what, attributes } = describeQueuedResult(data.jobData);
    // A refused result keeps the probe it named: the sender is never written in.
    const namedId: string | undefined = printableId(data.probeResponse.probeId);
    const sender: string = ProbeReportIdentity.normalize(
      data.reportingProbeId,
    ).toString();

    logger.warn(
      `Probe ${sender} sent ${what} that names ${
        namedId ? `probe ${namedId}` : "a probe id that cannot be read"
      }. A probe can only report its own results, so the result was refused.`,
      {
        ...attributes,
        probeId: sender,
        resultProbeId: namedId,
      } as LogAttributes,
    );

    throw err;
  }
}

/*
 * A Ping or IP check the probe made over TCP port 80, as it cannot ping,
 * kept with what its ICMP self-check found only when the probe is a
 * project's own (PingFallbackUtil.toKept, #13049). A global probe checks
 * the monitors of every project that picks it, and its self-check is for
 * the server's admins, so its result leaves it out and says it is a global
 * probe's. When whose probe it is cannot be read, the self-check is left
 * out too, and the result is kept all the same.
 */
async function keepPingFallback(data: {
  probeResponse: ProbeMonitorResponse;
  reportingProbeId: ObjectID;
}): Promise<void> {
  if (!data.probeResponse.pingFallback) {
    return;
  }

  let isGlobalProbe: boolean | null = null;

  try {
    isGlobalProbe = await GlobalProbeReader.isGlobalProbe(
      data.reportingProbeId,
    );
  } catch (err) {
    const probeId: string = data.reportingProbeId.toString();

    logger.warn(
      `Could not read whether probe ${probeId} is a global probe, so its check over TCP port 80 is kept without what its ICMP self-check found.`,
      { probeId: probeId } as LogAttributes,
    );
    logger.debug(err);
  }

  data.probeResponse.pingFallback = PingFallbackUtil.toKept(
    data.probeResponse.pingFallback,
    { isGlobalProbe: isGlobalProbe },
  );
}

/*
 * One probe's check result, or one step of a monitor test it ran.
 *
 * The result is the probe's that sent it (ProbeReportIdentity): the route
 * wrote that probe beside the result, as it authenticated - a job queued
 * before the route did carries the whole request body, whose top-level
 * probeId is the one the probe authenticated with. A result that names
 * another probe is refused; one that names none becomes the sender's. It is
 * then recorded only where that probe was asked to look: a monitor it checks
 * (MonitorResource, told the reporting probe) or a test handed to it
 * (MonitorTestService keys the write on the probe). A check it made over
 * TCP port 80 keeps its self-check only if it is a project's own probe
 * (keepPingFallback).
 */
export async function processProbeFromQueue(
  jobData: ProbeIngestJobData,
): Promise<void> {
  const queuedResult: JSONObject | undefined = jobData.probeMonitorResponse;

  const reportingProbeId: ObjectID = readSenderOfResult(jobData);

  /*
   * Every URL in what the probe says of the check - its failure cause, each
   * attempt's, why its request failed - by its scheme, host and port alone
   * (MonitorUrlInText, #10785): the server filled the monitor's secrets
   * into the URL it handed the probe, and a custom probe from before this
   * wrote that URL whole into its errors. Everything below reads the check
   * as written here: the monitor's logs and summary, an incident's root
   * cause and its notifications' templates, a Test Monitor run's result.
   */
  const probeResponse: ProbeMonitorResponse =
    MonitorUrlInText.writeProbeResponse(
      JSONFunctions.deserialize(
        queuedResult?.["probeMonitorResponse"] as JSONObject,
      ) as unknown as ProbeMonitorResponse,
    );

  if (!probeResponse) {
    throw new BadDataException("ProbeMonitorResponse not found");
  }

  bindResultToSender({
    jobData: jobData,
    probeResponse: probeResponse,
    reportingProbeId: reportingProbeId,
  });

  await keepPingFallback({
    probeResponse: probeResponse,
    reportingProbeId: reportingProbeId,
  });

  // this is when the resource was ingested.
  probeResponse.ingestedAt = OneUptimeDate.getCurrentDate();

  if (jobData.jobType === "probe-response") {
    /*
     * When the ingest API received the report, before the queue it waited
     * in: a page its evaluation starts is timed from then
     * (OnCallPageTiming) - not from monitoredAt, the probe's own clock.
     */
    OnCallPageTiming.stampMonitorDataReceivedAt(
      probeResponse,
      jobData.ingestionTimestamp,
    );

    // Handle regular probe response
    await MonitorResourceUtil.monitorResource(probeResponse, {
      reportingProbeId: reportingProbeId,
    });
  } else if (jobData.jobType === "monitor-test" && jobData.testId) {
    // Handle monitor test response
    const testId: ObjectID = new ObjectID(jobData.testId);

    if (!testId) {
      throw new BadDataException("TestId not found");
    }

    probeResponse.ingestedAt = OneUptimeDate.getCurrentDate();

    /*
     * save the probe response to the monitor test, as everyone who can read
     * the project's monitors may read it: masked as the monitor's logs are,
     * its destination the one the test was written with rather than the
     * monitor secrets the probe ran it with (MonitorRecordEvidence). A
     * storable copy: one NUL in the response body would make Postgres refuse
     * the jsonb merge.
     */
    const monitorTest: MonitorTest | null =
      await MonitorTestService.findOneById({
        id: testId,
        select: {
          monitorSteps: true,
          monitorType: true,
          projectId: true,
          monitorId: true,
          probeId: true,
        },
        props: {
          isRoot: true,
        },
      });

    /*
     * The values of the monitor secrets the test ran with, hidden wherever
     * the check says them back - a script's error and log lines, a response
     * that echoes the request - before it is judged or kept
     * (MonitorCheckSecretValues, #10825). A monitor's check is read so as
     * MonitorResource reads its monitor.
     */
    const testedCheck: ProbeMonitorResponse = monitorTest
      ? await MonitorCheckSecretValues.hideInMonitorTestCheck({
          check: probeResponse,
          monitorTest: monitorTest,
        })
      : probeResponse;

    /*
     * Which criteria the answer matches, judged as the monitor's checks are
     * and kept with it, so the result can say what would follow (#7074).
     * Only a test handed to this probe is judged - any other is refused
     * below - and read only, never in the result's way: a step that cannot
     * be judged is kept without an evaluation.
     */
    const evaluationSummary: MonitorEvaluationSummary | undefined =
      monitorTest?.probeId?.toString() === reportingProbeId.toString()
        ? await MonitorTestEvaluation.evaluate({
            monitorTest: monitorTest,
            probeResponse: testedCheck,
          })
        : undefined;

    if (evaluationSummary) {
      testedCheck.evaluationSummary = evaluationSummary;
    }

    const stepResponse: MonitorStepProbeResponse = {
      [testedCheck.monitorStepId.toString()]: {
        ...MonitorRecordEvidence.toStoredTestResult({
          probeResponse: testedCheck,
          monitorSteps: monitorTest?.monitorSteps,
        }),
        monitoredAt: OneUptimeDate.getCurrentDate(),
      } as unknown as ProbeMonitorResponse,
    };

    const isRecorded: boolean = await MonitorTestService.mergeStepProbeResponse(
      {
        testId: testId,
        probeId: reportingProbeId,
        monitorStepProbeResponse: stepResponse,
      },
    );

    if (!isRecorded) {
      /*
       * Logged once, at warn, naming the probe and the test: the telemetry
       * worker completes the job rather than retrying it (issue #8539,
       * isNonActionableIngestError). No attempt changes the outcome - the
       * test was re-claimed by another probe after its claim went stale, or
       * it was deleted - so a retry only repeated this line and a stack.
       */
      logger.warn(
        `Probe ${reportingProbeId.toString()} sent a result for monitor test ${testId.toString()}, which was not handed to it or no longer exists. Nothing was recorded.`,
        {
          probeId: reportingProbeId.toString(),
          monitorTestId: testId.toString(),
        } as LogAttributes,
      );

      throw new BadDataException(MONITOR_TEST_NOT_HANDED_TO_PROBE_MESSAGE);
    }
  } else {
    throw new BadDataException(`Invalid job type: ${jobData.jobType}`);
  }
}

const PROBE_BATCH_ITEM_CONCURRENCY: number = 5;

/*
 * Processes a batched probe check payload queued by POST
 * /probe/response/ingest-batch (#11744). Runs items with bounded concurrency
 * so a batch of 50-200 checks finishes quickly without overwhelming the DB
 * pool. Non-actionable errors on individual monitors (archived/disabled/
 * unassigned) never poison the rest of the batch; partial transient failures
 * re-enqueue only the failed items so succeeded checks are not duplicated.
 */
export async function processProbeBatchFromQueue(
  jobData: ProbeIngestJobData,
): Promise<void> {
  const batch:
    | {
        probeId: string;
        probeMonitorResponses: Array<JSONObject>;
      }
    | undefined = jobData.probeMonitorResponses;

  if (!batch || !Array.isArray(batch.probeMonitorResponses)) {
    throw new BadDataException(
      "The probe monitor response batch is missing from the queued job. Retry the request with a valid batch.",
    );
  }

  let reportingProbeId: ObjectID;

  try {
    reportingProbeId = ProbeReportIdentity.readSender(batch.probeId);
  } catch (err) {
    logger.warn(
      "A probe response batch was queued without the probe that sent it. No probe can be held to it, so the batch was refused.",
    );
    throw err;
  }

  const items: Array<JSONObject> = batch.probeMonitorResponses;

  if (items.length === 0) {
    return;
  }

  const failedItems: Array<{ item: JSONObject; error: unknown }> = [];
  let cursor: number = 0;

  const runWorker: () => Promise<void> = async (): Promise<void> => {
    while (cursor < items.length) {
      const index: number = cursor;
      cursor++;

      const item: JSONObject = items[index]!;

      try {
        await processProbeFromQueue({
          jobType: "probe-response",
          ingestionTimestamp: jobData.ingestionTimestamp,
          probeMonitorResponse: {
            probeId: reportingProbeId.toString(),
            probeMonitorResponse: item,
          },
        });
      } catch (err) {
        if (isNonActionableIngestError(err)) {
          continue;
        }

        failedItems.push({ item, error: err });
      }
    }
  };

  const workerCount: number = Math.min(
    PROBE_BATCH_ITEM_CONCURRENCY,
    items.length,
  );
  await Promise.all(
    Array.from({ length: workerCount }, () => {
      return runWorker();
    }),
  );

  if (failedItems.length === 0) {
    return;
  }

  if (failedItems.length === items.length) {
    throw failedItems[0]!.error;
  }

  // Partial failure: re-enqueue only the failed items to avoid duplicating succeeded checks.
  const receivedAt: Date | undefined = jobData.ingestionTimestamp
    ? new Date(jobData.ingestionTimestamp)
    : undefined;

  for (const failed of failedItems) {
    try {
      await TelemetryQueueService.addProbeIngestJob({
        probeId: reportingProbeId,
        probeMonitorResponse: failed.item,
        jobType: "probe-response",
        receivedAt:
          receivedAt && !isNaN(receivedAt.getTime()) ? receivedAt : undefined,
      });
    } catch (requeueErr) {
      logger.error(
        `Failed to re-enqueue failed item from probe batch (${reportingProbeId.toString()}); failing batch for retry.`,
      );
      logger.error(requeueErr);
      throw failed.error;
    }
  }
}

/*
 * A trap's history, in the telemetry Log table (SnmpTrapLogWriter): one row
 * per device it matched. One from an address no device of the probe has is
 * kept as from an unknown source, so its event offers Add as device, where
 * it can be told whose it is - a project probe's own project, or the one
 * project whose credential signed it on a global probe, with the site whose
 * default signed it (#11174, SnmpTrapUnmatchedHome).
 */
async function keepSnmpTrapHistory(data: {
  // The trap as it is kept, without the records that hold its credential.
  snmpTrap: SnmpTrap;
  // The trap as the probe forwarded it, which only matching reads.
  receivedTrap: SnmpTrap;
  probeId: ObjectID;
  matchingDevices: Array<NetworkDevice>;
}): Promise<void> {
  if (data.matchingDevices.length > 0) {
    await SnmpTrapLogWriter.writeTrapLogRows({
      snmpTrap: data.snmpTrap,
      probeId: data.probeId,
      devices: data.matchingDevices,
    });
    return;
  }

  const home: SnmpTrapUnmatchedHomeResult | null =
    await SnmpTrapUnmatchedHome.find({
      probeId: data.probeId,
      trap: data.receivedTrap,
    });

  if (home) {
    await SnmpTrapLogWriter.writeUnmatchedTrapLogRow({
      snmpTrap: data.snmpTrap,
      probeId: data.probeId,
      projectId: home.projectId,
      siteId: home.siteId,
    });
  }
}

/*
 * Fans an SNMP trap out to the SNMP monitors it belongs to: monitors that
 * are (a) assigned to the probe that received the trap and (b) configured
 * with a hostname matching the trap's source IP address (exact match, or
 * via the cached-DNS fallback for devices registered by name). Each match
 * gets an event-driven ProbeMonitorResponse carrying only snmpTrapResponse
 * — MonitorResource evaluates it against trap criteria without touching
 * the monitor's check state.
 *
 * Every trap is also persisted to the telemetry Log table (one row per
 * matched device; unmatched traps land in the project they can be told
 * are theirs) so trap history is queryable — see keepSnmpTrapHistory -
 * unless telemetry ingestion is switched off.
 */
export async function processSnmpTrapFromQueue(
  jobData: ProbeIngestJobData,
): Promise<void> {
  const requestBody: JSONObject | undefined = jobData.snmpTrap;

  if (!requestBody) {
    throw new BadDataException("SNMP trap data not found");
  }

  const receivedTrap: SnmpTrap = JSONFunctions.deserialize(
    requestBody["snmpTrap"] as JSONObject,
  ) as unknown as SnmpTrap;

  if (!receivedTrap || !receivedTrap.sourceIpAddress || !receivedTrap.trapOid) {
    throw new BadDataException("SNMP trap is missing source or trap OID");
  }

  /*
   * The trap as it is kept - in trap history, monitor logs and criteria -
   * without the records that hold its credential, which only matching reads
   * (receivedTrap).
   */
  const snmpTrap: SnmpTrap =
    SnmpTrapDeviceSelection.withoutSigners(receivedTrap);

  /*
   * The probe that received the trap, as it authenticated: the route writes
   * it beside the trap (a job queued earlier carries the whole request body,
   * whose top-level probeId is that same probe). Only its devices match. A
   * job that does not say is refused the same way on every attempt, so it
   * is logged once here and the job completed (issue #8424,
   * isNonActionableIngestError).
   */
  let probeId: ObjectID;

  try {
    probeId = ProbeReportIdentity.readSender(requestBody["probeId"]);
  } catch (err) {
    logger.warn(
      `An SNMP trap from ${snmpTrap.sourceIpAddress} was queued without the probe that received it. No probe's devices can be matched to it, so the trap was refused.`,
    );

    throw err;
  }

  /*
   * Traps are matched through the NetworkDevice inventory: devices polled
   * by this probe that have the trap's source address. Monitors then match
   * by referencing one of those devices. Resolved before the monitor lookup
   * so trap persistence happens even when the probe has no monitors.
   *
   * An SNMPv3 trap the probe authenticated says more than its address
   * (#11172): which projects' credential signed it, which devices carry
   * that credential, and the engine it was sent as. It is matched by all of
   * it among every device that has the address, so devices that share one -
   * behind a NAT, blades behind their chassis - are told apart, and it is
   * kept in no project whose credential did not sign it
   * (SnmpTrapDeviceSelection). Any other trap goes by its address, and by
   * the SNMPv3 context it names: the logical switches of one Brocade
   * chassis share its address.
   */
  let devicesAtSourceCount: number;
  let matchingDevices: Array<NetworkDevice>;

  if (SnmpTrapDeviceSelection.isAuthenticatedSnmpV3(receivedTrap)) {
    const tiers: SnmpTrapSourceTiers =
      await NetworkDeviceHydrationUtil.findDeviceTiersByProbeAndSource({
        probeId: probeId,
        sourceIpAddress: receivedTrap.sourceIpAddress,
      });

    devicesAtSourceCount = SnmpTrapDeviceSelection.countDevices(tiers);
    matchingDevices = SnmpTrapDeviceSelection.select({
      tiers: tiers,
      trap: receivedTrap,
    });
  } else {
    const devicesAtSource: Array<NetworkDevice> =
      await NetworkDeviceHydrationUtil.findDevicesByProbeAndSource({
        probeId: probeId,
        sourceIpAddress: snmpTrap.sourceIpAddress,
        select: {
          name: true,
          snmpV3ContextName: true,
        },
      });

    devicesAtSourceCount = devicesAtSource.length;
    matchingDevices = SnmpTrapContextRouting.devicesForTrap({
      devices: devicesAtSource,
      contextName: snmpTrap.contextName,
    });
  }

  /*
   * Persist trap history first — it must not depend on monitor matching.
   *
   * Trap history is log rows, and those are telemetry: with ingestion
   * switched off (DISABLE_TELEMETRY_INGESTION) none is written, as no other
   * log is kept then (issue #12637). The Network Device monitors that watch
   * for the trap are monitoring, not telemetry, and still evaluate it below,
   * so it still raises incidents and alerts.
   */
  if (!TelemetryIngestionDisabled.isDisabled()) {
    await keepSnmpTrapHistory({
      snmpTrap: snmpTrap,
      receivedTrap: receivedTrap,
      probeId: probeId,
      matchingDevices: matchingDevices,
    });
  }

  const matchingDeviceIds: Set<string> = new Set(
    matchingDevices
      .map((device: NetworkDevice) => {
        return device.id?.toString() || "";
      })
      .filter(Boolean),
  );

  if (matchingDeviceIds.size === 0) {
    logger.debug(
      devicesAtSourceCount > 0
        ? `SNMP trap from ${snmpTrap.sourceIpAddress}: none of the ${devicesAtSourceCount} NetworkDevice(s) at this address on probe ${probeId.toString()} is polled in its SNMPv3 context "${snmpTrap.contextName || ""}" or belongs to a project whose SNMPv3 credentials signed it. Trap logged as unmatched where possible.`
        : `SNMP trap from ${snmpTrap.sourceIpAddress}: no NetworkDevice on probe ${probeId.toString()} matches this source. Trap logged as unmatched where possible.`,
    );
    return;
  }

  /*
   * Network Device monitors are not probe-executed (no MonitorProbe rows) —
   * they are the alerting layer over device walks and traps. Match monitors
   * the same way the walk fan-out does: every Network Device monitor in the
   * matched devices' projects whose steps reference a matched device.
   */
  const projectIds: Set<string> = new Set(
    matchingDevices
      .map((device: NetworkDevice) => {
        return device.projectId?.toString() || "";
      })
      .filter(Boolean),
  );

  const monitors: Array<Monitor> = [];

  for (const projectIdAsString of projectIds) {
    monitors.push(
      ...(await NetworkDeviceWalkUtil.findMonitorsWatchingDevices({
        projectId: new ObjectID(projectIdAsString),
        deviceIds: Array.from(matchingDeviceIds),
      })),
    );
  }

  if (monitors.length === 0) {
    logger.debug(
      `SNMP trap from ${snmpTrap.sourceIpAddress}: no Network Device monitor references the matched device(s). Skipping criteria evaluation.`,
    );
    return;
  }

  let matchedSteps: number = 0;

  /*
   * The interface the trap names by its index alone (a link trap, an MDS
   * port-monitor's RMON alarm), by its name on each matched device: what
   * the alerts say. Looked up once per device, and only for such a trap.
   */
  const interfaceNameByDevice: Map<string, string | undefined> = new Map();

  const trapForDevice: (deviceId: string) => Promise<SnmpTrap> = async (
    deviceId: string,
  ): Promise<SnmpTrap> => {
    if (SnmpTrapInterfaceName.getInterfaceIndex(snmpTrap) === null) {
      return snmpTrap;
    }

    if (!interfaceNameByDevice.has(deviceId)) {
      interfaceNameByDevice.set(
        deviceId,
        await SnmpTrapInterfaceName.findForDevice({
          trap: snmpTrap,
          networkDeviceId: new ObjectID(deviceId),
        }),
      );
    }

    const interfaceName: string | undefined =
      interfaceNameByDevice.get(deviceId);

    return interfaceName
      ? { ...snmpTrap, interfaceName: interfaceName }
      : snmpTrap;
  };

  for (const monitor of monitors) {
    if (MonitorPauseState.isPaused(monitor)) {
      continue;
    }

    if (!monitor.id || !monitor.projectId) {
      continue;
    }

    const monitorSteps: MonitorSteps | undefined = monitor.monitorSteps;

    for (const monitorStep of monitorSteps?.data?.monitorStepsInstanceArray ||
      []) {
      const referencedDeviceId: string | undefined =
        monitorStep.data?.networkDeviceMonitor?.networkDeviceId;

      if (!referencedDeviceId || !matchingDeviceIds.has(referencedDeviceId)) {
        continue;
      }

      matchedSteps++;

      const trapResponse: ProbeMonitorResponse = {
        projectId: monitor.projectId,
        monitorId: monitor.id,
        monitorStepId: monitorStep.id,
        probeId: probeId,
        snmpTrapResponse: await trapForDevice(referencedDeviceId),
        failureCause: "",
        monitoredAt: OneUptimeDate.getCurrentDate(),
        ingestedAt: OneUptimeDate.getCurrentDate(),
      };

      // When the ingest API received the trap (OnCallPageTiming).
      OnCallPageTiming.stampMonitorDataReceivedAt(
        trapResponse,
        jobData.ingestionTimestamp,
      );

      /*
       * A monitor paused, archived or disabled since it was read above is
       * refused, as expected: logged at debug, and the trap goes on to the
       * next monitor (logMonitorEvaluationError, issue #8069).
       */
      try {
        await MonitorResourceUtil.monitorResource(trapResponse);
      } catch (err) {
        logMonitorEvaluationError({
          error: err,
          message: `Error processing SNMP trap for monitor ${monitor.id.toString()}`,
          attributes: {
            projectId: monitor.projectId.toString(),
            probeId: probeId.toString(),
          },
        });
      }
    }
  }

  logger.debug(
    `SNMP trap ${snmpTrap.trapOid} from ${snmpTrap.sourceIpAddress}: matched ${matchedSteps} monitor step(s) across ${monitors.length} SNMP monitor(s) on probe ${probeId.toString()}.`,
  );
}

/*
 * Processes one device poll reported by the device's assigned probe: rates,
 * inventory, device metrics, and fan-out to the monitors alerting on the
 * device. See NetworkDeviceWalkUtil for the pipeline itself.
 *
 * Two probe generations report here, and the body tells them apart. A
 * ping-first probe sends `isOnline` (device reachability: ping OR walk),
 * `pollMode`, `pingResponse`, and `snmpResponse` only when a walk actually
 * ran. An older probe sends `snmpResponse` alone - it only ever walked, so
 * its walk verdict is the device verdict and its mode is "snmp". Everything
 * missing is derived here so the pipeline sees one shape.
 */
export async function processNetworkDeviceWalkFromQueue(
  jobData: ProbeIngestJobData,
): Promise<void> {
  const requestBody: JSONObject | undefined = jobData.networkDeviceWalk;

  if (!requestBody) {
    throw new BadDataException("Network device walk data not found");
  }

  const probeIdAsString: string | undefined = requestBody["probeId"] as
    | string
    | undefined;
  const networkDeviceIdAsString: string | undefined = requestBody[
    "networkDeviceId"
  ] as string | undefined;

  if (!probeIdAsString || !networkDeviceIdAsString) {
    throw new BadDataException(
      "Network device walk is missing probeId or networkDeviceId",
    );
  }

  /*
   * Validate the RAW values: JSONFunctions.deserialize(undefined) returns
   * {}, which is truthy — checking a deserialized result would make this
   * guard dead code. Reject only when NEITHER a walk nor a boolean device
   * verdict is present: that body says nothing about the device at all.
   */
  const rawSnmpResponse: unknown = requestBody["snmpResponse"];
  const rawIsOnline: unknown = requestBody["isOnline"];

  if (!rawSnmpResponse && typeof rawIsOnline !== "boolean") {
    throw new BadDataException(
      "Network device walk has neither snmpResponse nor isOnline",
    );
  }

  const snmpResponse: SnmpMonitorResponse | undefined = rawSnmpResponse
    ? (JSONFunctions.deserialize(
        rawSnmpResponse as JSONObject,
      ) as unknown as SnmpMonitorResponse)
    : undefined;

  const rawPingResponse: unknown = requestBody["pingResponse"];
  const pingResponse: NetworkDevicePingResult | undefined =
    rawPingResponse && typeof rawPingResponse === "object"
      ? (JSONFunctions.deserialize(
          rawPingResponse as JSONObject,
        ) as unknown as NetworkDevicePingResult)
      : undefined;

  /*
   * Only an explicit "ping" reads as ping. A missing, empty or unrecognised
   * mode is a probe that predates ping-first polling, and such a probe never
   * polled a device it could not walk - "snmp" is the only mode its results
   * can honestly carry (NetworkDeviceHydrationUtil's NetworkDevicePollMode).
   */
  const pollMode: NetworkDevicePollMode =
    requestBody["pollMode"] === "ping" ? "ping" : "snmp";

  /*
   * Device reachability. A ping-first probe states it outright; an older
   * probe only walked, so its walk verdict is the device verdict - and,
   * matching the inventory's convention, a walk with no verdict at all
   * counts as answered. The guard above ensures one of the two exists.
   */
  const isOnline: boolean =
    typeof rawIsOnline === "boolean"
      ? rawIsOnline
      : snmpResponse
        ? snmpResponse.isOnline !== false
        : false;

  const monitoredAtValue: unknown = requestBody["monitoredAt"];
  const monitoredAt: Date = monitoredAtValue
    ? new Date(monitoredAtValue as string)
    : OneUptimeDate.getCurrentDate();

  await NetworkDeviceWalkUtil.processWalkResult({
    probeId: new ObjectID(probeIdAsString),
    networkDeviceId: new ObjectID(networkDeviceIdAsString),
    isOnline: isOnline,
    pollMode: pollMode,
    pingResponse: pingResponse,
    snmpResponse: snmpResponse,
    /*
     * Absent from a job queued before capabilities were forwarded: read as
     * none, the same as an older probe.
     */
    probeCapabilities: ProbeCapabilityUtil.parse(
      requestBody["probeCapabilities"],
    ),
    monitoredAt: isNaN(monitoredAt.getTime())
      ? OneUptimeDate.getCurrentDate()
      : monitoredAt,
    // When the ingest API received the poll (OnCallPageTiming).
    dataReceivedAt: OnCallPageTiming.toMonitorDataReceivedAt(
      jobData.ingestionTimestamp,
    ),
  });
}

const INCOMING_EMAIL_MONITOR_SELECT: Select<Monitor> = {
  // What an email it is not checked for is listed with (MonitorNotEvaluated).
  ...MONITOR_NOT_EVALUATED_SELECT,
  _id: true,
  projectId: true,
  incomingEmailSecretKey: true,
  incomingEmailCustomLocalPart: true,
  ...MONITOR_PAUSE_FLAGS_SELECT,
};

/*
 * The monitor an inbound email is for, or null when its address belongs to
 * no monitor. A monitor has exactly one live address (see
 * IncomingEmailMonitorAddress): its custom one while that is set, otherwise
 * the generated monitor-{secretKey} one.
 */
async function findIncomingEmailMonitor(
  emailData: IncomingEmailJobData,
): Promise<Monitor | null> {
  if (emailData.customLocalPart) {
    return await MonitorService.findOneBy({
      query: {
        incomingEmailCustomLocalPart: emailData.customLocalPart.toLowerCase(),
        monitorType: MonitorType.IncomingEmail,
      },
      select: INCOMING_EMAIL_MONITOR_SELECT,
      props: {
        isRoot: true,
      },
    });
  }

  if (!emailData.secretKey || !ObjectID.isValidUUID(emailData.secretKey)) {
    throw new BadDataException("Invalid Secret Key");
  }

  // Found by the key's lookup hash: the key is kept encrypted (#9012).
  const monitor: Monitor | null = await MonitorService.findOneByPresentedKey({
    column: "incomingEmailSecretKey",
    presentedKey: emailData.secretKey,
    query: {
      monitorType: MonitorType.IncomingEmail,
    },
    select: INCOMING_EMAIL_MONITOR_SELECT,
    props: {
      isRoot: true,
    },
  });

  /*
   * Giving a monitor a custom address retires its generated one. Without this,
   * the old address -- possibly the very one the user meant to get rid of by
   * choosing a new name -- would keep counting as a heartbeat.
   */
  if (monitor?.incomingEmailCustomLocalPart) {
    logger.debug(
      `Incoming email sent to the generated address of monitor ${monitor._id?.toString()}, which now uses a custom address. Ignoring.`,
    );
    return null;
  }

  return monitor;
}

export async function processIncomingEmailFromQueue(
  jobData: ProbeIngestJobData,
): Promise<void> {
  const emailData: IncomingEmailJobData | undefined = jobData.incomingEmail;

  if (!emailData) {
    throw new BadDataException("Incoming email data not found");
  }

  /*
   * Mail to a workflow's Incoming Email trigger. The workflow service finds
   * the workflow and starts the run; it was received when the webhook queued
   * it, not when this worker got to it.
   */
  if (emailData.workflowSecretKey) {
    await IncomingEmailWorkflowDelivery.deliver({
      emailData: emailData,
      receivedAt: jobData.ingestionTimestamp,
    });
    return;
  }

  const monitor: Monitor | null = await findIncomingEmailMonitor(emailData);

  if (!monitor || !monitor._id) {
    throw new BadDataException(ExceptionMessages.MonitorNotFound);
  }

  if (!monitor.projectId) {
    throw new BadDataException("Project not found");
  }

  /*
   * Ingest boundary. This monitor's inbound address IS a bearer credential:
   * its `incomingEmailSecretKey` -- `generateMonitorEmailAddress` builds
   * `monitor-{secretKey}@{inboundDomain}` and `parseRecipient` reads the key
   * straight back out -- or, when set, its custom address. So every copy of
   * the recipient in this payload is a copy of a live credential: `emailTo`,
   * the `To:` header, and the `Received:` / `Delivered-To:` headers the relay
   * stamped on the way in.
   *
   * Mask it here, before the payload becomes evidence, rather than at each
   * sink. Everything downstream of this point is fed from `dataToProcess`, and
   * it fans out into places a read-only principal can select from:
   * `Monitor.incomingEmailMonitorRequest` just below, and -- via
   * `monitorResource` -> `MonitorSummaryCapture` -- `Incident.monitorSummary`
   * and `Alert.monitorSummary`, plus `MonitorLog.logBody`. One strip at the
   * boundary covers all of them and any sink added later, which is the same
   * shape as `stripAgentCredentials` on the server-monitor path.
   *
   * https://github.com/OneUptime/oneuptime/issues/3360
   */
  const redactedEmailData: IncomingEmailJobData =
    redactGeneratedInboundAddressKeys(
      redactMonitorEmailAddress(
        redactMonitorSecret(
          emailData,
          monitor.incomingEmailSecretKey?.toString() || emailData.secretKey,
        ),
        {
          localPart: monitor.incomingEmailCustomLocalPart,
          domain: InboundEmailProviderFactory.getInboundDomain(),
        },
      ),
      /*
       * A workflow's address on the same email (the email went to this
       * monitor and to a workflow's Incoming Email trigger) is that
       * workflow's credential, and must not reach the monitor's readers.
       */
      ["workflow"],
    );

  const now: Date = OneUptimeDate.getCurrentDate();

  const incomingEmailRequest: IncomingEmailMonitorRequest = {
    projectId: monitor.projectId,
    monitorId: new ObjectID(monitor._id.toString()),
    emailFrom: redactedEmailData.emailFrom,
    emailTo: redactedEmailData.emailTo,
    emailSubject: redactedEmailData.emailSubject,
    emailBody: redactedEmailData.emailBody,
    emailBodyHtml: redactedEmailData.emailBodyHtml,
    emailHeaders: redactedEmailData.emailHeaders,
    emailReceivedAt: now,
    checkedAt: now,
    attachments: redactedEmailData.attachments,
    onlyCheckForIncomingEmailReceivedAt: false,
  };

  /*
   * When the inbound email webhook received the email, before the queue it
   * waited in: a page its evaluation starts is timed from then
   * (OnCallPageTiming). emailReceivedAt stays the moment it is evaluated -
   * what the heartbeat check counts from.
   */
  OnCallPageTiming.stampMonitorDataReceivedAt(
    incomingEmailRequest,
    jobData.ingestionTimestamp,
  );

  /*
   * Update monitor with last email received time. Heartbeat write:
   * single-statement UPDATE, no hooks and no `version` bump. These columns
   * trigger no onUpdateSuccess work, and this deliberately drops the
   * per-update workflow trigger + audit-log entry Monitor's
   * @EnableWorkflow / @EnableAuditLog would otherwise fire on every email
   * (those are gated on the model flag, not on ignoreHooks) — a heartbeat
   * should not spam workflows/audit. See ServiceService.updateLastSeen.
   */
  await MonitorService.updateColumnsByIdWithoutHooks({
    id: new ObjectID(monitor._id.toString()),
    data: {
      incomingEmailMonitorLastEmailReceivedAt: now,
      /*
       * A storable copy: a NUL in the body or an attachment would make
       * Postgres refuse the jsonb, and this email would be lost before it
       * was evaluated. The email itself goes on to monitorResource as sent.
       */
      incomingEmailMonitorRequest: toStorableJson(
        incomingEmailRequest,
      ) as unknown as Record<string, unknown>,
      incomingEmailMonitorHeartbeatCheckedAt: now,
    },
  });

  /*
   * Skip disabled monitors before invoking monitorResource(). Incoming Email
   * monitors keep receiving mail from an external sender regardless of being
   * disabled in OneUptime, and monitorResource() would only re-fetch the
   * monitor, take a per-monitor Redis lock, and refuse the result (archived,
   * disabled, or paused by a manual incident or a maintenance event) — pure
   * waste. The last-email-received update above is intentionally left in place
   * so heartbeat tracking stays accurate across maintenance/incident windows:
   * the CheckOnlineStatus cron skips disabled monitors and resumes afterwards,
   * relying on that timestamp.
   *
   * The email is listed in the monitor's Logs as not evaluated, and why
   * (MonitorNotEvaluated, #11141): it used to be dropped without a trace
   * but for the latest one kept above.
   */
  const pauseReason: MonitorPauseReason | null =
    MonitorPauseState.getPauseReason(monitor);

  if (pauseReason) {
    logger.debug(
      `Incoming email received for monitor ${monitor._id.toString()}, which is not being checked (${pauseReason}): listed as not evaluated.`,
    );

    await MonitorResourceUtil.listNotEvaluated({
      monitor: monitor,
      dataToProcess: incomingEmailRequest,
      reason: pauseReason,
    });

    return;
  }

  // Process monitor resource
  await MonitorResourceUtil.monitorResource(incomingEmailRequest);
}

logger.debug("Probe ingest processing functions loaded");
