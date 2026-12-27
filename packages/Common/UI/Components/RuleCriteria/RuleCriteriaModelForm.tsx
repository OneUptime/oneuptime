import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import JSONFunctions from "../../../Types/JSONFunctions";
import RuleCriteria from "../../../Types/Rules/RuleCriteria";
import { isRuleCriteriaConditionRequired } from "../../../Types/Rules/RuleCriteriaFieldRegistry";
import {
  resolveRuleCriteriaSubject,
  RuleCriteriaSubject,
} from "../../../Types/Rules/RuleCriteriaSubject";
import SelectFormFields from "../../Types/SelectEntityField";
import React, { ReactElement } from "react";
import Field, { CustomElementProps } from "../Forms/Types/Field";
import Fields from "../Forms/Types/Fields";
import FormFieldSchemaType from "../Forms/Types/FormFieldSchemaType";
import FormValues from "../Forms/Types/FormValues";
import { translateValidationMessage } from "../Forms/Validation";
import RuleCriteriaBuilder from "./RuleCriteriaBuilder";
import {
  getRuleEmptiedLimits,
  RuleEmptiedLimitsAlert,
} from "./RuleEmptiedLimitsNote";
import { RuleEmptiedLimit } from "../../../Types/Rules/RuleEmptiedLimit";
import {
  formatRuleCriteriaMessage,
  getAvailableRuleCriteriaFields,
  getRuleCriteriaFormProblem,
  getShownRuleCriteria,
  RuleCriteriaCopy,
  RuleCriteriaMessage,
} from "./RuleCriteriaFields";
import {
  getLegacyRuleCriteriaFields,
  getRuleCriteriaFieldName,
  MATCH_CRITERIA_STEP_ID,
  RULE_CRITERIA_FIELD_NAME,
  shouldUseRuleCriteriaBuilder,
} from "./RuleCriteriaLegacyFields";

/*
 * A rule's form draws its match fields as one condition builder. Whether a
 * form is a rule's, and what every form does about it, are in
 * RuleCriteriaLegacyFields, which every form loads; this file, which builds
 * the builder's field with the checks of a pattern and their sentences, and
 * says what is saved of it, is loaded by a rule's form only
 * (LazyRuleCriteriaModelForm). Those are named here too, for the rule pages
 * that read them with it.
 */
export {
  addRuleCriteriaToSelect,
  getLegacyRuleCriteriaFields,
  MATCH_CRITERIA_STEP_ID,
  RULE_CRITERIA_FIELD_NAME,
  shouldUseRuleCriteriaBuilder,
} from "./RuleCriteriaLegacyFields";

export interface RuleCriteriaFormOptions {
  /*
   * The records the rule is for, for a table of rules about several kinds
   * of record (RULE_CRITERIA_MODELS_NAMED_BY_THEIR_TABLE). Other rules are
   * named by their model.
   */
  subject?: RuleCriteriaSubject | null | undefined;
}

