import { getHandDrawnButtonStateClassName } from "Common/UI/Components/Button/ButtonStates";
import {
  FormFieldIssue,
  findCustomFieldDefinition,
  getFormFieldAnswerType,
  getFormFieldIssues,
  getQuestionOptions,
  isFormFieldLocked,
} from "../FormBuilderState";
import FormsCopy, { FORM_QUESTION_TYPE_TEXT } from "../FormsCopy";
import QuestionInputPreview from "./QuestionInputPreview";
import {
  FORM_RECORD_OPTIONS_SOURCES,
  FormRecordOptionsSource,
} from "../FormBuilderData";
import CustomFieldType from "Common/Types/CustomField/CustomFieldType";
import {
  CustomFieldDropdownOption,
  parseCustomFieldDropdownOptions,
} from "Common/Types/CustomField/CustomFieldDropdownOption";
import Color from "Common/Types/Color";
import {
  FORM_CHOICE_QUESTION_TYPES,
  FORM_FIELD_HELP_TEXT_MAX_LENGTH,
  FORM_FIELD_LABEL_MAX_LENGTH,
  FORM_QUESTION_TYPES,
  FORM_SUBMITTER_FIELD_DEFINITIONS,
  FormField,
  FormFieldSource,
  FormFieldVisibilityCondition,
  FormFieldVisibilityOperator,
} from "Common/Types/Form/FormField";
import {
  FormCustomFieldDefinition,
  FormRecordOption,
} from "Common/Types/Form/FormPublic";
import {
  FormTargetFieldDefinition,
  FormTargetOptionsSource,
  getFormTargetField,
} from "Common/Types/Form/FormTargetCatalog";
import FormTargetType, {
  FORM_TARGET_TYPE_TEXT,
} from "Common/Types/Form/FormTargetType";
import IconProp from "Common/Types/Icon/IconProp";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import DropdownOptionsInput from "Common/UI/Components/CustomFields/DropdownOptionsInput";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import EntityDropdown from "Common/UI/Components/EntityDropdown/EntityDropdown";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Input from "Common/UI/Components/Input/Input";
import TextArea from "Common/UI/Components/TextArea/TextArea";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import useTranslateValue from "Common/UI/Utils/Translation";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useId } from "react";
import type { DraggableProvidedDragHandleProps } from "react-beautiful-dnd";

/*
 * One question on the form builder's canvas. Unselected, it reads like the
 * public form: the question, its help text, a picture of its input, and a
 * badge for what it is linked to. Selected, the question's settings open
 * right under it - the label, help text, Required, Hidden, and what its kind
 * needs: a dropdown's options, the records a choice offers, a note on where
 * a linked answer goes. A hidden question carries a Hidden badge: the public
 * form does not ask it, and only templates answer it.
 *
 * Moving a question is the drag handle's job, with Move Up and Move Down
 * beside it for the keyboard (and for anyone who would rather click).
 */

export interface ComponentProps {
  field: FormField;
  // All questions on the form, used to pick the controlling question for visibleWhen.
  allFields?: Array<FormField> | undefined;
  index: number;
  count: number;
  targetType: FormTargetType;
  customFields: Array<FormCustomFieldDefinition>;
  recordOptions: Partial<
    Record<FormTargetOptionsSource, Array<FormRecordOption>>
  >;
  isSelected: boolean;
  isReadOnly: boolean;
  dragHandleProps?: DraggableProvidedDragHandleProps | null | undefined;
  onSelect: () => void;
  onDeselect: () => void;
  onChange: (changes: Partial<FormField>) => void;
  onMove: (offset: number) => void;
  onDuplicate: () => void;
  onDelete: () => void;
}

const ISSUE_TEXT: Record<FormFieldIssue, string> = {
  [FormFieldIssue.CustomFieldDeleted]: FormsCopy.issueCustomFieldDeleted,
  [FormFieldIssue.NoAllowedOptions]: FormsCopy.issueNoAllowedOptions,
  [FormFieldIssue.NoOptions]: FormsCopy.issueNoOptions,
  [FormFieldIssue.NoLabel]: FormsCopy.issueNoLabel,
};

const VISIBILITY_OPERATOR_LABELS: Record<FormFieldVisibilityOperator, string> =
  {
    [FormFieldVisibilityOperator.Equals]: translationKey("Equals"),
    [FormFieldVisibilityOperator.NotEquals]: translationKey("Does not equal"),
    [FormFieldVisibilityOperator.IsNotEmpty]: translationKey("Is answered"),
    [FormFieldVisibilityOperator.IsEmpty]: translationKey("Is empty"),
  };

const CONDITIONAL_VISIBILITY_TITLE: string = translationKey(
  "Conditional visibility",
);
const CONDITIONAL_VISIBILITY_DESCRIPTION: string = translationKey(
  "Show this question only when another question matches a condition.",
);
const CONDITIONAL_BADGE_TEXT: string = translationKey("Conditional");
const CONTROLLING_QUESTION_LABEL: string = translationKey("When question");
const CONDITION_OPERATOR_LABEL: string = translationKey("Condition");
const CONDITION_VALUE_LABEL: string = translationKey("Expected answer");
const CONDITION_VALUE_PLACEHOLDER: string = translationKey(
  "Enter expected value",
);

