import RunCron from "../../Utils/Cron";
import CronRunReport from "../../Utils/CronRunReport";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import Probe from "Common/Models/DatabaseModels/Probe";
import Project from "Common/Models/DatabaseModels/Project";
import MonitorNetworkDeviceService, {
  RowOfGoneDevice,
} from "Common/Server/Services/MonitorNetworkDeviceService";
import NetworkDeviceService from "Common/Server/Services/NetworkDeviceService";
import ProbeService from "Common/Server/Services/ProbeService";
import ProjectService from "Common/Server/Services/ProjectService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import { logMonitorEvaluationError } from "Common/Server/Utils/Monitor/NonActionableIngestError";
import NetworkDeviceProbeBehindNotice from "Common/Server/Utils/Monitor/NetworkDeviceProbeBehindNotice";
import NetworkDeviceStalePoll, {
  MIN_STALE_AFTER_IN_MINUTES,
  StalePoll,
  StalePollProbe,
  StalePollState,
} from "Common/Server/Utils/Monitor/NetworkDeviceStalePoll";
import NetworkDeviceStalePollReports, {
  StalePollReport,
} from "Common/Server/Utils/Monitor/NetworkDeviceStalePollReports";
import NetworkDeviceWalkUtil from "Common/Server/Utils/Monitor/NetworkDeviceWalkUtil";
import ReceivingCoverage from "Common/Server/Utils/Telemetry/ReceivingCoverage";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import ObjectID from "Common/Types/ObjectID";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import MonitorPauseState from "Common/Utils/Monitor/MonitorPauseState";

/*
 * A Network Device monitor is evaluated on each poll of its device and on
 * each trap, and on nothing else: when the polls stopped, it kept the status
 * of its last poll and "Device unreachable" never fired. Every five minutes
 * this finds the devices that have gone three polling intervals (at least
 * ten minutes) without a poll, and evaluates each monitor watching one as a
 * poll that found the device unreachable, saying why none came
 * (NetworkDeviceStalePoll) - once per stale spell
 * (NetworkDeviceStalePollReports). The next real poll evaluates it again.
 *
 * It reads from the devices, not the monitors. It used to read every enabled
 * Network Device monitor with its steps, look up each step's device one
 * query at a time, and evaluate every monitor of every stale device on
 * every run: a probe outage re-evaluated thousands of devices' monitors
 * every five minutes until it ended. Now:
 *
 *   1. The devices whose last poll is older than the shortest stale window,
 *      in pages by id (no index on lastPolledAt: a poll moves it, and the
 *      device table's indexes are kept clear of what polls move so polls
 *      stay HOT updates - #7921). One pass over the device table per run.
 *   2. Of those, the ones stale by their own polling interval, in active
 *      projects: one read of the page's projects.
 *   3. Their monitors, through MonitorNetworkDevice: one lookup per project
 *      on the page (NetworkDeviceWalkUtil.findMonitorsWatchingDevices).
 *   4. One read of the page's reports, and an evaluation only for each
 *      monitor not yet evaluated for the spell its device is in.
 *
 * And the monitors whose steps name a device that no longer exists, through
 * MonitorNetworkDevice too (its rows outlive the device), the same way.
 *
 * A device whose probe is connected and behind on its network device polls
 * is waiting in the probe's queue, not down: it may go as much longer
 * without a poll as the probe is behind (NetworkDeviceStalePoll,
 * StalePollState.WaitingForProbe). Its monitors are not evaluated, nor its
 * spell stamped, so they keep the status of their last poll and page nobody
 * - and a later run that finds the probe disconnected, or caught up with
 * the device still unpolled, evaluates them then. The first time in a
 * spell that a run holds a device back for a probe, the probe's owners are
 * told (NetworkDeviceProbeBehindNotice). A device whose probe could not be
 * read is left for the next run: whether its probe is behind decides.
 */

export const JOB_NAME: string = "NetworkDeviceMonitor:CheckStalePolls";

// Devices read per page.
export const STALE_DEVICE_PAGE_SIZE: number = 200;

// Monitors evaluated at once.
export const STALE_POLL_EVALUATION_CONCURRENCY: number = 10;

