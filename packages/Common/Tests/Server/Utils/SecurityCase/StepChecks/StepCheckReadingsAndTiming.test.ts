import {
  READ_FAILED_RECHECK_MINUTES,
  STILL_READING_RECHECK_MINUTES,
  getAddressWindow,
  readFailed,
} from "../../../../../Server/Utils/SecurityCase/StepChecks/AddressStepChecks";
import { buildSignedInUsersStatement } from "../../../../../Server/Utils/SecurityCase/StepChecks/Evidence/AddressFacts";
import {
  AddressCoverage,
  AddressRequestsSourceReading,
  AddressRequestsStillReading,
  EMPTY_SOURCE_READING,
  buildLogRequestsStatement,
  buildSpanRequestsStatement,
  getAddressCoverage,
  getAddressRequestSpellings,
  getLogJsonClientNeedles,
  isProxyAddress,
  mergeSourceReadings,
  readSourceRow,
} from "../../../../../Server/Utils/SecurityCase/StepChecks/Evidence/AddressRequests";
import {
  getCaseNextStepCheckAt,
  settleStepCheck,
} from "../../../../../Server/Utils/SecurityCase/StepChecks/SecurityCaseStepCheckRunner";
import {
  STEP_CHECK_MAX_INTERVAL_IN_MINUTES,
  StepCheckResult,
  evidenceOf,
  getDoneSince,
  getNextCheckAt,
  READ_FAILURES_LAPSE_MINUTES,
  getReadFailedRecheckInMinutes,
  getReadFailures,
  isStillRegressed,
  sentence,
} from "../../../../../Server/Utils/SecurityCase/StepChecks/StepCheck";
import { getStepCheck } from "../../../../../Server/Utils/SecurityCase/StepChecks/StepCheckRegistry";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import SecurityCaseStepCheckState from "../../../../../Types/SecurityCase/SecurityCaseStepCheckState";
import {
  ProxyKind,
  getProxyKind,
  getProxyOfAddresses,
  isAddressInRange,
} from "../../../../../Utils/SecurityCase/ProxyAddresses";
import {
  ADDRESS,
  CASE_ID,
  DETECTED_AT,
  MINUTE,
  PROJECT_ID,
  at,
  planStep,
  previousCheck,
  stepCheckCase,
  stepTarget,
  tick,
} from "../../../../Helpers/SecurityCaseStepChecks";
import { describe, expect, test } from "@jest/globals";
import { readStatementValues } from "../../../../Helpers/StatementEcho";

/*
 * What every step check (#10340) shares: when a step counts as done, when
 * it is read again, how a result is kept - a step that stopped holding
 * stays so through a read that failed, and is told once - and how the
 * app's requests are read: bounded statements whose address is a
 * parameter, never SQL, and a read that runs out of time fails.
 */

const KEY: string = `contain:block-ip:${ADDRESS}`;
const HELD: StepCheckResult = {
  state: SecurityCaseStepCheckState.LooksDone,
  evidence: evidenceOf({
    sentence: sentence("quiet"),
    data: { doneSince: at(20) },
  }),
};
const REGRESSED: StepCheckResult = {
  state: SecurityCaseStepCheckState.Regressed,
  evidence: evidenceOf({
    sentence: sentence("again"),
    data: { regressedAt: at(70) },
  }),
};

