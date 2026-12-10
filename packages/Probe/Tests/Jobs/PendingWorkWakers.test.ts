// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";
/*
 * A custom (non-global) probe: one that collects from vCenters, XCP-ng,
 * storage arrays and OpenStack clouds. Config.ts reads it once at load, and
 * the developer's shell may happen to carry one.
 */
delete process.env["REGISTER_PROBE_KEY"];
// Packet capture is off unless the probe's operator turns it on.
process.env["PROBE_PACKET_CAPTURE_ENABLED"] = "true";

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

type CapturedCronJob = {
  jobName: string;
};

const mockCapturedCronJobs: Array<CapturedCronJob> = [];
const mockRunBasicCronJobNow: Mock<(jobName: string) => Promise<boolean>> =
  jest.fn((_jobName: string): Promise<boolean> => {
    return Promise.resolve(true);
  });

jest.mock("Common/Server/Utils/BasicCron", () => {
  return {
    __esModule: true,
    default: (props: CapturedCronJob): void => {
      mockCapturedCronJobs.push(props);
    },
    runBasicCronJobNow: (jobName: string): Promise<boolean> => {
      return mockRunBasicCronJobNow(jobName);
    },
  };
});

import CollectTableHealth from "../../Jobs/DataObservability/CollectTableHealth";
import ScanDatabases from "../../Jobs/DataSecurity/ScanDatabases";
import FetchScans from "../../Jobs/Discovery/FetchScans";
import FetchMonitorTest from "../../Jobs/Monitor/FetchMonitorTest";
import FetchDiagnostics from "../../Jobs/NetworkDevice/FetchDiagnostics";
import FetchNetworkDevices from "../../Jobs/NetworkDevice/FetchList";
import FetchOpenStackChecks from "../../Jobs/OpenStack/FetchOpenStackChecks";
import FetchOpenStackWork from "../../Jobs/OpenStack/FetchOpenStackWork";
import FetchPacketCaptures from "../../Jobs/PacketCapture/FetchPacketCaptures";
import FetchStorageArrayWork from "../../Jobs/StorageArray/FetchStorageArrayWork";
import FetchVMwareWork from "../../Jobs/VMware/FetchVMwareWork";
import FetchHostWork from "../../Jobs/Host/FetchHostWork";
import FetchXcpNgWork from "../../Jobs/XcpNg/FetchXcpNgWork";
import ProbePendingWorkGate, {
  DUE_WAKE_MARGIN_MS,
} from "../../Utils/ProbePendingWorkGate";
import {
  PROBE_PENDING_WORK_DUE_IN_FIELD,
  PROBE_PENDING_WORK_FIELD,
  ProbePendingWorkFeature,
} from "Common/Types/Probe/ProbePendingWork";

/*
 * WORK CREATED FROM THE DASHBOARD WAKES THE JOB THAT RUNS IT (OneUptime
 * issue #12300).
 *
 * A job told its feature has no work skips its ticks. When the hints turn
 * to "work" - a Test Monitor, a ping, a packet capture, a connection test,
 * a discovery scan run again, a device, vCenter, XCP-ng connection, storage
 * array or OpenStack cloud added - the gate wakes the feature's job by the
 * name it registered its cron under. A waker naming another job would
 * wake nothing, silently: the work would wait for the job's next tick.
 */

interface WokenJob {
  feature: ProbePendingWorkFeature;
  init: () => void;
}

const WOKEN_JOBS: Array<WokenJob> = [
  { feature: ProbePendingWorkFeature.MonitorTests, init: FetchMonitorTest },
  {
    feature: ProbePendingWorkFeature.NetworkDeviceDiagnostics,
    init: FetchDiagnostics,
  },
  {
    feature: ProbePendingWorkFeature.PacketCaptures,
    init: FetchPacketCaptures,
  },
  { feature: ProbePendingWorkFeature.DiscoveryScans, init: FetchScans },
  {
    feature: ProbePendingWorkFeature.NetworkDevices,
    init: FetchNetworkDevices,
  },
  { feature: ProbePendingWorkFeature.VMware, init: FetchVMwareWork },
  { feature: ProbePendingWorkFeature.XcpNg, init: FetchXcpNgWork },
  { feature: ProbePendingWorkFeature.HostCollection, init: FetchHostWork },
  {
    feature: ProbePendingWorkFeature.StorageArray,
    init: FetchStorageArrayWork,
  },
  { feature: ProbePendingWorkFeature.OpenStackWork, init: FetchOpenStackWork },
  {
    feature: ProbePendingWorkFeature.OpenStackChecks,
    init: FetchOpenStackChecks,
  },
  // A store added, or its scan or its tables' collection turned on (#12511).
  { feature: ProbePendingWorkFeature.DataSecurity, init: ScanDatabases },
  {
    feature: ProbePendingWorkFeature.DataObservability,
    init: CollectTableHealth,
  },
];

/*
 * The jobs that tick every five minutes, as they polled before hints, and
 * are woken when their next work comes due as well (#12511): a scan due
 * between two ticks would wait for the second.
 */