/*
 * Completed evaluations buffered before stamping Redis. Flushing in small
 * batches ensures a run that stops mid-page at its deadline (or encounters a
 * transient failure later in the page) keeps its progress for the next run.
 */
export const STALE_POLL_REPORT_FLUSH_BATCH_SIZE: number = 25;

// The columns of a device the stale check reads (StalePollDevice).
const STALE_DEVICE_SELECT: {
  _id: true;
  projectId: true;
  lastPolledAt: true;
  pollingIntervalInMinutes: true;
  isPollingEnabled: true;
  probeId: true;
  hostname: true;
  monitoringMethod: true;
  createdAt: true;
} = {
  _id: true,
  projectId: true,
  lastPolledAt: true,
  pollingIntervalInMinutes: true,
  isPollingEnabled: true,
  probeId: true,
  hostname: true,
  monitoringMethod: true,
  createdAt: true,
};

// A device the run looks at, by id: its project, and the device (null: gone).
interface WatchedDevice {
  projectId: ObjectID;
  device: NetworkDevice | null;
}

// One monitor's steps for one device, and why no poll came.
interface StaleEvaluation {
  monitor: Monitor;
  deviceId: string;
  // Null: the device no longer exists.
  device: NetworkDevice | null;
  steps: Array<MonitorStep>;
  staleReason: string;
  report: StalePollReport;
}

export interface StalePollSweepResult {
  devicesRead: number;
  staleDevices: number;
  evaluated: number;
  alreadyReported: number;
  failed: number;
  /*
   * Monitors MonitorResource refused because they stopped being monitored
   * between this run's read and its own - paused, archived, disabled or
   * deleted (issue #8069). Not recorded: a monitor monitored again while its
   * device is still stale is evaluated for the spell then.
   */
  refused: number;
  /*
   * Devices past their own window whose monitors wait for their probe,
   * connected and behind by enough to explain the wait: not evaluated.
   */
  waitingForProbe: number;
  // Devices left for the next run because their probe could not be read.
  probeUnread: number;
  // Probes whose owners this run told that their devices wait for them.
  probesTold: number;
  // The run's deadline passed (RunCron) before it read every page.
  stoppedAtDeadline: boolean;
}

/*
 * The run. It stops between pages and inside each page's evaluation loop once
 * its deadline passes - its time limit, or its lock lost (RunCron, CronLock) -
 * flushing completed spell stamps before returning so the next run skips what
 * was already reported and makes steady progress through large backlogs.
 * However it stops, the owners of the probes whose devices it held back are
 * told, once a spell.
 */
export const checkStalePolls: (data: {
  now: Date;
  deadline: JobDeadline;
}) => Promise<StalePollSweepResult> = async (data: {
  now: Date;
  deadline: JobDeadline;
}): Promise<StalePollSweepResult> => {
  const result: StalePollSweepResult = {
    devicesRead: 0,
    staleDevices: 0,
    evaluated: 0,
    alreadyReported: 0,
    failed: 0,
    refused: 0,
    waitingForProbe: 0,
    probeUnread: 0,
    probesTold: 0,
    stoppedAtDeadline: false,
  };

  const heldDevices: HeldDevices = new HeldDevices();

  try {
    await sweepStalePolls({
      now: data.now,
      deadline: data.deadline,
      result: result,
      heldDevices: heldDevices,
    });
  } finally {
    result.waitingForProbe = heldDevices.getWaitingCount();
    result.probeUnread = heldDevices.getProbeUnreadCount();
    result.probesTold = await heldDevices.tellOwners();
  }

  return result;
};

