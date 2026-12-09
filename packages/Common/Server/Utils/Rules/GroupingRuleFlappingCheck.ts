import BadDataException from "../../../Types/Exception/BadDataException";
import {
  MAX_FLAPPING_ALERT_COUNT_THRESHOLD,
  MAX_FLAPPING_MINUTES,
  MIN_FLAPPING_ALERT_COUNT_THRESHOLD,
  MIN_FLAPPING_MINUTES,
  isValidFlappingAlertCountThreshold,
  isValidFlappingMinutes,
} from "../../../Utils/Episode/EpisodeFlapping";

/*
 * Validates the flapping detection numeric fields saved on AlertGroupingRule
 * (issue #13248). Omitted (undefined) fields keep the column default or
 * existing value; explicitly supplied invalid values are rejected before any
 * database write or reference lookup.
 */
export default class GroupingRuleFlappingCheck {
  public static check(data: {
    flappingAlertCountThreshold: unknown;
    flappingWindowMinutes: unknown;
    flappingCooldownMinutes: unknown;
  }): void {
    if (
      data.flappingAlertCountThreshold !== undefined &&
      !isValidFlappingAlertCountThreshold(data.flappingAlertCountThreshold)
    ) {
      throw new BadDataException(
        `Flapping Alert Count Threshold must be a whole number from ${MIN_FLAPPING_ALERT_COUNT_THRESHOLD} to ${MAX_FLAPPING_ALERT_COUNT_THRESHOLD}.`,
      );
    }

    if (
      data.flappingWindowMinutes !== undefined &&
      !isValidFlappingMinutes(data.flappingWindowMinutes)
    ) {
      throw new BadDataException(
        `Flapping Window (Minutes) must be a whole number from ${MIN_FLAPPING_MINUTES} to ${MAX_FLAPPING_MINUTES}.`,
      );
    }

    if (
      data.flappingCooldownMinutes !== undefined &&
      !isValidFlappingMinutes(data.flappingCooldownMinutes)
    ) {
      throw new BadDataException(
        `Flapping Cooldown (Minutes) must be a whole number from ${MIN_FLAPPING_MINUTES} to ${MAX_FLAPPING_MINUTES}.`,
      );
    }
  }
}
