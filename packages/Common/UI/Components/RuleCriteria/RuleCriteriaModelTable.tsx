import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Select from "../../../Types/BaseDatabase/Select";
import type { RuleCriteriaSubject } from "../../../Types/Rules/RuleCriteriaSubject";
import React from "react";
import type { ModelField } from "../Forms/ModelForm";
import type Filter from "../ModelFilter/Filter";
import type Column from "../ModelTable/Column";
import type Columns from "../ModelTable/Columns";
import FieldType from "../Types/FieldType";
import ruleCriteriaTable, {
  LazyRuleCriteriaSummary,
} from "./LazyRuleCriteriaTable";
import {
  getLegacyRuleCriteriaFields,
  getRuleCriteriaFieldName,
  RULE_CRITERIA_FIELD_NAME,
  shouldUseRuleCriteriaBuilder,
} from "./RuleCriteriaLegacyFields";

/*
 * What a list of rules reads and draws: one Match Criteria column in place
 * of its match fields' columns and filters. Every list asks (ModelTable),
 * whatever it lists, so what the column says of a rule stays out of this
 * file (LazyRuleCriteriaTable).
 */
export interface RuleCriteriaTableConfiguration<TEntity extends BaseModel> {
  columns: Columns<TEntity>;
  filters: Array<Filter<TEntity>>;
  selectMoreFields?: Select<TEntity> | undefined;
}

function getPrimaryFieldName(value: {
  field?: Record<string, unknown> | undefined;
}): string | null {
  return Object.keys(value.field || {})[0] || null;
}

export function getRuleCriteriaTableConfiguration<
  TEntity extends BaseModel,
>(data: {
  model: TEntity;
  formFields?: Array<ModelField<TEntity>> | undefined;
  columns: Columns<TEntity>;
  filters: Array<Filter<TEntity>>;
  selectMoreFields?: Select<TEntity> | undefined;
  // The table's records, for a table of rules about several kinds of record.
  subject?: RuleCriteriaSubject | null | undefined;
}): RuleCriteriaTableConfiguration<TEntity> {
  const formFields: Array<ModelField<TEntity>> = data.formFields || [];

  if (!shouldUseRuleCriteriaBuilder(data.model, formFields)) {
    return {
      columns: data.columns,
      filters: data.filters,
      selectMoreFields: data.selectMoreFields,
    };
  }

  const legacyFields: Array<ModelField<TEntity>> =
    getLegacyRuleCriteriaFields(formFields);

  const legacyFieldNames: Set<string> = new Set<string>(
    legacyFields
      .map((field: ModelField<TEntity>): string | null => {
        return getRuleCriteriaFieldName(field);
      })
      .filter((fieldName: string | null): fieldName is string => {
        return Boolean(fieldName);
      }),
  );
  const retainedColumns: Columns<TEntity> = [];
  let summaryColumnIndex: number | null = null;

  for (const column of data.columns) {
    const fieldName: string | null = getPrimaryFieldName(column);

    if (fieldName && legacyFieldNames.has(fieldName)) {
      summaryColumnIndex ??= retainedColumns.length;
      continue;
    }

    retainedColumns.push(column);
  }

  const summaryColumn: Column<TEntity> = {
    id: "rule-criteria",
    field: { [RULE_CRITERIA_FIELD_NAME]: true } as Column<TEntity>["field"],
    title: "Match Criteria",
    type: FieldType.Element,
    disableSort: true,
    wrapContent: true,
    getElement: (item: TEntity) => {
      return (
        <LazyRuleCriteriaSummary
          fields={legacyFields}
          item={item}
          subject={data.subject}
        />
      );
    },
    getExportValue: (item: TEntity): string => {
      // There by the time a row is selected to export: its own cell asked for it.
      return (
        ruleCriteriaTable.getLoaded()?.getRuleCriteriaSummaryText({
          fields: legacyFields,
          item: item,
          subject: data.subject,
        }) || ""
      );
    },
  };
  const insertionIndex: number =
    summaryColumnIndex ?? Math.min(1, retainedColumns.length);

  retainedColumns.splice(insertionIndex, 0, summaryColumn);

  const selectMoreFields: Record<string, unknown> = {
    ...((data.selectMoreFields || {}) as Record<string, unknown>),
    [RULE_CRITERIA_FIELD_NAME]: true,
  };

  for (const field of legacyFields) {
    Object.assign(selectMoreFields, field.field || {});
  }

  return {
    columns: retainedColumns,
    filters: data.filters.filter((filter: Filter<TEntity>): boolean => {
      const fieldName: string | null = getPrimaryFieldName(filter);
      return !fieldName || !legacyFieldNames.has(fieldName);
    }),
    selectMoreFields: selectMoreFields as Select<TEntity>,
  };
}

export default getRuleCriteriaTableConfiguration;