describe("since when a step is done", () => {
  test("is the later of a person's tick and the moment OneUptime saw it hold", () => {
    expect(
      getDoneSince(
        stepTarget({
          step: planStep(KEY, ADDRESS),
          task: tick(KEY, 10),
          previous: previousCheck({
            stepKey: KEY,
            state: HELD.state,
            evidence: HELD.evidence,
            stateSince: at(60),
          }),
        }),
      ),
    ).toEqual(at(20));
    expect(
      getDoneSince(stepTarget({ step: planStep(KEY), task: tick(KEY, 25) })),
    ).toEqual(at(25));
  });

  test("a tick from before it stopped holding is spent; one after says it is dealt with", () => {
    const previous: ReturnType<typeof previousCheck> = previousCheck({
      stepKey: KEY,
      state: REGRESSED.state,
      evidence: REGRESSED.evidence,
      stateSince: at(76),
    });

    expect(
      getDoneSince(
        stepTarget({ step: planStep(KEY), previous, task: tick(KEY, 10) }),
      ),
    ).toBeNull();
    expect(
      isStillRegressed(
        stepTarget({ step: planStep(KEY), previous, task: tick(KEY, 10) }),
      ),
    ).toBe(true);
    expect(
      getDoneSince(
        stepTarget({ step: planStep(KEY), previous, task: tick(KEY, 90) }),
      ),
    ).toEqual(at(90));
    expect(
      isStillRegressed(
        stepTarget({ step: planStep(KEY), previous, task: tick(KEY, 90) }),
      ),
    ).toBe(false);
  });

  test("nobody said so: nothing", () => {
    expect(getDoneSince(stepTarget({ step: planStep(KEY) }))).toBeNull();
  });
});

describe("how a result is kept", () => {
  test("keeps the moment a step got into its state for as long as it stays in it", () => {
    const settled: ReturnType<typeof settleStepCheck> = settleStepCheck({
      previous: previousCheck({
        stepKey: KEY,
        state: HELD.state,
        evidence: HELD.evidence,
        stateSince: at(60),
      }),
      result: HELD,
      now: at(70),
      intervalInMinutes: 5,
    });

    expect(settled.stateSince).toEqual(at(60));
    expect(settled.nextCheckAt).toEqual(at(75));
    expect(settled.isNewRegression).toBe(false);
  });

  test("a step that stops holding is a new regression once; the same one again is not", () => {
    const first: ReturnType<typeof settleStepCheck> = settleStepCheck({
      previous: previousCheck({
        stepKey: KEY,
        state: HELD.state,
        evidence: HELD.evidence,
        stateSince: at(60),
      }),
      result: REGRESSED,
      now: at(76),
      intervalInMinutes: 5,
    });

    expect(first.isNewRegression).toBe(true);
    expect(first.stateSince).toEqual(at(76));
    expect(
      settleStepCheck({
        previous: previousCheck({
          stepKey: KEY,
          state: REGRESSED.state,
          evidence: REGRESSED.evidence,
          stateSince: at(76),
        }),
        result: REGRESSED,
        now: at(81),
        intervalInMinutes: 5,
      }).isNewRegression,
    ).toBe(false);
  });

  test("a step that stopped holding stays so through a read that failed, and is read again soon", () => {
    const settled: ReturnType<typeof settleStepCheck> = settleStepCheck({
      previous: previousCheck({
        stepKey: KEY,
        state: REGRESSED.state,
        evidence: REGRESSED.evidence,
        stateSince: at(76),
      }),
      result: {
        state: SecurityCaseStepCheckState.CannotTell,
        evidence: evidenceOf({
          sentence: sentence("failed"),
          data: { readFailed: true },
        }),
        recheckInMinutes: 2,
      },
      now: at(81),
      intervalInMinutes: 5,
    });

    expect(settled.state).toBe(SecurityCaseStepCheckState.Regressed);
    // What it said is kept, and that its read failed once.
    expect(settled.evidence).toEqual({
      ...REGRESSED.evidence,
      data: { ...REGRESSED.evidence.data, readFailures: 1 },
    });
    expect(settled.nextCheckAt).toEqual(at(83));
  });
});

/*
 * A read that keeps failing - one that runs out of time on a project with
 * a lot of logs - is not made again every two minutes for as long as the
 * case is open: each check in a row that cannot read waits twice as long
 * as the one before, an hour at most, until one reads again.
 */