// The sweep itself: the stale devices, page by page, then the gone ones.
async function sweepStalePolls(data: {
  now: Date;
  deadline: JobDeadline;
  result: StalePollSweepResult;
  heldDevices: HeldDevices;
}): Promise<StalePollSweepResult> {
  const result: StalePollSweepResult = data.result;
  const activeProjects: ActiveProjects = new ActiveProjects();
  const assignedProbes: AssignedProbes = new AssignedProbes();

  /*
   * Measure silence in time OneUptime was receiving (issue #2825, #12027) so
   * upgrades, restarts, or BullMQ ingest lag never mass-fire false Offline
   * incidents on healthy network devices. Cached per distinct stale window
   * for this sweep run.
   */
  const silenceCutoffByMinutes: Map<number, Date> = new Map();
  const getSilenceCutoff: (silenceInMinutes: number) => Promise<Date> = async (
    silenceInMinutes: number,
  ): Promise<Date> => {
    const cached: Date | undefined =
      silenceCutoffByMinutes.get(silenceInMinutes);

    if (cached) {
      return cached;
    }

    const cutoff: Date = await ReceivingCoverage.getSilenceCutoff({
      silenceInMinutes: silenceInMinutes,
      now: data.now,
    });
    silenceCutoffByMinutes.set(silenceInMinutes, cutoff);
    return cutoff;
  };

  // Polled devices whose polls stopped (in receiving time).
  const pollsStoppedBefore: Date = await getSilenceCutoff(
    MIN_STALE_AFTER_IN_MINUTES,
  );
  let cursor: ObjectID | undefined = undefined;

  for (;;) {
    if (data.deadline.hasPassed()) {
      result.stoppedAtDeadline = true;
      return result;
    }

    const page: Array<NetworkDevice> = await NetworkDeviceService.findBy({
      query: {
        isPollingEnabled: true,
        lastPolledAt: QueryHelper.lessThanOrNull(pollsStoppedBefore),
        ...(cursor ? { _id: QueryHelper.greaterThan(cursor) } : {}),
      },
      select: STALE_DEVICE_SELECT,
      sort: {
        _id: SortOrder.Ascending,
      },
      skip: 0,
      limit: STALE_DEVICE_PAGE_SIZE,
      props: {
        isRoot: true,
      },
    });

    if (page.length === 0) {
      break;
    }

    const lastId: ObjectID | null = page[page.length - 1]!.id;

    if (!lastId || (cursor && lastId.toString() <= cursor.toString())) {
      throw new Error(
        `${JOB_NAME}: a page of devices did not move past the last device of the page before.`,
      );
    }

    cursor = lastId;
    result.devicesRead += page.length;

    // Stale by its own polling interval (measured in receiving time), however its monitors were made.
    const stale: Array<NetworkDevice> = [];

    for (const device of page) {
      if (
        !device.id ||
        !device.projectId ||
        !NetworkDeviceStalePoll.getStaleReason({
          device: device,
          now: data.now,
        })
      ) {
        continue;
      }

      if (
        !(await isDeviceSilentPastCutoff({
          device: device,
          getSilenceCutoff: getSilenceCutoff,
        }))
      ) {
        continue;
      }

      stale.push(device);
    }

    const inActiveProjects: Array<NetworkDevice> = await activeProjects.keep(
      stale,
      (device: NetworkDevice): ObjectID => {
        return device.projectId!;
      },
    );

    result.staleDevices += inActiveProjects.length;

    const devices: Map<string, WatchedDevice> = new Map();

    for (const device of inActiveProjects) {
      devices.set(device.id!.toString(), {
        projectId: device.projectId!,
        device: device,
      });
    }

    if (data.deadline.hasPassed()) {
      result.stoppedAtDeadline = true;
      return result;
    }

    const evaluations: Array<StaleEvaluation> = await findStaleEvaluations({
      devices: devices,
      assignedProbes: assignedProbes,
      heldDevices: data.heldDevices,
      now: data.now,
      deadline: data.deadline,
      getSilenceCutoff: getSilenceCutoff,
    });

    if (data.deadline.hasPassed()) {
      result.stoppedAtDeadline = true;
      return result;
    }

    await evaluateOncePerSpell({
      evaluations: evaluations,
      deadline: data.deadline,
      result: result,
    });

    if (result.stoppedAtDeadline) {
      return result;
    }

    if (page.length < STALE_DEVICE_PAGE_SIZE) {
      break;
    }
  }

  // Monitors that watch a device that no longer exists.
  let goneCursor: ObjectID | undefined = undefined;

  for (;;) {
    if (data.deadline.hasPassed()) {
      result.stoppedAtDeadline = true;
      return result;
    }

    const rows: Array<RowOfGoneDevice> =
      await MonitorNetworkDeviceService.findRowsOfGoneDevices({
        afterId: goneCursor,
        limit: STALE_DEVICE_PAGE_SIZE,
      });

    if (rows.length === 0) {
      break;
    }

    goneCursor = rows[rows.length - 1]!.id;

    const inActiveProjects: Array<RowOfGoneDevice> = await activeProjects.keep(
      rows,
      (row: RowOfGoneDevice): ObjectID => {
        return row.projectId;
      },
    );

    const devices: Map<string, WatchedDevice> = new Map();

    for (const row of inActiveProjects) {
      devices.set(row.networkDeviceId.toString(), {
        projectId: row.projectId,
        device: null,
      });
    }

    if (data.deadline.hasPassed()) {
      result.stoppedAtDeadline = true;
      return result;
    }

    const evaluations: Array<StaleEvaluation> = await findStaleEvaluations({
      devices: devices,
      assignedProbes: assignedProbes,
      heldDevices: data.heldDevices,
      now: data.now,
      deadline: data.deadline,
      getSilenceCutoff: getSilenceCutoff,
    });

    if (data.deadline.hasPassed()) {
      result.stoppedAtDeadline = true;
      return result;
    }

    await evaluateOncePerSpell({
      evaluations: evaluations,
      deadline: data.deadline,
      result: result,
    });

    if (result.stoppedAtDeadline) {
      return result;
    }

    if (rows.length < STALE_DEVICE_PAGE_SIZE) {
      break;
    }
  }

  return result;
}

