import ProbePendingWorkState, {
  DUE_AT_FIELD_SUFFIX,
  EMPTY_AT_FIELD_SUFFIX,
  MARKED_AT_FIELD_SUFFIX,
  MARK_PENDING_MARGIN_MS,
  ProbePendingWork,
  WORK_AT_FIELD_SUFFIX,
} from "../../../../Server/Utils/Probe/ProbePendingWorkState";
import {
  MAX_PROBE_PENDING_WORK_DUE_IN_MS,
  PROBE_PENDING_WORK_DUE_IN_FIELD,
  PROBE_PENDING_WORK_FIELD,
  PROBE_PENDING_WORK_REFRESH_FIELD,
  PROBE_PENDING_WORK_REFRESH_INTERVAL_MS,
  ProbePendingWorkFeature,
} from "../../../../Types/Probe/ProbePendingWork";
import { JSONObject } from "../../../../Types/JSON";
import { describe, expect, test } from "@jest/globals";

/*
 * What a probe's pending-work hints say, from the fields its polls wrote
 * (OneUptime issues #11745 and #12300).
 */

const VMWARE: ProbePendingWorkFeature = ProbePendingWorkFeature.VMware;

// The hash a series of writes leaves, applied in the order given.
function hashAfter(writes: Array<Array<string>>): Record<string, string> {
  const hash: Record<string, string> = {};

  for (const fields of writes) {
    for (let i: number = 0; i < fields.length; i += 2) {
      hash[fields[i]!] = fields[i + 1]!;
    }
  }

  return hash;
}

function mark(markedAtMs: number): Array<string> {
  return ProbePendingWorkState.getMarkPendingFields({
    feature: VMWARE,
    markedAtMs,
  });
}

function hasWorkAfter(writes: Array<Array<string>>): boolean | undefined {
  return ProbePendingWorkState.read(hashAfter(writes))?.flags[VMWARE];
}

function poll(data: {
  hasWork: boolean;
  startedAtMs: number;
  nextDueAtMs?: number | null | undefined;
  feature?: ProbePendingWorkFeature | undefined;
}): Array<string> {
  return ProbePendingWorkState.getPollOutcomeFields({
    feature: data.feature || VMWARE,
    hasWork: data.hasWork,
    pollStartedAtMs: data.startedAtMs,
    nextDueAtMs: data.nextDueAtMs,
  });
}

