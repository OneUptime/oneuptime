import {
  DEFAULT_INACTIVITY_TIMEOUT_MINUTES,
  DEFAULT_REOPEN_WINDOW_MINUTES,
  DEFAULT_RESOLVE_DELAY_MINUTES,
  DEFAULT_TIME_WINDOW_MINUTES,
  ENGINE_FALLBACK_TIME_WINDOW_MINUTES,
  FLAPPING_SETTING_FIELD_KEY,
  FlappingDisplayValue,
  GROUPING_MODE_FIELD_KEY,
  GROUPING_RULE_COPY,
  GroupingMode,
  GroupingRuleKind,
  GroupingRuleValues,
  INACTIVITY_TIMEOUT_SETTING_FIELD_KEY,
  LEGACY_DEFAULT_ASSIGNEE_FIELD_KEY,
  LEGACY_DEFAULT_ASSIGNEE_TEAM_COLUMN,
  LEGACY_DEFAULT_ASSIGNEE_USER_COLUMN,
  LegacyDefaultAssignee,
  LegacyDefaultAssigneeChange,
  MINIMUM_COUNT_FIELD_NAMES,
  MINIMUM_COUNT_SETTING_FIELD_KEY,
  MinimumCountFieldNames,
  REOPEN_WINDOW_SETTING_FIELD_KEY,
  RESOLVE_DELAY_SETTING_FIELD_KEY,
  TIME_WINDOW_SETTING_FIELD_KEY,
  getFlappingDisplay,
  getFlappingFoldedValue,
  getFlappingValidationError,
  getGroupingMode,
  getLegacyDefaultAssignee,
  getMinimumCountDisplay,
  getMinimumCountFoldedValue,
  getMinimumCountValidationError,
  getMinutesSettingDisplay,
  getMinutesSettingFoldedValue,
  getMinutesValidationError,
  getSelectedGroupingMode,
  getValuesForGroupingModeChange,
  getValuesForLegacyDefaultAssigneeChange,
  isGroupingMode,
  isLegacyDefaultAssigneeChange,
} from "../../Utils/GroupingRule/GroupingRuleSetup";
import GroupingModeField from "./GroupingModeField";
import FlappingSettingField, {
  FlappingSettingValue,
} from "./FlappingSettingField";
import { translateGroupingRuleText } from "./GroupingRuleTranslate";
import LegacyDefaultAssigneeNote from "./LegacyDefaultAssigneeNote";
import MinimumCountSettingField, {
  MinimumCountSettingValue,
} from "./MinimumCountSettingField";
import MinutesSettingField, {
  MinutesSettingValue,
} from "./MinutesSettingField";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import type { ModelField } from "Common/UI/Components/Forms/ModelForm";
import {
  CustomElementProps,
  FormFieldCollapsibleSection,
} from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import SelectFormFields from "Common/UI/Types/SelectEntityField";
import React, { ReactElement } from "react";

/*
 * The fields the Incident and Alert Grouping Rules forms share: the question
 * that replaced the five group-by switches, and the four settings that are a
 * switch and some minutes, each drawn as one control. They are form-only -
 * what they change is written into the rule's own columns, which are
 * registered below (getGroupingRuleColumnFormFields) so the form loads and
 * saves them.
 *
 * Every step id is written out as a string so the form step guards
 * (Common/Tests/Helpers/FormStepsScan.ts) can place each field. A field that
 * goes in the rule's More fields is handed its section in the call's object
 * argument, where those guards read it too: every field of the fold names
 * the one section the page built.
 */

/*
 * A field the rule's More fields hold - the fold at the end of the Grouping
 * step, for everything a rule can do beyond grouping. The section is one
 * getAdvancedFormSection, built once per page and handed to every field in
 * it, so the form folds them together; sectionTitle is the small heading
 * over the first field of a group (On-Call & Ownership, Episode Lifecycle,
 * Details).
 */
export interface FoldedGroupingRuleFieldOptions<TModel extends BaseModel> {
  collapsibleSection: FormFieldCollapsibleSection<TModel>;
  sectionTitle?: string | undefined;
}

export interface FoldedMinutesSettingFieldOptions<TModel extends BaseModel>
  extends FoldedGroupingRuleFieldOptions<TModel> {
  kind: GroupingRuleKind;
}

type Values = GroupingRuleValues;