/*
 * Whether the device has gone without a poll for longer than it may, in
 * time OneUptime was receiving (ReceivingCoverage): its own window unless
 * `staleAfterInMinutes` says longer - its probe's backlog on top
 * (NetworkDeviceStalePoll.getStalePoll).
 */
async function isDeviceSilentPastCutoff(data: {
  device: NetworkDevice;
  monitorCreatedAt?: Date | undefined;
  staleAfterInMinutes?: number | undefined;
  getSilenceCutoff: (silenceInMinutes: number) => Promise<Date>;
}): Promise<boolean> {
  const since: Date | undefined =
    data.device.lastPolledAt ||
    (data.device.createdAt && data.monitorCreatedAt
      ? data.device.createdAt.getTime() >= data.monitorCreatedAt.getTime()
        ? data.device.createdAt
        : data.monitorCreatedAt
      : data.device.createdAt || data.monitorCreatedAt);

  if (!since) {
    return false;
  }

  const staleAfterInMinutes: number =
    data.staleAfterInMinutes ??
    NetworkDeviceStalePoll.getStaleAfterInMinutes(
      data.device.pollingIntervalInMinutes,
    );
  const cutoff: Date = await data.getSilenceCutoff(staleAfterInMinutes);

  return since.getTime() <= cutoff.getTime();
}

/*
 * The evaluations the devices call for: for each enabled monitor watching
 * one, its steps that name the device and can say it is unreachable, while
 * the device is stale for that monitor (a device never polled is stale only
 * once the newer of it and the monitor has existed long enough). A device
 * waiting in its behind probe's queue, or whose probe could not be read, is
 * held back (heldDevices) rather than evaluated.
 */
