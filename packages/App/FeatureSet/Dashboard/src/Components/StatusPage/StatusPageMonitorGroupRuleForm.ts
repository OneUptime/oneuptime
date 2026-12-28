import {
  RULE_NAME_MAX_LENGTH,
  RuleNameFollowFunction,
  followPicksWithRuleName,
} from "../../Utils/Form/ResourceRuleForm";
import {
  translateTemplate,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * CREATE A STATUS PAGE MONITOR GROUP RULE (#13167): WHAT IT MATCHES, THEN
 * WHERE THE MONITOR GROUPS GO.
 *
 * Status Pages -> a page -> Rules -> Monitor Group Rules, shown where the
 * project has monitor groups turned on. The monitor rule form's twin
 * (StatusPageMonitorRuleForm.ts), asked the same way:
 *
 *   - Match (step id "match-criteria"): the conditions a monitor group must
 *     meet - its labels, its name. At least one: a rule that matched every
 *     monitor group by mistake would put private ones on a public page.
 *   - Group: the status page group the matched monitor groups go into
 *     (empty: the top of the page), then the rule's Name, filled in from the
 *     group until somebody types their own, its Enabled switch, and More
 *     fields, folded: how each row it adds is shown, and the Description.
 *
 * The words are here, so the page and its tests read the exact strings.
 */

export const StatusPageMonitorGroupRuleCopy: {
  // The table names its rows "Monitor Group Rule": Create Monitor Group Rule.
  singularName: string;
  pluralName: string;
  createButton: string;
  createDialogTitle: string;
  groupFieldTitle: string;
  groupFieldDescription: string;
  groupPlaceholder: string;
  nameDescription: string;
  namePlaceholder: string;
  enabledDescription: string;
} = {
  singularName: translationKey("Monitor Group Rule"),
  pluralName: translationKey("Monitor Group Rules"),
  createButton: translationKey("Create Monitor Group Rule"),
  createDialogTitle: translationKey("Create New Monitor Group Rule"),
  groupFieldTitle: translationKey("Add Monitor Groups To"),
  groupFieldDescription: translationKey(
    "The group the monitor groups it matches go into. Leave it empty to put them at the top of the page.",
  ),
  groupPlaceholder: translationKey("Top of page"),
  nameDescription: translationKey(
    "Named after where it adds monitor groups until you type a name of your own.",
  ),
  namePlaceholder: translationKey("e.g., Add monitor groups to Website"),
  enabledDescription: translationKey(
    "Turning a rule off removes the monitor groups it added to this status page. Monitor groups you added by hand are left alone.",
  ),
};

/*
 * A new rule's name, after the group its monitor groups go into - in the
 * reader's language, as the rest of the form.
 */
export const STATUS_PAGE_MONITOR_GROUP_RULE_NAMES: {
  toGroup: string;
  toTopOfPage: string;
} = {
  toGroup: translationKey("Add monitor groups to {{group}}"),
  toTopOfPage: translationKey("Add monitor groups to the top of the page"),
};

/**
 * "Add monitor groups to Website": the name a rule gets after the group it
 * adds monitor groups to, as its picker names it, or, with no group, after
 * the top of the page. It always fits the rule's Name column.
 */
export const getStatusPageMonitorGroupRuleName: (
  groupNames: Array<string>,
) => string = (groupNames: Array<string>): string => {
  const groupName: string = (groupNames[0] || "").trim();

  const name: string = groupName
    ? translateTemplate(STATUS_PAGE_MONITOR_GROUP_RULE_NAMES.toGroup, {
        group: groupName,
      })
    : translateTemplate(STATUS_PAGE_MONITOR_GROUP_RULE_NAMES.toTopOfPage);

  return name.slice(0, RULE_NAME_MAX_LENGTH);
};

/**
 * The group field's onChange: the rule's name follows the group picked
 * while the name is still the form's own. A name somebody typed is kept.
 */
export const followGroupWithMonitorGroupRuleName: <
  TEntity,
>() => RuleNameFollowFunction<TEntity> = <
  TEntity,
>(): RuleNameFollowFunction<TEntity> => {
  return followPicksWithRuleName<TEntity>(getStatusPageMonitorGroupRuleName);
};

export default StatusPageMonitorGroupRuleCopy;
