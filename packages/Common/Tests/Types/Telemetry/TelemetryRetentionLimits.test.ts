import { describe, expect, test } from "@jest/globals";
import LogSeverity from "../../../Types/Log/LogSeverity";
import { SpanStatus } from "../../../Models/AnalyticsModels/Span";
import TelemetryRetentionConfig, {
  HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS,
  resolveTelemetryRetentionInDays,
} from "../../../Types/Telemetry/TelemetryRetentionConfig";
import {
  TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS,
  TELEMETRY_RETENTION_MIN_DAYS,
  TelemetryRetentionLimitSource,
  clampTelemetryRetentionConfig,
  clampTelemetryRetentionDays,
  getTelemetryRetentionConfigAgainstMaxProblem,
  getTelemetryRetentionDaysAgainstMaxProblem,
  getTelemetryRetentionDefaultProblem,
  getTelemetryRetentionLimitProblem,
  normalizeTelemetryRetentionLimitValue,
  readProjectTelemetryRetentionLimitsAnswer,
  readTelemetryRetentionLimitDays,
  readTelemetryRetentionServerLimits,
  resolveEffectiveTelemetryRetentionMaximum,
  resolveNewProjectTelemetryRetentionDefault,
} from "../../../Types/Telemetry/TelemetryRetentionLimits";

describe("TelemetryRetentionLimits - readers and resolution", () => {
  test("readTelemetryRetentionLimitDays handles empty, integers, strings, zero, and garbage leniently", () => {
    expect(readTelemetryRetentionLimitDays(null)).toBeNull();
    expect(readTelemetryRetentionLimitDays(undefined)).toBeNull();
    expect(readTelemetryRetentionLimitDays("")).toBeNull();
    expect(readTelemetryRetentionLimitDays(30)).toBe(30);
    expect(readTelemetryRetentionLimitDays(" 45 ")).toBe(45);
    expect(readTelemetryRetentionLimitDays(0)).toBeNull();
    expect(readTelemetryRetentionLimitDays(0, { allowZero: true })).toBe(0);
    expect(readTelemetryRetentionLimitDays(-5, { allowZero: true })).toBeNull();
    expect(readTelemetryRetentionLimitDays(7.5)).toBeNull();
    expect(readTelemetryRetentionLimitDays("abc")).toBeNull();
  });

  test("readTelemetryRetentionServerLimits parses GlobalConfig columns", () => {
    expect(
      readTelemetryRetentionServerLimits({
        maxTelemetryRetentionInDays: 90,
        defaultTelemetryRetentionInDays: "30",
      }),
    ).toEqual({
      maxInDays: 90,
      defaultInDays: 30,
    });
    expect(
      readTelemetryRetentionServerLimits({
        maxTelemetryRetentionInDays: 0,
        defaultTelemetryRetentionInDays: -1,
      }),
    ).toEqual({
      maxInDays: null,
      defaultInDays: null,
    });
  });

  test("resolveEffectiveTelemetryRetentionMaximum prefers project override, with 0 lifting server max", () => {
    expect(
      resolveEffectiveTelemetryRetentionMaximum({
        serverMaxInDays: null,
        projectMaxOverrideInDays: null,
      }),
    ).toEqual({ maxInDays: null, source: null });

    expect(
      resolveEffectiveTelemetryRetentionMaximum({
        serverMaxInDays: 30,
        projectMaxOverrideInDays: null,
      }),
    ).toEqual({
      maxInDays: 30,
      source: TelemetryRetentionLimitSource.Instance,
    });

    // Per-project exception higher than server max wins.
    expect(
      resolveEffectiveTelemetryRetentionMaximum({
        serverMaxInDays: 30,
        projectMaxOverrideInDays: 90,
      }),
    ).toEqual({
      maxInDays: 90,
      source: TelemetryRetentionLimitSource.Project,
    });

    // Per-project 0 lifts the server max entirely.
    expect(
      resolveEffectiveTelemetryRetentionMaximum({
        serverMaxInDays: 30,
        projectMaxOverrideInDays: 0,
      }),
    ).toEqual({
      maxInDays: null,
      source: TelemetryRetentionLimitSource.Project,
    });

    // Per-project max even when server has no global max.
    expect(
      resolveEffectiveTelemetryRetentionMaximum({
        serverMaxInDays: null,
        projectMaxOverrideInDays: 14,
      }),
    ).toEqual({
      maxInDays: 14,
      source: TelemetryRetentionLimitSource.Project,
    });
  });

  test("resolveNewProjectTelemetryRetentionDefault clamps default to server maximum", () => {
    expect(resolveNewProjectTelemetryRetentionDefault({})).toBe(
      HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS,
    );
    expect(
      resolveNewProjectTelemetryRetentionDefault({
        serverDefaultInDays: 30,
        serverMaxInDays: null,
      }),
    ).toBe(30);
    expect(
      resolveNewProjectTelemetryRetentionDefault({
        serverDefaultInDays: null,
        serverMaxInDays: 7,
      }),
    ).toBe(7);
    expect(
      resolveNewProjectTelemetryRetentionDefault({
        serverDefaultInDays: 60,
        serverMaxInDays: 30,
      }),
    ).toBe(30);
  });
});