type AsValuesFunction = <TModel extends BaseModel>(
  values: FormValues<TModel>,
) => Values;

const asValues: AsValuesFunction = <TModel extends BaseModel>(
  values: FormValues<TModel>,
): Values => {
  return values as unknown as Values;
};

export const isCustomGroupingSelected: (
  values: Values,
  kind: GroupingRuleKind,
) => boolean = (values: Values, kind: GroupingRuleKind): boolean => {
  return getSelectedGroupingMode(values, kind) === GroupingMode.Custom;
};

interface MinutesSetting {
  enabledField: string;
  minutesField: string;
  defaultMinutes: number;
  /*
   * What the engines use when the switch is on with no usable minutes saved:
   * the time window falls back to an hour; the other three do nothing.
   */
  fallbackMinutes: number | null;
}

const TIME_WINDOW: MinutesSetting = {
  enabledField: "enableTimeWindow",
  minutesField: "timeWindowMinutes",
  defaultMinutes: DEFAULT_TIME_WINDOW_MINUTES,
  fallbackMinutes: ENGINE_FALLBACK_TIME_WINDOW_MINUTES,
};

const REOPEN_WINDOW: MinutesSetting = {
  enabledField: "enableReopenWindow",
  minutesField: "reopenWindowMinutes",
  defaultMinutes: DEFAULT_REOPEN_WINDOW_MINUTES,
  fallbackMinutes: null,
};

const RESOLVE_DELAY: MinutesSetting = {
  enabledField: "enableResolveDelay",
  minutesField: "resolveDelayMinutes",
  defaultMinutes: DEFAULT_RESOLVE_DELAY_MINUTES,
  fallbackMinutes: null,
};

const INACTIVITY_TIMEOUT: MinutesSetting = {
  enabledField: "enableInactivityTimeout",
  minutesField: "inactivityTimeoutMinutes",
  defaultMinutes: DEFAULT_INACTIVITY_TIMEOUT_MINUTES,
  fallbackMinutes: null,
};

type MinutesSettingValidationFunction = <TModel extends BaseModel>(
  setting: MinutesSetting,
) => (values: FormValues<TModel>) => string | null;

const validateMinutesSetting: MinutesSettingValidationFunction = <
  TModel extends BaseModel,
>(
  setting: MinutesSetting,
): ((values: FormValues<TModel>) => string | null) => {
  return (values: FormValues<TModel>): string | null => {
    return getMinutesValidationError({
      enabled: asValues(values)[setting.enabledField],
      minutes: asValues(values)[setting.minutesField],
      translate: translateGroupingRuleText,
    });
  };
};

type MinutesSettingChangeFunction = <TModel extends BaseModel>(
  setting: MinutesSetting,
) => (
  value: MinutesSettingValue,
  currentValues: FormValues<TModel>,
  setNewFormValues: (values: FormValues<TModel>) => void,
) => void;

/*
 * The control hands over its switch and minutes together; they land in the
 * rule's two columns.
 */
const changeMinutesSetting: MinutesSettingChangeFunction = <
  TModel extends BaseModel,
>(
  setting: MinutesSetting,
): ((
  value: MinutesSettingValue,
  currentValues: FormValues<TModel>,
  setNewFormValues: (values: FormValues<TModel>) => void,
) => void) => {
  return (
    value: MinutesSettingValue,
    currentValues: FormValues<TModel>,
    setNewFormValues: (values: FormValues<TModel>) => void,
  ): void => {
    setNewFormValues({
      ...currentValues,
      [setting.enabledField]: value.enabled,
      [setting.minutesField]: value.minutes,
    } as FormValues<TModel>);
  };
};

type FoldedMinutesSettingFunction = <TModel extends BaseModel>(
  setting: MinutesSetting,
) => (values: FormValues<TModel>) => string | null;

/*
 * What a lifecycle setting says on the More fields header while folded: its
 * minutes while it is on ("Reopen recently resolved episodes: 30 minutes"),
 * nothing while it is off. The control's own form value is a carrier that
 * says nothing (carrierDefaultValue); what it edits is the rule's switch and
 * minutes columns, read here the way the control draws them.
 */
const foldedMinutesSetting: FoldedMinutesSettingFunction = <
  TModel extends BaseModel,
