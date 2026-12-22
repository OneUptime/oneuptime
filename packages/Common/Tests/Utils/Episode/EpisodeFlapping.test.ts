import {
  DEFAULT_FLAPPING_ALERT_COUNT_THRESHOLD,
  DEFAULT_FLAPPING_COOLDOWN_MINUTES,
  DEFAULT_FLAPPING_WINDOW_MINUTES,
  MAX_FLAPPING_ALERT_COUNT_THRESHOLD,
  MAX_FLAPPING_MINUTES,
  MIN_FLAPPING_ALERT_COUNT_THRESHOLD,
  MIN_FLAPPING_MINUTES,
  evaluateEpisodeFlapping,
  getEffectiveFlappingConfig,
  getEffectiveResolveDelayMinutes,
  isValidFlappingAlertCountThreshold,
  isValidFlappingMinutes,
} from "../../../Utils/Episode/EpisodeFlapping";
import { describe, expect, test } from "@jest/globals";

describe("EpisodeFlapping", () => {
  describe("validation helpers", () => {
    test("accepts whole numbers inside flapping alert count bounds", () => {
      expect(
        isValidFlappingAlertCountThreshold(MIN_FLAPPING_ALERT_COUNT_THRESHOLD),
      ).toBe(true);
      expect(isValidFlappingAlertCountThreshold(5)).toBe(true);
      expect(
        isValidFlappingAlertCountThreshold(MAX_FLAPPING_ALERT_COUNT_THRESHOLD),
      ).toBe(true);
    });

    test("rejects out-of-range, non-integer, and non-numeric alert count thresholds", () => {
      expect(isValidFlappingAlertCountThreshold(1)).toBe(false);
      expect(isValidFlappingAlertCountThreshold(0)).toBe(false);
      expect(isValidFlappingAlertCountThreshold(-3)).toBe(false);
      expect(isValidFlappingAlertCountThreshold(101)).toBe(false);
      expect(isValidFlappingAlertCountThreshold(2.5)).toBe(false);
      expect(isValidFlappingAlertCountThreshold(Number.NaN)).toBe(false);
      expect(isValidFlappingAlertCountThreshold("3")).toBe(false);
      expect(isValidFlappingAlertCountThreshold(undefined)).toBe(false);
    });

    test("accepts whole numbers inside flapping minutes bounds", () => {
      expect(isValidFlappingMinutes(MIN_FLAPPING_MINUTES)).toBe(true);
      expect(isValidFlappingMinutes(15)).toBe(true);
      expect(isValidFlappingMinutes(MAX_FLAPPING_MINUTES)).toBe(true);
    });

    test("rejects invalid flapping minute values", () => {
      expect(isValidFlappingMinutes(0)).toBe(false);
      expect(isValidFlappingMinutes(-5)).toBe(false);
      expect(isValidFlappingMinutes(MAX_FLAPPING_MINUTES + 1)).toBe(false);
      expect(isValidFlappingMinutes(1.5)).toBe(false);
      expect(isValidFlappingMinutes(Infinity)).toBe(false);
      expect(isValidFlappingMinutes("15")).toBe(false);
      expect(isValidFlappingMinutes(null)).toBe(false);
    });
  });

  describe("getEffectiveFlappingConfig", () => {
    test("uses defaults when fields are unset or invalid", () => {
      expect(getEffectiveFlappingConfig({})).toEqual({
        enabled: false,
        alertCountThreshold: DEFAULT_FLAPPING_ALERT_COUNT_THRESHOLD,
        windowMinutes: DEFAULT_FLAPPING_WINDOW_MINUTES,
        cooldownMinutes: DEFAULT_FLAPPING_COOLDOWN_MINUTES,
      });

      expect(
        getEffectiveFlappingConfig({
          enableFlappingDetection: true,
          flappingAlertCountThreshold: 0,
          flappingWindowMinutes: -1,
          flappingCooldownMinutes: 999999,
        }),
      ).toEqual({
        enabled: true,
        alertCountThreshold: DEFAULT_FLAPPING_ALERT_COUNT_THRESHOLD,
        windowMinutes: DEFAULT_FLAPPING_WINDOW_MINUTES,
        cooldownMinutes: DEFAULT_FLAPPING_COOLDOWN_MINUTES,
      });
    });

    test("returns configured valid values", () => {
      expect(
        getEffectiveFlappingConfig({
          enableFlappingDetection: true,
          flappingAlertCountThreshold: 5,
          flappingWindowMinutes: 20,
          flappingCooldownMinutes: 30,
        }),
      ).toEqual({
        enabled: true,
        alertCountThreshold: 5,
        windowMinutes: 20,
        cooldownMinutes: 30,
      });
    });
  });

  describe("evaluateEpisodeFlapping", () => {
    test("returns not flapping when disabled even if count exceeds threshold", () => {
      expect(
        evaluateEpisodeFlapping({
          enabled: false,
          alertCountThreshold: 3,
          windowMinutes: 15,
          recentAlertCountInWindow: 10,
          wasAlreadyFlapping: false,
        }),
      ).toEqual({
        isFlapping: false,
        enteredFlapping: false,
        alertCountThreshold: 3,
        windowMinutes: 15,
      });
    });

    test("does not trigger below threshold", () => {
      expect(
        evaluateEpisodeFlapping({
          enabled: true,
          alertCountThreshold: 3,
          windowMinutes: 15,
          recentAlertCountInWindow: 2,
          wasAlreadyFlapping: false,
        }),
      ).toEqual({
        isFlapping: false,
        enteredFlapping: false,
        alertCountThreshold: 3,
        windowMinutes: 15,
      });
    });

    test("marks enteredFlapping when count reaches threshold for the first time", () => {
      expect(
        evaluateEpisodeFlapping({
          enabled: true,
          alertCountThreshold: 3,
          windowMinutes: 15,
          recentAlertCountInWindow: 3,
          wasAlreadyFlapping: false,
        }),
      ).toEqual({
        isFlapping: true,
        enteredFlapping: true,
        alertCountThreshold: 3,
        windowMinutes: 15,
      });
    });

    test("keeps isFlapping true without re-entering when already flapping", () => {
      expect(
        evaluateEpisodeFlapping({
          enabled: true,
          alertCountThreshold: 3,
          windowMinutes: 15,
          recentAlertCountInWindow: 1,
          wasAlreadyFlapping: true,
        }),
      ).toEqual({
        isFlapping: true,
        enteredFlapping: false,
        alertCountThreshold: 3,
        windowMinutes: 15,
      });
    });
  });

  describe("getEffectiveResolveDelayMinutes", () => {
    test("returns 0 when resolve delay is off and episode is not flapping", () => {
      expect(
        getEffectiveResolveDelayMinutes({
          enableResolveDelay: false,
          resolveDelayMinutes: 10,
          enableFlappingDetection: true,
          flappingCooldownMinutes: 20,
          isFlapping: false,
        }),
      ).toBe(0);
    });

    test("returns base resolve delay when not flapping", () => {
      expect(
        getEffectiveResolveDelayMinutes({
          enableResolveDelay: true,
          resolveDelayMinutes: 5,
          enableFlappingDetection: true,
          flappingCooldownMinutes: 20,
          isFlapping: false,
        }),
      ).toBe(5);
    });

    test("extends resolve delay to flappingCooldownMinutes when flapping", () => {
      expect(
        getEffectiveResolveDelayMinutes({
          enableResolveDelay: true,
          resolveDelayMinutes: 5,
          enableFlappingDetection: true,
          flappingCooldownMinutes: 20,
          isFlapping: true,
        }),
      ).toBe(20);
    });

    test("applies flappingCooldownMinutes even when resolve delay switch is off", () => {
      expect(
        getEffectiveResolveDelayMinutes({
          enableResolveDelay: false,
          resolveDelayMinutes: 0,
          enableFlappingDetection: true,
          flappingCooldownMinutes: 15,
          isFlapping: true,
        }),
      ).toBe(15);
    });

    test("keeps longer resolve delay when base resolveDelayMinutes exceeds flappingCooldownMinutes", () => {
      expect(
        getEffectiveResolveDelayMinutes({
          enableResolveDelay: true,
          resolveDelayMinutes: 30,
          enableFlappingDetection: true,
          flappingCooldownMinutes: 15,
          isFlapping: true,
        }),
      ).toBe(30);
    });

    test("ignores flapping cooldown if flapping detection is disabled on the rule", () => {
      expect(
        getEffectiveResolveDelayMinutes({
          enableResolveDelay: true,
          resolveDelayMinutes: 5,
          enableFlappingDetection: false,
          flappingCooldownMinutes: 20,
          isFlapping: true,
        }),
      ).toBe(5);
    });
  });
});
