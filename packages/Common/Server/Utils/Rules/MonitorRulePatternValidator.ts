import BadDataException from "../../../Types/Exception/BadDataException";
import RulePatternMatchUtil from "../../../Utils/Rules/RulePatternMatchUtil";

/*
 * Write-time validation for the monitor name / description patterns on the
 * rules that attach monitors to something - status page monitor rules and SLO
 * monitor rules.
 *
 * The rule engines accept a case-insensitive regex or a '*' wildcard glob, the
 * same two syntaxes the network device rules take. Anything else - `api-(01`,
 * `[unclosed` - compiles to nothing and matches nothing, and the engine can
 * only log about it long after the user left the form. Reject it at the write
 * instead, exactly as NetworkDeviceRulePatternValidator does
 * (OneUptime/oneuptime#2940).
 *
 * The messages name the field ("Monitor Name Pattern"), never the product the
 * rule belongs to, which is what lets every monitor rule share this one
 * validator instead of drifting apart copy by copy.
 */
export default class MonitorRulePatternValidator {
  public static validate(data: {
    namePattern?: string | null | undefined;
    descriptionPattern?: string | null | undefined;
  }): void {
    MonitorRulePatternValidator.validateOne(
      "Monitor Name Pattern",
      data.namePattern,
    );
    MonitorRulePatternValidator.validateOne(
      "Monitor Description Pattern",
      data.descriptionPattern,
    );
  }

  /*
   * A status page monitor group rule's one pattern, on the monitor group's
   * name (StatusPageMonitorGroupRuleService), held to the same two syntaxes.
   */
  public static validateMonitorGroupName(
    pattern: string | null | undefined,
  ): void {
    MonitorRulePatternValidator.validateOne(
      "Monitor Group Name Pattern",
      pattern,
      "monitor group",
    );
  }

  private static validateOne(
    title: string,
    pattern: string | null | undefined,
    matches: string = "monitor",
  ): void {
    if (!pattern) {
      return;
    }

    if (RulePatternMatchUtil.isSupportedPattern(pattern)) {
      return;
    }

    const cannotRun: string | null = RulePatternMatchUtil.getCannotRunMessage(
      title,
      pattern,
    );

    if (cannotRun) {
      throw new BadDataException(cannotRun);
    }

    throw new BadDataException(
      `${title} "${pattern}" is not a valid regular expression, and contains no '*' wildcard to fall back on, so it would never match a ${matches}. Use a regex such as api-.* or a wildcard such as *api*.`,
    );
  }
}