>(
  setting: MinutesSetting,
): ((values: FormValues<TModel>) => string | null) => {
  return (values: FormValues<TModel>): string | null => {
    return getMinutesSettingFoldedValue({
      enabled: asValues(values)[setting.enabledField],
      minutes: asValues(values)[setting.minutesField],
      fallbackMinutes: setting.fallbackMinutes,
      translate: translateGroupingRuleText,
    });
  };
};

interface MinutesSettingCopy {
  setting: MinutesSetting;
  title: string;
  description: string;
  sentence: string;
  minutesLabel: string;
  dataTestId: string;
}

type RenderMinutesSettingFunction = <TModel extends BaseModel>(
  copy: MinutesSettingCopy,
  values: FormValues<TModel>,
  props: CustomElementProps,
) => ReactElement;

const renderMinutesSetting: RenderMinutesSettingFunction = <
  TModel extends BaseModel,
>(
  copy: MinutesSettingCopy,
  values: FormValues<TModel>,
  props: CustomElementProps,
): ReactElement => {
  const display: { enabled: boolean; minutes: unknown } =
    getMinutesSettingDisplay({
      enabled: asValues(values)[copy.setting.enabledField],
      minutes: asValues(values)[copy.setting.minutesField],
      fallbackMinutes: copy.setting.fallbackMinutes,
    });

  return (
    <MinutesSettingField
      title={copy.title}
      description={copy.description}
      sentence={copy.sentence}
      minutesLabel={copy.minutesLabel}
      enabled={display.enabled}
      minutes={display.minutes}
      defaultMinutes={copy.setting.defaultMinutes}
      error={props.error}
      dataTestId={copy.dataTestId}
      onBlur={props.onBlur}
      onChange={(value: MinutesSettingValue): void => {
        props.onChange?.(value);
      }}
    />
  );
};

// A form-only control's value is a carrier: present, so its check runs.
const carrierDefaultValue: () => boolean = (): boolean => {
  return true;
};

/*
 * "Group incidents by": monitor, everything together, severity, title or
 * custom. Picking one sets the five group-by switches (Custom leaves them for
 * the Group By step), keeps a suggested name in step with the answer, and
 * moves an untouched time window to the answer's own starting value.
 */
export const getGroupingModeFormField: <TModel extends BaseModel>(
  kind: GroupingRuleKind,
) => ModelField<TModel> = <TModel extends BaseModel>(
  kind: GroupingRuleKind,
): ModelField<TModel> => {
  return {
    overrideField: {
      groupByMonitor: true,
    },
    overrideFieldKey: GROUPING_MODE_FIELD_KEY,
    formOnly: true,
    title: GROUPING_RULE_COPY.modeFieldTitle[kind],
    description: GROUPING_RULE_COPY.modeFieldDescription[kind],
    stepId: "grouping",
    fieldType: FormFieldSchemaType.CustomComponent,
    required: false,
    hideOptionalLabel: true,
    spanFullRow: true,
    dataTestId: "grouping-mode",
    getDefaultValue: (values: FormValues<TModel>): string => {
      return getGroupingMode(asValues(values), kind);
    },
    onChange: (
      value: unknown,
      currentValues: FormValues<TModel>,
      setNewFormValues: (values: FormValues<TModel>) => void,
    ): void => {
      if (!isGroupingMode(value)) {
        return;
      }

      setNewFormValues({
        ...currentValues,
        ...getValuesForGroupingModeChange({
          values: asValues(currentValues),
          mode: value,
          kind,
          translate: translateGroupingRuleText,
        }),
      } as FormValues<TModel>);
    },
    getCustomElement: (
      values: FormValues<TModel>,
      props: CustomElementProps,
    ): ReactElement => {
      return (
        <GroupingModeField
          kind={kind}
          value={getSelectedGroupingMode(asValues(values), kind)}
          error={props.error}
          ariaLabelledby={props.ariaLabelledby}
          onChange={(mode: GroupingMode): void => {
            props.onChange?.(mode);
          }}
        />
      );
    },
  };
};

