import { describe, expect, test } from "@jest/globals";
import { FixProductionVerdict } from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerdict";
import {
  LOG_FIX_THRESHOLDS,
  decideLogBaseline,
  decideLogVerdict,
  describeLogSubject,
} from "../../../../../Server/Utils/AI/CodeFix/LogFixVerdict";
import { LogPatternFixKind } from "../../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";

const DEPLOYED_AT: Date = new Date("2026-11-01T10:00:00.000Z");
const GRACE_MS: number = LOG_FIX_THRESHOLDS.rolloutGraceMinutes * 60 * 1000;
const HOUR_MS: number = 60 * 60 * 1000;

function afterGrace(hours: number): Date {
  return new Date(DEPLOYED_AT.getTime() + GRACE_MS + hours * HOUR_MS);
}

describe("describeLogSubject", () => {
  test("formats subjects for all 5 LogPatternFixKind variants", () => {
    expect(
      describeLogSubject({
        kind: LogPatternFixKind.ErrorPattern,
        pattern: "Connection refused to redis:<num>",
      }),
    ).toBe('error log "Connection refused to redis:<num>"');
    expect(
      describeLogSubject({
        kind: LogPatternFixKind.NoisyPattern,
        pattern: "Healthcheck OK",
      }),
    ).toBe('noisy log "Healthcheck OK"');
    expect(
      describeLogSubject({
        kind: LogPatternFixKind.ErrorLogSpike,
        serviceName: "payments",
      }),
    ).toBe('error logs from "payments"');
    expect(
      describeLogSubject({
        kind: LogPatternFixKind.NoTraceContext,
        serviceName: "worker",
      }),
    ).toBe('logs from "worker"');
    expect(
      describeLogSubject({
        kind: LogPatternFixKind.SilentFailures,
        operationName: "POST /checkout",
      }),
    ).toBe('failed requests of "POST /checkout"');
  });
});

describe("LogFixVerdict: ErrorPattern & ErrorLogSpike", () => {
  const kind: LogPatternFixKind = LogPatternFixKind.ErrorPattern;
  const subjectLabel: string = 'error log "Timeout reading cache"';

  test("baseline requires at least minExpectedOccurrences", () => {
    expect(
      decideLogBaseline({
        kind,
        baseline: { matchedCount: 4, totalCount: 4 },
        subjectLabel,
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);

    expect(
      decideLogBaseline({
        kind,
        baseline: { matchedCount: 5, totalCount: 5 },
        subjectLabel,
      }),
    ).toBeNull();
  });

  test("stays Watching before minWatchHours", () => {
    const verdict: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(12),
      baseline: { matchedCount: 1680, totalCount: 1680 }, // 10/hr
      sinceDeploy: null,
      deployLabel: "version 1.4.0",
      subjectLabel,
    });

    expect(verdict.status).toBe(FixProductionStatus.Watching);
  });

  test("verifies when hourly rate drops by at least 50% (including 0/hr)", () => {
    // Baseline: 1680 in 168h = 10/hr; 24h expected = 240 >= 5
    const zero: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { matchedCount: 1680, totalCount: 1680 },
      sinceDeploy: { matchedCount: 0, totalCount: 0 },
      deployLabel: "version 1.4.0",
      subjectLabel,
    });
    const half: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { matchedCount: 1680, totalCount: 1680 },
      sinceDeploy: { matchedCount: 120, totalCount: 120 }, // 5/hr = 50% drop
      deployLabel: "version 1.4.0",
      subjectLabel,
    });

    expect(zero.status).toBe(FixProductionStatus.Verified);
    expect(zero.summary).toContain("0/hr");
    expect(half.status).toBe(FixProductionStatus.Verified);
  });

  test("regresses when hourly rate equals or exceeds baseline", () => {
    const verdict: FixProductionVerdict = decideLogVerdict({
      kind: LogPatternFixKind.ErrorLogSpike,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { matchedCount: 1680, totalCount: 1680 }, // 10/hr
      sinceDeploy: { matchedCount: 280, totalCount: 280 }, // 11.7/hr
      deployLabel: "version 1.4.0",
      subjectLabel: 'error logs from "checkout"',
    });

    expect(verdict.status).toBe(FixProductionStatus.Regressed);
    expect(verdict.summary).toContain("still occurring");
  });

  test("watches rare baseline until expected floor or settles Unverifiable at maxWatchDays", () => {
    // Baseline: 5 occurrences in 168h -> at 24h expected = 0.71 < 5
    const watching: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { matchedCount: 5, totalCount: 5 },
      sinceDeploy: { matchedCount: 0, totalCount: 0 },
      deployLabel: "version 1.4.0",
      subjectLabel,
    });
    /*
     * At 7d expected = 5.0 -> with 0 occurrences it verifies!
     * Baseline 5 in 336h (custom 14d window) -> at 7d expected = 2.5 < 5 -> Unverifiable
     */
    const unverifiable: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(LOG_FIX_THRESHOLDS.maxWatchDays * 24),
      baseline: { matchedCount: 5, totalCount: 5 },
      baselineHours: 336,
      sinceDeploy: { matchedCount: 0, totalCount: 0 },
      deployLabel: "version 1.4.0",
      subjectLabel,
    });

    expect(watching.status).toBe(FixProductionStatus.Watching);
    expect(unverifiable.status).toBe(FixProductionStatus.Unverifiable);
  });

  test("watches small drop (< 50%) then settles Unverifiable at maxWatchDays", () => {
    // Baseline 10/hr; sinceDeploy 7/hr (30% drop)
    const watching: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(48),
      baseline: { matchedCount: 1680, totalCount: 1680 },
      sinceDeploy: { matchedCount: 336, totalCount: 336 },
      deployLabel: "version 1.4.0",
      subjectLabel,
    });
    const over: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(LOG_FIX_THRESHOLDS.maxWatchDays * 24),
      baseline: { matchedCount: 1680, totalCount: 1680 },
      sinceDeploy: { matchedCount: 1176, totalCount: 1176 },
      deployLabel: "version 1.4.0",
      subjectLabel,
    });

    expect(watching.status).toBe(FixProductionStatus.Watching);
    expect(over.status).toBe(FixProductionStatus.Unverifiable);
  });
});