const WOKEN_WHEN_DUE: ReadonlyArray<ProbePendingWorkFeature> = [
  ProbePendingWorkFeature.DataSecurity,
  ProbePendingWorkFeature.DataObservability,
];

function hints(
  flags: Partial<Record<ProbePendingWorkFeature, boolean>>,
): Record<string, unknown> {
  return { [PROBE_PENDING_WORK_FIELD]: flags };
}

describe("each work job is woken when its hints turn to work (#12300)", () => {
  beforeEach(() => {
    ProbePendingWorkGate.reset();
    mockCapturedCronJobs.length = 0;
    mockRunBasicCronJobNow.mockClear();
  });

  afterEach(() => {
    ProbePendingWorkGate.reset();
  });

  test.each(WOKEN_JOBS)(
    "$feature: wakes the cron job it registered, by its name, once",
    (job: WokenJob) => {
      job.init();

      expect(mockCapturedCronJobs).toHaveLength(1);
      const jobName: string = mockCapturedCronJobs[0]!.jobName;

      ProbePendingWorkGate.updateFromAliveResponse(
        hints({ [job.feature]: false }),
        0,
      );
      expect(mockRunBasicCronJobNow).not.toHaveBeenCalled();

      ProbePendingWorkGate.updateFromAliveResponse(
        hints({ [job.feature]: true }),
        10_000,
      );
      expect(mockRunBasicCronJobNow).toHaveBeenCalledTimes(1);
      expect(mockRunBasicCronJobNow).toHaveBeenCalledWith(jobName);

      // Work still: the job polls at every tick already.
      ProbePendingWorkGate.updateFromAliveResponse(
        hints({ [job.feature]: true }),
        20_000,
      );
      expect(mockRunBasicCronJobNow).toHaveBeenCalledTimes(1);
    },
  );

  test("a hint turning to work wakes that feature's job and no other", () => {
    for (const job of WOKEN_JOBS) {
      job.init();
    }

    const everyFeatureIdle: Partial<Record<ProbePendingWorkFeature, boolean>> =
      {};

    for (const job of WOKEN_JOBS) {
      everyFeatureIdle[job.feature] = false;
    }

    ProbePendingWorkGate.updateFromAliveResponse(hints(everyFeatureIdle), 0);
    ProbePendingWorkGate.updateFromAliveResponse(
      hints({
        ...everyFeatureIdle,
        [ProbePendingWorkFeature.MonitorTests]: true,
      }),
      10_000,
    );

    expect(mockRunBasicCronJobNow).toHaveBeenCalledTimes(1);
    expect(mockRunBasicCronJobNow).toHaveBeenCalledWith("Probe:MonitorTest");
  });

  test("a woken job that fails to run is left to its next tick, and nothing is thrown", async () => {
    FetchMonitorTest();
    mockRunBasicCronJobNow.mockImplementationOnce(
      (_jobName: string): Promise<boolean> => {
        return Promise.reject(new Error("could not run"));
      },
    );

    ProbePendingWorkGate.updateFromAliveResponse(
      hints({ [ProbePendingWorkFeature.MonitorTests]: false }),
      0,
    );

    expect(() => {
      ProbePendingWorkGate.updateFromAliveResponse(
        hints({ [ProbePendingWorkFeature.MonitorTests]: true }),
        10_000,
      );
    }).not.toThrow();

    // The rejection is handled: no unhandled rejection fails the run.
    await Promise.resolve();
    await Promise.resolve();
    expect(mockRunBasicCronJobNow).toHaveBeenCalledTimes(1);
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.MonitorTests, {
        nowMs: 10_000,
      }),
    ).toBe(true);
  });
});

describe("a job that ticks every five minutes is woken when its work comes due (#12511)", () => {
  beforeEach(() => {
    jest.useFakeTimers({ doNotFake: ["performance"] });
    ProbePendingWorkGate.reset();
    mockCapturedCronJobs.length = 0;
    mockRunBasicCronJobNow.mockClear();
  });

  afterEach(() => {
    ProbePendingWorkGate.reset();
    jest.useRealTimers();
  });

  test.each(WOKEN_JOBS)(
    "$feature: woken at its due time only if it ticks every five minutes",
    (job: WokenJob) => {
      job.init();
      const jobName: string = mockCapturedCronJobs[0]!.jobName;

      ProbePendingWorkGate.updateFromAliveResponse(
        {
          [PROBE_PENDING_WORK_FIELD]: { [job.feature]: false },
          [PROBE_PENDING_WORK_DUE_IN_FIELD]: { [job.feature]: 90_000 },
        },
        Date.now(),
      );

      jest.advanceTimersByTime(90_000 + DUE_WAKE_MARGIN_MS);

      if (WOKEN_WHEN_DUE.includes(job.feature)) {
        expect(mockRunBasicCronJobNow).toHaveBeenCalledTimes(1);
        expect(mockRunBasicCronJobNow).toHaveBeenCalledWith(jobName);
      } else {
        // It ticks every ten seconds or every minute: its tick finds it.
        expect(mockRunBasicCronJobNow).not.toHaveBeenCalled();
      }
    },
  );
});