describe("when a step whose data cannot be read is read again", () => {
  const FAILED: StepCheckResult = {
    state: SecurityCaseStepCheckState.CannotTell,
    evidence: evidenceOf({
      sentence: sentence("failed"),
      data: { readFailed: true },
    }),
    recheckInMinutes: 2,
  };
  // An address's requests counted further, not finished: what readFailed says of it.
  const STILL_READING: StepCheckResult = {
    state: SecurityCaseStepCheckState.CannotTell,
    evidence: evidenceOf({
      sentence: sentence("failed"),
      data: { readFailed: true, isStillReading: true },
    }),
    recheckInMinutes: 1,
  };

  interface Settled {
    wait: number;
    state: SecurityCaseStepCheckState;
    readFailures: unknown;
  }

  // Each check in a row with these results, made as soon as the one before it said.
  function settleInRow(data: {
    results: Array<StepCheckResult>;
    previous?: ReturnType<typeof previousCheck> | null;
    intervalInMinutes?: number;
  }): Array<Settled> {
    let previous: ReturnType<typeof previousCheck> | null =
      data.previous || null;
    let now: Date = at(100);
    const settledInRow: Array<Settled> = [];

    for (const result of data.results) {
      const settled: ReturnType<typeof settleStepCheck> = settleStepCheck({
        previous,
        result,
        now,
        intervalInMinutes: data.intervalInMinutes ?? 5,
      });

      settledInRow.push({
        wait: (settled.nextCheckAt.getTime() - now.getTime()) / MINUTE,
        state: settled.state,
        readFailures: settled.evidence.data["readFailures"],
      });
      previous = previousCheck({
        stepKey: KEY,
        state: settled.state,
        evidence: settled.evidence,
        stateSince: settled.stateSince,
        checkedAt: now,
      });
      now = settled.nextCheckAt;
    }

    return settledInRow;
  }

  function waits(data: Parameters<typeof settleInRow>[0]): Array<number> {
    return settleInRow(data).map((settled: Settled): number => {
      return settled.wait;
    });
  }

  test("twice as long each time in a row: 2, 4, 8, 16 and 32 minutes, then an hour at most", () => {
    expect(waits({ results: Array(9).fill(FAILED) })).toEqual([
      2, 4, 8, 16, 32, 60, 60, 60, 60,
    ]);
    expect(
      settleInRow({ results: Array(9).fill(FAILED) }).map(
        (settled: Settled): unknown => {
          return settled.readFailures;
        },
      ),
    ).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9]);
  });

  test("a check that reads again is back at its kind's cadence, keeps no count, and the next failure waits two minutes again", () => {
    const settled: Array<Settled> = settleInRow({
      results: [FAILED, FAILED, FAILED, FAILED, HELD, FAILED, FAILED],
    });

    expect(
      settled.map((each: Settled): number => {
        return each.wait;
      }),
    ).toEqual([2, 4, 8, 16, 5, 2, 4]);
    expect(settled[4]).toEqual({
      wait: 5,
      state: HELD.state,
      readFailures: undefined,
    });
  });

  test("a check that broke starts from its own five minutes", () => {
    expect(
      waits({
        results: Array(5).fill({ ...FAILED, recheckInMinutes: 5 }),
      }),
    ).toEqual([5, 10, 20, 40, 60]);
  });

  test("a check that asks for no wait of its own starts from its kind's cadence", () => {
    expect(
      waits({
        results: Array(3).fill({ ...FAILED, recheckInMinutes: undefined }),
        intervalInMinutes: 15,
      }),
    ).toEqual([15, 30, 60]);
  });

  test("an address's requests still being counted, and counted further each check: a minute each time, however long the count takes", () => {
    const settled: Array<Settled> = settleInRow({
      results: Array(6).fill(STILL_READING),
    });

    expect(
      settled.map((each: Settled): number => {
        return each.wait;
      }),
    ).toEqual([1, 1, 1, 1, 1, 1]);
    for (const each of settled) {
      expect(each.state).toBe(SecurityCaseStepCheckState.CannotTell);
      expect(each.readFailures).toBeUndefined();
    }
  });

  test("a count that goes on starts the failures again: the next failure waits two minutes", () => {
    expect(
      waits({
        results: [FAILED, FAILED, FAILED, STILL_READING, FAILED, FAILED],
      }),
    ).toEqual([2, 4, 8, 1, 2, 4]);
  });

  test("what an address step says of each read that could not finish", () => {
    const counting: StepCheckResult = readFailed(
      new AddressRequestsStillReading({ uncounted: 40, kept: 4 }),
    );
    const stuck: StepCheckResult = readFailed(
      new AddressRequestsStillReading({ uncounted: 40, kept: 0 }),
    );

    // Counted further: a minute, and no failure.
    expect(counting.evidence.data).toEqual({
      readFailed: true,
      isStillReading: true,
    });
    expect(counting.recheckInMinutes).toBe(STILL_READING_RECHECK_MINUTES);
    // Nothing it could keep - the cache would not keep it - is a read that failed.
    for (const failed of [
      stuck,
      readFailed(new Error("Timeout exceeded: elapsed 30.0 seconds")),
      readFailed(),
    ]) {
      expect(failed.state).toBe(SecurityCaseStepCheckState.CannotTell);
      expect(failed.evidence.data).toEqual({ readFailed: true });
      expect(failed.recheckInMinutes).toBe(READ_FAILED_RECHECK_MINUTES);
    }
  });

  test("a step that stopped holding stays so through every read that could not finish, its wait growing only while they fail", () => {
    const settled: Array<Settled> = settleInRow({
      results: [FAILED, FAILED, FAILED, STILL_READING, FAILED],
      previous: previousCheck({
        stepKey: KEY,
        state: REGRESSED.state,
        evidence: REGRESSED.evidence,
        stateSince: at(76),
        checkedAt: at(95),
      }),
    });

    expect(settled).toEqual([
      { wait: 2, state: REGRESSED.state, readFailures: 1 },
      { wait: 4, state: REGRESSED.state, readFailures: 2 },
      { wait: 8, state: REGRESSED.state, readFailures: 3 },
      // What it said is kept as it was, without the failures it no longer has.
      { wait: 1, state: REGRESSED.state, readFailures: undefined },
      { wait: 2, state: REGRESSED.state, readFailures: 1 },
    ]);
  });

  test("how many reads in a row failed is kept in the step's evidence, and nothing else is changed", () => {
    const settled: ReturnType<typeof settleStepCheck> = settleStepCheck({
      previous: previousCheck({
        stepKey: KEY,
        state: SecurityCaseStepCheckState.CannotTell,
        evidence: evidenceOf({
          sentence: sentence("failed"),
          data: { readFailed: true, readFailures: 3 },
        }),
        stateSince: at(60),
      }),
      result: FAILED,
      now: at(100),
      intervalInMinutes: 5,
    });

    expect(getReadFailures(null, at(100))).toBe(0);
    expect(settled.evidence).toEqual({
      ...FAILED.evidence,
      data: { readFailed: true, readFailures: 4 },
    });
    expect(settled.stateSince).toEqual(at(60));
    expect(settled.nextCheckAt).toEqual(at(116));
    expect(
      getReadFailedRecheckInMinutes({ failures: 40, firstRecheckInMinutes: 2 }),
    ).toBe(STEP_CHECK_MAX_INTERVAL_IN_MINUTES);
  });

  /*
   * A step nobody checked for longer than twice the longest wait - its case
   * was closed, and reopened; the workers were down - was not failing in a
   * row: its next failure waits two minutes again.
   */
  test("failures from a check made too long ago are not in a row: the count starts again", () => {
    const failing: (checkedAt: Date) => ReturnType<typeof previousCheck> = (
      checkedAt: Date,
    ): ReturnType<typeof previousCheck> => {
      return previousCheck({
        stepKey: KEY,
        state: SecurityCaseStepCheckState.CannotTell,
        evidence: evidenceOf({
          sentence: sentence("failed"),
          data: { readFailed: true, readFailures: 6 },
        }),
        stateSince: at(0),
        checkedAt,
      });
    };
    const settledAfter: (
      checkedAt: Date,
    ) => ReturnType<typeof settleStepCheck> = (
      checkedAt: Date,
    ): ReturnType<typeof settleStepCheck> => {
      return settleStepCheck({
        previous: failing(checkedAt),
        result: FAILED,
        now: at(500),
        intervalInMinutes: 5,
      });
    };

    // Checked an hour before, at the longest wait: still in a row.
    expect(settledAfter(at(440)).evidence.data["readFailures"]).toBe(7);
    expect(settledAfter(at(440)).nextCheckAt).toEqual(at(560));
    // Exactly the lapse: still in a row.
    expect(
      getReadFailures(failing(at(500 - READ_FAILURES_LAPSE_MINUTES)), at(500)),
    ).toBe(6);
    // Longer: a fresh start.
    expect(settledAfter(at(300)).evidence.data["readFailures"]).toBe(1);
    expect(settledAfter(at(300)).nextCheckAt).toEqual(at(502));
  });

  test("a count kept in any other shape is no count", () => {
    for (const readFailures of ["3", -1, 2.5, 0, null, true]) {
      expect(
        getReadFailures(
          previousCheck({
            stepKey: KEY,
            state: SecurityCaseStepCheckState.CannotTell,
            evidence: evidenceOf({
              sentence: sentence("failed"),
              data: { readFailed: true, readFailures },
            }),
            stateSince: at(90),
          }),
          at(100),
        ),
      ).toBe(0);
    }
  });
});