async function findStaleEvaluations(data: {
  devices: Map<string, WatchedDevice>;
  assignedProbes: AssignedProbes;
  heldDevices: HeldDevices;
  now: Date;
  deadline: JobDeadline;
  getSilenceCutoff: (silenceInMinutes: number) => Promise<Date>;
}): Promise<Array<StaleEvaluation>> {
  const deviceIdsByProject: Map<string, Array<string>> = new Map();

  for (const [deviceId, watched] of data.devices) {
    const projectId: string = watched.projectId.toString();

    deviceIdsByProject.set(projectId, [
      ...(deviceIdsByProject.get(projectId) || []),
      deviceId,
    ]);
  }

  const evaluations: Array<StaleEvaluation> = [];

  for (const [projectId, deviceIds] of deviceIdsByProject) {
    if (data.deadline.hasPassed()) {
      break;
    }

    const wanted: Set<string> = new Set(deviceIds);

    const monitors: Array<Monitor> =
      await NetworkDeviceWalkUtil.findMonitorsWatchingDevices({
        projectId: new ObjectID(projectId),
        deviceIds: deviceIds,
        select: {
          createdAt: true,
        },
      });

    const monitorStepsByMonitor: Array<{
      monitor: Monitor;
      monitorId: ObjectID;
      stepsByDevice: Map<string, Array<MonitorStep>>;
    }> = [];
    const probeIdsToLoad: Array<ObjectID> = [];

    for (const monitor of monitors) {
      if (!monitor.id || !monitor.projectId) {
        continue;
      }

      if (MonitorPauseState.isPaused(monitor)) {
        continue;
      }

      const stepsByDevice: Map<string, Array<MonitorStep>> = new Map();

      for (const step of monitor.monitorSteps?.data
        ?.monitorStepsInstanceArray || []) {
        const deviceId: string | undefined =
          step.data?.networkDeviceMonitor?.networkDeviceId;

        if (
          !deviceId ||
          !wanted.has(deviceId) ||
          !NetworkDeviceStalePoll.canSayUnreachable(step)
        ) {
          continue;
        }

        stepsByDevice.set(deviceId, [
          ...(stepsByDevice.get(deviceId) || []),
          step,
        ]);

        const deviceProbeId: ObjectID | undefined =
          data.devices.get(deviceId)?.device?.probeId;
        if (deviceProbeId) {
          probeIdsToLoad.push(deviceProbeId);
        }
      }

      if (stepsByDevice.size > 0) {
        monitorStepsByMonitor.push({
          monitor,
          monitorId: monitor.id,
          stepsByDevice,
        });
      }
    }

    if (probeIdsToLoad.length > 0 && !data.deadline.hasPassed()) {
      await data.assignedProbes.load(probeIdsToLoad);
    }

    for (const { monitor, monitorId, stepsByDevice } of monitorStepsByMonitor) {
      for (const [deviceId, steps] of stepsByDevice) {
        const device: NetworkDevice | null =
          data.devices.get(deviceId)?.device || null;

        /*
         * The device's probe: null when it has none, or none by that id.
         * Undefined when it could not be read - and whether it is behind
         * decides whether the device waits for it, so the device is left
         * for the next run, which reads it again.
         */
        const probe: StalePollProbe | null | undefined = device?.probeId
          ? data.assignedProbes.get(device.probeId)
          : null;

        if (device?.probeId && probe === undefined) {
          data.heldDevices.addProbeUnread(deviceId);
          continue;
        }

        const stalePoll: StalePoll = NetworkDeviceStalePoll.getStalePoll({
          device: device,
          probe: probe,
          monitorCreatedAt: monitor.createdAt,
          now: data.now,
        });

        if (
          stalePoll.state === StalePollState.WaitingForProbe &&
          device?.probeId &&
          probe
        ) {
          // Waiting in its probe's queue: its monitors keep their status.
          data.heldDevices.addWaiting({
            probeId: device.probeId,
            probe: probe,
            deviceId: deviceId,
          });
          continue;
        }

        if (stalePoll.state !== StalePollState.Stale || !stalePoll.reason) {
          continue;
        }

        if (
          device &&
          !(await isDeviceSilentPastCutoff({
            device: device,
            monitorCreatedAt: monitor.createdAt,
            staleAfterInMinutes: stalePoll.staleAfterInMinutes,
            getSilenceCutoff: data.getSilenceCutoff,
          }))
        ) {
          continue;
        }

        evaluations.push({
          monitor: monitor,
          deviceId: deviceId,
          device: device,
          steps: steps,
          staleReason: stalePoll.reason,
          report: {
            monitorId: monitorId,
            deviceId: deviceId,
            spell: NetworkDeviceStalePollReports.spellOf(device),
          },
        });
      }
    }
  }

  return evaluations;
}

/*
 * Evaluates each monitor not yet evaluated for the spell its device is in,
 * a few at a time, and records the ones that went through in incremental
 * batches. Stops pulling new evaluations as soon as the job's deadline passes
 * and flushes every completed stamp before returning, so large backlogs drain
 * across runs without overrunning the job's grace window. One that failed is
 * not recorded: the next run tries it again.
 */
