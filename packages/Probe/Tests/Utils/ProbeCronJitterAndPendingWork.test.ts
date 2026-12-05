process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import ProbeCronJitter, {
  PROBE_CRON_JITTER_10S_MAX_MS,
  PROBE_CRON_JITTER_1M_MAX_MS,
} from "../../Utils/ProbeCronJitter";
import ProbePendingWorkGate, {
  DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS,
  INTERACTIVE_PENDING_WORK_FALLBACK_INTERVAL_MS,
  PENDING_WORK_FALLBACK_TOLERANCE_MS,
  PENDING_WORK_HINT_STALE_AFTER_MS,
} from "../../Utils/ProbePendingWorkGate";
import {
  PROBE_PENDING_WORK_FIELD,
  ProbePendingWorkFeature,
} from "Common/Types/Probe/ProbePendingWork";
import {
  checkAliveAndReport,
  resetAliveCheckInProgress,
} from "../../Jobs/Alive";
import LocalCache from "Common/Server/Infrastructure/LocalCache";
import API from "Common/Utils/API";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

describe("ProbeCronJitter (#11745)", () => {
  test("computes deterministic, bounded jitter spread uniformly across probe IDs and jobs", () => {
    const a1: number = ProbeCronJitter.getOffsetMs(
      "Probe:VMwareWork",
      PROBE_CRON_JITTER_10S_MAX_MS,
      "probe-aaa",
    );
    const a2: number = ProbeCronJitter.getOffsetMs(
      "Probe:VMwareWork",
      PROBE_CRON_JITTER_10S_MAX_MS,
      "probe-aaa",
    );
    expect(a1).toBe(a2);
    expect(a1).toBeGreaterThanOrEqual(0);
    expect(a1).toBeLessThan(PROBE_CRON_JITTER_10S_MAX_MS);

    const offsets: Set<number> = new Set();
    for (let i: number = 0; i < 500; i++) {
      const offset: number = ProbeCronJitter.getOffsetMs(
        "Basic:Alive",
        PROBE_CRON_JITTER_1M_MAX_MS,
        `probe-${i}`,
      );
      expect(offset).toBeGreaterThanOrEqual(0);
      expect(offset).toBeLessThan(PROBE_CRON_JITTER_1M_MAX_MS);
      offsets.add(offset);
    }

    // 500 probes should spread across virtually 500 distinct millisecond buckets.
    expect(offsets.size).toBeGreaterThan(450);
  });

  test("produces independent offsets for different jobs on the same probe", () => {
    const vmware: number = ProbeCronJitter.getOffsetMs(
      "Probe:VMwareWork",
      PROBE_CRON_JITTER_10S_MAX_MS,
      "probe-same",
    );
    const xcpNg: number = ProbeCronJitter.getOffsetMs(
      "Probe:XcpNgWork",
      PROBE_CRON_JITTER_10S_MAX_MS,
      "probe-same",
    );
    const storage: number = ProbeCronJitter.getOffsetMs(
      "Probe:StorageArrayWork",
      PROBE_CRON_JITTER_10S_MAX_MS,
      "probe-same",
    );

    expect(new Set([vmware, xcpNg, storage]).size).toBeGreaterThan(1);
  });
});