describe("when a step is read again", () => {
  test("at its kind's cadence while in flux, less often once it has held, never later than an hour", () => {
    const next: (
      state: SecurityCaseStepCheckState,
      heldMinutes: number,
    ) => number = (
      state: SecurityCaseStepCheckState,
      heldMinutes: number,
    ): number => {
      return (
        (getNextCheckAt({
          state,
          stateSince: at(0),
          now: at(heldMinutes),
          intervalInMinutes: 15,
        }).getTime() -
          at(heldMinutes).getTime()) /
        MINUTE
      );
    };

    expect(next(SecurityCaseStepCheckState.NotDone, 600)).toBe(15);
    expect(next(SecurityCaseStepCheckState.Verified, 30)).toBe(15);
    expect(next(SecurityCaseStepCheckState.Verified, 90)).toBe(45);
    expect(next(SecurityCaseStepCheckState.Verified, 25 * 60)).toBe(
      STEP_CHECK_MAX_INTERVAL_IN_MINUTES,
    );
    expect(next(SecurityCaseStepCheckState.NotNeeded, 90)).toBe(45);
  });

  test("a case is read at its soonest step, never in the past, and after half an hour with nothing due", () => {
    expect(
      getCaseNextStepCheckAt({ nextCheckAts: [at(30), at(25)], now: at(20) }),
    ).toEqual(at(25));
    expect(
      getCaseNextStepCheckAt({ nextCheckAts: [at(10)], now: at(20) }),
    ).toEqual(at(21));
    expect(getCaseNextStepCheckAt({ nextCheckAts: [], now: at(20) })).toEqual(
      at(50),
    );
  });

  test("an address's requests are read from an hour before the first detection, at most three days back", () => {
    expect(
      getAddressWindow({ securityCase: stepCheckCase(), now: at(30) }),
    ).toEqual({ start: at(-60), end: at(30) });
    expect(
      getAddressWindow({
        securityCase: stepCheckCase(),
        now: at(10 * 24 * 60),
      }).start,
    ).toEqual(at(7 * 24 * 60));
  });
});