describe("TelemetryRetentionLimits - clamping", () => {
  test("clampTelemetryRetentionDays holds values to positive max", () => {
    expect(clampTelemetryRetentionDays(90, 30)).toBe(30);
    expect(clampTelemetryRetentionDays(15, 30)).toBe(15);
    expect(clampTelemetryRetentionDays(90, null)).toBe(90);
    expect(clampTelemetryRetentionDays(90, undefined)).toBe(90);
  });

  test("clampTelemetryRetentionConfig clamps every telemetry pillar while leaving sessionReplay untouched", () => {
    const config: TelemetryRetentionConfig = {
      logs: {
        default: 60,
        bySeverity: {
          [LogSeverity.Error]: 180,
          [LogSeverity.Debug]: 7,
        },
      },
      traces: {
        default: 45,
        byStatus: {
          [SpanStatus.Error]: 90,
          [SpanStatus.Ok]: 10,
        },
      },
      metrics: { default: 120 },
      profiles: { default: 35 },
      securityEvents: { default: 365 },
      sessionReplay: { default: 90 },
    };

    const clamped: TelemetryRetentionConfig | null =
      clampTelemetryRetentionConfig(config, 30);

    expect(clamped).toEqual({
      logs: {
        default: 30,
        bySeverity: {
          [LogSeverity.Error]: 30,
          [LogSeverity.Debug]: 7,
        },
      },
      traces: {
        default: 30,
        byStatus: {
          [SpanStatus.Error]: 30,
          [SpanStatus.Ok]: 10,
        },
      },
      metrics: { default: 30 },
      profiles: { default: 30 },
      securityEvents: { default: 30 },
      sessionReplay: { default: 90 },
    });

    // Original object is not mutated.
    expect(config.logs?.default).toBe(60);
    expect(config.securityEvents?.default).toBe(365);
  });

  test("resolveTelemetryRetentionInDays enforces optional maxRetentionInDays", () => {
    expect(
      resolveTelemetryRetentionInDays({
        pillar: "logs",
        bucketKey: LogSeverity.Error,
        serviceConfig: { logs: { bySeverity: { [LogSeverity.Error]: 180 } } },
        projectRetentionInDays: 90,
        maxRetentionInDays: 30,
      }),
    ).toBe(30);

    expect(
      resolveTelemetryRetentionInDays({
        pillar: "logs",
        bucketKey: LogSeverity.Debug,
        serviceConfig: { logs: { bySeverity: { [LogSeverity.Debug]: 5 } } },
        projectRetentionInDays: 90,
        maxRetentionInDays: 30,
      }),
    ).toBe(5);
  });
});