// "Only group incidents that arrive close together", within N minutes.
export const getTimeWindowFormField: <TModel extends BaseModel>(
  kind: GroupingRuleKind,
) => ModelField<TModel> = <TModel extends BaseModel>(
  kind: GroupingRuleKind,
): ModelField<TModel> => {
  return {
    overrideField: {
      timeWindowMinutes: true,
    },
    overrideFieldKey: TIME_WINDOW_SETTING_FIELD_KEY,
    formOnly: true,
    title: GROUPING_RULE_COPY.timeWindowTitle[kind],
    stepId: "grouping",
    fieldType: FormFieldSchemaType.CustomComponent,
    customElementDrawsOwnLabel: true,
    required: false,
    spanFullRow: true,
    getDefaultValue: carrierDefaultValue,
    customValidation: validateMinutesSetting<TModel>(TIME_WINDOW),
    onChange: changeMinutesSetting<TModel>(TIME_WINDOW),
    getCustomElement: (
      values: FormValues<TModel>,
      props: CustomElementProps,
    ): ReactElement => {
      return renderMinutesSetting<TModel>(
        {
          setting: TIME_WINDOW,
          title: GROUPING_RULE_COPY.timeWindowTitle[kind],
          description: GROUPING_RULE_COPY.timeWindowDescription[kind],
          sentence: GROUPING_RULE_COPY.timeWindowSentence[kind],
          minutesLabel: "Time Window",
          dataTestId: "time-window-setting",
        },
        values,
        props,
      );
    },
  };
};

/*
 * The three episode lifecycle settings - reopen recently resolved episodes,
 * wait before resolving one, resolve quiet ones - in the rule's More fields:
 * each a switch with its minutes, drawn as one control, and a chip with its
 * minutes on the folded header while it is on.
 */
export const getReopenWindowFormField: <TModel extends BaseModel>(
  options: FoldedMinutesSettingFieldOptions<TModel>,
) => ModelField<TModel> = <TModel extends BaseModel>(
  options: FoldedMinutesSettingFieldOptions<TModel>,
): ModelField<TModel> => {
  return {
    overrideField: {
      reopenWindowMinutes: true,
    },
    overrideFieldKey: REOPEN_WINDOW_SETTING_FIELD_KEY,
    formOnly: true,
    title: GROUPING_RULE_COPY.reopenWindowTitle,
    stepId: "grouping",
    collapsibleSection: options.collapsibleSection,
    sectionTitle: options.sectionTitle,
    fieldType: FormFieldSchemaType.CustomComponent,
    customElementDrawsOwnLabel: true,
    required: false,
    spanFullRow: true,
    getDefaultValue: carrierDefaultValue,
    getFoldedValue: foldedMinutesSetting<TModel>(REOPEN_WINDOW),
    customValidation: validateMinutesSetting<TModel>(REOPEN_WINDOW),
    onChange: changeMinutesSetting<TModel>(REOPEN_WINDOW),
    getCustomElement: (
      values: FormValues<TModel>,
      props: CustomElementProps,
    ): ReactElement => {
      return renderMinutesSetting<TModel>(
        {
          setting: REOPEN_WINDOW,
          title: GROUPING_RULE_COPY.reopenWindowTitle,
          description: GROUPING_RULE_COPY.reopenWindowDescription[options.kind],
          sentence: GROUPING_RULE_COPY.reopenWindowSentence,
          minutesLabel: "Reopen Window",
          dataTestId: "reopen-window-setting",
        },
        values,
        props,
      );
    },
  };
};

export const getResolveDelayFormField: <TModel extends BaseModel>(
  options: FoldedMinutesSettingFieldOptions<TModel>,
) => ModelField<TModel> = <TModel extends BaseModel>(
  options: FoldedMinutesSettingFieldOptions<TModel>,
): ModelField<TModel> => {
  return {
    overrideField: {
      resolveDelayMinutes: true,
    },
    overrideFieldKey: RESOLVE_DELAY_SETTING_FIELD_KEY,
    formOnly: true,
    title: GROUPING_RULE_COPY.resolveDelayTitle,
    stepId: "grouping",
    collapsibleSection: options.collapsibleSection,
    sectionTitle: options.sectionTitle,
    fieldType: FormFieldSchemaType.CustomComponent,
    customElementDrawsOwnLabel: true,
    required: false,
    spanFullRow: true,
    getDefaultValue: carrierDefaultValue,
    getFoldedValue: foldedMinutesSetting<TModel>(RESOLVE_DELAY),
    customValidation: validateMinutesSetting<TModel>(RESOLVE_DELAY),
    onChange: changeMinutesSetting<TModel>(RESOLVE_DELAY),
    getCustomElement: (
      values: FormValues<TModel>,
      props: CustomElementProps,
    ): ReactElement => {
      return renderMinutesSetting<TModel>(
        {
          setting: RESOLVE_DELAY,
          title: GROUPING_RULE_COPY.resolveDelayTitle,
          description: GROUPING_RULE_COPY.resolveDelayDescription[options.kind],
          sentence: GROUPING_RULE_COPY.resolveDelaySentence,
          minutesLabel: "Resolve Delay",
          dataTestId: "resolve-delay-setting",
        },
        values,
        props,
      );
    },
  };
};