const CONDITION_SUMMARY_EQUALS: string = translationKey(
  "When {{question}} = {{value}}",
);
const CONDITION_SUMMARY_NOT_EQUALS: string = translationKey(
  "When {{question}} ≠ {{value}}",
);
const CONDITION_SUMMARY_IS_NOT_EMPTY: string = translationKey(
  "When {{question}} is answered",
);
const CONDITION_SUMMARY_IS_EMPTY: string = translationKey(
  "When {{question}} is empty",
);

function parseOptionalColor(raw: string | undefined): Color | undefined {
  if (!raw) {
    return undefined;
  }

  try {
    return new Color(raw);
  } catch {
    return undefined;
  }
}

export type ExpectedAnswerControlKind =
  | {
      kind: "dropdown";
      options: Array<DropdownOption>;
    }
  | {
      kind: "entity-dropdown";
      source: FormRecordOptionsSource;
    }
  | {
      kind: "input";
    };

/*
 * Decides how "Expected answer" is picked for a conditional visibility rule,
 * matching the controlling question's stored answer format:
 *  - TargetField record pickers: human-readable record names storing real IDs;
 *  - Dropdown / MultiSelect questions (or custom fields): the defined options;
 *  - Boolean / Checkbox questions: Checked (Yes) ("true") / Unchecked (No) ("false");
 *  - Free-text / number / date questions: plain text input.
 */
export function getExpectedAnswerControl(data: {
  controllingField: FormField | undefined;
  targetType: FormTargetType;
  customFields: Array<FormCustomFieldDefinition>;
  recordOptions: Partial<
    Record<FormTargetOptionsSource, Array<FormRecordOption>>
  >;
  currentValue?: string | undefined;
  translate: (text: string) => string;
}): ExpectedAnswerControlKind {
  const controller: FormField | undefined = data.controllingField;

  if (!controller) {
    return { kind: "input" };
  }

  if (controller.source === FormFieldSource.TargetField) {
    const def: FormTargetFieldDefinition | undefined = getFormTargetField(
      data.targetType,
      controller.targetField,
    );

    if (def?.optionsSource) {
      const allRecords: Array<FormRecordOption> =
        data.recordOptions[def.optionsSource] || [];
      const allowed: Array<string> = (controller.allowedOptionIds || []).map(
        (id: string): string => {
          return id.toLowerCase();
        },
      );
      const offeredRecords: Array<FormRecordOption> =
        allowed.length > 0
          ? allRecords.filter((record: FormRecordOption): boolean => {
              return allowed.includes(record.id.toLowerCase());
            })
          : allRecords;

      if (offeredRecords.length > 0) {
        const options: Array<DropdownOption> = offeredRecords.map(
          (record: FormRecordOption): DropdownOption => {
            const option: DropdownOption = {
              value: record.id,
              label: record.name,
              isUserContent: true,
            };
            const color: Color | undefined = parseOptionalColor(record.color);
            if (color) {
              option.color = color;
            }
            return option;
          },
        );

        const currentVal: string = (data.currentValue || "").trim();
        if (
          currentVal &&
          !options.some((opt: DropdownOption): boolean => {
            return String(opt.value).toLowerCase() === currentVal.toLowerCase();
          })
        ) {
          const matchedFromAll: FormRecordOption | undefined = allRecords.find(
            (record: FormRecordOption): boolean => {
              return record.id.toLowerCase() === currentVal.toLowerCase();
            },
          );
          options.push({
            value: matchedFromAll ? matchedFromAll.id : currentVal,
            label: matchedFromAll ? matchedFromAll.name : currentVal,
            isUserContent: true,
          });
        }

        return { kind: "dropdown", options };
      }

      const entitySource: FormRecordOptionsSource | undefined =
        FORM_RECORD_OPTIONS_SOURCES[def.optionsSource];
      if (entitySource) {
        return { kind: "entity-dropdown", source: entitySource };
      }
    }

    return { kind: "input" };
  }

  if (controller.source === FormFieldSource.TargetCustomField) {
    const cf: FormCustomFieldDefinition | undefined = findCustomFieldDefinition(
      data.customFields,
      controller.customFieldId,
    );

    if (
      cf?.customFieldType === CustomFieldType.Dropdown ||
      cf?.customFieldType === CustomFieldType.MultiSelectDropdown
    ) {
      const parsed: Array<CustomFieldDropdownOption> =
        parseCustomFieldDropdownOptions(cf.dropdownOptions);
      if (parsed.length > 0) {
        return {
          kind: "dropdown",
          options: parsed.map(
            (opt: CustomFieldDropdownOption): DropdownOption => {
              const option: DropdownOption = {
                value: opt.value,
                label: opt.value,
                isUserContent: true,
              };
              const color: Color | undefined = parseOptionalColor(opt.color);
              if (color) {
                option.color = color;
              }
              return option;
            },
          ),
        };
      }
    }

    if (cf?.customFieldType === CustomFieldType.Boolean) {
      return {
        kind: "dropdown",
        options: [
          {
            value: "true",
            label: data.translate(FormsCopy.conditionCheckedYes),
            isUserContent: true,
          },
          {
            value: "false",
            label: data.translate(FormsCopy.conditionUncheckedNo),
            isUserContent: true,
          },
        ],
      };
    }

    return { kind: "input" };
  }

  if (controller.source === FormFieldSource.Question) {
    if (
      controller.type &&
      FORM_CHOICE_QUESTION_TYPES.includes(controller.type)
    ) {
      const parsed: Array<CustomFieldDropdownOption> =
        parseCustomFieldDropdownOptions(controller.dropdownOptions);
      if (parsed.length > 0) {
        return {
          kind: "dropdown",
          options: parsed.map(
            (opt: CustomFieldDropdownOption): DropdownOption => {
              const option: DropdownOption = {
                value: opt.value,
                label: opt.value,
                isUserContent: true,
              };
              const color: Color | undefined = parseOptionalColor(opt.color);
              if (color) {
                option.color = color;
              }
              return option;
            },
          ),
        };
      }
    }

    if (controller.type === CustomFieldType.Boolean) {
      return {
        kind: "dropdown",
        options: [
          {
            value: "true",
            label: data.translate(FormsCopy.conditionCheckedYes),
            isUserContent: true,
          },
          {
            value: "false",
            label: data.translate(FormsCopy.conditionUncheckedNo),
            isUserContent: true,
          },
        ],
      };
    }
  }

  return { kind: "input" };
}