async function evaluateOncePerSpell(data: {
  evaluations: Array<StaleEvaluation>;
  deadline: JobDeadline;
  result: StalePollSweepResult;
}): Promise<void> {
  if (data.evaluations.length === 0) {
    return;
  }

  if (data.deadline.hasPassed()) {
    data.result.stoppedAtDeadline = true;
    return;
  }

  const reported: Set<string> = await NetworkDeviceStalePollReports.getReported(
    data.evaluations.map((evaluation: StaleEvaluation): StalePollReport => {
      return evaluation.report;
    }),
  );

  const due: Array<StaleEvaluation> = data.evaluations.filter(
    (evaluation: StaleEvaluation): boolean => {
      return !reported.has(
        NetworkDeviceStalePollReports.getKey(
          evaluation.report.monitorId,
          evaluation.report.deviceId,
        ),
      );
    },
  );

  data.result.alreadyReported += data.evaluations.length - due.length;

  if (due.length === 0) {
    return;
  }

  if (data.deadline.hasPassed()) {
    data.result.stoppedAtDeadline = true;
    return;
  }

  let pendingReports: Array<StalePollReport> = [];
  const inFlightFlushes: Set<Promise<void>> = new Set();

  const flushReported: () => Promise<void> = async (): Promise<void> => {
    if (pendingReports.length === 0) {
      return;
    }

    const batch: Array<StalePollReport> = pendingReports;
    pendingReports = [];

    const flush: Promise<void> = (async (): Promise<void> => {
      try {
        await NetworkDeviceStalePollReports.markReported(batch);
      } catch (err) {
        // Not recorded: the next run evaluates them again, as before.
        logger.error(
          `${JOB_NAME}: could not record ${batch.length} stale poll report(s); they will be evaluated again on the next run.`,
        );
        logger.error(err);
      }
    })();

    inFlightFlushes.add(flush);

    try {
      await flush;
    } finally {
      inFlightFlushes.delete(flush);
    }
  };

  let next: number = 0;

  try {
    await Promise.all(
      Array.from(
        { length: Math.min(STALE_POLL_EVALUATION_CONCURRENCY, due.length) },
        async (): Promise<void> => {
          while (next < due.length) {
            if (data.deadline.hasPassed()) {
              data.result.stoppedAtDeadline = true;
              break;
            }

            const evaluation: StaleEvaluation = due[next++]!;

            const outcome: EvaluationOutcome = await evaluate(
              evaluation,
              data.deadline,
            );

            if (outcome === EvaluationOutcome.Evaluated) {
              pendingReports.push(evaluation.report);
              data.result.evaluated++;

              if (pendingReports.length >= STALE_POLL_REPORT_FLUSH_BATCH_SIZE) {
                await flushReported();
              }
            } else if (outcome === EvaluationOutcome.Refused) {
              data.result.refused++;
            } else if (outcome === EvaluationOutcome.StoppedAtDeadline) {
              data.result.stoppedAtDeadline = true;
              break;
            } else {
              data.result.failed++;
            }
          }
        },
      ),
    );
  } finally {
    await flushReported();

    if (inFlightFlushes.size > 0) {
      await Promise.allSettled(Array.from(inFlightFlushes));
    }

    await flushReported();
  }
}

enum EvaluationOutcome {
  // Every step went through.
  Evaluated = "Evaluated",
  /*
   * MonitorResource refused a step: the monitor stopped being monitored
   * after this run read it (logMonitorEvaluationError).
   */
  Refused = "Refused",
  // The job's deadline passed before every step of this monitor ran.
  StoppedAtDeadline = "StoppedAtDeadline",
  // A step failed some other way.
  Failed = "Failed",
}

