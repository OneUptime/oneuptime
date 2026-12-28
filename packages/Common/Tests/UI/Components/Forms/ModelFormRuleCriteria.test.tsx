import { describe, expect, jest, test } from "@jest/globals";
import { ReactElement } from "react";
import RuleBaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/RuleBaseModel";
import AlertReminderRule from "../../../../Models/DatabaseModels/AlertReminderRule";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import StatusPageMonitorRule from "../../../../Models/DatabaseModels/StatusPageMonitorRule";
import StatusPageMonitorGroupRule from "../../../../Models/DatabaseModels/StatusPageMonitorGroupRule";
import ServiceLevelObjectiveMonitorRule from "../../../../Models/DatabaseModels/ServiceLevelObjectiveMonitorRule";
import NetworkSiteAssignmentRule from "../../../../Models/DatabaseModels/NetworkSiteAssignmentRule";
import NetworkDeviceAutoImportRule from "../../../../Models/DatabaseModels/NetworkDeviceAutoImportRule";
import IncidentPrivacyRule from "../../../../Models/DatabaseModels/IncidentPrivacyRule";
import RunbookRule from "../../../../Models/DatabaseModels/RunbookRule";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import FilterCondition from "../../../../Types/Filter/FilterCondition";
import RuleCriteria, {
  RULE_CRITERIA_SCHEMA_VERSION,
  RuleCriteriaOperator,
} from "../../../../Types/Rules/RuleCriteria";
import { RULE_CRITERIA_MODELS_REQUIRING_A_CONDITION } from "../../../../Types/Rules/RuleCriteriaFieldRegistry";
import { RuleCriteriaSubject } from "../../../../Types/Rules/RuleCriteriaSubject";
import type Field from "../../../../UI/Components/Forms/Types/Field";
import Fields from "../../../../UI/Components/Forms/Types/Fields";
import FormFieldSchemaType from "../../../../UI/Components/Forms/Types/FormFieldSchemaType";
import { getShownRuleCriteria } from "../../../../UI/Components/RuleCriteria/RuleCriteriaFields";
import {
  addRuleCriteriaToSelect,
  keepRuleCriteriaToSend,
  replaceLegacyRuleCriteriaFields,
  RULE_CRITERIA_FIELD_NAME,
} from "../../../../UI/Components/RuleCriteria/RuleCriteriaModelForm";

function fieldName(field: {
  field?: Record<string, unknown> | undefined;
}): string {
  return Object.keys(field.field || {})[0] || "";
}

function ruleFields(): Fields<any> {
  return [
    {
      field: { name: true },
      title: "Name",
      stepId: "basic-info",
      fieldType: FormFieldSchemaType.Text,
    },
    {
      field: { monitorLabels: true },
      title: "Monitor Labels",
      stepId: "match-criteria",
      fieldType: FormFieldSchemaType.MultiSelectDropdown,
    },
    {
      field: { monitorNamePattern: true },
      title: "Monitor Name Pattern",
      stepId: "match-criteria",
      fieldType: FormFieldSchemaType.Text,
    },
    {
      field: { labelsToAdd: true },
      title: "Labels to Add",
      stepId: "actions",
      fieldType: FormFieldSchemaType.MultiSelectDropdown,
    },
  ];
}

function reminderRuleFields(): Fields<any> {
  return [
    {
      field: { isEnabled: true },
      title: "Is Enabled",
      stepId: "basic-info",
      fieldType: FormFieldSchemaType.Toggle,
    },
    {
      field: { labels: true },
      title: "Labels",
      stepId: "match-criteria",
      fieldType: FormFieldSchemaType.MultiSelectDropdown,
    },
    {
      field: { alertSeverities: true },
      title: "Alert Severities",
      stepId: "match-criteria",
      fieldType: FormFieldSchemaType.MultiSelectDropdown,
    },
  ];
}

const LABEL_ID: string = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";