export function replaceLegacyRuleCriteriaFields<TEntity extends BaseModel>(
  model: BaseModel,
  fields: Fields<TEntity>,
  options: RuleCriteriaFormOptions = {},
): Fields<TEntity> {
  if (!shouldUseRuleCriteriaBuilder(model, fields)) {
    return fields;
  }

  const legacyFields: Array<Field<TEntity>> =
    getLegacyRuleCriteriaFields(fields);
  const fieldsToReplace: Set<Field<TEntity>> = new Set<Field<TEntity>>([
    ...legacyFields,
    ...fields.filter((field: Field<TEntity>): boolean => {
      return getRuleCriteriaFieldName(field) === RULE_CRITERIA_FIELD_NAME;
    }),
  ]);
  const firstFieldIndex: number = fields.findIndex(
    (field: Field<TEntity>): boolean => {
      return fieldsToReplace.has(field);
    },
  );

  /*
   * A rule kind that matches nothing without a condition (and whose API
   * refuses one with none) says so: the field is not "(Optional)", the empty
   * builder asks for a condition, and the form asks before it sends. Until
   * the builder has filled in a value - a create form that never reached this
   * step - "required" is what stops the form; a rule saved before conditions
   * existed has none (null) and keeps working from its old columns.
   */
  const requiresCondition: boolean = isRuleCriteriaConditionRequired(
    model.tableName,
  );

  const subject: RuleCriteriaSubject | null = resolveRuleCriteriaSubject({
    modelName: model.tableName,
    subject: options.subject,
  });

  /*
   * Every other rule kind applies to all of its records until it has a
   * condition, and asks which first: "Applies to" over "All incidents" /
   * "Only incidents that match conditions". The choice draws that label
   * itself (RuleAppliesToChoice), so the field draws none - nor the
   * criteria column's own description, which is written for the API. It is
   * always answered, so it is never "(Optional)".
   */
  const ownLabel: Partial<Field<TEntity>> = requiresCondition
    ? {
        title: "Conditions",
        /*
         * Said here so the form does not fall back to the criteria column's
         * own description, which is written for the API.
         */
        description: RuleCriteriaCopy.fieldDescription,
      }
    : {
        title: RuleCriteriaCopy.appliesToTitle,
        customElementDrawsOwnLabel: true,
        hideOptionalLabel: true,
      };

  const criteriaField: Field<TEntity> = {
    field: {
      [RULE_CRITERIA_FIELD_NAME]: true,
    } as SelectFormFields<TEntity>,
    ...ownLabel,
    stepId: MATCH_CRITERIA_STEP_ID,
    fieldType: FormFieldSchemaType.CustomComponent,
    required: requiresCondition
      ? (values: FormValues<TEntity>): boolean => {
          return (values as { criteria?: unknown }).criteria !== null;
        }
      : false,
    spanFullRow: true,
    dataTestId: "rule-criteria-field",
    customValidation: (values: FormValues<TEntity>): string | null => {
      const criteria: unknown = (values as { criteria?: unknown }).criteria;

      if (criteria === undefined || criteria === null) {
        return null;
      }

      const problem: RuleCriteriaMessage | null = getRuleCriteriaFormProblem({
        criteria: criteria,
        fields: getAvailableRuleCriteriaFields(
          legacyFields,
          values as unknown as Record<string, unknown>,
        ),
        requiresCondition: requiresCondition,
      });

      return problem
        ? formatRuleCriteriaMessage(problem, translateValidationMessage)
        : null;
    },
    getCustomElement: (
      values: FormValues<TEntity>,
      customElementProps: CustomElementProps,
    ): ReactElement => {
      const builder: ReactElement = (
        <RuleCriteriaBuilder
          fields={legacyFields}
          legacyValues={values as unknown as Record<string, unknown>}
          value={(values as { criteria?: RuleCriteria }).criteria}
          error={customElementProps.error}
          requiresCondition={requiresCondition}
          subject={subject}
          onChange={(criteria: RuleCriteria): void => {
            customElementProps.onChange?.(criteria);
          }}
        />
      );

      /*
       * A rule OneUptime switched off because every record a list of it
       * was limited to was deleted says so here, above what it applies to,
       * where that is chosen again (#9066). The Edit form reads the note
       * without sending it (ModelTable's alsoReadColumns). Every other
       * rule's field is the builder alone.
       */
      const emptiedLimits: Array<RuleEmptiedLimit> =
        getRuleEmptiedLimits(values);

      if (emptiedLimits.length === 0) {
        return builder;
      }

      return (
        <>
          <div className="mb-4">
            <RuleEmptiedLimitsAlert
              model={model}
              emptiedLimits={emptiedLimits}
            />
          </div>
          {builder}
        </>
      );
    },
  };

  const result: Fields<TEntity> = [];

  for (let index: number = 0; index < fields.length; index++) {
    if (index === firstFieldIndex) {
      result.push(criteriaField);
    }

    const field: Field<TEntity> = fields[index]!;

    if (!fieldsToReplace.has(field)) {
      result.push(field);
    }
  }

  return result;
}

/*
 * Leaves in what a rule's form sends the conditions it shows, and none of the
 * settings beside them, which the server keeps in step. A stored rule that is
 * to match what it matched is sent neither: one written through the API or
 * Terraform goes on being written there.
 */
export function keepRuleCriteriaToSend<TEntity>(data: {
  fields: Fields<TEntity>;
  values: Record<string, unknown>;
  // Of the rule that is edited; none of a new one.
  storedValues: Record<string, unknown> | null;
  valuesToSend: Record<string, unknown>;
}): void {
  const matchFields: Array<Field<TEntity>> = getLegacyRuleCriteriaFields(
    data.fields,
  );

  for (const field of matchFields) {
    delete data.valuesToSend[getRuleCriteriaFieldName(field) || ""];
  }

  const { schemaVersion, filterCondition, filters }: RuleCriteria =
    getShownRuleCriteria(matchFields, data.values);

  if (data.storedValues) {
    const stored: RuleCriteria = getShownRuleCriteria(
      matchFields,
      data.storedValues,
    );

    if (
      filterCondition === stored.filterCondition &&
      JSONFunctions.deepEqual(filters, stored.filters)
    ) {
      delete data.valuesToSend[RULE_CRITERIA_FIELD_NAME];
      return;
    }
  }

  data.valuesToSend[RULE_CRITERIA_FIELD_NAME] = {
    schemaVersion,
    filterCondition,
    filters,
  };
}