// Evaluates one monitor's steps for one device.
async function evaluate(
  evaluation: StaleEvaluation,
  deadline: JobDeadline,
): Promise<EvaluationOutcome> {
  const now: Date = OneUptimeDate.getCurrentDate();
  let outcome: EvaluationOutcome = EvaluationOutcome.Evaluated;

  for (const step of evaluation.steps) {
    if (deadline.hasPassed()) {
      return EvaluationOutcome.StoppedAtDeadline;
    }
    /*
     * A poll that found the device unreachable, and says why: no walk ran,
     * so walk-based criteria see "not evaluated", and no echo came back,
     * so the ping's own criteria (issue #11071) judge it unreachable as the
     * device's do - a step whose Offline is "Device Is Reachable (ICMP) is
     * False" says so too. Network Device monitors are not probe monitors
     * (no MonitorProbe row is read or written), so the device's probe is
     * named only when it has one.
     */
    const response: ProbeMonitorResponse = {
      projectId: evaluation.monitor.projectId!,
      monitorId: evaluation.monitor.id!,
      monitorStepId: step.id,
      ...(evaluation.device?.probeId
        ? { probeId: evaluation.device.probeId }
        : {}),
      isOnline: false,
      pingResponse: {
        packetsSent: 0,
        packetsReceived: 0,
        packetLossPercent: 100,
        isReachable: false,
      },
      failureCause: evaluation.staleReason,
      monitoredAt: now,
      ingestedAt: now,
    } as ProbeMonitorResponse;

    try {
      await MonitorResourceUtil.monitorResource(response);
    } catch (err) {
      /*
       * A monitor paused, archived or disabled since this run read it is
       * refused, as expected: logged at debug, and the run goes on
       * (logMonitorEvaluationError, issue #8069). Anything else at error.
       */
      const isRefused: boolean = logMonitorEvaluationError({
        error: err,
        message: `${JOB_NAME}: could not check monitor ${evaluation.monitor.id!.toString()} for device ${evaluation.deviceId}`,
        attributes: {
          projectId: evaluation.monitor.projectId?.toString(),
        },
      });

      if (!isRefused) {
        outcome = EvaluationOutcome.Failed;
      } else if (outcome === EvaluationOutcome.Evaluated) {
        outcome = EvaluationOutcome.Refused;
      }
    }
  }

  return outcome;
}

/*
 * Which projects are active (ProjectService.getActiveProjectStatusQuery),
 * read once per run, a page's new projects at a time.
 */
class ActiveProjects {
  private known: Map<string, boolean> = new Map();

  public async keep<T>(
    items: Array<T>,
    projectIdOf: (item: T) => ObjectID,
  ): Promise<Array<T>> {
    const unknown: Array<string> = Array.from(
      new Set(
        items.map((item: T): string => {
          return projectIdOf(item).toString();
        }),
      ),
    ).filter((projectId: string): boolean => {
      return !this.known.has(projectId);
    });

    if (unknown.length > 0) {
      const active: Array<Project> = await ProjectService.findBy({
        query: {
          ...ProjectService.getActiveProjectStatusQuery(),
          _id: QueryHelper.any(unknown),
        },
        select: {
          _id: true,
        },
        skip: 0,
        limit: unknown.length,
        props: {
          isRoot: true,
        },
      });

      const activeIds: Set<string> = new Set(
        active.map((project: Project): string => {
          return project.id!.toString();
        }),
      );

      for (const projectId of unknown) {
        this.known.set(projectId, activeIds.has(projectId));
      }
    }

    return items.filter((item: T): boolean => {
      return this.known.get(projectIdOf(item).toString()) === true;
    });
  }
}

/*
 * The devices this run held back rather than evaluate: those waiting in a
 * behind probe's queue (StalePollState.WaitingForProbe), by probe, whose
 * owners are told once a spell (NetworkDeviceProbeBehindNotice); and those
 * whose probe could not be read, left for the next run. Each device counted
 * once, however many monitors watch it.
 */
class HeldDevices {
  private waitingByProbe: Map<
    string,
    { probeId: ObjectID; probe: StalePollProbe; deviceIds: Set<string> }
  > = new Map();

  private probeUnread: Set<string> = new Set();

  public addWaiting(data: {
    probeId: ObjectID;
    probe: StalePollProbe;
    deviceId: string;
  }): void {
    const key: string = data.probeId.toString();
    const waiting:
      | { probeId: ObjectID; probe: StalePollProbe; deviceIds: Set<string> }
      | undefined = this.waitingByProbe.get(key);

    if (waiting) {
      waiting.deviceIds.add(data.deviceId);
      return;
    }

    this.waitingByProbe.set(key, {
      probeId: data.probeId,
      probe: data.probe,
      deviceIds: new Set([data.deviceId]),
    });
  }

  public addProbeUnread(deviceId: string): void {
    this.probeUnread.add(deviceId);
  }

  public getWaitingCount(): number {
    let count: number = 0;

    for (const waiting of this.waitingByProbe.values()) {
      count += waiting.deviceIds.size;
    }

    return count;
  }