describe("TelemetryRetentionLimits - strict write validators", () => {
  test("getTelemetryRetentionLimitProblem enforces bounds and allowZero", () => {
    expect(
      getTelemetryRetentionLimitProblem({
        value: null,
        allowZero: false,
        label: "Maximum Telemetry Retention (Days)",
      }),
    ).toBeNull();
    expect(
      getTelemetryRetentionLimitProblem({
        value: 30,
        allowZero: false,
        label: "Maximum Telemetry Retention (Days)",
      }),
    ).toBeNull();
    expect(
      getTelemetryRetentionLimitProblem({
        value: 0,
        allowZero: false,
        label: "Maximum Telemetry Retention (Days)",
      }),
    ).toContain(`${TELEMETRY_RETENTION_MIN_DAYS}\u00A0day`);
    expect(
      getTelemetryRetentionLimitProblem({
        value: 0,
        allowZero: true,
        label: "Maximum Telemetry Retention (Days)",
      }),
    ).toBeNull();
    expect(
      getTelemetryRetentionLimitProblem({
        value: -1,
        allowZero: true,
        label: "Maximum Telemetry Retention (Days)",
      }),
    ).toContain("0 or more days");
    expect(
      getTelemetryRetentionLimitProblem({
        value: 3.5,
        allowZero: false,
        label: "Maximum Telemetry Retention (Days)",
      }),
    ).toContain("whole number");
    expect(
      getTelemetryRetentionLimitProblem({
        value: TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS + 1,
        allowZero: false,
        label: "Maximum Telemetry Retention (Days)",
      }),
    ).toContain("3,650");

    expect(normalizeTelemetryRetentionLimitValue("")).toBeNull();
    expect(normalizeTelemetryRetentionLimitValue(" 45 ")).toBe(45);
  });

  test("getTelemetryRetentionDefaultProblem refuses default above max", () => {
    expect(
      getTelemetryRetentionDefaultProblem({ value: 30, maxInDays: 30 }),
    ).toBeNull();
    expect(
      getTelemetryRetentionDefaultProblem({ value: 31, maxInDays: 30 }),
    ).toContain("cannot be longer than Maximum Telemetry Retention");
  });

  test("getTelemetryRetentionDaysAgainstMaxProblem names server vs project source", () => {
    expect(
      getTelemetryRetentionDaysAgainstMaxProblem({
        days: 60,
        effectiveMaxInDays: 30,
        maxSource: TelemetryRetentionLimitSource.Instance,
        label: "Default Telemetry Retention (Days)",
      }),
    ).toContain("this server's maximum telemetry retention");

    expect(
      getTelemetryRetentionDaysAgainstMaxProblem({
        days: 60,
        effectiveMaxInDays: 30,
        maxSource: TelemetryRetentionLimitSource.Project,
        label: "Default Telemetry Retention (Days)",
      }),
    ).toContain("this project's maximum telemetry retention");
  });

  test("getTelemetryRetentionConfigAgainstMaxProblem catches any over-limit bucket while allowing sessionReplay", () => {
    expect(
      getTelemetryRetentionConfigAgainstMaxProblem({
        config: {
          logs: { bySeverity: { [LogSeverity.Error]: 45 } },
        },
        effectiveMaxInDays: 30,
        maxSource: TelemetryRetentionLimitSource.Instance,
      }),
    ).toContain("Logs (Error) retention");

    expect(
      getTelemetryRetentionConfigAgainstMaxProblem({
        config: {
          traces: { byStatus: { [SpanStatus.Error]: 45 } },
        },
        effectiveMaxInDays: 30,
        maxSource: TelemetryRetentionLimitSource.Instance,
      }),
    ).toContain("Traces");

    expect(
      getTelemetryRetentionConfigAgainstMaxProblem({
        config: {
          securityEvents: { default: 90 },
        },
        effectiveMaxInDays: 30,
        maxSource: TelemetryRetentionLimitSource.Instance,
      }),
    ).toContain("Security events retention");

    // Session replay has its own fixed allowed set and is exempt.
    expect(
      getTelemetryRetentionConfigAgainstMaxProblem({
        config: {
          sessionReplay: { default: 90 },
          logs: { default: 30 },
        },
        effectiveMaxInDays: 30,
        maxSource: TelemetryRetentionLimitSource.Instance,
      }),
    ).toBeNull();
  });

  test("readProjectTelemetryRetentionLimitsAnswer parses API payload leniently", () => {
    expect(readProjectTelemetryRetentionLimitsAnswer(null)).toBeNull();
    expect(readProjectTelemetryRetentionLimitsAnswer([])).toBeNull();
    expect(
      readProjectTelemetryRetentionLimitsAnswer({
        effectiveMaxInDays: 30,
        source: "instance",
        serverMaxInDays: 30,
        projectMaxOverrideInDays: null,
      }),
    ).toEqual({
      effectiveMaxInDays: 30,
      source: TelemetryRetentionLimitSource.Instance,
      serverMaxInDays: 30,
      projectMaxOverrideInDays: null,
    });
    expect(
      readProjectTelemetryRetentionLimitsAnswer({
        effectiveMaxInDays: null,
        source: "project",
        serverMaxInDays: 30,
        projectMaxOverrideInDays: 0,
      }),
    ).toEqual({
      effectiveMaxInDays: null,
      source: TelemetryRetentionLimitSource.Project,
      serverMaxInDays: 30,
      projectMaxOverrideInDays: 0,
    });
  });
});
