import FilterCondition from "../Filter/FilterCondition";

type RuleCriteriaSchemaVersion = 1;

export const RULE_CRITERIA_SCHEMA_VERSION: RuleCriteriaSchemaVersion =
  1 as const;

/**
 * A regular expression that never matches. A Dashboard of an older version wrote
 * it into a rule's first pattern beside its conditions, where it says nothing.
 */
export const RULE_CRITERIA_LEGACY_NEVER_MATCH_PATTERN: string = "(?!)";

/** Whether a rule's pattern column holds that one: a condition nobody wrote. */
export function isRuleCriteriaNeverMatchPattern(value: unknown): boolean {
  return (
    typeof value === "string" &&
    value.trim() === RULE_CRITERIA_LEGACY_NEVER_MATCH_PATTERN
  );
}

export enum RuleCriteriaOperator {
  Equals = "Equals",
  NotEquals = "NotEquals",
  Contains = "Contains",
  DoesNotContain = "DoesNotContain",
  StartsWith = "StartsWith",
  EndsWith = "EndsWith",
  MatchesPattern = "MatchesPattern",
  DoesNotMatchPattern = "DoesNotMatchPattern",
  HasAnyOf = "HasAnyOf",
  HasAllOf = "HasAllOf",
  HasNoneOf = "HasNoneOf",
}

export type RuleCriteriaValue = string | number | boolean | Array<string>;

export interface RuleCriteriaFilter {
  field: string;
  operator: RuleCriteriaOperator;
  value: RuleCriteriaValue;
}

/**
 * Versioned, resource-agnostic criteria stored by rule models.
 *
 * Field allowlists and field-specific operator choices deliberately live with
 * each rule form and engine. This shared type only describes how conditions
 * are combined and serialized.
 */
export default interface RuleCriteria {
  schemaVersion: typeof RULE_CRITERIA_SCHEMA_VERSION;
  filterCondition: FilterCondition;
  filters: Array<RuleCriteriaFilter>;

  /**
   * Whether a reminder rule is on. The server keeps it here, as the rule's own
   * `isEnabled` was written; the conditions of other rules do not have it.
   */
  isEnabled?: boolean;
}