describe("ProbePendingWorkState", () => {
  test("a poll that found work writes the flag and when it started", () => {
    expect(poll({ hasWork: true, startedAtMs: 1_000.7 })).toEqual([
      VMWARE,
      "1",
      `${VMWARE}${WORK_AT_FIELD_SUFFIX}`,
      "1000",
    ]);
  });

  test("a poll that found nothing writes the flag, when it started and the due time it found, or none", () => {
    expect(
      poll({ hasWork: false, startedAtMs: 2_000, nextDueAtMs: 9_000 }),
    ).toEqual([
      VMWARE,
      "0",
      `${VMWARE}${EMPTY_AT_FIELD_SUFFIX}`,
      "2000",
      `${VMWARE}${DUE_AT_FIELD_SUFFIX}`,
      "9000",
    ]);

    for (const none of [null, undefined, Number.NaN]) {
      expect(
        poll({ hasWork: false, startedAtMs: 2_000, nextDueAtMs: none }),
      ).toEqual([
        VMWARE,
        "0",
        `${VMWARE}${EMPTY_AT_FIELD_SUFFIX}`,
        "2000",
        `${VMWARE}${DUE_AT_FIELD_SUFFIX}`,
        "",
      ]);
    }
  });

  test("nothing recorded reads as nothing", () => {
    expect(ProbePendingWorkState.read(null)).toBeNull();
    expect(ProbePendingWorkState.read({})).toBeNull();
    expect(ProbePendingWorkState.read({ unrelated: "1" })).toBeNull();
  });

  test("an empty poll's due time is read; a poll with work has none", () => {
    expect(
      ProbePendingWorkState.read(
        hashAfter([
          poll({ hasWork: true, startedAtMs: 1_000 }),
          poll({ hasWork: false, startedAtMs: 2_000, nextDueAtMs: 120_000 }),
        ]),
      ),
    ).toEqual({ flags: { [VMWARE]: false }, dueAtMs: { [VMWARE]: 120_000 } });

    expect(
      ProbePendingWorkState.read(
        hashAfter([
          poll({ hasWork: false, startedAtMs: 2_000, nextDueAtMs: 120_000 }),
          poll({ hasWork: true, startedAtMs: 3_000 }),
        ]),
      ),
    ).toEqual({ flags: { [VMWARE]: true }, dueAtMs: {} });
  });

  test("an empty poll whose write lands after a later poll's work does not hide it", () => {
    /*
     * The empty poll started first, read its due time, and wrote last:
     * the later poll found work, so work is still waiting.
     */
    const pendingWork: ProbePendingWork | null = ProbePendingWorkState.read(
      hashAfter([
        poll({ hasWork: true, startedAtMs: 5_000 }),
        poll({ hasWork: false, startedAtMs: 4_000, nextDueAtMs: 90_000 }),
      ]),
    );

    expect(pendingWork).toEqual({ flags: { [VMWARE]: true }, dueAtMs: {} });
  });

  test("a later empty poll clears work an earlier poll found, whatever order they land in", () => {
    for (const writes of [
      [
        poll({ hasWork: true, startedAtMs: 4_000 }),
        poll({ hasWork: false, startedAtMs: 5_000, nextDueAtMs: 60_000 }),
      ],
    ]) {
      expect(ProbePendingWorkState.read(hashAfter(writes))).toEqual({
        flags: { [VMWARE]: false },
        dueAtMs: { [VMWARE]: 60_000 },
      });
    }

    // Landing the other way round, the flag the work poll wrote last counts.
    expect(
      ProbePendingWorkState.read(
        hashAfter([
          poll({ hasWork: false, startedAtMs: 5_000, nextDueAtMs: 60_000 }),
          poll({ hasWork: true, startedAtMs: 4_000 }),
        ]),
      )?.flags[VMWARE],
    ).toBe(true);
  });

  test("a hash a server from before #12300 wrote - flags only - reads as before", () => {
    expect(
      ProbePendingWorkState.read({
        [VMWARE]: "0",
        [ProbePendingWorkFeature.MonitorTests]: "1",
        [ProbePendingWorkFeature.XcpNg]: "true",
      }),
    ).toEqual({
      flags: {
        [VMWARE]: false,
        [ProbePendingWorkFeature.MonitorTests]: true,
        [ProbePendingWorkFeature.XcpNg]: true,
      },
      dueAtMs: {},
    });
  });

  test("unreadable times are ignored", () => {
    expect(
      ProbePendingWorkState.read({
        [VMWARE]: "0",
        [`${VMWARE}${EMPTY_AT_FIELD_SUFFIX}`]: "soon",
        [`${VMWARE}${WORK_AT_FIELD_SUFFIX}`]: "-5",
        [`${VMWARE}${DUE_AT_FIELD_SUFFIX}`]: "later",
      }),
    ).toEqual({ flags: { [VMWARE]: false }, dueAtMs: {} });
  });

  test("due-in: from now, 0 once passed, at most a day, only for features with no work", () => {
    const pendingWork: ProbePendingWork = {
      flags: {
        [VMWARE]: false,
        [ProbePendingWorkFeature.XcpNg]: false,
        [ProbePendingWorkFeature.NetworkDevices]: false,
        [ProbePendingWorkFeature.StorageArray]: true,
      },
      dueAtMs: {
        [VMWARE]: 70_000,
        [ProbePendingWorkFeature.XcpNg]: 10_000,
        [ProbePendingWorkFeature.NetworkDevices]:
          50_000 + MAX_PROBE_PENDING_WORK_DUE_IN_MS + 1,
        [ProbePendingWorkFeature.StorageArray]: 90_000,
      },
    };

    expect(ProbePendingWorkState.getDueInMs(pendingWork, 50_000)).toEqual({
      [VMWARE]: 20_000,
      [ProbePendingWorkFeature.XcpNg]: 0,
      [ProbePendingWorkFeature.NetworkDevices]:
        MAX_PROBE_PENDING_WORK_DUE_IN_MS,
    });
    expect(
      ProbePendingWorkState.getDueInMs(
        { flags: { [VMWARE]: false }, dueAtMs: {} },
        50_000,
      ),
    ).toBeNull();
  });

  test("the answer to a probe: the hints, and the due times when there are any", () => {
    const withDueTimes: JSONObject = ProbePendingWorkState.toResponse(
      {
        flags: { [VMWARE]: false, [ProbePendingWorkFeature.XcpNg]: true },
        dueAtMs: { [VMWARE]: 65_000 },
      },
      5_000,
    );

    expect(withDueTimes).toEqual({
      [PROBE_PENDING_WORK_FIELD]: {
        [VMWARE]: false,
        [ProbePendingWorkFeature.XcpNg]: true,
      },
      [PROBE_PENDING_WORK_DUE_IN_FIELD]: { [VMWARE]: 60_000 },
      [PROBE_PENDING_WORK_REFRESH_FIELD]:
        PROBE_PENDING_WORK_REFRESH_INTERVAL_MS,
    });

    expect(
      ProbePendingWorkState.toResponse(
        { flags: { [VMWARE]: true }, dueAtMs: {} },
        5_000,
      ),
    ).toEqual({
      [PROBE_PENDING_WORK_FIELD]: { [VMWARE]: true },
      [PROBE_PENDING_WORK_REFRESH_FIELD]:
        PROBE_PENDING_WORK_REFRESH_INTERVAL_MS,
    });
  });

  /*
   * Work created for the probe - a Test Monitor, a connection test, a device
   * added - marked pending (#12300).
   */
  describe("work marked pending", () => {
    test("writes the flag, and the mark a margin past the moment it was marked", () => {
      expect(mark(100_000.4)).toEqual([
        VMWARE,
        "1",
        `${VMWARE}${MARKED_AT_FIELD_SUFFIX}`,
        String(100_000 + MARK_PENDING_MARGIN_MS),
      ]);
      expect(hasWorkAfter([mark(100_000)])).toBe(true);
    });

    test("a poll that started before the mark - its claim could not see the work - does not clear it, however late its write lands", () => {
      // The poll started, the work was saved and marked, the poll's "nothing" landed.
      expect(
        hasWorkAfter([
          mark(100_000),
          poll({ hasWork: false, startedAtMs: 99_000, nextDueAtMs: 400_000 }),
        ]),
      ).toBe(true);
      // Within the margin, for the clocks of two servers.
      expect(
        hasWorkAfter([
          mark(100_000),
          poll({
            hasWork: false,
            startedAtMs: 100_000 + MARK_PENDING_MARGIN_MS - 1,
          }),
        ]),
      ).toBe(true);
    });

    test("a poll that started after the mark - its claim saw the work - clears it", () => {
      expect(
        hasWorkAfter([
          mark(100_000),
          poll({
            hasWork: false,
            startedAtMs: 100_000 + MARK_PENDING_MARGIN_MS + 1,
          }),
        ]),
      ).toBe(false);
    });

    test("a poll that found work and started before the mark does not take the mark's place", () => {
      /*
       * A poll handed out the first test; a second was saved and marked
       * meanwhile, and that poll's "work" landed after the mark. Its earlier
       * start must not stand in for the mark: the next empty poll that
       * started before the second test was saved would clear it.
       */
      const writes: Array<Array<string>> = [
        mark(100_000),
        poll({ hasWork: true, startedAtMs: 99_500 }),
        poll({ hasWork: false, startedAtMs: 99_800 }),
      ];

      expect(hasWorkAfter(writes)).toBe(true);
      expect(
        hasWorkAfter([
          ...writes,
          poll({
            hasWork: false,
            startedAtMs: 100_000 + MARK_PENDING_MARGIN_MS + 1,
          }),
        ]),
      ).toBe(false);
    });

    test("a later mark is a later mark: marked again after a poll cleared the first", () => {
      expect(
        hasWorkAfter([
          mark(100_000),
          poll({ hasWork: false, startedAtMs: 200_000 }),
          mark(300_000),
        ]),
      ).toBe(true);
    });

    test("a server from before the mark reads the flag it wrote", () => {
      const hash: Record<string, string> = hashAfter([mark(100_000)]);

      expect(hash[VMWARE]).toBe("1");
    });

    test("a mark alone, with no poll yet, is work waiting", () => {
      expect(
        ProbePendingWorkState.read({
          [`${VMWARE}${MARKED_AT_FIELD_SUFFIX}`]: "100000",
        }),
      ).toEqual({ flags: { [VMWARE]: true }, dueAtMs: {} });
    });
  });
});