export const getInactivityTimeoutFormField: <TModel extends BaseModel>(
  options: FoldedMinutesSettingFieldOptions<TModel>,
) => ModelField<TModel> = <TModel extends BaseModel>(
  options: FoldedMinutesSettingFieldOptions<TModel>,
): ModelField<TModel> => {
  return {
    overrideField: {
      inactivityTimeoutMinutes: true,
    },
    overrideFieldKey: INACTIVITY_TIMEOUT_SETTING_FIELD_KEY,
    formOnly: true,
    title: GROUPING_RULE_COPY.inactivityTimeoutTitle,
    stepId: "grouping",
    collapsibleSection: options.collapsibleSection,
    sectionTitle: options.sectionTitle,
    fieldType: FormFieldSchemaType.CustomComponent,
    customElementDrawsOwnLabel: true,
    required: false,
    spanFullRow: true,
    getDefaultValue: carrierDefaultValue,
    getFoldedValue: foldedMinutesSetting<TModel>(INACTIVITY_TIMEOUT),
    customValidation: validateMinutesSetting<TModel>(INACTIVITY_TIMEOUT),
    onChange: changeMinutesSetting<TModel>(INACTIVITY_TIMEOUT),
    getCustomElement: (
      values: FormValues<TModel>,
      props: CustomElementProps,
    ): ReactElement => {
      return renderMinutesSetting<TModel>(
        {
          setting: INACTIVITY_TIMEOUT,
          title: GROUPING_RULE_COPY.inactivityTimeoutTitle,
          description:
            GROUPING_RULE_COPY.inactivityTimeoutDescription[options.kind],
          sentence: GROUPING_RULE_COPY.inactivityTimeoutSentence[options.kind],
          minutesLabel: "Inactivity Timeout",
          dataTestId: "inactivity-timeout-setting",
        },
        values,
        props,
      );
    },
  };
};

/*
 * Wait for more incidents before opening an episode (issue #5374), first of
 * the Episode Lifecycle settings in the rule's More fields: a switch with
 * its count, drawn as one control, and a chip with the count on the folded
 * header while it is on ("Wait for more incidents: 3 incidents").
 */
export const getMinimumCountFormField: <TModel extends BaseModel>(
  options: FoldedMinutesSettingFieldOptions<TModel>,
) => ModelField<TModel> = <TModel extends BaseModel>(
  options: FoldedMinutesSettingFieldOptions<TModel>,
): ModelField<TModel> => {
  const names: MinimumCountFieldNames = MINIMUM_COUNT_FIELD_NAMES[options.kind];

  return {
    overrideField: {
      [names.count]: true,
    },
    overrideFieldKey: MINIMUM_COUNT_SETTING_FIELD_KEY,
    formOnly: true,
    title: GROUPING_RULE_COPY.minimumCountTitle[options.kind],
    stepId: "grouping",
    collapsibleSection: options.collapsibleSection,
    sectionTitle: options.sectionTitle,
    fieldType: FormFieldSchemaType.CustomComponent,
    customElementDrawsOwnLabel: true,
    required: false,
    spanFullRow: true,
    getDefaultValue: carrierDefaultValue,
    getFoldedValue: (values: FormValues<TModel>): string | null => {
      return getMinimumCountFoldedValue({
        enabled: asValues(values)[names.enabled],
        count: asValues(values)[names.count],
        kind: options.kind,
        translate: translateGroupingRuleText,
      });
    },
    customValidation: (values: FormValues<TModel>): string | null => {
      return getMinimumCountValidationError({
        enabled: asValues(values)[names.enabled],
        count: asValues(values)[names.count],
        translate: translateGroupingRuleText,
      });
    },
    onChange: (
      value: unknown,
      currentValues: FormValues<TModel>,
      setNewFormValues: (values: FormValues<TModel>) => void,
    ): void => {
      const setting: MinimumCountSettingValue =
        value as MinimumCountSettingValue;

      setNewFormValues({
        ...currentValues,
        [names.enabled]: setting.enabled,
        [names.count]: setting.count,
      } as FormValues<TModel>);
    },
    getCustomElement: (
      values: FormValues<TModel>,
      props: CustomElementProps,
    ): ReactElement => {
      const display: { enabled: boolean; count: unknown } =
        getMinimumCountDisplay({
          enabled: asValues(values)[names.enabled],
          count: asValues(values)[names.count],
        });

      return (
        <MinimumCountSettingField
          title={GROUPING_RULE_COPY.minimumCountTitle[options.kind]}
          description={GROUPING_RULE_COPY.minimumCountDescription[options.kind]}
          sentence={GROUPING_RULE_COPY.minimumCountSentence[options.kind]}
          countLabel={GROUPING_RULE_COPY.minimumCountLabel[options.kind]}
          enabled={display.enabled}
          count={display.count}
          error={props.error}
          dataTestId="minimum-count-setting"
          onBlur={props.onBlur}
          onChange={(setting: MinimumCountSettingValue): void => {
            props.onChange?.(setting);
          }}
        />
      );
    },
  };
};