describe("LogFixVerdict: NoisyPattern", () => {
  const kind: LogPatternFixKind = LogPatternFixKind.NoisyPattern;
  const subjectLabel: string = 'noisy log "GET /healthz 200"';

  test("rejects thin baseline (< minTotalLogs or 0 matched)", () => {
    expect(
      decideLogBaseline({
        kind,
        baseline: { matchedCount: 40, totalCount: 99 },
        subjectLabel,
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);
    expect(
      decideLogBaseline({
        kind,
        baseline: { matchedCount: 0, totalCount: 500 },
        subjectLabel,
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);
    expect(
      decideLogBaseline({
        kind,
        baseline: { matchedCount: 300, totalCount: 1000 },
        subjectLabel,
      }),
    ).toBeNull();
  });

  test("verifies when share drops by >= 50%, regresses if unchanged/higher, unverifiable if low volume at end", () => {
    const verified: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { matchedCount: 400, totalCount: 1000 }, // 40%
      sinceDeploy: { matchedCount: 150, totalCount: 1000 }, // 15% (62.5% drop)
      deployLabel: "version 1.5.0",
      subjectLabel,
    });
    const regressed: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { matchedCount: 400, totalCount: 1000 },
      sinceDeploy: { matchedCount: 450, totalCount: 1000 },
      deployLabel: "version 1.5.0",
      subjectLabel,
    });
    const unverifiable: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(LOG_FIX_THRESHOLDS.maxWatchDays * 24),
      baseline: { matchedCount: 400, totalCount: 1000 },
      sinceDeploy: { matchedCount: 5, totalCount: 50 },
      deployLabel: "version 1.5.0",
      subjectLabel,
    });

    expect(verified.status).toBe(FixProductionStatus.Verified);
    expect(regressed.status).toBe(FixProductionStatus.Regressed);
    expect(unverifiable.status).toBe(FixProductionStatus.Unverifiable);
  });
});

describe("LogFixVerdict: NoTraceContext", () => {
  const kind: LogPatternFixKind = LogPatternFixKind.NoTraceContext;
  const subjectLabel: string = 'logs from "billing"';

  test("verifies when traced log share rises >= 10pp, regresses when flat, unverifiable when small bump at end", () => {
    expect(
      decideLogBaseline({
        kind,
        baseline: { matchedCount: 0, totalCount: 50 },
        subjectLabel,
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);

    const verified: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { matchedCount: 2, totalCount: 1000 }, // 0.2%
      sinceDeploy: { matchedCount: 850, totalCount: 1000 }, // 85%
      deployLabel: "version 2.0.0",
      subjectLabel,
    });
    const regressed: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { matchedCount: 5, totalCount: 1000 }, // 0.5%
      sinceDeploy: { matchedCount: 0, totalCount: 1000 }, // 0%
      deployLabel: "version 2.0.0",
      subjectLabel,
    });
    const smallBump: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(LOG_FIX_THRESHOLDS.maxWatchDays * 24),
      baseline: { matchedCount: 0, totalCount: 1000 },
      sinceDeploy: { matchedCount: 40, totalCount: 1000 }, // 4% < 10%
      deployLabel: "version 2.0.0",
      subjectLabel,
    });

    expect(verified.status).toBe(FixProductionStatus.Verified);
    expect(regressed.status).toBe(FixProductionStatus.Regressed);
    expect(smallBump.status).toBe(FixProductionStatus.Unverifiable);
  });
});

describe("LogFixVerdict: SilentFailures", () => {
  const kind: LogPatternFixKind = LogPatternFixKind.SilentFailures;
  const subjectLabel: string = 'failed requests of "POST /orders"';

  test("verifies when >= 50% of failed requests log, regresses on >= 5 silent failures, unverifiable if none failed", () => {
    expect(
      decideLogBaseline({
        kind,
        baseline: { matchedCount: 0, totalCount: 0 },
        subjectLabel,
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);

    const verified: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { matchedCount: 0, totalCount: 20 },
      sinceDeploy: { matchedCount: 6, totalCount: 8 },
      deployLabel: "version 2.1.0",
      subjectLabel,
    });
    const regressed: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(24),
      baseline: { matchedCount: 0, totalCount: 20 },
      sinceDeploy: { matchedCount: 0, totalCount: 5 },
      deployLabel: "version 2.1.0",
      subjectLabel,
    });
    const watching: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(48),
      baseline: { matchedCount: 0, totalCount: 20 },
      sinceDeploy: { matchedCount: 0, totalCount: 2 },
      deployLabel: "version 2.1.0",
      subjectLabel,
    });
    const unverifiable: FixProductionVerdict = decideLogVerdict({
      kind,
      deployedAt: DEPLOYED_AT,
      now: afterGrace(LOG_FIX_THRESHOLDS.maxWatchDays * 24),
      baseline: { matchedCount: 0, totalCount: 20 },
      sinceDeploy: { matchedCount: 0, totalCount: 0 },
      deployLabel: "version 2.1.0",
      subjectLabel,
    });

    expect(verified.status).toBe(FixProductionStatus.Verified);
    expect(regressed.status).toBe(FixProductionStatus.Regressed);
    expect(watching.status).toBe(FixProductionStatus.Watching);
    expect(unverifiable.status).toBe(FixProductionStatus.Unverifiable);
  });
});
