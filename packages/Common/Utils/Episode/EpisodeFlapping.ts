/*
 * FLAPPING DETECTION AND COOLDOWN FOR ALERT EPISODES (issue #13248).
 *
 * When a monitor or upstream source repeatedly fires and resolves alerts in
 * quick succession, grouping alone puts them in one episode, but auto-resolve
 * and reopens can still page responders repeatedly. Turning on flapping
 * detection on an AlertGroupingRule lets OneUptime:
 *
 *   1. Mark an episode as flapping once `flappingAlertCountThreshold` alerts
 *      arrive in `flappingWindowMinutes`.
 *   2. Hold the episode open for `flappingCooldownMinutes` after its last
 *      alert resolves before auto-resolving, so a brief recovery does not
 *      close the episode only for the next flap to reopen it.
 *   3. Suppress extra reopen notifications while the episode is flapping.
 *
 * Shared by AlertGroupingEngineService, AlertGroupingRuleService,
 * EpisodeAutoResolve, and the Dashboard grouping rule form so API validation,
 * engine behavior, and UI defaults stay in lockstep.
 */

export const MIN_FLAPPING_ALERT_COUNT_THRESHOLD: number = 2;
export const MAX_FLAPPING_ALERT_COUNT_THRESHOLD: number = 100;
export const DEFAULT_FLAPPING_ALERT_COUNT_THRESHOLD: number = 3;

export const MIN_FLAPPING_MINUTES: number = 1;
// 7 days, matching the upper bound used by grouping rule time windows.
export const MAX_FLAPPING_MINUTES: number = 10080;
export const DEFAULT_FLAPPING_WINDOW_MINUTES: number = 15;
export const DEFAULT_FLAPPING_COOLDOWN_MINUTES: number = 15;

export interface EffectiveFlappingConfig {
  enabled: boolean;
  alertCountThreshold: number;
  windowMinutes: number;
  cooldownMinutes: number;
}

export interface EvaluateEpisodeFlappingInput {
  enabled: unknown;
  alertCountThreshold: unknown;
  windowMinutes: unknown;
  recentAlertCountInWindow: number;
  wasAlreadyFlapping: boolean;
}

export interface EvaluateEpisodeFlappingResult {
  isFlapping: boolean;
  enteredFlapping: boolean;
  alertCountThreshold: number;
  windowMinutes: number;
}

export interface EffectiveResolveDelayInput {
  enableResolveDelay?: boolean | undefined;
  resolveDelayMinutes?: number | undefined;
  enableFlappingDetection?: boolean | undefined;
  flappingCooldownMinutes?: number | undefined;
  isFlapping?: boolean | undefined;
}

export const isValidFlappingAlertCountThreshold: (value: unknown) => boolean = (
  value: unknown,
): boolean => {
  return (
    typeof value === "number" &&
    Number.isInteger(value) &&
    value >= MIN_FLAPPING_ALERT_COUNT_THRESHOLD &&
    value <= MAX_FLAPPING_ALERT_COUNT_THRESHOLD
  );
};

export const isValidFlappingMinutes: (value: unknown) => boolean = (
  value: unknown,
): boolean => {
  return (
    typeof value === "number" &&
    Number.isInteger(value) &&
    value >= MIN_FLAPPING_MINUTES &&
    value <= MAX_FLAPPING_MINUTES
  );
};

export const getEffectiveFlappingConfig: (data: {
  enableFlappingDetection?: unknown;
  flappingAlertCountThreshold?: unknown;
  flappingWindowMinutes?: unknown;
  flappingCooldownMinutes?: unknown;
}) => EffectiveFlappingConfig = (data: {
  enableFlappingDetection?: unknown;
  flappingAlertCountThreshold?: unknown;
  flappingWindowMinutes?: unknown;
  flappingCooldownMinutes?: unknown;
}): EffectiveFlappingConfig => {
  const enabled: boolean = data.enableFlappingDetection === true;

  const alertCountThreshold: number = isValidFlappingAlertCountThreshold(
    data.flappingAlertCountThreshold,
  )
    ? (data.flappingAlertCountThreshold as number)
    : DEFAULT_FLAPPING_ALERT_COUNT_THRESHOLD;

  const windowMinutes: number = isValidFlappingMinutes(
    data.flappingWindowMinutes,
  )
    ? (data.flappingWindowMinutes as number)
    : DEFAULT_FLAPPING_WINDOW_MINUTES;

  const cooldownMinutes: number = isValidFlappingMinutes(
    data.flappingCooldownMinutes,
  )
    ? (data.flappingCooldownMinutes as number)
    : DEFAULT_FLAPPING_COOLDOWN_MINUTES;

  return {
    enabled,
    alertCountThreshold,
    windowMinutes,
    cooldownMinutes,
  };
};

export const evaluateEpisodeFlapping: (
  input: EvaluateEpisodeFlappingInput,
) => EvaluateEpisodeFlappingResult = (
  input: EvaluateEpisodeFlappingInput,
): EvaluateEpisodeFlappingResult => {
  const config: EffectiveFlappingConfig = getEffectiveFlappingConfig({
    enableFlappingDetection: input.enabled,
    flappingAlertCountThreshold: input.alertCountThreshold,
    flappingWindowMinutes: input.windowMinutes,
  });

  if (!config.enabled) {
    return {
      isFlapping: false,
      enteredFlapping: false,
      alertCountThreshold: config.alertCountThreshold,
      windowMinutes: config.windowMinutes,
    };
  }

  if (input.wasAlreadyFlapping) {
    return {
      isFlapping: true,
      enteredFlapping: false,
      alertCountThreshold: config.alertCountThreshold,
      windowMinutes: config.windowMinutes,
    };
  }

  const triggered: boolean =
    input.recentAlertCountInWindow >= config.alertCountThreshold;

  return {
    isFlapping: triggered,
    enteredFlapping: triggered,
    alertCountThreshold: config.alertCountThreshold,
    windowMinutes: config.windowMinutes,
  };
};

/*
 * Effective delay (in minutes) an episode must wait after all member alerts
 * resolve before auto-resolving. When an episode is currently marked flapping
 * and its rule has flapping detection enabled, the rule's flapping cooldown
 * extends the delay so brief recoveries do not close the episode early.
 */
export const getEffectiveResolveDelayMinutes: (
  input: EffectiveResolveDelayInput,
) => number = (input: EffectiveResolveDelayInput): number => {
  const baseDelayMinutes: number =
    input.enableResolveDelay === true &&
    typeof input.resolveDelayMinutes === "number" &&
    Number.isFinite(input.resolveDelayMinutes) &&
    input.resolveDelayMinutes > 0
      ? input.resolveDelayMinutes
      : 0;

  if (input.isFlapping !== true || input.enableFlappingDetection !== true) {
    return baseDelayMinutes;
  }

  const config: EffectiveFlappingConfig = getEffectiveFlappingConfig({
    enableFlappingDetection: true,
    flappingCooldownMinutes: input.flappingCooldownMinutes,
  });

  return Math.max(baseDelayMinutes, config.cooldownMinutes);
};
