import readAsWritten from "../../IsolatedText/ReadAsWritten";
import FieldError from "./FieldError";
import Dictionary from "../../../../Types/Dictionary";
import { GetReactElementFunction } from "../../../Types/FunctionTypes";
import CardSelect from "../../CardSelect/CardSelect";
import CategoryCheckbox from "../../CategoryCheckbox/Index";
import CheckboxElement, {
  CategoryCheckboxValue,
} from "../../Checkbox/Checkbox";
import type { CodeEditorActions } from "../../CodeEditor/CodeEditor";
import CodeEditor from "../../CodeEditor/LazyCodeEditor";
import DictionaryForm from "../../Dictionary/LazyDictionary";
import { ValueType } from "../../Dictionary/DictionaryValueType";
import Dropdown, {
  DROPDOWN_NO_MATCHES_MESSAGE,
  DropdownOption,
  DropdownValue,
} from "../../Dropdown/Dropdown";
import {
  DropdownChange,
  getDropdownChange,
} from "../../Dropdown/DropdownChange";
import EntityDropdown from "../../EntityDropdown/LazyEntityDropdown";
import { shouldAutoEnableQuickCreate } from "../../EntityDropdown/QuickCreateConfig";
import FilePicker from "../../FilePicker/LazyFilePicker";
import Input, { InputType } from "../../Input/Input";
import TimePicker from "../../TimePicker/Index";
import Link from "../../Link/Link";
import Modal from "../../Modal/Modal";
import IDGenerator from "../../ObjectID/IDGenerator";
import RadioButtons, {
  RadioButton,
} from "../../RadioButtons/GroupRadioButtons";
import TextArea from "../../TextArea/TextArea";
import Toggle from "../../Toggle/Toggle";
import ColorPicker from "../Fields/LazyColorPicker";
import IconPicker from "../Fields/LazyIconPicker";
import FieldLabelElement from "../Fields/FieldLabel";
import Field, {
  CategoryCheckboxProps as FieldCategoryCheckboxProps,
  FormFieldStyleType,
} from "../Types/Field";
import DetailListSkeleton from "../../Skeleton/DetailListSkeleton";
import FormFieldSchemaType from "../Types/FormFieldSchemaType";
import FormValues from "../Types/FormValues";
import FileModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/FileModel";
import CodeType from "../../../../Types/Code/CodeType";
import Color from "../../../../Types/Color";
import IconProp from "../../../../Types/Icon/IconProp";
import OneUptimeDate from "../../../../Types/Date";
import BadDataException from "../../../../Types/Exception/BadDataException";
import MimeType from "../../../../Types/File/MimeType";
import GenericObject from "../../../../Types/GenericObject";
import { JSONValue } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import Typeof from "../../../../Types/Typeof";
import ModelAPI from "../../../Utils/ModelAPI/ModelAPI";
import React, { ReactElement, ReactNode, useEffect, useId } from "react";
import Radio, { RadioValue } from "../../Radio/Radio";
import { BasicRadioButtonOption } from "../../RadioButtons/BasicRadioButtons";
import HorizontalRule from "../../HorizontalRule/HorizontalRule";
import MarkdownEditor from "../../Markdown.tsx/LazyMarkdownEditor";
import YamlEditor from "../../CodeEditor/LazyYamlEditor";
import PeoplePicker from "../../PeoplePicker/LazyPeoplePicker";
import {
  getPeoplePickerKinds,
  PeoplePickerChange,
  PeoplePickerFormValue,
  PeoplePickerValue,
  readPeoplePickerExcludedValue,
  readPeoplePickerFormValue,
  toPeoplePickerDropdownChange,
  toPeoplePickerFormValues,
} from "../../PeoplePicker/PeoplePickerTypes";
import {
  LazyInsertTemplateVariableButton as InsertTemplateVariableButton,
  LazyTemplateVariableTextControl as TemplateVariableTextControl,
} from "../../TemplateVariables/LazyTemplateVariables";
import {
  TemplateVariable,
  TemplateVariableGroups,
  countTemplateVariables,
  formatTemplateVariable,
  hasTemplateVariables,
} from "../../../../Types/Template/TemplateVariable";
import useTranslateValue from "../../../Utils/Translation";
import {
  translatableTerm,
  translationKey,
  Translator,
} from "../../../Utils/TranslateTemplate";
import useTranslator from "../../../Utils/UseTranslator";
import joinAriaIds from "../../../Utils/AriaIds";

/*
 * Shown under every DateTime and Time field. It is one sentence with
 * placeholders, so a translator can put the zone wherever their language
 * needs it, and the key is the same whichever zone the user is in.
 */
export const TIMEZONE_DESCRIPTION_TEMPLATE: string =
  "This is in your timezone - {{abbreviation}} ({{timezone}}).";

/*
 * Under a color field that says nothing of its own. The column's own
 * description ("Color of this resource in Hex (#32a852 for example)") is
 * written for API readers and is not shown on a form (BasicModelForm): the
 * swatches are the field, and the reader only needs to know there is more
 * than the swatches.
 */
export const COLOR_FIELD_DESCRIPTION: string = translationKey(
  "Pick a color, or choose a custom one.",
);

export interface ComponentProps<T extends GenericObject> {
  field: Field<T>;
  fieldName: string;
  index: number;
  isDisabled: boolean;
  error: string;
  touched: boolean;
  currentValues: FormValues<T>;
  setFieldTouched: (fieldName: string, value: boolean) => void;
  setFieldValue: (fieldName: string, value: JSONValue) => void;
  disableAutofocus?: boolean;
  submitForm?: (() => void) | undefined;
  setFormValues?: ((values: FormValues<T>) => void) | undefined;
  // What an entity dropdown searches through (BasicForm's modelAPI).
  modelAPI?: typeof ModelAPI | undefined;
  /*
   * The records an entity dropdown's pick named, with their names (#12413):
   * a record found by a search is in no list the form read, and the form's
   * summary and folded sections name a pick from the field's options.
   */
  onDropdownOptionsPicked?:
    | ((fieldName: string, options: Array<DropdownOption>) => void)
    | undefined;
}