describe("which check reads a step", () => {
  test.each([
    [`contain:block-ip:${ADDRESS}`, "contain:block-ip"],
    ["confirm:requests", "confirm:requests"],
    ["confirm:false-positive:rule-id", "confirm:false-positive"],
    ["contain:user:alice@acme.com", "contain:user"],
    ["contain:host:web-01", "contain:host"],
    ["contain:incident", "contain:incident"],
    // The Fix steps OneUptime can read back (#10347).
    ["fix:public-app", "fix:public-app"],
    ["fix:credentials", "fix:credentials"],
    ["fix:brute-force", "fix:brute-force"],
    // The account changes an attack made, read back too (#10603).
    ["fix:account-changes", "fix:account-changes"],
  ])("%s is checked by the %s check", (key: string, kind: string) => {
    expect(getStepCheck(key)?.kind).toBe(kind);
  });

  test.each([
    "confirm:take",
    "contain:mark-contained",
    "fix:persistence",
    "close",
  ])(
    "%s is the case's own to say, or a person's: no check reads it",
    (key: string) => {
      expect(getStepCheck(key)).toBeNull();
    },
  );
});

describe("the app's requests from an address, as ClickHouse is asked for them", () => {
  const input: Parameters<typeof buildSpanRequestsStatement>[0] = {
    projectId: PROJECT_ID,
    address: "203.0.113.7",
    start: at(-60),
    end: at(30),
    since: at(20),
    recentSince: at(0),
  };

  test("the server spans whose client's address is the address, the address a parameter, never SQL", () => {
    const statement: Statement = buildSpanRequestsStatement(input);

    expect(statement.query).not.toContain("203.0.113.7");
    expect(readStatementValues(statement)).toContainEqual([
      input.address,
      `::ffff:${input.address}`,
    ]);
    expect(readStatementValues(statement)).toContain("client.address");
    expect(readStatementValues(statement)).toContain("http.client_ip");
    // A read that runs out of time fails, so it is never read as "no requests".
    expect(statement.query).toContain("timeout_overflow_mode = 'throw'");
  });

  test("an address written to break out of its quotes stays a value", () => {
    for (const statement of [
      buildSpanRequestsStatement({ ...input, address: "1.1.1.1' OR 1=1 --" }),
      buildLogRequestsStatement({ ...input, address: "1.1.1.1' OR 1=1 --" }),
    ]) {
      expect(statement.query).not.toContain("OR 1=1");
    }
  });

  test("the access log lines that start with the address or name it under a client field", () => {
    const statement: Statement = buildLogRequestsStatement(input);

    expect(statement.query).not.toContain("203.0.113.7");
    expect(readStatementValues(statement)).toContain(`${input.address} `);
    expect(getLogJsonClientNeedles("203.0.113.7")).toContain(
      '"remote_addr":"203.0.113.7"',
    );
    expect(getLogJsonClientNeedles("203.0.113.7")).toContain(
      '"client_ip": "203.0.113.7"',
    );
  });

  /*
   * Telemetry keeps a client's address as the app wrote it (#10744): an
   * IPv6 client is found whether its spans and lines write it compressed,
   * in full or in capitals, and an IPv4 one also as a dual-stack server
   * maps it - whichever spelling the case holds.
   */
  test("an address is looked for in every spelling a source writes it in", () => {
    const ipv6: Array<string> = [
      "2001:db8::7",
      "2001:db8:0:0:0:0:0:7",
      "2001:DB8::7",
      "2001:DB8:0:0:0:0:0:7",
    ];

    for (const written of ["2001:db8::7", "2001:0DB8:0:0:0:0:0:7"]) {
      expect(getAddressRequestSpellings(written)).toEqual(ipv6);

      const spans: Statement = buildSpanRequestsStatement({
        ...input,
        address: written,
      });
      const logs: Statement = buildLogRequestsStatement({
        ...input,
        address: written,
      });

      expect(readStatementValues(spans)).toContainEqual(ipv6);
      expect(readStatementValues(logs)).toContainEqual(ipv6);
      // And the identity provider's sign-ins from it.
      expect(
        readStatementValues(
          buildSignedInUsersStatement({
            projectId: input.projectId,
            address: written,
            start: input.start,
            end: input.end,
          }),
        ),
      ).toContainEqual(ipv6);

      for (const spelling of ipv6) {
        expect(readStatementValues(logs)).toContain(`${spelling} `);
        expect(readStatementValues(logs)).toContainEqual(
          getLogJsonClientNeedles(spelling),
        );
      }
    }

    expect(getAddressRequestSpellings("::ffff:203.0.113.7")).toEqual([
      "203.0.113.7",
      "::ffff:203.0.113.7",
    ]);
    // A value that is not one address is looked for as given.
    expect(getAddressRequestSpellings("1.1.1.1' OR 1=1 --")).toEqual([
      "1.1.1.1' OR 1=1 --",
    ]);
  });

  test("a row read back: ClickHouse's epoch for no rows is no moment, and a count is whole", () => {
    expect(readSourceRow(undefined)).toEqual(EMPTY_SOURCE_READING);
    expect(
      readSourceRow({
        total: "3",
        firstSeen: "1970-01-01 00:00:00.000000000",
        lastSeen: "2026-11-17 19:20:00.000000000",
        afterSince: 1,
        rejected: 2,
        through: 1,
        unknown: 0,
        throughAfterSince: 1,
        recent: 1,
        throughTraceIds: ["t1", "", 7],
      }),
    ).toMatchObject({
      total: 3,
      firstSeenAt: null,
      lastSeenAt: at(20),
      throughTraceIds: ["t1"],
    });
  });

  test("traces and logs of the same requests are counted once: the larger of each, not their sum", () => {
    const spans: AddressRequestsSourceReading = {
      ...EMPTY_SOURCE_READING,
      total: 10,
      rejected: 10,
      lastSeenAt: at(20),
      throughTraceIds: [],
    };
    const logs: AddressRequestsSourceReading = {
      ...EMPTY_SOURCE_READING,
      total: 12,
      rejected: 11,
      through: 1,
      lastSeenAt: at(22),
      throughTraceIds: ["t1"],
    };

    expect(mergeSourceReadings(spans, logs)).toMatchObject({
      total: 12,
      rejected: 11,
      through: 1,
      lastSeenAt: at(22),
      throughTraceIds: ["t1"],
    });
  });
});