/*
 * Human-readable summary of a conditional visibility rule for collapsed cards,
 * resolving record IDs to their display names and booleans to Checked/Unchecked.
 */
export function getVisibilityConditionSummary(data: {
  condition: FormFieldVisibilityCondition;
  allFields: Array<FormField>;
  targetType: FormTargetType;
  customFields: Array<FormCustomFieldDefinition>;
  recordOptions: Partial<
    Record<FormTargetOptionsSource, Array<FormRecordOption>>
  >;
  translator: Translator;
}): string | null {
  const controller: FormField | undefined = data.allFields.find(
    (candidate: FormField): boolean => {
      return candidate.id === data.condition.fieldId;
    },
  );

  if (!controller) {
    return null;
  }

  const questionLabel: string =
    controller.label.trim() ||
    data.translator.translateText(FormsCopy.newQuestionLabel) ||
    FormsCopy.newQuestionLabel;

  if (data.condition.operator === FormFieldVisibilityOperator.IsNotEmpty) {
    return data.translator.translateTemplate(CONDITION_SUMMARY_IS_NOT_EMPTY, {
      question: questionLabel,
    });
  }

  if (data.condition.operator === FormFieldVisibilityOperator.IsEmpty) {
    return data.translator.translateTemplate(CONDITION_SUMMARY_IS_EMPTY, {
      question: questionLabel,
    });
  }

  const rawValue: string = (data.condition.value || "").trim();
  if (!rawValue) {
    return null;
  }

  let displayValue: string = rawValue;

  if (controller.source === FormFieldSource.TargetField) {
    const def: FormTargetFieldDefinition | undefined = getFormTargetField(
      data.targetType,
      controller.targetField,
    );
    if (def?.optionsSource) {
      const records: Array<FormRecordOption> =
        data.recordOptions[def.optionsSource] || [];
      const match: FormRecordOption | undefined = records.find(
        (record: FormRecordOption): boolean => {
          return record.id.toLowerCase() === rawValue.toLowerCase();
        },
      );
      if (match) {
        displayValue = match.name;
      }
    }
  } else {
    const controllerAnswerType: CustomFieldType | "Email" =
      getFormFieldAnswerType({
        field: controller,
        targetType: data.targetType,
        customFields: data.customFields,
      });

    if (controllerAnswerType === CustomFieldType.Boolean) {
      if (rawValue.toLowerCase() === "true") {
        displayValue =
          data.translator.translateText(FormsCopy.conditionCheckedYes) ||
          FormsCopy.conditionCheckedYes;
      } else if (rawValue.toLowerCase() === "false") {
        displayValue =
          data.translator.translateText(FormsCopy.conditionUncheckedNo) ||
          FormsCopy.conditionUncheckedNo;
      }
    }
  }

  return data.translator.translateTemplate(
    data.condition.operator === FormFieldVisibilityOperator.NotEquals
      ? CONDITION_SUMMARY_NOT_EQUALS
      : CONDITION_SUMMARY_EQUALS,
    {
      question: questionLabel,
      value: displayValue,
    },
  );
}

// Move up and Move down; the first question's Move up looks locked.
const getIconButtonClassName: (isLocked: boolean) => string = (
  isLocked: boolean,
): string => {
  return `inline-flex h-8 w-8 items-center justify-center rounded-md text-gray-400 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${getHandDrawnButtonStateClassName(
    {
      isLocked: isLocked,
      hoverClassName: "hover:bg-gray-100 hover:text-gray-700",
    },
  )}`;
};

const QuestionCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const translator: Translator = useTranslator();
  const editorId: string = useId();

  const tx: (text: string) => string = (text: string): string => {
    return translateString(text) || text;
  };

  const field: FormField = props.field;

  const targetDefinition: FormTargetFieldDefinition | undefined =
    field.source === FormFieldSource.TargetField
      ? getFormTargetField(props.targetType, field.targetField)
      : undefined;

  const customField: FormCustomFieldDefinition | undefined =
    field.source === FormFieldSource.TargetCustomField
      ? findCustomFieldDefinition(props.customFields, field.customFieldId)
      : undefined;

  const answerType: CustomFieldType | "Email" = getFormFieldAnswerType({
    field,
    targetType: props.targetType,
    customFields: props.customFields,
  });

  const isLocked: boolean = isFormFieldLocked({
    field,
    targetType: props.targetType,
  });

  const issues: Array<FormFieldIssue> = getFormFieldIssues({
    field,
    targetType: props.targetType,
    customFields: props.customFields,
  });

  // The options a choice shows on its card.
  const getPreviewOptions: () => Array<string> = (): Array<string> => {
    if (field.source === FormFieldSource.Question) {
      return getQuestionOptions(field);
    }

    if (customField && customField.dropdownOptions) {
      return getQuestionOptions({
        ...field,
        dropdownOptions: customField.dropdownOptions || undefined,
      });
    }

    if (targetDefinition && targetDefinition.optionsSource) {
      const records: Array<FormRecordOption> =
        props.recordOptions[targetDefinition.optionsSource] || [];
      const allowed: Array<string> = field.allowedOptionIds || [];

      return records
        .filter((record: FormRecordOption): boolean => {
          return allowed.length === 0
            ? !targetDefinition.mustChooseOptions
            : allowed.includes(record.id);
        })
        .map((record: FormRecordOption): string => {
          return record.name;
        });
    }

    return [];
  };

  // What the question is linked to, for its badge.
  const getBadge: () => { text: string; icon: IconProp } = (): {
    text: string;
    icon: IconProp;
  } => {
    switch (field.source) {
      case FormFieldSource.TargetField:
        return {
          text: `${tx(FORM_TARGET_TYPE_TEXT[props.targetType].title)} · ${tx(
            targetDefinition?.title || field.targetField || "",
          )}`,
          icon: IconProp.Link,
        };

      case FormFieldSource.TargetCustomField:
        return {
          text: `${tx(FormsCopy.badgeCustomField)} · ${
            customField?.name || tx(FormsCopy.deletedRecord)
          }`,
          icon: IconProp.Link,
        };

      case FormFieldSource.Submitter:
        return {
          text: `${tx(FormsCopy.badgeSubmitter)} · ${tx(
            FORM_SUBMITTER_FIELD_DEFINITIONS[field.submitterField!]?.title ||
              "",
          )}`,
          icon: IconProp.User,
        };

      default:
        return {
          text: tx(
            FORM_QUESTION_TYPE_TEXT[field.type || CustomFieldType.Text]
              ?.title || "",
          ),
          icon: IconProp.ChatBubbleLeft,
        };
    }
  };

  const badge: { text: string; icon: IconProp } = getBadge();

  const renderLinkNote: () => ReactElement = (): ReactElement => {
    let note: string = FormsCopy.questionNote;

    if (field.source === FormFieldSource.TargetField) {
      note = FormsCopy.linkedTargetFieldNote;
    } else if (field.source === FormFieldSource.TargetCustomField) {
      note = FormsCopy.linkedCustomFieldNote;
    } else if (field.source === FormFieldSource.Submitter) {
      note = FormsCopy.submitterNote;
    }

    return (
      <p
        className="flex items-start gap-1.5 text-xs text-gray-500"
        data-testid="form-question-link-note"
      >
        <Icon icon={IconProp.Info} className="mt-0.5 h-3.5 w-3.5 shrink-0" />
        <span>{tx(note)}</span>
      </p>
    );
  };

  /*
   * The records a choice question offers, picked from the server: searched
   * by name as they are typed in, however many the project has (#10646),
   * never an archived label or severity for a new pick. The question's own
   * are named by their ids - one archived since stays, marked Archived, and
   * one deleted since reads "Deleted" - so none is lost the next time the
   * list is changed. It used to be the project's first 10,000 of the kind,
   * and a monitor past them neither could be picked nor kept.
   */
  const renderChoicesOffered: () => ReactElement = (): ReactElement => {
    if (!targetDefinition || !targetDefinition.optionsSource) {
      return <></>;
    }

    const source: FormRecordOptionsSource | undefined =
      FORM_RECORD_OPTIONS_SOURCES[targetDefinition.optionsSource];

    if (!source) {
      return <></>;
    }

    const label: string = tx(FormsCopy.choicesOffered);
    const hint: string = tx(
      targetDefinition.mustChooseOptions
        ? FormsCopy.choicesOfferedMustChoose
        : FormsCopy.choicesOfferedSeverity,
    );

    const allowed: Array<string> = field.allowedOptionIds || [];

    return (
      <div>
        <label
          className="block text-sm font-medium text-gray-700"
          id={`${editorId}-choices`}
        >
          {label}
        </label>
        <p className="mt-0.5 text-xs text-gray-500">{hint}</p>
        <div className="mt-1.5">
          <EntityDropdown
            isMultiSelect={true}
            modelType={source.modelType}
            labelField="name"
            valueField="_id"
            query={source.query}
            ariaLabelledby={`${editorId}-choices`}
            placeholder={FormsCopy.choicesOfferedPlaceholder}
            dataTestId={`form-question-choices-${field.id}`}
            notFoundLabel={FormsCopy.deletedRecord}
            value={allowed}
            onChange={(
              value: DropdownValue | Array<DropdownValue> | null,
            ): void => {
              const ids: Array<string> = (
                Array.isArray(value) ? value : value ? [value] : []
              ).map((entry: DropdownValue): string => {
                return entry.toString().toLowerCase();
              });

              props.onChange({ allowedOptionIds: ids });
            }}
          />
        </div>
      </div>
    );
  };

  const renderEditor: () => ReactElement = (): ReactElement => {
    return (
      <div
        className="mt-4 space-y-4 border-t border-gray-100 pt-4"
        id={`${editorId}-editor`}
        data-testid={`form-question-editor-${field.id}`}
      >
        <div>
          <label
            className="block text-sm font-medium text-gray-700"
            htmlFor={`${editorId}-label`}
          >
            {tx(FormsCopy.questionLabel)}
          </label>
          <Input
            id={`${editorId}-label`}
            value={field.label}
            placeholder={FormsCopy.questionLabelPlaceholder}
            dataTestId={`form-question-label-${field.id}`}
            onChange={(value: string) => {
              props.onChange({
                label: value.slice(0, FORM_FIELD_LABEL_MAX_LENGTH),
              });
            }}
          />
        </div>

        <div>
          <label
            className="block text-sm font-medium text-gray-700"
            htmlFor={`${editorId}-help`}
          >
            {tx(FormsCopy.helpText)}
          </label>
          <TextArea
            id={`${editorId}-help`}
            rows={2}
            autoGrow={true}
            maxRows={6}
            value={field.helpText || ""}
            placeholder={FormsCopy.helpTextPlaceholder}
            dataTestId={`form-question-help-${field.id}`}
            onChange={(value: string) => {
              props.onChange({
                helpText: value.slice(0, FORM_FIELD_HELP_TEXT_MAX_LENGTH),
              });
            }}
          />
        </div>

        {field.source === FormFieldSource.Question ? (
          <div>
            <label
              className="block text-sm font-medium text-gray-700"
              id={`${editorId}-type`}
            >
              {tx(FormsCopy.answerType)}
            </label>
            <div className="mt-1.5">
              <Dropdown
                isClearable={false}
                ariaLabelledby={`${editorId}-type`}
                dataTestId={`form-question-type-${field.id}`}
                options={FORM_QUESTION_TYPES.map(
                  (type: CustomFieldType): DropdownOption => {
                    return {
                      value: type,
                      label: tx(FORM_QUESTION_TYPE_TEXT[type].title),
                    };
                  },
                )}
                value={
                  field.type
                    ? {
                        value: field.type,
                        label: tx(FORM_QUESTION_TYPE_TEXT[field.type].title),
                      }
                    : undefined
                }
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                ): void => {
                  if (typeof value === "string") {
                    props.onChange({ type: value as CustomFieldType });
                  }
                }}
              />
            </div>
          </div>
        ) : (
          <></>
        )}

        {field.source === FormFieldSource.Question &&
        field.type &&
        FORM_CHOICE_QUESTION_TYPES.includes(field.type) ? (
          <div>
            <p className="block text-sm font-medium text-gray-700">
              {tx(FormsCopy.options)}
            </p>
            <div
              className="mt-1.5"
              data-testid={`form-question-options-${field.id}`}
            >
              {/*
               * The custom fields' own options editor, so a question's
               * options work like a dropdown custom field's - colors too.
               * Keyed by the question: it keeps its rows itself.
               */}
              <DropdownOptionsInput
                key={field.id}
                initialValue={field.dropdownOptions}
                onChange={(value: string) => {
                  props.onChange({ dropdownOptions: value });
                }}
              />
            </div>
          </div>
        ) : (
          <></>
        )}

        {renderChoicesOffered()}

        <Toggle
          title={FormsCopy.required}
          description={
            isLocked
              ? FormsCopy.requiredLocked
              : field.isHidden
                ? FormsCopy.requiredHidden
                : FormsCopy.requiredDescription
          }
          value={isLocked ? true : field.isRequired && !field.isHidden}
          disabled={isLocked || field.isHidden === true}
          dataTestId={`form-question-required-${field.id}`}
          onChange={(value: boolean) => {
            props.onChange({ isRequired: value });
          }}
        />

        <Toggle
          title="Hidden"
          description={
            isLocked ? FormsCopy.requiredLocked : FormsCopy.hiddenDescription
          }
          value={!isLocked && field.isHidden === true}
          disabled={isLocked}
          dataTestId={`form-question-hidden-${field.id}`}
          onChange={(value: boolean) => {
            props.onChange({ isHidden: value });
          }}
        />

        {!isLocked && !field.isHidden && (props.allFields || []).length > 1 ? (
          (() => {
            const candidateControllers: Array<FormField> = (
              props.allFields || []
            ).filter((candidate: FormField): boolean => {
              return candidate.id !== field.id && !candidate.isHidden;
            });

            if (candidateControllers.length === 0) {
              return <></>;
            }

            const condition: FormFieldVisibilityCondition | undefined =
              field.visibleWhen;
            const controllingOptions: Array<DropdownOption> =
              candidateControllers.map(
                (candidate: FormField): DropdownOption => {
                  return {
                    value: candidate.id,
                    label:
                      candidate.label.trim() || tx(FormsCopy.newQuestionLabel),
                    isUserContent: true,
                  };
                },
              );
            const operatorOptions: Array<DropdownOption> = (
              Object.keys(
                VISIBILITY_OPERATOR_LABELS,
              ) as Array<FormFieldVisibilityOperator>
            ).map((op: FormFieldVisibilityOperator): DropdownOption => {
              return {
                value: op,
                label: tx(VISIBILITY_OPERATOR_LABELS[op]),
              };
            });
            const needsValue: boolean =
              condition?.operator === FormFieldVisibilityOperator.Equals ||
              condition?.operator === FormFieldVisibilityOperator.NotEquals;
            const controllingField: FormField | undefined = condition
              ? candidateControllers.find((candidate: FormField): boolean => {
                  return candidate.id === condition.fieldId;
                })
              : undefined;
            const expectedAnswerControl: ExpectedAnswerControlKind =
              getExpectedAnswerControl({
                controllingField,
                targetType: props.targetType,
                customFields: props.customFields,
                recordOptions: props.recordOptions,
                currentValue: condition?.value,
                translate: tx,
              });

            return (
              <div className="space-y-3 rounded-md border border-gray-200 bg-gray-50/70 p-3">
                <Toggle
                  title={CONDITIONAL_VISIBILITY_TITLE}
                  description={CONDITIONAL_VISIBILITY_DESCRIPTION}
                  value={Boolean(condition)}
                  dataTestId={`form-question-conditional-${field.id}`}
                  onChange={(enabled: boolean) => {
                    if (!enabled) {
                      props.onChange({ visibleWhen: undefined });
                      return;
                    }

                    props.onChange({
                      visibleWhen: {
                        fieldId: candidateControllers[0]!.id,
                        operator: FormFieldVisibilityOperator.Equals,
                        value: "",
                      },
                    });
                  }}
                />

                {condition ? (
                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                    <div>
                      <label
                        className="block text-xs font-medium text-gray-700"
                        id={`${editorId}-visible-when-field`}
                      >
                        {tx(CONTROLLING_QUESTION_LABEL)}
                      </label>
                      <div className="mt-1">
                        <Dropdown
                          isClearable={false}
                          ariaLabelledby={`${editorId}-visible-when-field`}
                          dataTestId={`form-question-conditional-field-${field.id}`}
                          options={controllingOptions}
                          value={controllingOptions.find(
                            (opt: DropdownOption): boolean => {
                              return opt.value === condition.fieldId;
                            },
                          )}
                          onChange={(
                            selected:
                              | DropdownValue
                              | Array<DropdownValue>
                              | null,
                          ): void => {
                            if (typeof selected === "string") {
                              props.onChange({
                                visibleWhen: {
                                  ...condition,
                                  fieldId: selected,
                                  ...(selected !== condition.fieldId &&
                                  (condition.operator ===
                                    FormFieldVisibilityOperator.Equals ||
                                    condition.operator ===
                                      FormFieldVisibilityOperator.NotEquals)
                                    ? { value: "" }
                                    : {}),
                                },
                              });
                            }
                          }}
                        />
                      </div>
                    </div>

                    <div>
                      <label
                        className="block text-xs font-medium text-gray-700"
                        id={`${editorId}-visible-when-operator`}
                      >
                        {tx(CONDITION_OPERATOR_LABEL)}
                      </label>
                      <div className="mt-1">
                        <Dropdown
                          isClearable={false}
                          ariaLabelledby={`${editorId}-visible-when-operator`}
                          dataTestId={`form-question-conditional-operator-${field.id}`}
                          options={operatorOptions}
                          value={operatorOptions.find(
                            (opt: DropdownOption): boolean => {
                              return opt.value === condition.operator;
                            },
                          )}
                          onChange={(
                            selected:
                              | DropdownValue
                              | Array<DropdownValue>
                              | null,
                          ): void => {
                            if (typeof selected === "string") {
                              const nextOp: FormFieldVisibilityOperator =
                                selected as FormFieldVisibilityOperator;
                              props.onChange({
                                visibleWhen: {
                                  fieldId: condition.fieldId,
                                  operator: nextOp,
                                  ...(nextOp ===
                                    FormFieldVisibilityOperator.Equals ||
                                  nextOp ===
                                    FormFieldVisibilityOperator.NotEquals
                                    ? { value: condition.value || "" }
                                    : {}),
                                },
                              });
                            }
                          }}
                        />
                      </div>
                    </div>

                    {needsValue ? (
                      <div className="sm:col-span-2">
                        {expectedAnswerControl.kind === "input" ? (
                          <label
                            className="block text-xs font-medium text-gray-700"
                            htmlFor={`${editorId}-visible-when-value`}
                          >
                            {tx(CONDITION_VALUE_LABEL)}
                          </label>
                        ) : (
                          <label
                            className="block text-xs font-medium text-gray-700"
                            id={`${editorId}-visible-when-value-label`}
                          >
                            {tx(CONDITION_VALUE_LABEL)}
                          </label>
                        )}
                        <div className="mt-1">
                          {expectedAnswerControl.kind === "dropdown" ? (
                            <Dropdown
                              isClearable={true}
                              ariaLabelledby={`${editorId}-visible-when-value-label`}
                              placeholder={
                                FormsCopy.conditionSelectValuePlaceholder
                              }
                              dataTestId={`form-question-conditional-value-${field.id}`}
                              options={expectedAnswerControl.options}
                              value={expectedAnswerControl.options.find(
                                (opt: DropdownOption): boolean => {
                                  return (
                                    String(opt.value).toLowerCase() ===
                                    (condition.value || "").trim().toLowerCase()
                                  );
                                },
                              )}
                              onChange={(
                                selected:
                                  | DropdownValue
                                  | Array<DropdownValue>
                                  | null,
                              ): void => {
                                const nextVal: string =
                                  selected === null || selected === undefined
                                    ? ""
                                    : Array.isArray(selected)
                                      ? String(selected[0] ?? "")
                                      : String(selected);
                                props.onChange({
                                  visibleWhen: {
                                    ...condition,
                                    value: nextVal,
                                  },
                                });
                              }}
                            />
                          ) : expectedAnswerControl.kind ===
                            "entity-dropdown" ? (
                            <EntityDropdown
                              isMultiSelect={false}
                              modelType={expectedAnswerControl.source.modelType}
                              labelField="name"
                              valueField="_id"
                              query={expectedAnswerControl.source.query}
                              ariaLabelledby={`${editorId}-visible-when-value-label`}
                              placeholder={
                                FormsCopy.conditionSelectValuePlaceholder
                              }
                              dataTestId={`form-question-conditional-value-${field.id}`}
                              notFoundLabel={FormsCopy.deletedRecord}
                              value={condition.value || undefined}
                              onChange={(
                                selected:
                                  | DropdownValue
                                  | Array<DropdownValue>
                                  | null,
                              ): void => {
                                const nextVal: string =
                                  selected === null || selected === undefined
                                    ? ""
                                    : Array.isArray(selected)
                                      ? String(selected[0] ?? "").toLowerCase()
                                      : String(selected).toLowerCase();
                                props.onChange({
                                  visibleWhen: {
                                    ...condition,
                                    value: nextVal,
                                  },
                                });
                              }}
                            />
                          ) : (
                            <Input
                              id={`${editorId}-visible-when-value`}
                              value={condition.value || ""}
                              placeholder={CONDITION_VALUE_PLACEHOLDER}
                              dataTestId={`form-question-conditional-value-${field.id}`}
                              onChange={(val: string) => {
                                props.onChange({
                                  visibleWhen: {
                                    ...condition,
                                    value: val.slice(
                                      0,
                                      FORM_FIELD_LABEL_MAX_LENGTH,
                                    ),
                                  },
                                });
                              }}
                            />
                          )}
                        </div>
                      </div>
                    ) : (
                      <></>
                    )}
                  </div>
                ) : (
                  <></>
                )}
              </div>
            );
          })()
        ) : (
          <></>
        )}

        {renderLinkNote()}

        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-gray-100 pt-3">
          <div className="flex flex-wrap items-center gap-2">
            {field.source === FormFieldSource.Question ? (
              <Button
                title={FormsCopy.duplicate}
                icon={IconProp.DocumentDuplicate}
                buttonStyle={ButtonStyleType.NORMAL}
                buttonSize={ButtonSize.Small}
                dataTestId={`form-question-duplicate-${field.id}`}
                onClick={props.onDuplicate}
              />
            ) : (
              <></>
            )}
            <Button
              title={FormsCopy.deleteQuestion}
              icon={IconProp.Trash}
              buttonStyle={ButtonStyleType.DANGER_OUTLINE}
              buttonSize={ButtonSize.Small}
              disabled={isLocked}
              tooltip={isLocked ? FormsCopy.requiredLocked : undefined}
              dataTestId={`form-question-delete-${field.id}`}
              onClick={props.onDelete}
            />
          </div>
          <Button
            title={FormsCopy.done}
            icon={IconProp.Check}
            buttonStyle={ButtonStyleType.PRIMARY}
            buttonSize={ButtonSize.Small}
            dataTestId={`form-question-done-${field.id}`}
            onClick={props.onDeselect}
          />
        </div>
      </div>
    );
  };

  const label: string = field.label.trim() || tx(FormsCopy.newQuestionLabel);

  return (
    <div
      className={`group relative rounded-lg border bg-white p-4 transition-shadow ${
        props.isSelected
          ? "border-indigo-500 shadow-sm ring-2 ring-indigo-100"
          : "border-gray-200 hover:border-gray-300 hover:shadow-sm"
      }`}
      data-testid={`form-question-${field.id}`}
      data-selected={props.isSelected ? "true" : "false"}
    >
      <div className="flex items-start gap-2">
        {props.isReadOnly ? (
          <></>
        ) : (
          <div
            {...(props.dragHandleProps || {})}
            className="-ml-1 mt-0.5 flex h-8 w-6 shrink-0 cursor-grab items-center justify-center rounded text-gray-300 hover:text-gray-500 active:cursor-grabbing"
            aria-label={tx(FormsCopy.dragToReorder)}
            title={tx(FormsCopy.dragToReorder)}
            data-testid={`form-question-drag-${field.id}`}
          >
            <Icon icon={IconProp.GripVertical} className="h-4 w-4" />
          </div>
        )}

        <div className="min-w-0 flex-1">
          <button
            type="button"
            className="block w-full rounded text-left focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            aria-expanded={props.isSelected}
            aria-controls={props.isSelected ? `${editorId}-editor` : undefined}
            disabled={props.isReadOnly}
            data-testid={`form-question-select-${field.id}`}
            onClick={() => {
              if (props.isSelected) {
                props.onDeselect();
              } else {
                props.onSelect();
              }
            }}
          >
            <span className="flex flex-wrap items-center gap-x-2 gap-y-1">
              <span
                className={`text-sm font-medium [overflow-wrap:anywhere] ${
                  field.label.trim() ? "text-gray-900" : "italic text-gray-500"
                }`}
              >
                {label}
                {field.isRequired || isLocked ? (
                  <span className="ml-0.5 text-red-500" aria-hidden="true">
                    *
                  </span>
                ) : (
                  <></>
                )}
              </span>
              <Pill
                dataTestId={`form-question-badge-${field.id}`}
                text={badge.text}
                isUserContent={true}
                tone={PillTone.Neutral}
                isDotHidden={true}
              />
              {field.isHidden ? (
                <Pill
                  dataTestId={`form-question-hidden-badge-${field.id}`}
                  text="Hidden"
                  tone={PillTone.Warning}
                  icon={IconProp.EyeSlash}
                />
              ) : (
                <></>
              )}
              {field.visibleWhen ? (
                (() => {
                  const conditionSummary: string | null =
                    getVisibilityConditionSummary({
                      condition: field.visibleWhen,
                      allFields: props.allFields || [],
                      targetType: props.targetType,
                      customFields: props.customFields,
                      recordOptions: props.recordOptions,
                      translator,
                    });
                  const pillText: string =
                    conditionSummary || tx(CONDITIONAL_BADGE_TEXT);
                  return (
                    <Pill
                      dataTestId={`form-question-conditional-badge-${field.id}`}
                      text={pillText}
                      tooltip={conditionSummary || undefined}
                      isTooltipUserContent={true}
                      isUserContent={true}
                      tone={PillTone.Info}
                      icon={IconProp.Condition}
                    />
                  );
                })()
              ) : (
                <></>
              )}
            </span>
            {field.helpText ? (
              <span className="mt-0.5 block text-xs text-gray-500 [overflow-wrap:anywhere]">
                {field.helpText}
              </span>
            ) : (
              <></>
            )}
          </button>

          <QuestionInputPreview
            answerType={answerType}
            options={getPreviewOptions()}
          />

          {customField?.isCopiedFromMonitor ? (
            <p
              className="mt-2 flex items-start gap-1.5 text-xs text-gray-500"
              data-testid={`form-question-copied-from-monitor-${field.id}`}
            >
              <Icon
                icon={IconProp.Info}
                className="mt-0.5 h-3.5 w-3.5 shrink-0"
              />
              <span>{tx(FormsCopy.copiedFromMonitor)}</span>
            </p>
          ) : (
            <></>
          )}

          {issues.length > 0 ? (
            <ul className="mt-2 space-y-1" data-testid="form-question-issues">
              {issues.map((issue: FormFieldIssue): ReactElement => {
                return (
                  <li
                    key={issue}
                    className="flex items-start gap-1.5 text-xs font-medium text-amber-700"
                  >
                    <Icon
                      icon={IconProp.Alert}
                      className="mt-0.5 h-3.5 w-3.5 shrink-0"
                    />
                    <span>{tx(ISSUE_TEXT[issue])}</span>
                  </li>
                );
              })}
            </ul>
          ) : (
            <></>
          )}
        </div>

        {props.isReadOnly ? (
          <></>
        ) : (
          <div
            className={`flex shrink-0 items-center ${
              props.isSelected
                ? "opacity-100"
                : "opacity-100 md:opacity-0 md:group-hover:opacity-100 md:group-focus-within:opacity-100"
            }`}
          >
            <button
              type="button"
              className={getIconButtonClassName(props.index === 0)}
              aria-label={translator.translateTemplate("Move Up: {{name}}", {
                name: label,
              })}
              title={tx(FormsCopy.moveUp)}
              disabled={props.index === 0}
              data-testid={`form-question-move-up-${field.id}`}
              onClick={() => {
                props.onMove(-1);
              }}
            >
              <Icon icon={IconProp.ChevronUp} className="h-4 w-4" />
            </button>
            <button
              type="button"
              className={getIconButtonClassName(
                props.index === props.count - 1,
              )}
              aria-label={translator.translateTemplate("Move Down: {{name}}", {
                name: label,
              })}
              title={tx(FormsCopy.moveDown)}
              disabled={props.index === props.count - 1}
              data-testid={`form-question-move-down-${field.id}`}
              onClick={() => {
                props.onMove(1);
              }}
            >
              <Icon icon={IconProp.ChevronDown} className="h-4 w-4" />
            </button>
          </div>
        )}
      </div>

      {props.isSelected && !props.isReadOnly ? renderEditor() : <></>}
    </div>
  );
};

export default QuestionCard;