type SelectColumnFunction = <TModel extends BaseModel>(
  column: string,
) => SelectFormFields<TModel>;

const selectColumn: SelectColumnFunction = <TModel extends BaseModel>(
  column: string,
): SelectFormFields<TModel> => {
  return { [column]: true } as unknown as SelectFormFields<TModel>;
};

/*
 * The rule's own columns behind the controls above. Never drawn - the
 * controls draw them - but registered, so the form reads them when it opens a
 * rule and sends them when it saves one.
 */
export const getGroupingRuleColumnFormFields: <
  TModel extends BaseModel,
>() => Array<ModelField<TModel>> = <TModel extends BaseModel>(): Array<
  ModelField<TModel>
> => {
  return [
    {
      field: selectColumn<TModel>("enableTimeWindow"),
      title: "Enable Time Window",
      stepId: "grouping",
      fieldType: FormFieldSchemaType.Checkbox,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
    {
      field: selectColumn<TModel>("timeWindowMinutes"),
      title: "Time Window (minutes)",
      stepId: "grouping",
      fieldType: FormFieldSchemaType.Number,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
    {
      field: selectColumn<TModel>("enableReopenWindow"),
      title: "Enable Reopen Window",
      stepId: "grouping",
      fieldType: FormFieldSchemaType.Checkbox,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
    {
      field: selectColumn<TModel>("reopenWindowMinutes"),
      title: "Reopen Window (minutes)",
      stepId: "grouping",
      fieldType: FormFieldSchemaType.Number,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
    {
      field: selectColumn<TModel>("enableResolveDelay"),
      title: "Enable Resolve Delay",
      stepId: "grouping",
      fieldType: FormFieldSchemaType.Checkbox,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
    {
      field: selectColumn<TModel>("resolveDelayMinutes"),
      title: "Resolve Delay (minutes)",
      stepId: "grouping",
      fieldType: FormFieldSchemaType.Number,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
    {
      field: selectColumn<TModel>("enableInactivityTimeout"),
      title: "Enable Inactivity Timeout",
      stepId: "grouping",
      fieldType: FormFieldSchemaType.Checkbox,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
    {
      field: selectColumn<TModel>("inactivityTimeoutMinutes"),
      title: "Inactivity Timeout (minutes)",
      stepId: "grouping",
      fieldType: FormFieldSchemaType.Number,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
  ];
};

/*
 * The rule's own columns behind Wait for more incidents (getMinimumCountFormField),
 * named after what the rule counts. Never drawn, but registered, so the form
 * reads them when it opens a rule and sends them when it saves one.
 */
export const getMinimumCountColumnFormFields: <TModel extends BaseModel>(
  kind: GroupingRuleKind,
) => Array<ModelField<TModel>> = <TModel extends BaseModel>(
  kind: GroupingRuleKind,
): Array<ModelField<TModel>> => {
  const names: MinimumCountFieldNames = MINIMUM_COUNT_FIELD_NAMES[kind];

  return [
    {
      field: selectColumn<TModel>(names.enabled),
      title: GROUPING_RULE_COPY.minimumCountTitle[kind],
      stepId: "grouping",
      fieldType: FormFieldSchemaType.Checkbox,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
    {
      field: selectColumn<TModel>(names.count),
      title: GROUPING_RULE_COPY.minimumCountLabel[kind],
      stepId: "grouping",
      fieldType: FormFieldSchemaType.Number,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
  ];
};

/*
 * A rule's old default assignee (see EPISODE_OWNERS_FIELD_KEY in
 * GroupingRuleSetup). The form no longer asks for one, but a rule saved with
 * it keeps it, so its two columns are registered - never drawn - for the
 * edit form to read and, once somebody settles it, clear.
 */
export const getLegacyDefaultAssigneeColumnFormFields: <
  TModel extends BaseModel,
>() => Array<ModelField<TModel>> = <TModel extends BaseModel>(): Array<
  ModelField<TModel>
> => {
  return [
    {
      field: selectColumn<TModel>(LEGACY_DEFAULT_ASSIGNEE_TEAM_COLUMN),
      title: "Default Assign To Team ID",
      stepId: "grouping",
      fieldType: FormFieldSchemaType.ObjectID,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
    {
      field: selectColumn<TModel>(LEGACY_DEFAULT_ASSIGNEE_USER_COLUMN),
      title: "Default Assign To User ID",
      stepId: "grouping",
      fieldType: FormFieldSchemaType.ObjectID,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
  ];
};

/*
 * The line under Episode Owners that names a rule's old default assignee,
 * with Add as owners and Remove - only while the rule still has one. Folded,
 * it is a chip with its name on the More fields header, so an edit form
 * never hides that the rule still has one.
 */
export const getLegacyDefaultAssigneeFormField: <TModel extends BaseModel>(
  options: FoldedGroupingRuleFieldOptions<TModel>,
) => ModelField<TModel> = <TModel extends BaseModel>(
  options: FoldedGroupingRuleFieldOptions<TModel>,
): ModelField<TModel> => {
  return {
    overrideField: {
      defaultAssignToUserId: true,
    },
    overrideFieldKey: LEGACY_DEFAULT_ASSIGNEE_FIELD_KEY,
    formOnly: true,
    title: GROUPING_RULE_COPY.legacyAssigneeTitle,
    stepId: "grouping",
    collapsibleSection: options.collapsibleSection,
    sectionTitle: options.sectionTitle,
    fieldType: FormFieldSchemaType.CustomComponent,
    customElementDrawsOwnLabel: true,
    required: false,
    spanFullRow: true,
    dataTestId: "legacy-default-assignee-field",
    // Only while the rule still has one: never on a new rule.
    showIf: (values: FormValues<TModel>): boolean => {
      return getLegacyDefaultAssignee(asValues(values)) !== null;
    },
    // Its names are looked up when it is drawn: the chip has its name alone.
    getFoldedValue: (values: FormValues<TModel>): string | null => {
      return getLegacyDefaultAssignee(asValues(values)) ? "" : null;
    },
    onChange: (
      value: unknown,
      currentValues: FormValues<TModel>,
      setNewFormValues: (values: FormValues<TModel>) => void,
    ): void => {
      if (!isLegacyDefaultAssigneeChange(value)) {
        return;
      }

      setNewFormValues({
        ...currentValues,
        ...getValuesForLegacyDefaultAssigneeChange({
          values: asValues(currentValues),
          change: value,
        }),
      } as FormValues<TModel>);
    },
    getCustomElement: (
      values: FormValues<TModel>,
      props: CustomElementProps,
    ): ReactElement => {
      const assignee: LegacyDefaultAssignee | null = getLegacyDefaultAssignee(
        asValues(values),
      );

      if (!assignee) {
        return <></>;
      }

      return (
        <LegacyDefaultAssigneeNote
          assignee={assignee}
          onChange={(change: LegacyDefaultAssigneeChange): void => {
            props.onChange?.(change);
          }}
        />
      );
    },
  };
};

/*
 * Flapping detection & cooldown control for Alert Grouping Rules (issue #13248).
 * Folded under Episode Lifecycle in More fields; when turned on, shows its
 * summary on the folded header ("3 alerts / 15 minutes, 15 minutes cooldown").
 */
export const getAlertFlappingFormField: <TModel extends BaseModel>(
  options: FoldedGroupingRuleFieldOptions<TModel>,
) => ModelField<TModel> = <TModel extends BaseModel>(
  options: FoldedGroupingRuleFieldOptions<TModel>,
): ModelField<TModel> => {
  return {
    overrideField: {
      enableFlappingDetection: true,
    },
    overrideFieldKey: FLAPPING_SETTING_FIELD_KEY,
    formOnly: true,
    title: GROUPING_RULE_COPY.flappingDetectionTitle,
    stepId: "grouping",
    collapsibleSection: options.collapsibleSection,
    sectionTitle: options.sectionTitle,
    fieldType: FormFieldSchemaType.CustomComponent,
    customElementDrawsOwnLabel: true,
    required: false,
    spanFullRow: true,
    getDefaultValue: carrierDefaultValue,
    getFoldedValue: (values: FormValues<TModel>): string | null => {
      const v: Values = asValues(values);
      return getFlappingFoldedValue({
        enabled: v["enableFlappingDetection"],
        alertCountThreshold: v["flappingAlertCountThreshold"],
        windowMinutes: v["flappingWindowMinutes"],
        cooldownMinutes: v["flappingCooldownMinutes"],
        translate: translateGroupingRuleText,
      });
    },
    customValidation: (values: FormValues<TModel>): string | null => {
      const v: Values = asValues(values);
      return getFlappingValidationError({
        enabled: v["enableFlappingDetection"],
        alertCountThreshold: v["flappingAlertCountThreshold"],
        windowMinutes: v["flappingWindowMinutes"],
        cooldownMinutes: v["flappingCooldownMinutes"],
        translate: translateGroupingRuleText,
      });
    },
    onChange: (
      value: unknown,
      currentValues: FormValues<TModel>,
      setNewFormValues: (values: FormValues<TModel>) => void,
    ): void => {
      const setting: FlappingSettingValue = value as FlappingSettingValue;

      setNewFormValues({
        ...currentValues,
        enableFlappingDetection: setting.enabled,
        flappingAlertCountThreshold: setting.alertCountThreshold,
        flappingWindowMinutes: setting.windowMinutes,
        flappingCooldownMinutes: setting.cooldownMinutes,
      } as FormValues<TModel>);
    },
    getCustomElement: (
      values: FormValues<TModel>,
      props: CustomElementProps,
    ): ReactElement => {
      const v: Values = asValues(values);
      const display: FlappingDisplayValue = getFlappingDisplay({
        enabled: v["enableFlappingDetection"],
        alertCountThreshold: v["flappingAlertCountThreshold"],
        windowMinutes: v["flappingWindowMinutes"],
        cooldownMinutes: v["flappingCooldownMinutes"],
      });

      return (
        <FlappingSettingField
          enabled={display.enabled}
          alertCountThreshold={display.alertCountThreshold}
          windowMinutes={display.windowMinutes}
          cooldownMinutes={display.cooldownMinutes}
          error={props.error}
          dataTestId="flapping-setting"
          onBlur={props.onBlur}
          onChange={(setting: FlappingSettingValue): void => {
            props.onChange?.(setting);
          }}
        />
      );
    },
  };
};

/*
 * Hidden column registrations behind FlappingSettingField so edit forms load
 * and save all four flapping columns on AlertGroupingRule.
 */
export const getAlertFlappingColumnFormFields: <
  TModel extends BaseModel,
>() => Array<ModelField<TModel>> = <TModel extends BaseModel>(): Array<
  ModelField<TModel>
> => {
  return [
    {
      field: selectColumn<TModel>("enableFlappingDetection"),
      title: GROUPING_RULE_COPY.flappingDetectionTitle,
      stepId: "grouping",
      fieldType: FormFieldSchemaType.Checkbox,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
    {
      field: selectColumn<TModel>("flappingAlertCountThreshold"),
      title: GROUPING_RULE_COPY.flappingAlertCountLabel,
      stepId: "grouping",
      fieldType: FormFieldSchemaType.Number,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
    {
      field: selectColumn<TModel>("flappingWindowMinutes"),
      title: GROUPING_RULE_COPY.flappingWindowLabel,
      stepId: "grouping",
      fieldType: FormFieldSchemaType.Number,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
    {
      field: selectColumn<TModel>("flappingCooldownMinutes"),
      title: GROUPING_RULE_COPY.flappingCooldownLabel,
      stepId: "grouping",
      fieldType: FormFieldSchemaType.Number,
      required: false,
      showIf: (): boolean => {
        return false;
      },
    },
  ];
};