const FormField: <T extends GenericObject>(
  props: ComponentProps<T>,
) => ReactElement = <T extends GenericObject>(
  props: ComponentProps<T>,
): ReactElement => {
  const { translateString, translateValue } = useTranslateValue();
  const translator: Translator = useTranslator();
  /*
   * The field's placeholder as written, in English. The control that draws
   * it looks it up in the reader's language, once, as it does a placeholder
   * it is given anywhere else. Looked up here too, it was looked up twice,
   * and a translation that is itself an English key was translated again:
   * Spanish read "Network" as "Red" and then "Rojo", German an OpenStack
   * domain's "Default" as "Standard" and then "Normal" (#7663).
   */
  const fieldPlaceholder: string | undefined = props.field.placeholder;

  /*
   * Unique, stable id used to programmatically associate the field's <label>
   * (htmlFor) with its input control (id) for screen readers (WCAG 1.3.1).
   * useId guarantees uniqueness even when the same field renders twice on a
   * page (e.g. two subscribe forms inside tabs).
   */
  const fieldId: string = useId();

  /*
   * Id of the field's <label> element. Composite widgets (dropdowns, pickers,
   * toggles, radio/checkbox groups) that cannot use htmlFor instead point at
   * this via aria-labelledby so the control still has an accessible name.
   */
  const fieldLabelId: string = `${fieldId}-label`;

  /*
   * Id of the field's help under its label. The control is described by it
   * (aria-describedby), so a screen reader reads the help when the reader
   * reaches the field - "Such as your company or team name." - not only
   * when reading the page through. A switch and a checkbox draw and link
   * their own.
   */
  const fieldDescriptionId: string = `${fieldId}-description`;

  type onChangeFunction = (
    value: JSONValue,
    change?: DropdownChange | undefined,
  ) => void;

  const onChange: onChangeFunction = (
    value: JSONValue,
    change?: DropdownChange | undefined,
  ): void => {
    if (props.field.onChange) {
      props.field.onChange(
        value,
        props.currentValues,
        (newFormValues: FormValues<T>) => {
          props.setFormValues?.(newFormValues);
        },
        change,
      );
    }
  };

  type GetFieldTypeFunction = (fieldType: FormFieldSchemaType) => string;

  const getFieldType: GetFieldTypeFunction = (
    fieldType: FormFieldSchemaType,
  ): string => {
    switch (fieldType) {
      case FormFieldSchemaType.Email:
        return "email";
      case FormFieldSchemaType.Password:
        return "password";
      case FormFieldSchemaType.EncryptedText:
        return "password";
      case FormFieldSchemaType.Number:
        return "number";
      case FormFieldSchemaType.Date:
        return "date";
      case FormFieldSchemaType.DateTime:
        return "datetime-local";
      case FormFieldSchemaType.Time:
        return "time";
      case FormFieldSchemaType.LongText:
        return "textarea";
      case FormFieldSchemaType.URL:
        return "url";
      case FormFieldSchemaType.PositiveNumber:
        return "number";
      default:
        return "text";
    }
  };

  type GetAutoCompleteFunction = (
    fieldType: FormFieldSchemaType,
  ) => string | undefined;

  const getAutoComplete: GetAutoCompleteFunction = (
    fieldType: FormFieldSchemaType,
  ): string | undefined => {
    switch (fieldType) {
      case FormFieldSchemaType.Email:
        return "email";
      /*
       * Not "current-password", which every Password field used to get: it
       * marks the field as the password the person signs in with, and turned
       * any form with a password in it - an SMTP server, a private status
       * page user - into a sign-in form to browsers and password managers. A
       * field that really is one says so (Field.autoComplete and
       * Field.isOwnCredential), as the sign-in pages do.
       */
      case FormFieldSchemaType.Password:
      case FormFieldSchemaType.EncryptedText:
        return "new-password";
      case FormFieldSchemaType.Phone:
        return "tel";
      case FormFieldSchemaType.Name:
        return "name";
      case FormFieldSchemaType.URL:
        return "url";
      default:
        return undefined;
    }
  };

  const getFormField: GetReactElementFunction = (): ReactElement => {
    /*
     * The answers a radio field offers: for the values the form holds, when
     * they depend on another field (getRadioButtonOptions), else its list.
     */
    const radioButtonOptions: Array<RadioButton> =
      (props.field.getRadioButtonOptions
        ? props.field.getRadioButtonOptions(props.currentValues)
        : props.field.radioButtonOptions) || [];

    const [
      showMultiSelectCheckboxCategoryModal,
      setShowMultiSelectCheckboxCategoryModal,
    ] = React.useState<boolean>(false);
    const [checkboxCategoryValues, setCheckboxCategoryValues] = React.useState<
      Array<CategoryCheckboxValue>
    >(
      props.currentValues && (props.currentValues as any)[props.fieldName]
        ? (props.currentValues as any)[props.fieldName]
        : [],
    );

    useEffect(() => {
      setCheckboxCategoryValues(
        props.currentValues && (props.currentValues as any)[props.fieldName]
          ? (props.currentValues as any)[props.fieldName]
          : [],
      );
    }, [props.currentValues]);

    /*
     * The list "Select items by {{column}}" offers: handed in whole
     * (selectByAccessControlProps), or read when the link is pressed
     * (selectByAccessControlLoader, #12413) and kept for the next press -
     * for the records the field lists now: a field whose query changed
     * reads its list again.
     */
    const categoryListKey: string = JSON.stringify([
      props.field.dropdownModal?.labelField || "",
      props.field.dropdownModal?.valueField || "",
      props.field.dropdownModal?.query || {},
      props.field.dropdownModal?.sort || {},
    ]);

    const [loadedCategoryCheckbox, setLoadedCategoryCheckbox] = React.useState<{
      listKey: string;
      categoryCheckboxProps: FieldCategoryCheckboxProps;
    } | null>(null);
    const [categoryCheckboxLoadError, setCategoryCheckboxLoadError] =
      React.useState<string>("");

    const selectByAccessControlLoader: Field<T>["selectByAccessControlLoader"] =
      props.field.selectByAccessControlLoader;

    const categoryCheckboxProps: FieldCategoryCheckboxProps | null =
      props.field.selectByAccessControlProps?.categoryCheckboxProps ||
      (loadedCategoryCheckbox?.listKey === categoryListKey
        ? loadedCategoryCheckbox.categoryCheckboxProps
        : null);

    // What the link selects by: the records' labels, as their column is titled.
    const selectByAccessControlColumnTitle: string =
      props.field.selectByAccessControlProps?.accessControlColumnTitle ||
      selectByAccessControlLoader?.accessControlColumnTitle ||
      "";

    const offersSelectByAccessControl: boolean =
      props.field.fieldType === FormFieldSchemaType.MultiSelectDropdown &&
      Boolean(
        props.field.selectByAccessControlProps || selectByAccessControlLoader,
      );

    const openSelectByAccessControl: () => void = (): void => {
      setShowMultiSelectCheckboxCategoryModal(true);

      if (categoryCheckboxProps || !selectByAccessControlLoader) {
        return;
      }

      setCategoryCheckboxLoadError("");

      const listKey: string = categoryListKey;

      selectByAccessControlLoader.loadCategoryCheckboxProps().then(
        (loaded: FieldCategoryCheckboxProps): void => {
          setLoadedCategoryCheckbox({
            listKey: listKey,
            categoryCheckboxProps: loaded,
          });
        },
        (err: unknown): void => {
          setCategoryCheckboxLoadError(
            err instanceof Error && err.message ? err.message : `${err}`,
          );
        },
      );
    };

    const getMultiSelectCheckboxCategoryModal: GetReactElementFunction =
      (): ReactElement => {
        return (
          <Modal
            title={`${props.field.title}`}
            description={`${props.field.description}`}
            onSubmit={() => {
              setShowMultiSelectCheckboxCategoryModal(false);

              onChange(checkboxCategoryValues);

              /*
               * The records picked by their labels, with their names
               * (#12413): the dialog lists every record, and the form's
               * list holds its first page only.
               */
              const pickedValues: Set<string> = new Set(
                checkboxCategoryValues.map(
                  (value: CategoryCheckboxValue): string => {
                    return String(value);
                  },
                ),
              );
              const pickedOptions: Array<DropdownOption> = [];

              for (const option of categoryCheckboxProps?.options || []) {
                if (
                  pickedValues.has(String(option.value)) &&
                  typeof option.label === "string" &&
                  (typeof option.value === "string" ||
                    typeof option.value === "number")
                ) {
                  pickedOptions.push({
                    value: option.value,
                    label: option.label,
                    isUserContent: option.isUserContent,
                  });
                }
              }

              if (pickedOptions.length > 0) {
                props.onDropdownOptionsPicked?.(props.fieldName, pickedOptions);
              }

              props.setFieldValue(props.fieldName, checkboxCategoryValues);
            }}
            onClose={() => {
              setShowMultiSelectCheckboxCategoryModal(false);
            }}
            // Nothing to pick until the list is read.
            disableSubmitButton={!categoryCheckboxProps}
            error={categoryCheckboxLoadError || undefined}
          >
            <div className="max-h-96 overflow-y-auto">
              {categoryCheckboxProps ? (
                <CategoryCheckbox
                  categories={categoryCheckboxProps.categories}
                  options={categoryCheckboxProps.options}
                  onChange={(value: Array<CategoryCheckboxValue>) => {
                    setCheckboxCategoryValues(value);
                  }}
                  initialValue={checkboxCategoryValues}
                />
              ) : categoryCheckboxLoadError ? (
                <></>
              ) : (
                // The records under their labels, while they are read.
                <DetailListSkeleton fields={4} columns={1} />
              )}
            </div>
          </Modal>
        );
      };

    const index: number = props.index + 1;

    /*
     * Only native text-like controls (rendered via <Input> / <TextArea>) receive
     * the generated id, so the label's htmlFor must only point at those to avoid
     * a dangling association on composite widgets (dropdowns, pickers, etc.).
     */
    const fieldRendersLabelableInput: boolean = [
      FormFieldSchemaType.Name,
      FormFieldSchemaType.Email,
      FormFieldSchemaType.Hostname,
      FormFieldSchemaType.URL,
      FormFieldSchemaType.Route,
      FormFieldSchemaType.Text,
      FormFieldSchemaType.Number,
      FormFieldSchemaType.Password,
      FormFieldSchemaType.EncryptedText,
      FormFieldSchemaType.Date,
      FormFieldSchemaType.DateTime,
      FormFieldSchemaType.Port,
      FormFieldSchemaType.Phone,
      FormFieldSchemaType.Domain,
      FormFieldSchemaType.PositiveNumber,
      FormFieldSchemaType.LongText,
    ].includes(props.field.fieldType as FormFieldSchemaType);

    const fieldType: string = props.field.fieldType
      ? getFieldType(props.field.fieldType)
      : "text";

    const isFileField: boolean =
      props.field.fieldType === FormFieldSchemaType.File ||
      props.field.fieldType === FormFieldSchemaType.ImageFile ||
      props.field.fieldType === FormFieldSchemaType.MultipleFiles;

    const isMultiFileField: boolean =
      props.field.fieldType === FormFieldSchemaType.MultipleFiles;

    /*
     * A template's {{variables}}: collapsed under the input, and one "{{"
     * (or, in an editor with a toolbar, one Insert variable) away.
     */
    const templateVariableGroups: TemplateVariableGroups =
      (typeof props.field.templateVariables === "function"
        ? props.field.templateVariables(props.currentValues)
        : props.field.templateVariables) || [];
    const showsTemplateVariables: boolean = hasTemplateVariables(
      templateVariableGroups,
    );
    const templateVariablesFooter: ReactElement | undefined = props.field
      .getTemplateVariablesFooter
      ? props.field.getTemplateVariablesFooter(props.currentValues)
      : undefined;

    // A text field, long text field or code editor, with its variables.
    const withTemplateVariables: (control: ReactElement) => ReactElement = (
      control: ReactElement,
    ): ReactElement => {
      if (!showsTemplateVariables) {
        return control;
      }

      return (
        <TemplateVariableTextControl
          groups={templateVariableGroups}
          description={props.field.templateVariablesDescription}
          listChildren={templateVariablesFooter}
        >
          {control}
        </TemplateVariableTextControl>
      );
    };

    // A code editor's toolbar: Insert variable first, then the field's own.
    const codeEditorToolbarActions:
      | ((editor: CodeEditorActions) => ReactNode)
      | undefined =
      countTemplateVariables(templateVariableGroups) > 0
        ? (editor: CodeEditorActions): ReactNode => {
            return (
              <>
                <InsertTemplateVariableButton
                  groups={templateVariableGroups}
                  dataTestId="code-editor-insert-variable"
                  onPick={(variable: TemplateVariable) => {
                    editor.insertText(formatTemplateVariable(variable.name));
                  }}
                  onCloseFocus={editor.focus}
                />
                {props.field.codeEditorToolbarActions
                  ? props.field.codeEditorToolbarActions(editor)
                  : null}
              </>
            );
          }
        : props.field.codeEditorToolbarActions;

    if (Object.keys(props.field.field || {}).length === 0) {
      throw new BadDataException("Object cannot be without Field");
    }

    if (props.field.showIf && !props.field.showIf(props.currentValues)) {
      return <></>;
    }

    let required: boolean = false;

    if (
      props.field.required &&
      typeof props.field.required === Typeof.Boolean
    ) {
      required = true;
    } else if (
      props.field.required &&
      typeof props.field.required === "function" &&
      props.field.required(props.currentValues)
    ) {
      required = true;
    }

    let codeType: CodeType = CodeType.HTML;

    if (props.field.fieldType === FormFieldSchemaType.CSS) {
      codeType = CodeType.CSS;
    }

    if (props.field.fieldType === FormFieldSchemaType.JavaScript) {
      codeType = CodeType.JavaScript;
    }

    let fieldDescription: string | ReactElement | undefined =
      props.field.description;

    if (
      props.field.fieldType === FormFieldSchemaType.Color &&
      !fieldDescription
    ) {
      fieldDescription = COLOR_FIELD_DESCRIPTION;
    }

    if (
      props.field.fieldType === FormFieldSchemaType.DateTime ||
      props.field.fieldType === FormFieldSchemaType.Time
    ) {
      /*
       * Name the zone in full. The abbreviation on its own ("EDT") is not
       * enough to tell whether the field is following the timezone picked in
       * User Settings or the one the browser reports.
       */
      const timezoneValues: Dictionary<string> = {
        abbreviation: OneUptimeDate.getCurrentTimezoneString(),
        timezone: OneUptimeDate.getCurrentTimezone().toString(),
      };

      /*
       * The description and the timezone sentence are looked up on their own.
       * Joined first, the zone in the text kept the whole string from ever
       * matching a locale entry, so both stayed in English. The sentence is
       * looked up with its placeholders still in it and filled in here, which
       * also works where no i18next instance is ready to interpolate.
       */
      const translatedDescription: string | ReactElement | undefined =
        translateValue(props.field.description);

      const timezoneSentence: string = (
        translateString(TIMEZONE_DESCRIPTION_TEMPLATE) ||
        TIMEZONE_DESCRIPTION_TEMPLATE
      ).replace(
        /\{\{(\w+)\}\}/g,
        (placeholder: string, name: string): string => {
          return timezoneValues[name] ?? placeholder;
        },
      );

      /*
       * Already translated, so it reaches FieldLabel as an element: FieldLabel
       * looks string descriptions up again, and a translated sentence is not a
       * key.
       */
      fieldDescription = (
        <>
          {readAsWritten(translatedDescription, translator.language)}
          {translatedDescription ? " " : null}
          {readAsWritten(timezoneSentence, translator.language)}
        </>
      );
    }

    type GetFieldDescriptionFunction = () => ReactElement | string;

    const getFieldDescription: GetFieldDescriptionFunction = ():
      | ReactElement
      | string => {
      if (offersSelectByAccessControl) {
        /*
         * The description reaches FieldLabel inside an element here, and
         * FieldLabel looks up only a string: so it is looked up now, or it
         * stayed English in every language beside a translated link (an
         * on-call rule's On-Call Duty Policies).
         */
        return (
          <span>
            {translateValue(fieldDescription)}
            <Link
              onClick={openSelectByAccessControl}
              className="ml-1 underline text-blue-500 cursor-pointer"
            >
              <span>
                {translator.translateTemplate("Select items by {{column}}", {
                  column: translatableTerm(selectByAccessControlColumnTitle),
                })}
              </span>
            </Link>
          </span>
        );
      }

      if (fieldDescription) {
        return fieldDescription;
      }

      return <></>;
    };

    let booleanValue: boolean = false;

    //toggle
    if (props.field.fieldType === FormFieldSchemaType.Toggle) {
      booleanValue =
        (props.currentValues &&
        ((props.currentValues as any)[props.fieldName] === true ||
          (props.currentValues as any)[props.fieldName] === false)
          ? (props.currentValues as any)[props.fieldName]
          : (props.field.defaultValue as boolean)) || false;
    }

    const storedValue: unknown =
      props.currentValues?.[props.fieldName as keyof FormValues<T>];
    const inputInitialValue: unknown =
      storedValue === undefined ? props.field.defaultValue : storedValue;

    /*
     * A checkbox and a switch draw their own label, beside the control: the
     * title names it and pressing the title flips it. A switch drawn under a
     * label and a paragraph of help read as a stray control at the bottom of
     * the paragraph, a long way from the word that said what it was for.
     * Neither says "(Optional)" either: on or off, a switch always has an
     * answer, so there is nothing to leave out.
     */
    /*
     * A custom element can say it does the same: a workflow step's switch,
     * which can also take a value from an earlier step.
     */
    const customElementDrawsOwnLabel: boolean =
      props.field.fieldType === FormFieldSchemaType.CustomComponent &&
      Boolean(props.field.customElementDrawsOwnLabel);

    const drawsOwnLabel: boolean =
      props.field.fieldType === FormFieldSchemaType.Checkbox ||
      props.field.fieldType === FormFieldSchemaType.Toggle ||
      customElementDrawsOwnLabel;

    // Whether help is drawn under the label, for the control to point at.
    const hasDescription: boolean =
      !drawsOwnLabel &&
      (Boolean(fieldDescription) || offersSelectByAccessControl);

    const describedBy: string | undefined = hasDescription
      ? fieldDescriptionId
      : undefined;

    /*
     * A code box its form locks (field.disabled) shows its code to be read:
     * nothing in it changes, and it is still selected, scrolled and copied -
     * its own Copy works. It used to be typed in like any other: the code
     * editors were the one control here that took no notice of the lock.
     * A step opened to be read on a workflow's Builder locks every setting
     * this way (Workflow/ArgumentsForm).
     */
    const isCodeReadOnly: boolean = Boolean(props.field.disabled);

    return (
      <div className="sm:col-span-4 mt-0 mb-2" key={props.fieldName}>
        {props.field.showHorizontalRuleAbove && <HorizontalRule />}

        {!drawsOwnLabel && (
          <FieldLabelElement
            title={props.field.title || ""}
            id={fieldLabelId}
            htmlFor={fieldRendersLabelableInput ? fieldId : undefined}
            description={getFieldDescription()}
            descriptionId={describedBy}
            sideLink={props.field.sideLink}
            glossaryTerm={props.field.glossaryTerm}
            required={required}
            hideOptionalLabel={props.field.hideOptionalLabel}
            isHeading={props.field.styleType === FormFieldStyleType.Heading}
          />
        )}

        {/*
         * The gap is the one between a label and its control. A switch's
         * label is beside it, so its row starts where a label would, level
         * with the label of the field next to it in a two-column form.
         */}
        <div
          className={
            props.field.fieldType === FormFieldSchemaType.Toggle ||
            customElementDrawsOwnLabel
              ? ""
              : "mt-2"
          }
        >
          {/* Time Picker */}
          {props.field.fieldType === FormFieldSchemaType.Time && (
            <TimePicker
              ariaLabelledby={fieldLabelId}
              ariaDescribedby={describedBy}
              autoFocus={
                !props.disableAutofocus &&
                (props.field.autoFocus !== undefined
                  ? props.field.autoFocus
                  : index === 1)
              }
              tabIndex={0}
              disabled={props.isDisabled || props.field.disabled}
              error={props.touched && props.error ? props.error : undefined}
              dataTestId={props.field.dataTestId}
              onChange={async (value: string) => {
                onChange(value);
                props.setFieldValue(props.fieldName, value);
              }}
              onBlur={async () => {
                props.setFieldTouched(props.fieldName, true);
              }}
              value={
                (props.currentValues &&
                  (props.currentValues as any)[props.fieldName]) ||
                (props.field.defaultValue as any) ||
                undefined
              }
              placeholder={fieldPlaceholder || undefined}
              isPlaceholderTranslated={props.field.isPlaceholderTranslated}
            />
          )}

          {props.field.fieldType === FormFieldSchemaType.Color && (
            <ColorPicker
              ariaLabelledby={fieldLabelId}
              ariaDescribedby={describedBy}
              error={props.touched && props.error ? props.error : undefined}
              dataTestId={props.field.dataTestId}
              onChange={async (value: Color | null) => {
                onChange(value);
                props.setFieldValue(props.fieldName, value);
                props.setFieldTouched(props.fieldName, true);
              }}
              /*
               * A required color has no "No color": one is always picked,
               * and a Create form starts with one (CreateFormDefaults).
               */
              isClearable={!required}
              disabled={props.isDisabled || props.field.disabled}
              placeholder={fieldPlaceholder || ""}
              isPlaceholderTranslated={props.field.isPlaceholderTranslated}
              // The form holds the value; the field shows exactly that.
              value={
                (props.currentValues &&
                  (props.currentValues as any)[props.fieldName]) ||
                ""
              }
            />
          )}

          {props.field.fieldType === FormFieldSchemaType.Icon && (
            <IconPicker
              ariaLabelledby={fieldLabelId}
              ariaDescribedby={describedBy}
              error={props.touched && props.error ? props.error : undefined}
              dataTestId={props.field.dataTestId}
              onChange={async (value: IconProp | null) => {
                onChange(value);
                props.setFieldValue(props.fieldName, value);
                props.setFieldTouched(props.fieldName, true);
              }}
              tabIndex={0}
              placeholder={fieldPlaceholder || ""}
              isPlaceholderTranslated={props.field.isPlaceholderTranslated}
              initialValue={
                props.currentValues &&
                (props.currentValues as any)[props.fieldName]
                  ? (props.currentValues as any)[props.fieldName]
                  : undefined
              }
            />
          )}

          {(props.field.fieldType === FormFieldSchemaType.Dropdown ||
            props.field.fieldType ===
              FormFieldSchemaType.MultiSelectDropdown) &&
            /*
             * Entity-backed dropdowns (dropdownModal set) route through the
             * new EntityDropdown — server-side lazy search, optional Labels
             * tab for multi-select on labeled entities. Static enum-style
             * dropdowns (no dropdownModal) keep the existing react-select
             * Dropdown until we have a reason to migrate enum lists too.
             */
            (props.field.dropdownModal && props.field.dropdownModal.type ? (
              <EntityDropdown
                ariaLabelledby={fieldLabelId}
                ariaDescribedby={describedBy}
                error={props.touched && props.error ? props.error : undefined}
                id={props.field.id}
                tabIndex={0}
                dataTestId={props.field.dataTestId}
                /*
                 * A field its form locks (an alert's monitor, when that
                 * monitor raised the alert) must not open, change or clear.
                 * Only field.disabled: the form-wide props.isDisabled also
                 * covers the form's own dropdown-options load, which
                 * EntityDropdown never waits on because it searches the
                 * server itself.
                 */
                disabled={props.field.disabled}
                /*
                 * A required pick has no Clear, as the plain Dropdown below
                 * has none: one is always picked, and another is picked from
                 * the list in its place. A required record - a new
                 * incident's severity, a status page resource's monitor -
                 * offered Clear, and pressing it only made the form say the
                 * field was required.
                 */
                isClearable={!required}
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                  change?: DropdownChange,
                ) => {
                  onChange(value, change);

                  /*
                   * A pick the search found is in no list the form read:
                   * its name is handed up with it (#12413).
                   */
                  if (change && change.selectedOptions.length > 0) {
                    props.onDropdownOptionsPicked?.(
                      props.fieldName,
                      change.selectedOptions,
                    );
                  }

                  props.setFieldValue(props.fieldName, value as JSONValue);
                }}
                onBlur={() => {
                  props.setFieldTouched(props.fieldName, true);
                }}
                isMultiSelect={
                  props.field.fieldType ===
                  FormFieldSchemaType.MultiSelectDropdown
                }
                modelType={props.field.dropdownModal.type}
                modelAPI={props.modelAPI}
                labelField={props.field.dropdownModal.labelField}
                valueField={props.field.dropdownModal.valueField}
                query={props.field.dropdownModal.query}
                /*
                 * The order the list opens in: the field's, which a model
                 * form reads its first page in (#12413) - {} for the
                 * server's own, where the field names none. A form that
                 * reads no first page opens it by name.
                 */
                sort={props.field.dropdownModal.sort}
                emptyListText={props.field.dropdownModal.emptyListText}
                notFoundLabel={props.field.dropdownModal.notFoundLabel}
                heldValueQuery={props.field.dropdownModal.heldValueQuery}
                searchFields={props.field.dropdownModal.searchFields}
                descriptionField={props.field.dropdownModal.descriptionField}
                extraSelect={props.field.dropdownModal.extraSelect}
                formatOption={props.field.dropdownModal.formatOption}
                isOptionOffered={
                  props.field.dropdownModal.isOptionOffered
                    ? (option: DropdownOption): boolean => {
                        return props.field.dropdownModal!.isOptionOffered!(
                          option,
                          props.currentValues,
                        );
                      }
                    : undefined
                }
                allowQuickCreate={
                  props.field.dropdownModal.allowQuickCreate !== undefined
                    ? props.field.dropdownModal.allowQuickCreate
                    : shouldAutoEnableQuickCreate({
                        modelType: props.field.dropdownModal.type,
                        valueField: props.field.dropdownModal.valueField,
                        query: props.field.dropdownModal.query,
                      })
                }
                onLabelsBulkAdded={props.field.onLabelsBulkAdded}
                options={props.field.dropdownOptions || []}
                placeholder={fieldPlaceholder || ""}
                isPlaceholderTranslated={props.field.isPlaceholderTranslated}
                value={
                  props.currentValues &&
                  (props.currentValues as any)[props.fieldName]
                    ? (props.currentValues as any)[props.fieldName]
                    : undefined
                }
              />
            ) : (
              <Dropdown
                ariaLabelledby={fieldLabelId}
                ariaDescribedby={describedBy}
                error={props.touched && props.error ? props.error : undefined}
                id={props.field.id}
                tabIndex={0}
                dataTestId={props.field.dataTestId}
                disabled={props.field.disabled}
                onChange={async (
                  value: DropdownValue | Array<DropdownValue> | null,
                ) => {
                  /*
                   * A fixed list holds every option, so what the pick
                   * changed is read from it (an EntityDropdown reports its
                   * own, above).
                   */
                  onChange(
                    value,
                    props.field.onChange
                      ? getDropdownChange({
                          options: props.field.dropdownOptions,
                          value: value,
                          previousValue: props.currentValues
                            ? (props.currentValues as Record<string, unknown>)[
                                props.fieldName
                              ]
                            : undefined,
                        })
                      : undefined,
                  );
                  props.setFieldValue(props.fieldName, value);
                }}
                onBlur={async () => {
                  props.setFieldTouched(props.fieldName, true);
                }}
                isMultiSelect={
                  props.field.fieldType ===
                  FormFieldSchemaType.MultiSelectDropdown
                }
                /*
                 * A required pick has no clear button - one is always
                 * picked, as a required colour has no "No color" - and an
                 * optional one keeps it, to go back to none. Dropdown's
                 * default drew the clear button on every form dropdown, a
                 * playbook step's required Run This Step among them, and
                 * pressing it only made the form say the field was required.
                 */
                isClearable={!required}
                options={props.field.dropdownOptions || []}
                /*
                 * The field's own words for an empty list (noOptionsText),
                 * in the reader's language; a search that finds nothing
                 * still says so as every dropdown does.
                 */
                {...(props.field.noOptionsText
                  ? {
                      noOptionsMessage: (inputValue: string): string => {
                        return translator.translateText(
                          inputValue.trim()
                            ? DROPDOWN_NO_MATCHES_MESSAGE
                            : props.field.noOptionsText!,
                        ) as string;
                      },
                    }
                  : {})}
                placeholder={fieldPlaceholder || ""}
                isPlaceholderTranslated={props.field.isPlaceholderTranslated}
                /*
                 * What the form holds, 0 included: an option whose value is
                 * 0 ("Don't repeat", "Immediately") is a choice, and a
                 * truthiness check drew it as none.
                 */
                value={
                  storedValue !== undefined && storedValue !== null
                    ? (storedValue as any)
                    : ""
                }
              />
            ))}

          {props.field.fieldType === FormFieldSchemaType.CardSelect && (
            <CardSelect
              ariaLabelledby={fieldLabelId}
              ariaDescribedby={describedBy}
              error={props.touched && props.error ? props.error : undefined}
              tabIndex={0}
              dataTestId={props.field.dataTestId}
              singleColumn={props.field.cardSelectSingleColumn}
              maxColumns={props.field.cardSelectMaxColumns}
              layout={props.field.cardSelectLayout}
              searchable={props.field.cardSelectSearchable}
              searchPlaceholder={props.field.cardSelectSearchPlaceholder}
              searchHint={props.field.cardSelectSearchHint}
              catalog={props.field.cardSelectCatalog}
              onChange={(value: string) => {
                onChange(value);
                props.setFieldValue(props.fieldName, value);
              }}
              options={props.field.cardSelectOptions || []}
              value={
                props.currentValues &&
                (props.currentValues as any)[props.fieldName]
                  ? (props.currentValues as any)[props.fieldName]
                  : ""
              }
            />
          )}

          {props.field.fieldType === FormFieldSchemaType.ObjectID && (
            <IDGenerator
              tabIndex={0}
              dataTestId={props.field.dataTestId}
              disabled={props.isDisabled || props.field.disabled}
              error={props.touched && props.error ? props.error : undefined}
              onChange={(value: ObjectID) => {
                onChange(value);
                props.setFieldValue(props.fieldName, value);
              }}
              onEnterPress={() => {
                props.submitForm?.();
              }}
              initialValue={
                props.currentValues &&
                (props.currentValues as any)[props.fieldName]
                  ? (props.currentValues as any)[props.fieldName]
                  : props.field.defaultValue || null
              }
            />
          )}

          {props.field.fieldType === FormFieldSchemaType.Dictionary && (
            <DictionaryForm
              keys={props.field.jsonKeysForDictionary}
              valueSuggestions={props.field.dictionaryValueSuggestions}
              onKeySelected={props.field.onDictionaryKeySelected}
              isLoadingKeys={props.field.isLoadingDictionaryKeys}
              loadingValueKeys={props.field.loadingDictionaryValueKeys}
              enableOperators={props.field.dictionaryEnableOperators}
              addButtonSuffix={props.field.title}
              keyPlaceholder={"Key"}
              valuePlaceholder={"Value"}
              valueTypes={[ValueType.Text, ValueType.Number, ValueType.Boolean]}
              initialValue={
                props.currentValues &&
                (props.currentValues as any)[props.fieldName]
                  ? (props.currentValues as any)[props.fieldName]
                  : props.field.defaultValue || {}
              }
              onChange={(value: Dictionary<any>) => {
                onChange(value);
                props.setFieldValue(props.fieldName, value);
              }}
            />
          )}

          {/*
           * The key/value editor draws no error of its own, so a Dictionary
           * field that failed validation used to stop the form with nothing
           * on screen to say why - an OAuth 2.0 variable's reserved
           * additional parameter left Create doing nothing at all.
           */}
          {props.field.fieldType === FormFieldSchemaType.Dictionary &&
            props.touched &&
            props.error && <FieldError message={props.error} />}

          {props.field.fieldType ===
            FormFieldSchemaType.OptionChooserButton && (
            <RadioButtons
              ariaLabelledby={fieldLabelId}
              ariaDescribedby={describedBy}
              error={props.touched && props.error ? props.error : undefined}
              dataTestId={props.field.dataTestId}
              onChange={async (value: string) => {
                onChange(value);
                props.setFieldValue(props.fieldName, value);
              }}
              options={radioButtonOptions}
              initialValue={
                props.currentValues &&
                (props.currentValues as any)[props.fieldName]
                  ? (props.currentValues as any)[props.fieldName]
                  : ""
              }
            />
          )}

          {props.field.fieldType === FormFieldSchemaType.RadioButton && (
            <Radio
              ariaLabelledby={fieldLabelId}
              ariaDescribedby={describedBy}
              error={props.touched && props.error ? props.error : undefined}
              dataTestId={props.field.dataTestId}
              onChange={async (value: RadioValue | null) => {
                onChange(value);
                props.setFieldValue(props.fieldName, value);
              }}
              /*
               * Each answer in the reader's language, with its one line
               * under it when it has one - a choice of modes reads as plain
               * answers (a reminder rule's Resolved / Acknowledged).
               */
              options={radioButtonOptions.map(
                (option: BasicRadioButtonOption) => {
                  return {
                    label: translateString(option.title) || option.title,
                    value: option.value,
                    ...(option.description
                      ? {
                          description:
                            translateString(option.description) ||
                            option.description,
                        }
                      : {}),
                  };
                },
              )}
              value={
                props.currentValues &&
                (props.currentValues as any)[props.fieldName]
                  ? (props.currentValues as any)[props.fieldName]
                  : ""
              }
            />
          )}

          {props.field.fieldType === FormFieldSchemaType.LongText &&
            withTemplateVariables(
              <TextArea
                autoFocus={
                  !props.disableAutofocus &&
                  (props.field.autoFocus !== undefined
                    ? props.field.autoFocus
                    : index === 1)
                }
                id={fieldId}
                ariaDescribedby={describedBy}
                error={props.touched && props.error ? props.error : undefined}
                tabIndex={0}
                dataTestId={props.field.dataTestId}
                disableSpellCheck={props.field.disableSpellCheck}
                autoGrow={props.field.autoGrow}
                readsLeftToRight={props.field.readsLeftToRight}
                onChange={async (value: string) => {
                  onChange(value);
                  props.setFieldValue(props.fieldName, value);
                }}
                onBlur={async () => {
                  props.setFieldTouched(props.fieldName, true);
                }}
                initialValue={
                  props.currentValues &&
                  (props.currentValues as any)[props.fieldName]
                    ? (props.currentValues as any)[props.fieldName]
                    : ""
                }
                placeholder={fieldPlaceholder || ""}
                isPlaceholderTranslated={props.field.isPlaceholderTranslated}
              />,
            )}

          {props.field.fieldType === FormFieldSchemaType.JSON &&
            withTemplateVariables(
              <CodeEditor
                ariaLabelledby={fieldLabelId}
                ariaDescribedby={describedBy}
                error={props.touched && props.error ? props.error : undefined}
                ariaInvalid={Boolean(props.touched && props.error)}
                type={CodeType.JSON}
                /*
                 * The form validates this field with JSON5 when the value is
                 * read that way, so the editor's own check has to agree.
                 */
                allowJSON5={props.field.allowJSON5}
                toolbarActions={codeEditorToolbarActions}
                readOnly={isCodeReadOnly}
                tabIndex={0}
                dataTestId={props.field.dataTestId}
                onChange={async (value: string) => {
                  onChange(value);
                  props.setFieldValue(props.fieldName, value);
                }}
                onBlur={async () => {
                  props.setFieldTouched(props.fieldName, true);
                }}
                initialValue={
                  props.currentValues &&
                  (props.currentValues as any)[props.fieldName]
                    ? (props.currentValues as any)[props.fieldName]
                    : ""
                }
                value={
                  props.currentValues &&
                  (props.currentValues as any)[props.fieldName]
                    ? (props.currentValues as any)[props.fieldName]
                    : ""
                }
                placeholder={fieldPlaceholder || ""}
                isPlaceholderTranslated={props.field.isPlaceholderTranslated}
              />,
            )}

          {props.field.fieldType === FormFieldSchemaType.YAML && (
            <YamlEditor
              ariaLabelledby={fieldLabelId}
              ariaDescribedby={describedBy}
              error={props.touched && props.error ? props.error : undefined}
              readOnly={isCodeReadOnly}
              tabIndex={0}
              dataTestId={props.field.dataTestId}
              onChange={async (value: string) => {
                onChange(value);
                props.setFieldValue(props.fieldName, value);
              }}
              onBlur={async () => {
                props.setFieldTouched(props.fieldName, true);
              }}
              initialValue={
                props.currentValues &&
                (props.currentValues as any)[props.fieldName]
                  ? (props.currentValues as any)[props.fieldName]
                  : ""
              }
              value={
                props.currentValues &&
                (props.currentValues as any)[props.fieldName]
                  ? (props.currentValues as any)[props.fieldName]
                  : ""
              }
              placeholder={fieldPlaceholder || ""}
              isPlaceholderTranslated={props.field.isPlaceholderTranslated}
            />
          )}

          {props.field.fieldType === FormFieldSchemaType.Markdown && (
            <MarkdownEditor
              ariaLabelledby={fieldLabelId}
              ariaDescribedby={describedBy}
              error={props.touched && props.error ? props.error : undefined}
              dataTestId={props.field.dataTestId}
              tabIndex={0}
              disableSpellCheck={props.field.disableSpellCheck}
              allowImageUpload={props.field.allowImageUpload}
              templateVariables={templateVariableGroups}
              templateVariablesDescription={
                props.field.templateVariablesDescription
              }
              templateVariablesFooter={templateVariablesFooter}
              onChange={async (value: string) => {
                onChange(value);
                props.setFieldValue(props.fieldName, value);
              }}
              onBlur={async () => {
                props.setFieldTouched(props.fieldName, true);
              }}
              initialValue={
                props.currentValues &&
                (props.currentValues as any)[props.fieldName]
                  ? (props.currentValues as any)[props.fieldName]
                  : ""
              }
              placeholder={fieldPlaceholder || ""}
              isPlaceholderTranslated={props.field.isPlaceholderTranslated}
            />
          )}

          {props.field.fieldType === FormFieldSchemaType.CustomComponent &&
            props.field.getCustomElement &&
            props.field.getCustomElement(props.currentValues, {
              error: props.touched && props.error ? props.error : undefined,
              tabIndex: 0,
              onChange: async (value: string) => {
                onChange(value);
                props.setFieldValue(props.fieldName, value);
              },
              onBlur: async () => {
                props.setFieldTouched(props.fieldName, true);
              },

              initialValue:
                props.currentValues &&
                (props.currentValues as any)[props.fieldName]
                  ? (props.currentValues as any)[props.fieldName]
                  : "",

              placeholder: fieldPlaceholder || "",
              isPlaceholderTranslated: props.field.isPlaceholderTranslated,

              ariaLabelledby: customElementDrawsOwnLabel
                ? undefined
                : fieldLabelId,

              ariaDescribedby: describedBy,

              // Enter in a custom text box submits, as in the form's own.
              onEnterPress: () => {
                props.submitForm?.();
              },
            })}

          {/*
           * One picker writing a form value per kind - owners are the
           * people in ownerUsers and the teams in ownerTeams - so each is
           * written to the form on its own, as two dropdowns used to. A
           * picker that takes one pick writes each kind's one id, or null:
           * the kind not picked is cleared. Its search list leaves out what
           * the form values its excludePicksOf names hold right now. The
           * field's own onChange hears what was picked by name, as a
           * dropdown's does (an owner rule is named after its owners).
           */}
          {props.field.fieldType === FormFieldSchemaType.PeoplePicker &&
            props.field.peoplePicker && (
              <PeoplePicker
                kinds={getPeoplePickerKinds(props.field.peoplePicker)}
                value={readPeoplePickerFormValue(
                  props.field.peoplePicker,
                  props.currentValues,
                )}
                onChange={(
                  value: PeoplePickerValue,
                  change?: PeoplePickerChange,
                ) => {
                  const formValues: Record<string, PeoplePickerFormValue> =
                    toPeoplePickerFormValues(props.field.peoplePicker!, value);

                  onChange(
                    formValues,
                    change ? toPeoplePickerDropdownChange(change) : undefined,
                  );

                  for (const valueKey of Object.keys(formValues)) {
                    props.setFieldValue(
                      valueKey,
                      formValues[valueKey] as PeoplePickerFormValue,
                    );
                  }

                  props.setFieldTouched(props.fieldName, true);
                }}
                onBlur={() => {
                  props.setFieldTouched(props.fieldName, true);
                }}
                addButtonText={props.field.peoplePicker.addButtonText}
                searchPlaceholder={props.field.peoplePicker.searchPlaceholder}
                emptyText={props.field.peoplePicker.emptyText}
                isSinglePick={props.field.peoplePicker.isSinglePick}
                excluded={readPeoplePickerExcludedValue(
                  props.field.peoplePicker,
                  props.currentValues,
                )}
                whenNobodyPicked={props.field.peoplePicker.whenNobodyPicked}
                onlyMembersOfTeamIds={
                  props.field.peoplePicker.onlyMembersOfTeamIds
                }
                searchHint={props.field.peoplePicker.searchHint}
                readOnly={props.field.peoplePicker.isReadOnly}
                disabled={props.field.disabled}
                error={props.touched && props.error ? props.error : undefined}
                ariaLabelledby={fieldLabelId}
                ariaDescribedby={describedBy}
                dataTestId={props.field.dataTestId}
              />
            )}

          {(props.field.fieldType === FormFieldSchemaType.HTML ||
            props.field.fieldType === FormFieldSchemaType.CSS ||
            props.field.fieldType === FormFieldSchemaType.JavaScript) &&
            withTemplateVariables(
              <CodeEditor
                ariaLabelledby={fieldLabelId}
                ariaDescribedby={describedBy}
                error={props.touched && props.error ? props.error : undefined}
                ariaInvalid={Boolean(props.touched && props.error)}
                tabIndex={0}
                onChange={async (value: string) => {
                  onChange(value);
                  props.setFieldValue(props.fieldName, value);
                }}
                onBlur={async () => {
                  props.setFieldTouched(props.fieldName, true);
                }}
                dataTestId={props.field.dataTestId}
                toolbarActions={codeEditorToolbarActions}
                readOnly={isCodeReadOnly}
                type={codeType}
                initialValue={
                  props.currentValues &&
                  (props.currentValues as any)[props.fieldName]
                    ? (props.currentValues as any)[props.fieldName]
                    : ""
                }
                placeholder={fieldPlaceholder || ""}
                isPlaceholderTranslated={props.field.isPlaceholderTranslated}
              />,
            )}

          {isFileField && (
            <FilePicker
              ariaLabelledby={fieldLabelId}
              ariaDescribedby={describedBy}
              error={props.touched && props.error ? props.error : undefined}
              tabIndex={0}
              onChange={async (files: Array<FileModel>) => {
                /*
                 * Files kept in the browser are the value itself, bytes and
                 * all; uploaded ones are named by what was uploaded.
                 */
                const strippedFiles: Array<FileModel> = props.field
                  .keepFilesInBrowser
                  ? files
                  : files.map((i: FileModel) => {
                      const strippedModel: FileModel = new FileModel();
                      strippedModel._id = i._id!;
                      if (i.name) {
                        strippedModel.name = i.name;
                      }
                      if (i.fileType) {
                        strippedModel.fileType = i.fileType;
                      }
                      return strippedModel;
                    });

                let fileResult: FileModel | Array<FileModel> | null =
                  strippedFiles;

                if (!isMultiFileField) {
                  if (strippedFiles.length > 0) {
                    fileResult = strippedFiles[0] as FileModel;
                  } else {
                    fileResult = null;
                  }
                }

                onChange(fileResult as any);
                props.setFieldValue(props.fieldName, fileResult);
              }}
              onBlur={async () => {
                props.setFieldTouched(props.fieldName, true);
              }}
              mimeTypes={
                props.field.fileTypes
                  ? props.field.fileTypes
                  : props.field.fieldType === FormFieldSchemaType.ImageFile
                    ? [MimeType.png, MimeType.jpeg, MimeType.jpg, MimeType.svg]
                    : []
              }
              isMultiFilePicker={isMultiFileField}
              maxFileSizeInBytes={props.field.maxFileSizeInBytes}
              maxFiles={props.field.maxFiles}
              hint={props.field.fileHint}
              keepFilesInBrowser={props.field.keepFilesInBrowser}
              dataTestId={props.field.dataTestId}
              initialValue={
                props.currentValues &&
                (props.currentValues as any)[props.fieldName]
                  ? (props.currentValues as any)[props.fieldName]
                  : isMultiFileField
                    ? []
                    : undefined
              }
              placeholder={fieldPlaceholder || ""}
              isPlaceholderTranslated={props.field.isPlaceholderTranslated}
            />
          )}

          {props.field.fieldType === FormFieldSchemaType.Toggle && (
            <Toggle
              id={fieldId}
              title={
                translateString(props.field.title) ?? props.field.title ?? ""
              }
              description={translateValue(props.field.description) || ""}
              error={props.touched && props.error ? props.error : undefined}
              /*
               * As every other input here: refused while the form saves,
               * and wherever the field itself is switched off.
               */
              disabled={props.isDisabled || props.field.disabled}
              onChange={async (value: boolean) => {
                onChange(value);
                props.setFieldValue(props.fieldName, value);
              }}
              onBlur={async () => {
                props.setFieldTouched(props.fieldName, true);
              }}
              dataTestId={props.field.dataTestId}
              value={booleanValue}
            />
          )}

          {props.field.fieldType === FormFieldSchemaType.Checkbox && (
            <CheckboxElement
              error={props.touched && props.error ? props.error : undefined}
              title={
                translateString(props.field.title) ?? props.field.title ?? ""
              }
              description={translateValue(props.field.description) || ""}
              onChange={async (value: boolean) => {
                onChange(value);
                props.setFieldValue(props.fieldName, value);
              }}
              dataTestId={props.field.dataTestId}
              onBlur={async () => {
                props.setFieldTouched(props.fieldName, true);
              }}
              onFocus={async () => {
                props.setFieldTouched(props.fieldName, true);
              }}
              initialValue={
                props.currentValues &&
                ((props.currentValues as any)[props.fieldName] === true ||
                  (props.currentValues as any)[props.fieldName] === false)
                  ? (props.currentValues as any)[props.fieldName]
                  : (props.field.defaultValue as boolean) || false
              }
            />
          )}

          {props.field.fieldType === FormFieldSchemaType.CategoryCheckbox && (
            <CategoryCheckbox
              ariaLabelledby={fieldLabelId}
              ariaDescribedby={describedBy}
              categories={props.field.categoryCheckboxProps?.categories || []}
              options={props.field.categoryCheckboxProps?.options || []}
              error={props.touched && props.error ? props.error : undefined}
              dataTestId={props.field.dataTestId}
              onChange={async (value: Array<CategoryCheckboxValue>) => {
                onChange(value);
                props.setFieldValue(props.fieldName, value);
              }}
              initialValue={
                props.currentValues &&
                (props.currentValues as any)[props.fieldName]
                  ? (props.currentValues as any)[props.fieldName]
                  : []
              }
            />
          )}

          {/* Default Field */}
          {(props.field.fieldType === FormFieldSchemaType.Name ||
            props.field.fieldType === FormFieldSchemaType.Email ||
            props.field.fieldType === FormFieldSchemaType.Hostname ||
            props.field.fieldType === FormFieldSchemaType.URL ||
            props.field.fieldType === FormFieldSchemaType.Route ||
            props.field.fieldType === FormFieldSchemaType.Text ||
            props.field.fieldType === FormFieldSchemaType.Number ||
            props.field.fieldType === FormFieldSchemaType.Password ||
            props.field.fieldType === FormFieldSchemaType.EncryptedText ||
            props.field.fieldType === FormFieldSchemaType.Date ||
            props.field.fieldType === FormFieldSchemaType.DateTime ||
            props.field.fieldType === FormFieldSchemaType.Port ||
            props.field.fieldType === FormFieldSchemaType.Phone ||
            props.field.fieldType === FormFieldSchemaType.Domain ||
            props.field.fieldType === FormFieldSchemaType.PositiveNumber) &&
            withTemplateVariables(
              <Input
                autoFocus={
                  !props.disableAutofocus &&
                  (props.field.autoFocus !== undefined
                    ? props.field.autoFocus
                    : index === 1)
                }
                id={fieldId}
                tabIndex={0}
                disabled={props.isDisabled || props.field.disabled}
                error={
                  !props.field.errorMessageInFooter &&
                  props.touched &&
                  props.error
                    ? props.error
                    : undefined
                }
                ariaInvalid={Boolean(
                  props.field.errorMessageInFooter &&
                    props.touched &&
                    props.error,
                )}
                dataTestId={props.field.dataTestId}
                type={fieldType as InputType}
                ariaDescribedby={joinAriaIds(
                  describedBy,
                  props.field.ariaDescribedby,
                )}
                autoComplete={
                  props.field.autoComplete ||
                  (props.field.fieldType
                    ? getAutoComplete(props.field.fieldType)
                    : undefined)
                }
                isOwnCredential={props.field.isOwnCredential}
                showPasswordToggle={props.field.showPasswordToggle}
                /*
                 * A phone number: a phone offers its dial pad, and the field
                 * reads left to right on every page (Input).
                 */
                inputMode={
                  props.field.fieldType === FormFieldSchemaType.Phone
                    ? "tel"
                    : undefined
                }
                // A list of phone numbers typed as text reads so too.
                readsLeftToRight={props.field.readsLeftToRight}
                onChange={(value: string) => {
                  onChange(value);
                  props.setFieldValue(props.fieldName, value);
                }}
                onEnterPress={() => {
                  props.submitForm?.();
                }}
                onBlur={() => {
                  props.setFieldTouched(props.fieldName, true);
                }}
                initialValue={
                  inputInitialValue instanceof Date
                    ? inputInitialValue
                    : String(inputInitialValue ?? "")
                }
                placeholder={fieldPlaceholder || ""}
                isPlaceholderTranslated={props.field.isPlaceholderTranslated}
                /*
                 * An identifier (a claim's name) reads as written in every
                 * language: Input does not look it up.
                 */
                isPlaceholderIdentifier={props.field.isPlaceholderIdentifier}
              />,
            )}
        </div>

        {showMultiSelectCheckboxCategoryModal &&
          getMultiSelectCheckboxCategoryModal()}

        {props.field.showHorizontalRuleBelow && <HorizontalRule />}
      </div>
    );
  };

  return <>{getFormField()}</>;
};

export default FormField;
