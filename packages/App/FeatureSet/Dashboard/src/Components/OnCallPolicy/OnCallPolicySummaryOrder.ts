import ObjectID from "Common/Types/ObjectID";

export interface SummaryEscalationRuleLike {
  id?: ObjectID | string | null | undefined;
  _id?: ObjectID | string | null | undefined;
  order?: number | null | undefined;
}

export interface SummaryResponderEntry {
  id: string;
  name: string;
  ruleId: string;
}

export interface OrderedSummaryResponder {
  id: string;
  name: string;
  earliestRuleRank: number;
}

const isIntegerOrder: (order: number | null | undefined) => order is number = (
  order: number | null | undefined,
): order is number => {
  return typeof order === "number" && Number.isInteger(order);
};

export const normalizeSummaryId: (
  id: ObjectID | string | null | undefined,
) => string = (id: ObjectID | string | null | undefined): string => {
  return id ? id.toString().trim().toLowerCase() : "";
};

export const getSummaryRuleId: (rule: SummaryEscalationRuleLike) => string = (
  rule: SummaryEscalationRuleLike,
): string => {
  return normalizeSummaryId(rule.id || rule._id);
};

/*
 * Order escalation rules the same way a run walks them (OnCallRunLevel):
 * ascending by integer `order`, breaking equal-order ties by rule ID ascending.
 * Rules without an integer order stay at the end in their existing order so no
 * level is silently dropped from the summary counts.
 */
export function sortEscalationRulesInOrder<
  TRule extends SummaryEscalationRuleLike,
>(rules: ReadonlyArray<TRule>): Array<TRule> {
  return [...rules].sort((left: TRule, right: TRule): number => {
    const leftHasOrder: boolean = isIntegerOrder(left.order);
    const rightHasOrder: boolean = isIntegerOrder(right.order);

    if (leftHasOrder && rightHasOrder) {
      if (left.order! !== right.order!) {
        return left.order! - right.order!;
      }

      const leftId: string = getSummaryRuleId(left);
      const rightId: string = getSummaryRuleId(right);

      return leftId < rightId ? -1 : leftId > rightId ? 1 : 0;
    }

    if (leftHasOrder) {
      return -1;
    }

    if (rightHasOrder) {
      return 1;
    }

    return 0;
  });
}

const compareResponderNames: (left: string, right: string) => number = (
  left: string,
  right: string,
): number => {
  return (
    left.localeCompare(right, undefined, {
      numeric: true,
      sensitivity: "base",
    }) || left.localeCompare(right)
  );
};

/*
 * Deduplicate responders of one kind (schedules, teams, or users) and sort them
 * in the order the policy escalates through them: earliest escalation level
 * first, then alphabetically by display name within the same level, then by ID.
 * Responders whose rule ID does not match a loaded rule sort after known levels.
 */
export const orderSummaryResponders: (params: {
  orderedRules: ReadonlyArray<SummaryEscalationRuleLike>;
  entries: ReadonlyArray<SummaryResponderEntry>;
}) => Array<OrderedSummaryResponder> = (params: {
  orderedRules: ReadonlyArray<SummaryEscalationRuleLike>;
  entries: ReadonlyArray<SummaryResponderEntry>;
}): Array<OrderedSummaryResponder> => {
  const ruleRankById: Map<string, number> = new Map<string, number>();

  params.orderedRules.forEach(
    (rule: SummaryEscalationRuleLike, index: number): void => {
      const ruleId: string = getSummaryRuleId(rule);

      if (ruleId && !ruleRankById.has(ruleId)) {
        ruleRankById.set(ruleId, index);
      }
    },
  );

  const byResponderId: Map<string, OrderedSummaryResponder> = new Map<
    string,
    OrderedSummaryResponder
  >();

  for (const entry of params.entries) {
    const responderId: string = normalizeSummaryId(entry.id);

    if (!responderId) {
      continue;
    }

    const ruleId: string = normalizeSummaryId(entry.ruleId);
    const rank: number =
      ruleId && ruleRankById.has(ruleId)
        ? ruleRankById.get(ruleId)!
        : Number.MAX_SAFE_INTEGER;
    const existing: OrderedSummaryResponder | undefined =
      byResponderId.get(responderId);

    if (!existing) {
      byResponderId.set(responderId, {
        id: responderId,
        name: entry.name,
        earliestRuleRank: rank,
      });
      continue;
    }

    if (rank < existing.earliestRuleRank) {
      byResponderId.set(responderId, {
        id: responderId,
        name: entry.name || existing.name,
        earliestRuleRank: rank,
      });
    } else if (!existing.name && entry.name) {
      byResponderId.set(responderId, {
        id: responderId,
        name: entry.name,
        earliestRuleRank: existing.earliestRuleRank,
      });
    }
  }

  return Array.from(byResponderId.values()).sort(
    (left: OrderedSummaryResponder, right: OrderedSummaryResponder): number => {
      if (left.earliestRuleRank !== right.earliestRuleRank) {
        return left.earliestRuleRank - right.earliestRuleRank;
      }

      const nameComparison: number = compareResponderNames(
        left.name,
        right.name,
      );

      if (nameComparison !== 0) {
        return nameComparison;
      }

      return left.id < right.id ? -1 : left.id > right.id ? 1 : 0;
    },
  );
};
