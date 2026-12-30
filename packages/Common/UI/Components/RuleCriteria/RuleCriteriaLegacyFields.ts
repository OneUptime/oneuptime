import RuleBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/RuleBaseModel";
import type BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import type Field from "../Forms/Types/Field";

/*
 * WHETHER A FORM IS A RULE'S.
 *
 * A rule (RuleBaseModel) lists the fields it matches on as ordinary form
 * fields on its "match-criteria" step, and its form draws them as one
 * condition builder instead (RuleCriteriaModelForm). Every form asks
 * whether it is a rule's - ModelForm, as it selects, sends and lays out its
 * fields - and only a rule's form needs the builder: its fields, the checks
 * of a pattern a condition is written with and their sentences, some 80 KB
 * before gzip. So the question is here, apart, with the column a rule's form
 * reads more: the sign-in pages and a status page, whose forms are never a
 * rule's, do not download the builder, and a rule's form loads it before it
 * lays out its fields (LazyRuleCriteriaModelForm).
 */

export const MATCH_CRITERIA_STEP_ID: string = "match-criteria";
export const RULE_CRITERIA_FIELD_NAME: string = "criteria";

// The column a form field stores into: its key, or its first field's name.
export function getRuleCriteriaFieldName<TEntity>(
  field: Field<TEntity>,
): string | null {
  if (field.overrideFieldKey) {
    return field.overrideFieldKey;
  }

  const names: Array<string> = Object.keys(field.field || {});
  return names[0] || null;
}

export function getLegacyRuleCriteriaFields<TEntity>(
  fields: Array<Field<TEntity>>,
): Array<Field<TEntity>> {
  return fields.filter((field: Field<TEntity>): boolean => {
    return (
      field.stepId === MATCH_CRITERIA_STEP_ID &&
      getRuleCriteriaFieldName(field) !== RULE_CRITERIA_FIELD_NAME
    );
  });
}

// Whether a form is a rule's, which draws its match fields as one builder.
export function shouldUseRuleCriteriaBuilder<TEntity>(
  model: BaseModel,
  fields: Array<Field<TEntity>>,
): model is RuleBaseModel {
  return (
    model instanceof RuleBaseModel &&
    getLegacyRuleCriteriaFields(fields).length > 0
  );
}

export function addRuleCriteriaToSelect<TEntity>(data: {
  model: BaseModel;
  fields: Array<Field<TEntity>>;
  select: Record<string, unknown>;
}): Record<string, unknown> {
  if (!shouldUseRuleCriteriaBuilder(data.model, data.fields)) {
    return data.select;
  }

  return {
    ...data.select,
    [RULE_CRITERIA_FIELD_NAME]: true,
  };
}