describe("what OneUptime can see of an app's requests by address", () => {
  test.each([
    [
      { serverSpans: 0, withAddress: 0, topAddresses: [], logs: 0 },
      AddressCoverage.NoTelemetry,
    ],
    [
      { serverSpans: 0, withAddress: 0, topAddresses: [], logs: 40 },
      AddressCoverage.Sees,
    ],
    [
      { serverSpans: 50, withAddress: 0, topAddresses: [], logs: 0 },
      AddressCoverage.NoClientAddress,
    ],
    [
      {
        serverSpans: 50,
        withAddress: 50,
        topAddresses: ["104.16.1.1", "172.64.2.2"],
        logs: 0,
      },
      AddressCoverage.ProxyAddresses,
    ],
    [
      {
        serverSpans: 50,
        withAddress: 50,
        topAddresses: ["10.0.1.12", "10.0.2.40"],
        logs: 0,
      },
      AddressCoverage.LoadBalancerAddresses,
    ],
    [
      {
        serverSpans: 50,
        withAddress: 50,
        topAddresses: ["104.16.1.1", "35.196.249.14"],
        logs: 0,
      },
      AddressCoverage.Sees,
    ],
  ])(
    "%j reads as %s",
    (
      data: Parameters<typeof getAddressCoverage>[0],
      coverage: AddressCoverage,
    ) => {
      expect(getAddressCoverage(data)).toBe(coverage);
    },
  );

  test("Cloudflare's published ranges, in IPv4 and IPv6, are a proxy's; a private address a load balancer's", () => {
    expect(getProxyKind("104.16.0.1")).toBe(ProxyKind.Cloudflare);
    expect(getProxyKind("2606:4700::6810:84e5")).toBe(ProxyKind.Cloudflare);
    expect(getProxyKind("10.0.0.4")).toBe(ProxyKind.LoadBalancer);
    expect(getProxyKind(ADDRESS)).toBeNull();
    expect(isProxyAddress("172.71.255.255")).toBe(true);
    expect(isProxyAddress("172.72.0.0")).toBe(false);
    expect(isAddressInRange("104.24.0.1", "104.24.0.0/14")).toBe(true);
    expect(isAddressInRange("not an address", "104.24.0.0/14")).toBe(false);
    expect(getProxyOfAddresses(["10.0.0.1", "104.16.0.1"])).toBeNull();
  });
});

// The constants the fixtures are read against (control).
test("the fixtures' case was first detected at DETECTED_AT", () => {
  expect(stepCheckCase().firstDetectedAt).toEqual(DETECTED_AT);
  expect(stepCheckCase().securityCaseId).toEqual(CASE_ID);
});
