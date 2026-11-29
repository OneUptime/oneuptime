import { CodeEditorActions } from "../CodeEditor/CodeEditor";
import DetailListSkeleton from "../Skeleton/DetailListSkeleton";
import DictionaryForm, { ValueType } from "../Dictionary/Dictionary";
import ErrorMessage from "../ErrorMessage/ErrorMessage";
import BasicForm, { FormProps } from "../Forms/BasicForm";
import Validation from "../Forms/Validation";
import FormFieldSchemaType from "../Forms/Types/FormFieldSchemaType";
import {
  CustomElementProps,
  FormFieldCollapsibleSection,
} from "../Forms/Types/Field";
import { getAdvancedFormSection } from "../Forms/Utils/AdvancedFormSection";
import FormValues from "../Forms/Types/FormValues";
import ChoiceSettingField from "./Choice/ChoiceSettingField";
import ConditionEditor from "./Condition/ConditionEditor";
import CustomFieldNameInput from "./CustomFields/CustomFieldNameInput";
import CustomFieldsArgumentEditor from "./CustomFields/CustomFieldsArgumentEditor";
import LinkedRecordField from "./LinkedRecord/LinkedRecordField";
import RecordListField from "./RecordList/RecordListField";
import { getRecordListKind } from "./RecordList/RecordListKinds";
import SwitchEditor from "./Switch/SwitchEditor";
import { OutputConnections } from "./Switch/SwitchModel";
import CronScheduleField from "./CronScheduleField";
import JsonBodyEditor from "./JsonBodyEditor";
import WorkspaceChannelPicker, {
  WorkspacePickerKind,
} from "./WorkspaceChannelPicker";
import ModelColumnEditor, {
  ModelColumnEditorMode,
  RecordIntent,
} from "./ModelColumnEditor";
import ModelFieldPicker, { FieldPickerMode } from "./ModelFieldPicker";
import {
  ArgumentFormFieldType,
  componentInputTypeToFormFieldType,
  parseStringDictionaryValue,
} from "./Utils";
import {
  ArgumentControl,
  argumentControlFor,
} from "./ValuePicker/ArgumentControl";
import InsertValueButton from "./ValuePicker/InsertValueButton";
import { StepValueSources } from "./ValuePicker/StepGraph";
import {
  containsTemplateExpression,
  referenceForJSON,
} from "./ValuePicker/TemplateText";
import { ValuePickerProvider } from "./ValuePicker/ValuePickerContext";
import ValueSingleField, {
  ValueSingleFieldKind,
} from "./ValuePicker/ValueSingleField";
import { ValueSuggestionSource } from "./ValuePicker/ValueSuggestion";
import ValueTextField from "./ValuePicker/ValueTextField";
import { WorkflowViewOnlyContext } from "./WorkflowViewOnly";
import WorkflowViewOnlyFieldset from "./WorkflowViewOnlyFieldset";
import Dictionary from "../../../Types/Dictionary";
import Email from "../../../Types/Email";
import Exception from "../../../Types/Exception/Exception";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import URL from "../../../Types/API/URL";
import {
  Argument,
  ComponentInputType,
  NodeDataProp,
  isArgumentRequired,
  isArgumentShown,
  isJSON5ToleratedInputType,
} from "../../../Types/Workflow/Component";
import ComponentID from "../../../Types/Workflow/ComponentID";
import { isCreateOrUpdateTrigger } from "../../../Types/Workflow/CreateOrUpdateTrigger";
import { DropdownOption } from "../Dropdown/Dropdown";
import { PeoplePickerKind } from "../PeoplePicker/PeoplePickerTypes";
import {
  RecordChoiceDropdownModal,
  getRecordChoiceDropdownModal,
  getRecordChoiceSource,
  getRecordChoiceTypesReadWhole,
  loadRecordChoices,
} from "./RecordChoices";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useContext,
  useEffect,
  useRef,
  useState,
} from "react";
import {
  translatableTerm,
  translateText,
  Translator,
  translationKey,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";

export interface ComponentProps {
  component: NodeDataProp;
  onHasFormValidationErrors: (values: Dictionary<boolean>) => void;
  workflowId: ObjectID;
  graphComponents: Array<NodeDataProp>;
  /*
   * Which steps run before and after this one (ValuePicker/StepGraph). The
   * value picker only offers the ones before. Without it, every other step.
   */
  valueSources?: StepValueSources | undefined;
  /*
   * Where the value picker's values come from: the steps before this one,
   * what they held the last times they ran, and the variables, unless a
   * caller says otherwise.
   */
  valueSuggestionSources?: Array<ValueSuggestionSource> | undefined;
  /*
   * The workflow's webhook URL, when the reader may see it. A step after a
   * Webhook that nothing has called yet offers a test request to copy.
   */
  webhookUrl?: string | undefined;
  /*
   * The steps each of this step's outputs leads to on the canvas, by output
   * id. A Switch / Case says where each case's output leads.
   */
  outputConnections?: OutputConnections | undefined;
  /*
   * The workflow is turned off: its trigger refuses real requests, so the
   * value picker says a test run fills a Webhook's fields in, and offers one
   * (onTestRun) where it can.
   */
  isWorkflowOff?: boolean | undefined;
  onTestRun?: (() => void) | undefined;
  onFormChange: (value: NodeDataProp) => void;
}

// The Fields to watch of On Update and On Create or Update, as stored.
const WATCHED_FIELDS_ARGUMENT_ID: string = "listen-on";

const SINGLE_FIELD_KINDS: Partial<
  Record<ArgumentControl, ValueSingleFieldKind>
> = {
  [ArgumentControl.Number]: ValueSingleFieldKind.Number,
  [ArgumentControl.Password]: ValueSingleFieldKind.Password,
  [ArgumentControl.Boolean]: ValueSingleFieldKind.Boolean,
  [ArgumentControl.Date]: ValueSingleFieldKind.Date,
  [ArgumentControl.DateTime]: ValueSingleFieldKind.DateTime,
};

type DescribeArgumentFunction = (
  translator: Translator,
  arg: Argument,
  // The step's settings as they are now, for one another can make optional.
  values?: JSONObject | undefined,
) => string;

// "Required. Where the email is sent." - the step's own words after the first.
export const REQUIRED_ARGUMENT_HELP: string = translationKey(
  "Required. {{description}}",
);
export const OPTIONAL_ARGUMENT_HELP: string = translationKey(
  "Optional. {{description}}",
);

/*
 * A setting's help: whether it is required, then what it is for. Under the
 * label for most settings, and under a switch's name beside it. Whether it
 * is required is read as the step is set up now (isArgumentRequired):
 * Create One Incident's JSON Object is optional once a template is picked.
 */
const describeArgument: DescribeArgumentFunction = (
  translator: Translator,
  arg: Argument,
  values?: JSONObject | undefined,
): string => {
  return translator.translateTemplate(
    isArgumentRequired(arg, values)
      ? REQUIRED_ARGUMENT_HELP
      : OPTIONAL_ARGUMENT_HELP,
    { description: translatableTerm(arg.description) },
  );
};

type ValidateTypedValueFunction = (
  type: ComponentInputType,
  value: unknown,
) => string | null;

/*
 * The checks a URL or an email box made of what was typed in it. They only
 * apply to a value typed out in full: one with a reference in it is not
 * known until the step runs.
 */
export const validateTypedValue: ValidateTypedValueFunction = (
  type: ComponentInputType,
  value: unknown,
): string | null => {
  if (typeof value !== "string" || value.trim() === "") {
    return null;
  }

  if (containsTemplateExpression(value)) {
    return null;
  }

  if (type === ComponentInputType.URL) {
    try {
      URL.fromString(value.trim());
    } catch (err: unknown) {
      return err instanceof Exception
        ? err.getMessage()
        : (translateText("URL is not valid.") as string);
    }
  }

  if (type === ComponentInputType.Email && !Email.isValid(value.trim())) {
    return translateText("Email is not valid.") as string;
  }

  return null;
};

const ArgumentsForm: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const formRef: React.MutableRefObject<FormProps<
    FormValues<JSONObject>
  > | null> = useRef<FormProps<FormValues<JSONObject>> | null>(null);
  const [component, setComponent] = useState<NodeDataProp>(props.component);
  const [hasFormValidationErrors, setHasFormValidationErrors] = useState<
    Dictionary<boolean>
  >({});

  /*
   * A step opened to be read, by someone who may not change the workflow
   * (WorkflowViewOnly): every setting is shown as it is and cannot be
   * changed, one by one, so that what only reads a setting stays usable.
   *
   *   - A setting the form draws itself is locked (Field.disabled): a list
   *     to pick from or a text box is disabled, and a code box shows its
   *     code to be read - selected, scrolled and copied with its own Copy.
   *   - A setting drawn here is drawn inside WorkflowViewOnlyFieldset, which
   *     disables every control in it - unless it shows itself read only: a
   *     value box (ValueTextField) is read and selected as it is, and the
   *     field list and the record editor show their JSON in a code box to
   *     read and copy (ModelFieldPicker, ModelColumnEditor). If / Else and
   *     Switch / Case hold their own controls still, and their Compare as
   *     still opens (Condition/ConditionEditor, Switch/SwitchEditor).
   *   - The More fields fold still opens: it only shows what is folded.
   *   - Nothing takes the focus on its own: there is nothing to type.
   *
   * The whole form used to sit in one disabled fieldset, which disabled a
   * code box's Copy and the More fields fold with everything else, so the
   * settings folded there could not be read at all.
   */
  const isViewOnly: boolean = useContext(WorkflowViewOnlyContext);

  /*
   * Arguments flagged isAdvanced are folded under More fields, as every
   * form's rarely needed options are (getAdvancedFormSection), so the
   * settings panel opens on the two or three fields that actually decide
   * what the step does rather than on every knob it has. The folded header
   * names them and shows the ones that hold a value, so an existing
   * configuration is never hidden from the person who comes back to read
   * it. A required argument is never folded, however it is flagged: it
   * belongs with the fields a step cannot do without.
   */
  const collapsibleAdvancedArguments: Array<Argument> = (
    component.metadata.arguments || []
  ).filter((arg: Argument) => {
    return Boolean(arg.isAdvanced) && !arg.required;
  });

  // One More fields section for the step's folded arguments.
  const moreFieldsSection: FormFieldCollapsibleSection<JSONObject> =
    getAdvancedFormSection<JSONObject>({ id: "workflow-step-more-fields" });

  const isCollapsibleAdvanced: (arg: Argument) => boolean = (
    arg: Argument,
  ): boolean => {
    return collapsibleAdvancedArguments.some((advancedArg: Argument) => {
      return advancedArg.id === arg.id;
    });
  };

  /*
   * StringDictionary arguments render as key/value rows, and the row editor
   * needs a real object. Every workflow written before that change stored a
   * JSON string, so parse those on the way into the form. Anything
   * parseStringDictionaryValue declines stays a string and keeps the JSON
   * editor (see componentInputTypeToFormFieldType), so the two always agree.
   */
  const formInitialValues: JSONObject = { ...(component.arguments || {}) };

  for (const arg of component.metadata.arguments || []) {
    if (arg.type !== ComponentInputType.StringDictionary) {
      continue;
    }

    const parsed: JSONObject | null = parseStringDictionaryValue(
      formInitialValues[arg.id],
    );

    if (parsed !== null) {
      formInitialValues[arg.id] = parsed;
    }
  }

  /*
   * Everyday settings first, folded ones last, each group keeping its
   * declared order: the fields of a folded section are one run at the end
   * of the form.
   */
  const orderedArguments: Array<Argument> = [
    ...(component.metadata.arguments || []).filter((arg: Argument) => {
      return !isCollapsibleAdvanced(arg);
    }),
    ...collapsibleAdvancedArguments,
  ];

  /*
   * The project's records that settings picked from a list read whole: a
   * Page step's severities, the Huntress trigger's (RecordChoices). Keyed by
   * the setting's type; empty until the fetch completes. Execute Workflow's
   * Workflow and Create One Incident's Incident Template search the server
   * as they are typed in instead (getRecordChoiceDropdownModal, #10764).
   */
  const recordChoiceTypes: Array<ComponentInputType> =
    getRecordChoiceTypesReadWhole(component.metadata.arguments);
  const recordChoiceTypesKey: string = recordChoiceTypes.join("|");

  const [recordChoices, setRecordChoices] = useState<
    Partial<Record<ComponentInputType, Array<DropdownOption>>>
  >({});
  const [isLoadingRecordChoices, setIsLoadingRecordChoices] =
    useState<boolean>(false);

  // Only a step with a setting picked from a list waits for its records.
  const isWaitingForRecordChoices: boolean =
    recordChoiceTypes.length > 0 && isLoadingRecordChoices;

  useEffect(() => {
    if (recordChoiceTypes.length === 0) {
      /*
       * A step with no such setting waits for nothing - even when the step
       * shown before it was still fetching its list.
       */
      setIsLoadingRecordChoices(false);
      return;
    }

    let cancelled: boolean = false;
    setIsLoadingRecordChoices(true);

    const loadChoices: () => Promise<void> = async (): Promise<void> => {
      const loaded: Partial<Record<ComponentInputType, Array<DropdownOption>>> =
        {};

      for (const type of recordChoiceTypes) {
        try {
          loaded[type] = await loadRecordChoices({
            type: type,
            workflowId: props.workflowId,
          });
        } catch {
          /*
           * Swallow: the dropdown will simply be empty and the user can try
           * again by re-opening the settings panel.
           */
          loaded[type] = [];
        }
      }

      if (!cancelled) {
        setRecordChoices(loaded);
        setIsLoadingRecordChoices(false);
      }
    };

    void loadChoices();

    return () => {
      cancelled = true;
    };
    // Only re-fetch when the component in the settings panel changes identity.
  }, [component.id, recordChoiceTypesKey]);

  useEffect(() => {
    props.onHasFormValidationErrors(hasFormValidationErrors);
  }, [hasFormValidationErrors]);

  useEffect(() => {
    props.onFormChange(component);
  }, [component]);

  type FieldForArgumentFunction = (
    arg: Argument,
    argIndex: number,
  ) => ArgumentFormFieldType & {
    getCustomElement?: (
      values: FormValues<JSONObject>,
      customProps: CustomElementProps,
    ) => ReactElement | undefined;
    codeEditorToolbarActions?:
      | ((editor: CodeEditorActions) => ReactNode)
      | undefined;
    customElementDrawsOwnLabel?: boolean | undefined;
    // A setting that words its own help (a field list), in place of the usual.
    description?: string | undefined;
  };

  const fieldForArgument: FieldForArgumentFunction = (
    arg: Argument,
    argIndex: number,
  ) => {
    const storedValue: unknown =
      component.arguments && component.arguments[arg.id]
        ? component.arguments[arg.id]
        : null;

    /*
     * Database Select args - a record step's Fields to pass on, and the On
     * Update trigger's Fields to watch - are chips picked from the model's
     * fields (ModelFieldPicker), instead of a raw JSON textarea. We need a
     * tableName on the component metadata to fetch the column list; without
     * it, fall back to the JSON editor.
     */
    if (
      arg.type === ComponentInputType.Select &&
      Boolean(component.metadata.tableName)
    ) {
      return {
        fieldType: FormFieldSchemaType.CustomComponent,
        /*
         * A field list's help is what the list is for, without the
         * "Optional." or "Required." every other setting's help starts with.
         * Fields to watch already reads "(Optional)" beside its name and
         * says what leaving it empty does, and both lists say what empty
         * means in the list itself; "Optional. ... Leave it empty to ..."
         * under "(Optional)" said one thing three times.
         */
        description: arg.description,
        getCustomElement: (
          _values: FormValues<JSONObject>,
          customProps: CustomElementProps,
        ): ReactElement => {
          // Honours a view itself: its chips held still, its JSON to read.
          return (
            <ModelFieldPicker
              tableName={component.metadata.tableName as string}
              mode={
                arg.id === WATCHED_FIELDS_ARGUMENT_ID
                  ? FieldPickerMode.Watch
                  : FieldPickerMode.PassOn
              }
              /*
               * On Create or Update runs for every new record whatever its
               * Fields to watch hold: they narrow the updates only.
               */
              createAlwaysRuns={
                arg.id === WATCHED_FIELDS_ARGUMENT_ID &&
                isCreateOrUpdateTrigger(component.metadata)
              }
              initialValue={customProps.initialValue}
              onChange={(value: string) => {
                void customProps.onChange?.(value);
              }}
              onBlur={customProps.onBlur}
              placeholder={customProps.placeholder}
              error={customProps.error}
              tabIndex={customProps.tabIndex}
              ariaLabelledby={customProps.ariaLabelledby}
            />
          );
        },
      };
    }

    /*
     * Query arguments (which records does this act on) and the write payload
     * (which values does it set) are both keyed on the model's columns, so
     * both get the row editor backed by the model schema. Same tableName
     * requirement as the field picker.
     *
     * The write payload is typed JSON, not BaseModel: Create One's "json" and
     * Update's "data" are declared ComponentInputType.JSON in
     * Types/Workflow/Components/BaseModel, and BaseModel appears there only as
     * a *return* value. Retyping those arguments would move them into
     * JSON5_TOLERANT_INPUT_TYPES and change how RunWorkflow parses them, so
     * the predicate is widened instead.
     *
     * tableName is set only by the database component generator, and the
     * only JSON-typed arguments on those components are the two above, so
     * this cannot reach a JSON argument on any other component.
     *
     * JSONArray (Create Many) is deliberately not included: it holds a list
     * of records, which rows cannot represent.
     *
     * Each of the row editor's value cells is a value picker of its own.
     */
    const columnEditorMode: ModelColumnEditorMode | undefined = !component
      .metadata.tableName
      ? undefined
      : arg.type === ComponentInputType.Query
        ? ModelColumnEditorMode.Query
        : arg.type === ComponentInputType.JSON ||
            arg.type === ComponentInputType.BaseModel
          ? ModelColumnEditorMode.Record
          : undefined;

    if (columnEditorMode) {
      return {
        fieldType: FormFieldSchemaType.CustomComponent,
        getCustomElement: (
          _values: FormValues<JSONObject>,
          customProps: CustomElementProps,
        ): ReactElement => {
          // Honours a view itself: its rows held still, its JSON to read.
          return (
            <ModelColumnEditor
              tableName={component.metadata.tableName as string}
              mode={columnEditorMode}
              /*
               * A create writes a whole record, so it opens with a row for
               * every column it must be given. An update legitimately writes
               * one column. The create payload is the argument called "json"
               * (BaseModel components); an update's is "data".
               */
              recordIntent={
                arg.id === "json" ? RecordIntent.Create : RecordIntent.Update
              }
              initialValue={customProps.initialValue}
              onChange={(value: string) => {
                void customProps.onChange?.(value);
              }}
              placeholder={customProps.placeholder}
              error={customProps.error}
              tabIndex={customProps.tabIndex}
            />
          );
        },
      };
    }

    /*
     * The Schedule trigger's CronTab argument gets a dedicated cron picker
     * (presets, custom expression with live preview, or a variable) instead
     * of a bare dropdown.
     */
    if (arg.type === ComponentInputType.CronTab) {
      return {
        fieldType: FormFieldSchemaType.CustomComponent,
        getCustomElement: (
          _values: FormValues<JSONObject>,
          customProps: CustomElementProps,
        ): ReactElement => {
          return (
            <WorkflowViewOnlyFieldset>
              <CronScheduleField
                initialValue={customProps.initialValue as string | null}
                onChange={(value: string) => {
                  void customProps.onChange?.(value);
                }}
                placeholder={customProps.placeholder}
                error={customProps.error}
                tabIndex={customProps.tabIndex}
              />
            </WorkflowViewOnlyFieldset>
          );
        },
      };
    }

    /*
     * A setting that holds a record's custom fields and nothing else: each of
     * them by name, with its own control.
     */
    if (arg.customFieldsOf) {
      const customFieldsOf: string = arg.customFieldsOf;

      return {
        fieldType: FormFieldSchemaType.CustomComponent,
        getCustomElement: (
          _values: FormValues<JSONObject>,
          customProps: CustomElementProps,
        ): ReactElement => {
          // Honours a view itself: its rows held still, its JSON to read.
          return (
            <CustomFieldsArgumentEditor
              tableName={customFieldsOf}
              initialValue={customProps.initialValue}
              onChange={(value: string) => {
                void customProps.onChange?.(value);
              }}
              placeholder={customProps.placeholder}
              error={customProps.error}
              tabIndex={customProps.tabIndex}
            />
          );
        },
      };
    }

    // A setting that names one of a record's custom fields.
    if (arg.customFieldNameOf) {
      const customFieldNameOf: string = arg.customFieldNameOf;

      return {
        fieldType: FormFieldSchemaType.CustomComponent,
        getCustomElement: (
          values: FormValues<JSONObject>,
          customProps: CustomElementProps,
        ): ReactElement => {
          return (
            <WorkflowViewOnlyFieldset>
              <CustomFieldNameInput
                tableName={customFieldNameOf}
                value={(values as JSONObject)[arg.id]}
                onChange={(value: string) => {
                  void customProps.onChange?.(value);
                }}
                placeholder={customProps.placeholder}
                ariaLabelledby={customProps.ariaLabelledby}
                error={customProps.error}
                onBlur={customProps.onBlur}
                dataTestId={`workflow-argument-${arg.id}`}
              />
            </WorkflowViewOnlyFieldset>
          );
        },
      };
    }

    /*
     * A setting that names the project's records: the records by name, with
     * { } beside them for a value from an earlier step.
     */
    if (arg.linkedTable) {
      const linkedTable: string = arg.linkedTable;

      return {
        fieldType: FormFieldSchemaType.CustomComponent,
        getCustomElement: (
          values: FormValues<JSONObject>,
          customProps: CustomElementProps,
        ): ReactElement => {
          return (
            <WorkflowViewOnlyFieldset>
              <LinkedRecordField
                tableName={linkedTable}
                value={(values as JSONObject)[arg.id]}
                onChange={(value: string) => {
                  void customProps.onChange?.(value);
                }}
                isList={arg.isLinkedList}
                allowsAnyText={arg.linkedAllowsAnyText}
                ariaLabelledby={customProps.ariaLabelledby}
                placeholder={customProps.placeholder}
                error={customProps.error}
                autoFocus={argIndex === 0 && !isViewOnly}
                tabIndex={customProps.tabIndex}
                dataTestId={`workflow-argument-${arg.id}`}
                onBlur={customProps.onBlur}
              />
            </WorkflowViewOnlyFieldset>
          );
        },
      };
    }

    const control: ArgumentControl = argumentControlFor({
      type: arg.type,
      value: storedValue,
      isRowsDictionary:
        arg.type === ComponentInputType.StringDictionary &&
        parseStringDictionaryValue(storedValue) !== null,
    });

    /*
     * The first setting takes the focus as the dialog opens, as BasicForm
     * gives it to a first text box: the keyboard starts where the step is set
     * up. Not in a view, where there is nothing to type.
     */
    const autoFocus: boolean = argIndex === 0 && !isViewOnly;

    /*
     * Connected workspace pickers for Slack and Microsoft Teams steps: when
     * the project already has Slack or Microsoft Teams connected, offer a
     * dropdown of channels / teams while still allowing typed values or
     * {{...}} expressions.
     */
    const workspacePickerKind: WorkspacePickerKind | null =
      component.metadata.id === ComponentID.SlackSendMessageToChannel &&
      arg.id === "channel-name"
        ? WorkspacePickerKind.SlackChannel
        : component.metadata.id ===
              ComponentID.MicrosoftTeamsSendMessageToChannel &&
            arg.id === "team-id"
          ? WorkspacePickerKind.MicrosoftTeamsTeam
          : component.metadata.id ===
                ComponentID.MicrosoftTeamsSendMessageToChannel &&
              arg.id === "channel-name"
            ? WorkspacePickerKind.MicrosoftTeamsChannel
            : null;

    if (workspacePickerKind) {
      return {
        fieldType: FormFieldSchemaType.CustomComponent,
        getCustomElement: (
          values: FormValues<JSONObject>,
          customProps: CustomElementProps,
        ): ReactElement => {
          const teamIdValue: unknown = (values as JSONObject)["team-id"];

          return (
            <WorkspaceChannelPicker
              kind={workspacePickerKind}
              value={(values as JSONObject)[arg.id]}
              teamId={typeof teamIdValue === "string" ? teamIdValue : undefined}
              onChange={(value: string) => {
                void customProps.onChange?.(value);
              }}
              placeholder={customProps.placeholder}
              ariaLabelledby={customProps.ariaLabelledby}
              error={customProps.error}
              autoFocus={autoFocus}
              tabIndex={customProps.tabIndex}
              dataTestId={`workflow-argument-${arg.id}`}
              onBlur={customProps.onBlur}
            />
          );
        },
      };
    }

    /*
     * Key-Value JSON Body builder for JSON arguments on non-database steps
     * (such as API request-body, Execute Workflow arguments, Run Runbook
     * inputs), with a one-click toggle to Raw JSON.
     */
    if (arg.type === ComponentInputType.JSON && !component.metadata.tableName) {
      return {
        fieldType: FormFieldSchemaType.CustomComponent,
        getCustomElement: (
          _values: FormValues<JSONObject>,
          customProps: CustomElementProps,
        ): ReactElement => {
          return (
            <JsonBodyEditor
              argumentId={arg.id}
              argumentName={arg.name}
              allowJSON5={isJSON5ToleratedInputType(arg.type)}
              initialValue={customProps.initialValue}
              onChange={(value: string) => {
                void customProps.onChange?.(value);
              }}
              onBlur={customProps.onBlur}
              ariaLabelledby={customProps.ariaLabelledby}
              placeholder={customProps.placeholder}
              error={customProps.error}
              tabIndex={customProps.tabIndex}
            />
          );
        },
      };
    }

    if (
      control === ArgumentControl.Text ||
      control === ArgumentControl.MultiLineText
    ) {
      return {
        fieldType: FormFieldSchemaType.CustomComponent,
        getCustomElement: (
          _values: FormValues<JSONObject>,
          customProps: CustomElementProps,
        ): ReactElement => {
          // Shows itself read only in a view (TemplateTextEditor).
          return (
            <ValueTextField
              value={customProps.initialValue}
              onChange={(value: string) => {
                void customProps.onChange?.(value);
              }}
              multiline={control === ArgumentControl.MultiLineText}
              placeholder={customProps.placeholder}
              ariaLabelledby={customProps.ariaLabelledby}
              error={customProps.error}
              autoFocus={autoFocus}
              tabIndex={customProps.tabIndex}
              dataTestId={`workflow-argument-${arg.id}`}
              onBlur={customProps.onBlur}
            />
          );
        },
      };
    }

    /*
     * Who a Page step pages: the project's people, teams, on-call schedules
     * or on-call policies, picked by name, and any values from earlier
     * steps beside them (RecordList/RecordListField).
     */
    const recordListKind: PeoplePickerKind | null = getRecordListKind(arg.type);

    if (control === ArgumentControl.RecordList && recordListKind) {
      return {
        fieldType: FormFieldSchemaType.CustomComponent,
        getCustomElement: (
          values: FormValues<JSONObject>,
          customProps: CustomElementProps,
        ): ReactElement => {
          return (
            <WorkflowViewOnlyFieldset>
              <RecordListField
                kind={recordListKind}
                value={(values as JSONObject)[arg.id]}
                onChange={(value: Array<string>) => {
                  void customProps.onChange?.(value);
                }}
                ariaLabelledby={customProps.ariaLabelledby}
                error={customProps.error}
                dataTestId={`workflow-argument-${arg.id}`}
                onBlur={customProps.onBlur}
              />
            </WorkflowViewOnlyFieldset>
          );
        },
      };
    }

    /*
     * A choice of a few answers - what a Page step's page is about - with
     * every answer and what it means on the page (Choice/ChoiceSettingField).
     */
    if (control === ArgumentControl.ChoiceRows && (arg.choices || []).length) {
      return {
        fieldType: FormFieldSchemaType.CustomComponent,
        getCustomElement: (
          values: FormValues<JSONObject>,
          customProps: CustomElementProps,
        ): ReactElement => {
          return (
            <WorkflowViewOnlyFieldset>
              <ChoiceSettingField
                argument={arg}
                value={(values as JSONObject)[arg.id]}
                onChange={(value: string) => {
                  void customProps.onChange?.(value);
                }}
                dataTestId={`workflow-argument-${arg.id}`}
              />
            </WorkflowViewOnlyFieldset>
          );
        },
      };
    }

    const singleKind: ValueSingleFieldKind | undefined =
      SINGLE_FIELD_KINDS[control];

    if (singleKind) {
      /*
       * A switch is one row, as a switch field is everywhere else: the
       * switch, its name beside it and its help under the name. The form
       * draws no label above it.
       */
      const isSwitch: boolean = singleKind === ValueSingleFieldKind.Boolean;

      return {
        fieldType: FormFieldSchemaType.CustomComponent,
        customElementDrawsOwnLabel: isSwitch,
        getCustomElement: (
          _values: FormValues<JSONObject>,
          customProps: CustomElementProps,
        ): ReactElement => {
          return (
            <WorkflowViewOnlyFieldset>
              <ValueSingleField
                kind={singleKind}
                title={isSwitch ? arg.name : undefined}
                description={
                  isSwitch ? describeArgument(translator, arg) : undefined
                }
                value={
                  singleKind === ValueSingleFieldKind.Boolean
                    ? component.arguments?.[arg.id]
                    : customProps.initialValue
                }
                onChange={(value: string | boolean) => {
                  void customProps.onChange?.(value);
                }}
                placeholder={customProps.placeholder}
                ariaLabelledby={customProps.ariaLabelledby}
                error={customProps.error}
                autoFocus={autoFocus}
                tabIndex={customProps.tabIndex}
                dataTestId={`workflow-argument-${arg.id}`}
                onBlur={customProps.onBlur}
              />
            </WorkflowViewOnlyFieldset>
          );
        },
      };
    }

    /*
     * Request headers and the like, as key/value rows: each value can be a
     * value from an earlier step or a variable - an Authorization header from
     * a secret variable is the usual one.
     */
    if (control === ArgumentControl.KeyValueRows) {
      return {
        fieldType: FormFieldSchemaType.CustomComponent,
        getCustomElement: (
          _values: FormValues<JSONObject>,
          customProps: CustomElementProps,
        ): ReactElement => {
          return (
            <WorkflowViewOnlyFieldset>
              <DictionaryForm
                keyPlaceholder="Key"
                valuePlaceholder="Value"
                addButtonSuffix={arg.name}
                // A view shows the rows, with no Add or Delete beside them.
                readOnly={isViewOnly}
                valueTypes={[
                  ValueType.Text,
                  ValueType.Number,
                  ValueType.Boolean,
                ]}
                initialValue={
                  customProps.initialValue &&
                  typeof customProps.initialValue === "object"
                    ? customProps.initialValue
                    : {}
                }
                onChange={(value: Dictionary<unknown>) => {
                  void customProps.onChange?.(value);
                }}
                renderTextValueInput={(row: {
                  value: string;
                  onChange: (value: string) => void;
                  placeholder?: string | undefined;
                  rowIndex: number;
                }): ReactElement => {
                  return (
                    <ValueTextField
                      value={row.value}
                      onChange={row.onChange}
                      multiline={false}
                      placeholder={row.placeholder}
                      ariaLabel={translator.translateTemplate(
                        "{{name}} value {{number}}",
                        {
                          name: translatableTerm(arg.name),
                          number: row.rowIndex + 1,
                        },
                      )}
                      isAriaLabelTranslated={true}
                      dataTestId={`workflow-argument-${arg.id}-value-${row.rowIndex}`}
                    />
                  );
                }}
              />
            </WorkflowViewOnlyFieldset>
          );
        },
      };
    }

    // Everything else is chosen by type: code, JSON, toggles, dropdowns.
    const baseField: ArgumentFormFieldType & {
      codeEditorToolbarActions?:
        | ((editor: CodeEditorActions) => ReactNode)
        | undefined;
    } = componentInputTypeToFormFieldType(arg.type, storedValue);

    if (
      control === ArgumentControl.JSONCode ||
      control === ArgumentControl.HTMLCode
    ) {
      const isJSON: boolean = control === ArgumentControl.JSONCode;

      baseField.codeEditorToolbarActions = (
        editor: CodeEditorActions,
      ): ReactNode => {
        return (
          <InsertValueButton
            dataTestId={`workflow-argument-${arg.id}-insert-value`}
            onPick={(reference: string) => {
              const selection: { start: number; end: number } =
                editor.getSelection();

              /*
               * In JSON a reference goes inside quotes, which come with it
               * where the caret is not already in a string; on its own it
               * stands for the whole document.
               */
              editor.insertText(
                isJSON
                  ? referenceForJSON({
                      text: editor.getText(),
                      start: selection.start,
                      end: selection.end,
                      reference: reference,
                      allowJSON5: isJSON5ToleratedInputType(arg.type),
                    })
                  : reference,
              );
            }}
            onCloseFocus={() => {
              editor.focus();
            }}
          />
        );
      };
    }

    return baseField;
  };

  type OnArgumentsPatchFunction = (patch: JSONObject) => void;

  // A patch of the step's settings, merged into the latest ones.
  const onArgumentsPatch: OnArgumentsPatchFunction = (
    patch: JSONObject,
  ): void => {
    setComponent((current: NodeDataProp) => {
      return {
        ...current,
        arguments: {
          ...((current.arguments as JSONObject) || {}),
          ...patch,
        },
      };
    });
  };

  type OnEditorValidationChangeFunction = (hasError: boolean) => void;

  const onEditorValidationChange: OnEditorValidationChangeFunction = (
    hasError: boolean,
  ): void => {
    setHasFormValidationErrors((current: Dictionary<boolean>) => {
      return current["arguments"] === hasError
        ? current
        : { ...current, arguments: hasError };
    });
  };

  /*
   * Switch / Case is set up as a value and a list of cases, each case an
   * output of the step (Switch/SwitchEditor), not as a form. It reports
   * whether the step can be saved the way the form below does.
   */
  if (component.metadata.id === ComponentID.Switch) {
    return (
      <ValuePickerProvider
        workflowId={props.workflowId}
        component={component}
        graphComponents={props.graphComponents}
        valueSources={props.valueSources}
        sources={props.valueSuggestionSources}
        webhookUrl={props.webhookUrl}
        isWorkflowOff={props.isWorkflowOff}
        onTestRun={props.onTestRun}
      >
        <SwitchEditor
          arguments={component.arguments}
          connections={props.outputConnections}
          onChange={onArgumentsPatch}
          onValidationChange={onEditorValidationChange}
        />
      </ValuePickerProvider>
    );
  }

  /*
   * If / Else is set up as the sentence its settings make, not as a form of
   * five fields (Condition/ConditionEditor). It edits the same stored
   * settings, and reports whether the step can be saved the way the form
   * below does, under "arguments".
   */
  if (component.metadata.id === ComponentID.IfElse) {
    return (
      <ValuePickerProvider
        workflowId={props.workflowId}
        component={component}
        graphComponents={props.graphComponents}
        valueSources={props.valueSources}
        sources={props.valueSuggestionSources}
        webhookUrl={props.webhookUrl}
        isWorkflowOff={props.isWorkflowOff}
        onTestRun={props.onTestRun}
      >
        <ConditionEditor
          arguments={component.arguments}
          onChange={onArgumentsPatch}
          onValidationChange={onEditorValidationChange}
        />
      </ValuePickerProvider>
    );
  }

  return (
    <ValuePickerProvider
      workflowId={props.workflowId}
      component={component}
      graphComponents={props.graphComponents}
      valueSources={props.valueSources}
      sources={props.valueSuggestionSources}
      webhookUrl={props.webhookUrl}
      isWorkflowOff={props.isWorkflowOff}
      onTestRun={props.onTestRun}
    >
      <div>
        {component.metadata.arguments &&
          component.metadata.arguments.length === 0 && (
            <ErrorMessage message={"This step does not need any settings."} />
          )}
        {/*
          While a setting picked from a list is still fetching its records
          (RecordChoices), show a loader instead of the form. Otherwise the
          user briefly sees an empty dropdown, which is confusing.
        */}
        {isWaitingForRecordChoices && (
          <DetailListSkeleton fields={3} columns={1} />
        )}
        {component.metadata.arguments &&
          component.metadata.arguments.length > 0 &&
          !isWaitingForRecordChoices && (
            <BasicForm
              hideSubmitButton={true}
              /*
               * Save is off while a field fails, so no press would say what is
               * wrong: a field says it as soon as it is left, changed or not.
               */
              showErrorsWhenLeftUnchanged={true}
              // A view's settings are read, not typed in.
              disableAutofocus={isViewOnly}
              ref={formRef}
              initialValues={{
                ...formInitialValues,
              }}
              onChange={(values: FormValues<JSONObject>) => {
                setComponent({
                  ...component,
                  arguments: {
                    ...((component.arguments as JSONObject) || {}),
                    ...((values as JSONObject) || {}),
                  },
                });
              }}
              onFormValidationErrorChanged={(hasError: boolean) => {
                /*
                 * Keyed "arguments", not "id": the Identifier field in the
                 * settings modal reports into the same dictionary under "id",
                 * so both forms were overwriting each other. Typing in the
                 * Identifier box cleared an outstanding argument error and
                 * re-enabled Save on a component that was still invalid.
                 */
                if (hasFormValidationErrors["arguments"] !== hasError) {
                  setHasFormValidationErrors({
                    ...hasFormValidationErrors,
                    arguments: hasError,
                  });
                }
              }}
              fields={
                component.metadata.arguments &&
                orderedArguments.map((arg: Argument, argIndex: number) => {
                  const baseField: ArgumentFormFieldType & {
                    getCustomElement?: (
                      values: FormValues<JSONObject>,
                      customProps: CustomElementProps,
                    ) => ReactElement | undefined;
                    customElementDrawsOwnLabel?: boolean | undefined;
                    description?: string | undefined;
                    dropdownModal?: RecordChoiceDropdownModal | undefined;
                    dataTestId?: string | undefined;
                  } = fieldForArgument(arg, argIndex);

                  /*
                   * A setting picked from the project's records searches
                   * the server for them, or gets the records fetched above
                   * as its options.
                   */
                  if (getRecordChoiceSource(arg.type)) {
                    const dropdownModal: RecordChoiceDropdownModal | null =
                      getRecordChoiceDropdownModal({
                        type: arg.type,
                        workflowId: props.workflowId,
                      });

                    // Not one holding a reference: it is shown as text.
                    if (
                      dropdownModal &&
                      baseField.fieldType === FormFieldSchemaType.Dropdown
                    ) {
                      baseField.dropdownModal = dropdownModal;
                      baseField.dataTestId = `workflow-argument-${arg.id}`;
                    } else {
                      baseField.dropdownOptions = recordChoices[arg.type] || [];
                    }
                  }

                  const isAdvanced: boolean = isCollapsibleAdvanced(arg);

                  /*
                   * A choice is always made - an empty one is its first
                   * answer - so it is neither "required" nor "optional":
                   * its help says only what it is for.
                   */
                  const isChoice: boolean =
                    arg.type === ComponentInputType.Choice &&
                    (arg.choices || []).length > 0;

                  return {
                    title: `${arg.name}`,
                    collapsibleSection: isAdvanced
                      ? moreFieldsSection
                      : undefined,
                    description: isChoice
                      ? translator.translateText(arg.description)
                      : describeArgument(translator, arg, component.arguments),
                    hideOptionalLabel: isChoice ? true : undefined,
                    /*
                     * A setting that goes with one answer of another - a
                     * Page step's Title, with "A new alert" - is on the form
                     * only while that answer is the one chosen.
                     */
                    showIf: arg.shownWhen
                      ? (values: FormValues<JSONObject>): boolean => {
                          return isArgumentShown(arg, values as JSONObject);
                        }
                      : undefined,
                    field: {
                      [arg.id]: true,
                    },
                    /*
                     * A setting another one can make unnecessary - Create One
                     * Incident's JSON Object, once an Incident Template is
                     * picked - is required only while that one does not. So
                     * is a setting that goes with one answer of another: it
                     * is required while that answer is the one chosen.
                     */
                    required:
                      arg.notRequiredWhen || arg.shownWhen
                        ? (values: FormValues<JSONObject>): boolean => {
                            return isArgumentRequired(
                              arg,
                              values as JSONObject,
                            );
                          }
                        : arg.required,
                    placeholder: arg.placeholder,
                    // A view: shown as it is, and cannot be changed.
                    disabled: isViewOnly,
                    /*
                     * Some argument types are read back with JSON5 rather than
                     * JSON, so the check has to be no stricter than the parser
                     * that will actually see the value.
                     */
                    allowJSON5: isJSON5ToleratedInputType(arg.type),
                    /*
                     * A URL or an address typed out in full is checked as the
                     * box used to; one built from a value is not known yet.
                     */
                    customValidation:
                      arg.type === ComponentInputType.URL ||
                      arg.type === ComponentInputType.Email
                        ? (values: FormValues<JSONObject>): string | null => {
                            return validateTypedValue(
                              arg.type,
                              (values as JSONObject)[arg.id],
                            );
                          }
                        : arg.type === ComponentInputType.JSON &&
                            !component.metadata.tableName
                          ? (values: FormValues<JSONObject>): string | null => {
                              return Validation.validateJSONSyntax(
                                (values as JSONObject)[arg.id],
                                {
                                  field: { [arg.id]: true },
                                  title: arg.name,
                                  fieldType: FormFieldSchemaType.JSON,
                                  allowJSON5: isJSON5ToleratedInputType(
                                    arg.type,
                                  ),
                                },
                              );
                            }
                          : undefined,
                    ...baseField,
                  };
                })
              }
            />
          )}
      </div>
    </ValuePickerProvider>
  );
};

export default ArgumentsForm;