describe("ProbePendingWorkGate (#11745)", () => {
  beforeEach(() => {
    ProbePendingWorkGate.reset();
    resetAliveCheckInProgress();
  });

  afterEach(() => {
    jest.restoreAllMocks();
    ProbePendingWorkGate.reset();
  });

  test("fails open when server omits pendingWork (backward compatibility with older servers)", () => {
    ProbePendingWorkGate.updateFromAliveResponse({});
    ProbePendingWorkGate.markPolled(ProbePendingWorkFeature.VMware, 1000);

    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.VMware, {
        nowMs: 1001,
      }),
    ).toBe(true);
  });

  test("skips redundant idle polls when pendingWork[feature] is false until safety fallback elapses", () => {
    const t0: number = 1_000_000;
    ProbePendingWorkGate.updateFromAliveResponse(
      {
        [PROBE_PENDING_WORK_FIELD]: {
          [ProbePendingWorkFeature.VMware]: false,
          [ProbePendingWorkFeature.MonitorTests]: false,
          [ProbePendingWorkFeature.OpenStackWork]: true,
        },
      },
      t0,
    );

    // First poll is allowed if never polled yet; once polled, idle polls are gated.
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.VMware, {
        nowMs: t0,
      }),
    ).toBe(true);
    ProbePendingWorkGate.markPolled(ProbePendingWorkFeature.VMware, t0);

    // OpenStackWork is true -> always polls immediately.
    ProbePendingWorkGate.markPolled(ProbePendingWorkFeature.OpenStackWork, t0);
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.OpenStackWork, {
        nowMs: t0 + 10_000,
      }),
    ).toBe(true);

    // VMware is false -> skipped within 5m fallback while hints remain fresh.
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.VMware, {
        nowMs: t0 + 60_000,
      }),
    ).toBe(false);

    // Active local work overrides idle gating so running collections keep reporting.
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.VMware, {
        hasLocalWork: true,
        nowMs: t0 + 60_000,
      }),
    ).toBe(true);

    // And the tick after it ends polls once more (#12300), then gating resumes.
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.VMware, {
        nowMs: t0 + 70_000,
      }),
    ).toBe(true);
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.VMware, {
        nowMs: t0 + 80_000,
      }),
    ).toBe(false);

    // Refresh hints before 3m staleness cutoff and check 5m fallback boundary.
    ProbePendingWorkGate.updateFromAliveResponse(
      {
        [PROBE_PENDING_WORK_FIELD]: { [ProbePendingWorkFeature.VMware]: false },
      },
      t0 + 240_000,
    );
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.VMware, {
        nowMs:
          t0 +
          DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS -
          PENDING_WORK_FALLBACK_TOLERANCE_MS -
          1,
      }),
    ).toBe(false);
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.VMware, {
        nowMs:
          t0 +
          DEFAULT_PENDING_WORK_FALLBACK_INTERVAL_MS -
          PENDING_WORK_FALLBACK_TOLERANCE_MS,
      }),
    ).toBe(true);

    // Interactive MonitorTests uses shorter 60s safety fallback.
    ProbePendingWorkGate.updateFromAliveResponse(
      {
        [PROBE_PENDING_WORK_FIELD]: {
          [ProbePendingWorkFeature.MonitorTests]: false,
        },
      },
      t0,
    );
    ProbePendingWorkGate.markPolled(ProbePendingWorkFeature.MonitorTests, t0);
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.MonitorTests, {
        nowMs:
          t0 +
          INTERACTIVE_PENDING_WORK_FALLBACK_INTERVAL_MS -
          PENDING_WORK_FALLBACK_TOLERANCE_MS -
          1,
      }),
    ).toBe(false);
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.MonitorTests, {
        nowMs:
          t0 +
          INTERACTIVE_PENDING_WORK_FALLBACK_INTERVAL_MS -
          PENDING_WORK_FALLBACK_TOLERANCE_MS,
      }),
    ).toBe(true);
  });

  test("fails open when /alive hints go stale", () => {
    const t0: number = 2_000_000;
    ProbePendingWorkGate.updateFromAliveResponse(
      {
        [PROBE_PENDING_WORK_FIELD]: { [ProbePendingWorkFeature.XcpNg]: false },
      },
      t0,
    );
    ProbePendingWorkGate.markPolled(ProbePendingWorkFeature.XcpNg, t0);

    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.XcpNg, {
        nowMs: t0 + PENDING_WORK_HINT_STALE_AFTER_MS,
      }),
    ).toBe(true);
  });

  test("Alive job updates ProbePendingWorkGate from /alive response", async () => {
    LocalCache.setString(
      "PROBE",
      "PROBE_ID",
      "11111111-2222-3333-4444-555555555555",
    );

    jest.spyOn(API, "post").mockResolvedValue(
      new HTTPResponse<JSONObject>(
        200,
        {
          [PROBE_PENDING_WORK_FIELD]: {
            [ProbePendingWorkFeature.StorageArray]: false,
          },
        },
        {},
      ),
    );

    await checkAliveAndReport();

    const now: number = Date.now();
    ProbePendingWorkGate.markPolled(ProbePendingWorkFeature.StorageArray, now);
    expect(
      ProbePendingWorkGate.shouldPoll(ProbePendingWorkFeature.StorageArray, {
        nowMs: now + 10_000,
      }),
    ).toBe(false);
  });
});