  public getProbeUnreadCount(): number {
    return this.probeUnread.size;
  }

  /*
   * Tells the owners of each probe whose devices wait for it, unless they
   * were told for the spell it is in. How many probes' owners were told.
   */
  public async tellOwners(): Promise<number> {
    let told: number = 0;

    for (const waiting of this.waitingByProbe.values()) {
      if (
        await NetworkDeviceProbeBehindNotice.tellOnce({
          probeId: waiting.probeId,
          probe: waiting.probe,
          waitingDeviceCount: waiting.deviceIds.size,
        })
      ) {
        told++;
      }
    }

    return told;
  }
}

/*
 * The assigned probes' status, read once per probe ID per sweep run: whether
 * each is disconnected or connected and behind on its device polls, which
 * decides whether a device waits for it and what the stale reason says
 * (#11880, #12026). A lookup that fails leaves its probes unknown, and their
 * devices are left for the next run.
 */
class AssignedProbes {
  private known: Map<string, StalePollProbe | null> = new Map();

  public get(probeId: ObjectID): StalePollProbe | null | undefined {
    return this.known.get(probeId.toString());
  }

  public async load(probeIds: Array<ObjectID>): Promise<void> {
    const unknown: Array<string> = Array.from(
      new Set(
        probeIds.map((probeId: ObjectID): string => {
          return probeId.toString();
        }),
      ),
    ).filter((probeId: string): boolean => {
      return !this.known.has(probeId);
    });

    if (unknown.length === 0) {
      return;
    }

    try {
      const probes: Array<Probe> = await ProbeService.findBy({
        query: {
          _id: QueryHelper.any(unknown),
        },
        select: {
          _id: true,
          name: true,
          connectionStatus: true,
          lastAlive: true,
          devicePollsLateSince: true,
          devicePollsLastLateAt: true,
          devicePollsLastLateDueAt: true,
        },
        skip: 0,
        limit: unknown.length,
        props: {
          isRoot: true,
        },
      });

      const foundById: Map<string, Probe> = new Map();
      for (const probe of probes) {
        if (probe.id) {
          foundById.set(probe.id.toString(), probe);
        }
      }

      for (const probeId of unknown) {
        const probe: Probe | undefined = foundById.get(probeId);
        this.known.set(
          probeId,
          probe
            ? {
                name: probe.name,
                connectionStatus: probe.connectionStatus,
                lastAlive: probe.lastAlive,
                devicePollsLateSince: probe.devicePollsLateSince,
                devicePollsLastLateAt: probe.devicePollsLastLateAt,
                devicePollsLastLateDueAt: probe.devicePollsLastLateDueAt,
              }
            : null,
        );
      }
    } catch (err) {
      logger.error(
        `${JOB_NAME}: could not read the probes of stale devices; their monitors are left for the next run, which reads them again.`,
      );
      logger.error(err);
    }
  }
}

RunCron(
  JOB_NAME,
  { schedule: EVERY_FIVE_MINUTE, runOnStartup: false },
  async (
    deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    try {
      const result: StalePollSweepResult = await checkStalePolls({
        now: OneUptimeDate.getCurrentDate(),
        deadline: deadline,
      });

      logger.debug(
        `${JOB_NAME}: read ${result.devicesRead} device(s) whose polls may have stopped, ${result.staleDevices} stale; ${result.waitingForProbe} waiting for a probe that is behind (${result.probesTold} probe(s)' owners told), ${result.probeUnread} left for the next run as their probe could not be read; evaluated ${result.evaluated} monitor(s), ${result.alreadyReported} already evaluated for their spell, ${result.refused} no longer monitored, ${result.failed} failed${result.stoppedAtDeadline ? ", stopped at the job's deadline" : ""}.`,
      );

      /*
       * A monitor whose evaluation failed is evaluated again next run, and
       * this run ends as failed (#13052): a stale poll that can never be
       * evaluated is not a job that runs fine. Each failure is logged where
       * it happened. One refused because it is no longer monitored is not a
       * failure.
       */
      report.partial({
        failed: result.failed,
        done: result.evaluated + result.refused,
        what: "monitors of devices whose polls stopped",
      });
    } catch (err) {
      logger.error(`Error in ${JOB_NAME}`);
      throw err;
    }
  },
);