function criteriaWith(
  field: string,
  operator: RuleCriteriaOperator,
  value: string,
): RuleCriteria {
  return {
    schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
    filterCondition: FilterCondition.All,
    filters: [{ field: field, operator: operator, value: value }],
  };
}

// What a form that holds `values` sends of them.
function whatIsSent(data: {
  fields?: Fields<any>;
  values: Record<string, unknown>;
  storedValues?: Record<string, unknown>;
}): Record<string, unknown> {
  const valuesToSend: Record<string, unknown> = { ...data.values };

  keepRuleCriteriaToSend({
    fields: data.fields || ruleFields(),
    values: data.values,
    storedValues: data.storedValues || null,
    valuesToSend: valuesToSend,
  });

  return valuesToSend;
}

describe("ModelForm rule criteria integration", () => {
  test("keeps legacy match fields in the API select and adds criteria", () => {
    const select: Record<string, unknown> = {
      name: true,
      monitorLabels: true,
      monitorNamePattern: true,
      labelsToAdd: true,
    };

    const result: Record<string, unknown> = addRuleCriteriaToSelect({
      model: new RuleBaseModel(),
      fields: ruleFields(),
      select: select,
    });

    expect(result).toEqual({
      ...select,
      criteria: true,
    });
  });

  test("a new rule is sent the conditions it shows, and no setting beside them", () => {
    const conditions: RuleCriteria = criteriaWith(
      "monitorNamePattern",
      RuleCriteriaOperator.Contains,
      "api",
    );

    // The settings are those of the rule this one was started from.
    expect(
      whatIsSent({
        values: {
          name: "Production",
          criteria: conditions,
          monitorLabels: [LABEL_ID],
          monitorNamePattern: "api-*",
          labelsToAdd: [LABEL_ID],
        },
      }),
    ).toEqual({
      name: "Production",
      criteria: conditions,
      labelsToAdd: [LABEL_ID],
    });

    // Without conditions of its own, it is sent what those settings say.
    expect(
      whatIsSent({
        values: { name: "Production", monitorNamePattern: "api-*" },
      }),
    ).toEqual({
      name: "Production",
      criteria: criteriaWith(
        "monitorNamePattern",
        RuleCriteriaOperator.MatchesPattern,
        "api-*",
      ),
    });
  });

  test("a stored rule that applies to what it applied to is sent neither", () => {
    const conditions: RuleCriteria = criteriaWith(
      "monitorNamePattern",
      RuleCriteriaOperator.Contains,
      "api",
    );

    for (const stored of [
      // As the API or Terraform wrote it, and as the builder shows that.
      { criteria: null, monitorNamePattern: "^api-", monitorLabels: [] },
      // As the Dashboard wrote it, with what the server shows of it.
      { criteria: conditions, monitorNamePattern: "api", monitorLabels: [] },
      { criteria: null, monitorNamePattern: null, monitorLabels: [] },
    ]) {
      const shown: RuleCriteria = getShownRuleCriteria(ruleFields(), stored);

      for (const criteria of [stored.criteria, shown]) {
        expect(
          whatIsSent({
            values: { ...stored, criteria: criteria, name: "Renamed" },
            storedValues: { ...stored, name: "Production" },
          }),
        ).toEqual({ name: "Renamed" });
      }
    }
  });

  test("a stored rule that is changed is sent its conditions alone", () => {
    const conditions: RuleCriteria = criteriaWith(
      "monitorNamePattern",
      RuleCriteriaOperator.Contains,
      "api",
    );
    const either: RuleCriteria = {
      ...conditions,
      filterCondition: FilterCondition.Any,
    };
    const all: RuleCriteria = { ...conditions, filters: [] };

    for (const [stored, changed] of [
      [{ criteria: null, monitorNamePattern: "^api-" }, conditions],
      [{ criteria: null, monitorNamePattern: "^api-" }, all],
      [{ criteria: conditions }, either],
      [{ criteria: conditions }, all],
    ] as Array<[Record<string, unknown>, RuleCriteria]>) {
      expect(
        whatIsSent({
          values: { ...stored, criteria: changed, name: "Production" },
          storedValues: { ...stored, name: "Production" },
        }),
      ).toEqual({ name: "Production", criteria: changed });
    }
  });

  test("a reminder rule is sent whether it is on beside its conditions", () => {
    const conditions: RuleCriteria = {
      schemaVersion: RULE_CRITERIA_SCHEMA_VERSION,
      filterCondition: FilterCondition.All,
      filters: [
        {
          field: "labels",
          operator: RuleCriteriaOperator.HasAnyOf,
          value: [LABEL_ID],
        },
      ],
    };
    // Its stored conditions say it too, as it was.
    const stored: Record<string, unknown> = {
      isEnabled: true,
      criteria: { ...conditions, isEnabled: true },
    };

    expect(
      whatIsSent({
        fields: reminderRuleFields(),
        values: { ...stored, isEnabled: false },
        storedValues: stored,
      }),
    ).toEqual({ isEnabled: false });

    for (const isEnabled of [true, false]) {
      expect(
        whatIsSent({
          fields: reminderRuleFields(),
          values: { ...stored, isEnabled: isEnabled },
        }),
      ).toEqual({ isEnabled: isEnabled, criteria: conditions });
    }
  });

  test("replaces only visible match fields with one full-width builder", () => {
    const result: Fields<any> = replaceLegacyRuleCriteriaFields(
      new RuleBaseModel(),
      ruleFields(),
    );

    expect(result.map(fieldName)).toEqual([
      "name",
      RULE_CRITERIA_FIELD_NAME,
      "labelsToAdd",
    ]);

    const criteriaField: Field<any> | undefined = result.find(
      (field: Field<any>): boolean => {
        return fieldName(field) === RULE_CRITERIA_FIELD_NAME;
      },
    );

    expect(criteriaField?.stepId).toBe("match-criteria");
    expect(criteriaField?.fieldType).toBe(FormFieldSchemaType.CustomComponent);
    expect(criteriaField?.spanFullRow).toBe(true);
    expect(criteriaField?.getCustomElement).toBeDefined();
    expect(criteriaField?.customValidation).toBeDefined();
  });

  test("validates builder values before submitting, in plain words", () => {
    const criteriaField: Field<any> | undefined =
      replaceLegacyRuleCriteriaFields(new RuleBaseModel(), ruleFields()).find(
        (field: Field<any>): boolean => {
          return fieldName(field) === RULE_CRITERIA_FIELD_NAME;
        },
      );

    expect(
      criteriaField?.customValidation?.({
        criteria: {
          schemaVersion: 1,
          filterCondition: "All",
          filters: [
            {
              field: "monitorLabels",
              operator: "HasAnyOf",
              value: ["dddddddd-dddd-4ddd-8ddd-dddddddddddd"],
            },
            {
              field: "monitorNamePattern",
              operator: "Contains",
              value: "",
            },
          ],
        },
      }),
    ).toBe("Condition 2: Enter a value.");

    expect(
      criteriaField?.customValidation?.({
        criteria: {
          schemaVersion: 1,
          filterCondition: "All",
          filters: [
            {
              field: "monitorNamePattern",
              operator: "MatchesPattern",
              value: "api-(01",
            },
          ],
        },
      }),
    ).toBe(
      "Condition 1: Enter a valid pattern: a regular expression such as ^api-.* or a * wildcard such as *api*.",
    );
  });

  test("falls back to the API's own words for a payload no builder makes", () => {
    const criteriaField: Field<any> | undefined =
      replaceLegacyRuleCriteriaFields(new RuleBaseModel(), ruleFields()).find(
        (field: Field<any>): boolean => {
          return fieldName(field) === RULE_CRITERIA_FIELD_NAME;
        },
      );

    expect(
      criteriaField?.customValidation?.({
        criteria: { schemaVersion: 2, filterCondition: "All", filters: [] },
      }),
    ).toBe("Rule criteria schemaVersion must be 1.");
  });

  test("asks what the rule applies to, under a label the choice draws itself", () => {
    const criteriaField: Field<any> | undefined =
      replaceLegacyRuleCriteriaFields(new RuleBaseModel(), ruleFields()).find(
        (field: Field<any>): boolean => {
          return fieldName(field) === RULE_CRITERIA_FIELD_NAME;
        },
      );

    expect(criteriaField?.title).toBe("Applies to");
    /*
     * The choice draws "Applies to" itself (RuleAppliesToChoice), so the
     * form draws no label - nor the API column's description, which it
     * would fall back to under one.
     */
    expect(criteriaField?.customElementDrawsOwnLabel).toBe(true);
    // Always answered ("All ..." or "Only ..."), so never "(Optional)".
    expect(criteriaField?.hideOptionalLabel).toBe(true);
    expect(criteriaField?.description).toBeUndefined();
    expect(criteriaField?.required).toBe(false);
  });

  test("a rule kind that needs a condition keeps its Conditions label and help", () => {
    const criteriaField: Field<any> | undefined =
      replaceLegacyRuleCriteriaFields(
        new StatusPageMonitorRule(),
        ruleFields(),
      ).find((field: Field<any>): boolean => {
        return fieldName(field) === RULE_CRITERIA_FIELD_NAME;
      });

    expect(criteriaField?.title).toBe("Conditions");
    // Its own words: without them the form falls back to the API column's.
    expect(criteriaField?.description).toBe(
      "Choose what this rule applies to.",
    );
    expect(criteriaField?.customElementDrawsOwnLabel).toBeUndefined();
    expect(criteriaField?.hideOptionalLabel).toBeUndefined();
  });

  test("names the records the choice is about: by the model, or by the table for a rule of several kinds", () => {
    const elementFor: (
      model: BaseModel,
      subject?: RuleCriteriaSubject,
    ) => { subject?: unknown } = (
      model: BaseModel,
      subject?: RuleCriteriaSubject,
    ): { subject?: unknown } => {
      const criteriaField: Field<any> | undefined =
        replaceLegacyRuleCriteriaFields(model, ruleFields(), {
          subject: subject,
        }).find((field: Field<any>): boolean => {
          return fieldName(field) === RULE_CRITERIA_FIELD_NAME;
        });

      return criteriaField!.getCustomElement!({}, { onChange: jest.fn() })!
        .props as { subject?: unknown };
    };

    expect(elementFor(new IncidentPrivacyRule()).subject).toBe(
      RuleCriteriaSubject.Incidents,
    );
    expect(elementFor(new AlertReminderRule()).subject).toBe(
      RuleCriteriaSubject.Alerts,
    );
    // A runbook rule is about what its table lists.
    expect(
      elementFor(new RunbookRule(), RuleCriteriaSubject.Alerts).subject,
    ).toBe(RuleCriteriaSubject.Alerts);
    expect(elementFor(new RunbookRule()).subject).toBeNull();
    // A rule kind that needs a condition has no "All" to name.
    expect(elementFor(new StatusPageMonitorRule()).subject).toBeNull();
    expect(elementFor(new StatusPageMonitorGroupRule()).subject).toBeNull();
  });

  test("lists exactly the rule kinds whose services refuse an empty condition list", () => {
    expect([...RULE_CRITERIA_MODELS_REQUIRING_A_CONDITION].sort()).toEqual([
      "NetworkDeviceAutoImportRule",
      "NetworkSiteAssignmentRule",
      "ServiceLevelObjectiveMonitorRule",
      // A status page's monitor group rules, as its monitor rules (#13431).
      "StatusPageMonitorGroupRule",
      "StatusPageMonitorRule",
    ]);
  });

  test.each([
    ["StatusPageMonitorRule", new StatusPageMonitorRule()],
    ["StatusPageMonitorGroupRule", new StatusPageMonitorGroupRule()],
    [
      "ServiceLevelObjectiveMonitorRule",
      new ServiceLevelObjectiveMonitorRule(),
    ],
    ["NetworkSiteAssignmentRule", new NetworkSiteAssignmentRule()],
    ["NetworkDeviceAutoImportRule", new NetworkDeviceAutoImportRule()],
  ])(
    "%s asks for at least one condition before the form is sent",
    (_name: string, model: BaseModel) => {
      const criteriaField: Field<any> | undefined =
        replaceLegacyRuleCriteriaFields(model, ruleFields()).find(
          (field: Field<any>): boolean => {
            return fieldName(field) === RULE_CRITERIA_FIELD_NAME;
          },
        );
      const required: Field<any>["required"] = criteriaField?.required;

      expect(typeof required).toBe("function");
      const isRequired: (values: Record<string, unknown>) => boolean =
        required as (values: Record<string, unknown>) => boolean;

      // A create form that never reached the step has no value: required.
      expect(isRequired({})).toBe(true);
      // A rule saved before conditions existed keeps working from its columns.
      expect(isRequired({ criteria: null })).toBe(false);
      expect(
        isRequired({
          criteria: { schemaVersion: 1, filterCondition: "All", filters: [] },
        }),
      ).toBe(true);

      expect(
        criteriaField?.customValidation?.({
          criteria: { schemaVersion: 1, filterCondition: "All", filters: [] },
        }),
      ).toBe("Add at least one condition.");
      expect(
        criteriaField?.customValidation?.({
          criteria: {
            schemaVersion: 1,
            filterCondition: "All",
            filters: [
              {
                field: "monitorNamePattern",
                operator: "Contains",
                value: "api",
              },
            ],
          },
        }),
      ).toBeNull();

      const element: ReactElement | undefined = criteriaField!
        .getCustomElement!({}, { onChange: jest.fn() });
      expect(
        (element!.props as { requiresCondition?: boolean }).requiresCondition,
      ).toBe(true);
    },
  );

  test("a rule kind that matches everything without conditions saves none", () => {
    const criteriaField: Field<any> | undefined =
      replaceLegacyRuleCriteriaFields(
        new IncidentPrivacyRule(),
        ruleFields(),
      ).find((field: Field<any>): boolean => {
        return fieldName(field) === RULE_CRITERIA_FIELD_NAME;
      });

    expect(criteriaField?.required).toBe(false);
    expect(
      criteriaField?.customValidation?.({
        criteria: { schemaVersion: 1, filterCondition: "All", filters: [] },
      }),
    ).toBeNull();

    const element: ReactElement | undefined = criteriaField!.getCustomElement!(
      {},
      { onChange: jest.fn() },
    );
    expect(
      (element!.props as { requiresCondition?: boolean }).requiresCondition,
    ).toBe(false);
  });

  test("checks conditions against the fields the form shows right now", () => {
    const fields: Fields<any> = [
      ...ruleFields(),
      {
        field: { monitorDescriptionPattern: true },
        title: "Monitor Description",
        stepId: "match-criteria",
        fieldType: FormFieldSchemaType.Text,
        showIf: (values: Record<string, unknown>): boolean => {
          return values["showDescription"] === true;
        },
      },
    ];
    const criteriaField: Field<any> | undefined =
      replaceLegacyRuleCriteriaFields(new RuleBaseModel(), fields).find(
        (field: Field<any>): boolean => {
          return fieldName(field) === RULE_CRITERIA_FIELD_NAME;
        },
      );
    const criteria: Record<string, unknown> = {
      schemaVersion: 1,
      filterCondition: "All",
      filters: [
        {
          field: "monitorDescriptionPattern",
          operator: "Contains",
          value: "prod",
        },
      ],
    };

    expect(
      criteriaField?.customValidation?.({
        criteria: criteria,
        showDescription: true,
      }),
    ).toBeNull();
    expect(
      criteriaField?.customValidation?.({
        criteria: criteria,
        showDescription: false,
      }),
    ).toBe(
      "Condition 1: This field is no longer available. Choose another one or remove this condition.",
    );
  });

  test.each([undefined, null])(
    "allows a legacy rule with absent criteria=%p to be opened and edited",
    (criteria: undefined | null) => {
      const criteriaField: Field<any> | undefined =
        replaceLegacyRuleCriteriaFields(new RuleBaseModel(), ruleFields()).find(
          (field: Field<any>): boolean => {
            return fieldName(field) === RULE_CRITERIA_FIELD_NAME;
          },
        );

      expect(
        criteriaField?.customValidation?.({
          criteria: criteria,
          monitorNamePattern: "legacy-*",
        }),
      ).toBeNull();
    },
  );

  test("passes hidden legacy current values into the builder for conversion", () => {
    const result: Fields<any> = replaceLegacyRuleCriteriaFields(
      new RuleBaseModel(),
      ruleFields(),
    );
    const criteriaField: Field<any> | undefined = result.find(
      (field: Field<any>): boolean => {
        return fieldName(field) === RULE_CRITERIA_FIELD_NAME;
      },
    );
    const currentValues: Record<string, unknown> = {
      monitorLabels: ["production-label"],
      monitorNamePattern: "^api-",
    };
    const onChange: ReturnType<typeof jest.fn> = jest.fn();

    const element: ReactElement | undefined = criteriaField!.getCustomElement!(
      currentValues,
      { onChange: onChange },
    );
    expect(element).toBeDefined();
    const elementProps: {
      legacyValues: Record<string, unknown>;
      value?: unknown;
    } = element!.props as {
      legacyValues: Record<string, unknown>;
      value?: unknown;
    };

    expect(elementProps.legacyValues).toBe(currentValues);
    expect(elementProps.value).toBeUndefined();
  });

  test("preserves an existing criteria value for edit round-trips", () => {
    const result: Fields<any> = replaceLegacyRuleCriteriaFields(
      new RuleBaseModel(),
      ruleFields(),
    );
    const criteriaField: Field<any> | undefined = result.find(
      (field: Field<any>): boolean => {
        return fieldName(field) === RULE_CRITERIA_FIELD_NAME;
      },
    );
    const storedCriteria: Record<string, unknown> = {
      schemaVersion: 1,
      filterCondition: "Any",
      filters: [
        {
          field: "monitorNamePattern",
          operator: "MatchesPattern",
          value: "api-*",
        },
      ],
    };

    const element: ReactElement | undefined = criteriaField!.getCustomElement!(
      {
        criteria: storedCriteria,
        monitorNamePattern: "legacy-*",
      },
      { onChange: jest.fn() },
    );

    expect(element).toBeDefined();
    expect((element!.props as { value?: unknown }).value).toBe(storedCriteria);
  });

  test("leaves non-rule forms unchanged", () => {
    const fields: Fields<any> = ruleFields();
    const select: Record<string, unknown> = { monitorLabels: true };
    const monitor: Monitor = new Monitor();

    expect(replaceLegacyRuleCriteriaFields(monitor, fields)).toBe(fields);
    expect(
      addRuleCriteriaToSelect({
        model: monitor,
        fields: fields,
        select: select,
      }),
    ).toBe(select);
  });

  test("does not add a builder when a rule form has no match-criteria fields", () => {
    const fields: Fields<any> = [
      {
        field: { name: true },
        stepId: "basic-info",
        fieldType: FormFieldSchemaType.Text,
      },
    ];
    const select: Record<string, unknown> = { name: true };

    expect(replaceLegacyRuleCriteriaFields(new RuleBaseModel(), fields)).toBe(
      fields,
    );
    expect(
      addRuleCriteriaToSelect({
        model: new RuleBaseModel(),
        fields: fields,
        select: select,
      }),
    ).toBe(select);
  });
});
