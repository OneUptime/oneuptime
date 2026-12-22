import FilterCondition from "../../Filter/FilterCondition";
import {
  ConditionType,
  NotificationRuleConditionCheckOn,
} from "./NotificationRuleCondition";
import { doesConditionMatch } from "./NotificationRuleConditionMatch";
import IncidentNotificationRule from "./NotificationRuleTypes/IncidentNotificationRule";

export class WorkspaceNotificationRuleUtil {
  public static isRuleMatching(data: {
    notificationRule: IncidentNotificationRule;
    values: {
      [key in NotificationRuleConditionCheckOn]:
        | string
        | Array<string>
        | undefined;
    };
  }): boolean {
    const notificationRule: IncidentNotificationRule = data.notificationRule;

    // no filters means all filters are matched
    if (data.notificationRule.filters.length === 0) {
      return true;
    }

    const filterCondition: FilterCondition = notificationRule.filterCondition;

    for (const filter of notificationRule.filters) {
      const value: string | Array<string> | undefined =
        data.values[filter.checkOn];
      const condition: ConditionType | undefined = filter.conditionType;
      const filterValue: string | Array<string> | undefined = filter.value;

      if (!condition) {
        continue;
      }

      const isMatched: boolean = this.didConditionMatch({
        value,
        condition,
        filterValue,
      });

      if (filterCondition === FilterCondition.All) {
        if (!isMatched) {
          return false;
        }
      }

      if (filterCondition === FilterCondition.Any) {
        if (isMatched) {
          return true;
        }
      }
    }

    if (filterCondition === FilterCondition.All) {
      return true;
    }

    if (filterCondition === FilterCondition.Any) {
      return false;
    }

    return false;
  }

  /*
   * One condition against what the record holds: the comparison lives in
   * doesConditionMatch, which the Dashboard asks too - an On-Call Policy
   * Name condition says which policies it matches today by it (#7806).
   */
  private static didConditionMatch(data: {
    value: string | Array<string> | undefined;
    condition: ConditionType;
    filterValue: string | Array<string> | undefined;
  }): boolean {
    return doesConditionMatch(data);
  }
}
