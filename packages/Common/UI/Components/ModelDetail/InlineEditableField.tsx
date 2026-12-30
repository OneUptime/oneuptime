import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import URL from "../../../Types/API/URL";
import DatabaseProperty from "../../../Types/Database/DatabaseProperty";
import { clearBlankColumnValues } from "../../../Types/Database/BlankColumnValue";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import Dictionary from "../../../Types/Dictionary";
import IconProp from "../../../Types/Icon/IconProp";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import API from "../../Utils/API/API";
import ModelAPI from "../../Utils/ModelAPI/ModelAPI";
import {
  translateNamedAction,
  Translator,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import Button, { ButtonSize, ButtonStyleType } from "../Button/Button";
import ButtonType from "../Button/ButtonTypes";
import Dropdown, {
  DropdownOption,
  DropdownOptionGroup,
  DropdownValue,
} from "../Dropdown/Dropdown";
import EntityDropdown from "../EntityDropdown/LazyEntityDropdown";
import { shouldAutoEnableQuickCreate } from "../EntityDropdown/QuickCreateConfig";
import FieldError from "../Forms/Fields/FieldError";
import { FormType } from "../Forms/ModelForm";
import FormField from "../Forms/Types/Field";
import FormFieldSchemaType from "../Forms/Types/FormFieldSchemaType";
import FormValues from "../Forms/Types/FormValues";
import Validation from "../Forms/Validation";
import Icon from "../Icon/Icon";
import Input, { InputType } from "../Input/Input";
import TextArea from "../TextArea/TextArea";
import React, { ReactElement, useEffect, useState } from "react";

const INLINE_TEXT_FIELD_TYPES: ReadonlySet<FormFieldSchemaType> =
  new Set<FormFieldSchemaType>([
    FormFieldSchemaType.Text,
    FormFieldSchemaType.Name,
    FormFieldSchemaType.Email,
    FormFieldSchemaType.URL,
    FormFieldSchemaType.Hostname,
    FormFieldSchemaType.Domain,
    FormFieldSchemaType.Phone,
    FormFieldSchemaType.Port,
    FormFieldSchemaType.Number,
    FormFieldSchemaType.PositiveNumber,
  ]);

export const isFieldEligibleForInlineEdit: <TBaseModel extends BaseModel>(
  formField: FormField<TBaseModel>,
) => boolean = <TBaseModel extends BaseModel>(
  formField: FormField<TBaseModel>,
): boolean => {
  if (
    formField.disabled ||
    formField.doNotShowWhenEditing ||
    formField.showIf ||
    formField.customValidation ||
    formField.onChange ||
    formField.overrideFieldKey
  ) {
    return false;
  }

  const fieldType: FormFieldSchemaType | undefined = formField.fieldType;

  if (!fieldType) {
    return true; // Defaults to plain text input.
  }

  if (
    INLINE_TEXT_FIELD_TYPES.has(fieldType) ||
    fieldType === FormFieldSchemaType.LongText
  ) {
    return true;
  }

  if (fieldType === FormFieldSchemaType.Dropdown) {
    return Boolean(
      (formField.dropdownOptions && formField.dropdownOptions.length > 0) ||
        formField.dropdownModal?.type,
    );
  }

  return false;
};

const getInputTypeForField: (
  fieldType: FormFieldSchemaType | undefined,
) => InputType = (fieldType: FormFieldSchemaType | undefined): InputType => {
  switch (fieldType) {
    case FormFieldSchemaType.Number:
    case FormFieldSchemaType.PositiveNumber:
    case FormFieldSchemaType.Port:
      return InputType.NUMBER;
    case FormFieldSchemaType.URL:
      return InputType.URL;
    default:
      return InputType.TEXT;
  }
};

const extractInitialDraftValue: (
  rawValue: unknown,
  fieldType: FormFieldSchemaType | undefined,
) => string | number | boolean | null = (
  rawValue: unknown,
  fieldType: FormFieldSchemaType | undefined,
): string | number | boolean | null => {
  if (rawValue === undefined || rawValue === null) {
    return fieldType === FormFieldSchemaType.Dropdown ? null : "";
  }

  if (rawValue instanceof DatabaseProperty) {
    return rawValue.toString();
  }

  if (typeof rawValue === "object") {
    const entityId: unknown = (rawValue as Record<string, unknown>)["_id"];

    if (entityId !== undefined && entityId !== null) {
      return entityId instanceof DatabaseProperty
        ? entityId.toString()
        : String(entityId);
    }

    return "";
  }

  if (
    fieldType === FormFieldSchemaType.Dropdown &&
    (typeof rawValue === "string" ||
      typeof rawValue === "number" ||
      typeof rawValue === "boolean")
  ) {
    return rawValue;
  }

  return String(rawValue);
};

const findSelectedDropdownOption: (
  value: DropdownValue | null,
  options: Array<DropdownOption | DropdownOptionGroup> | undefined,
) => DropdownOption | undefined = (
  value: DropdownValue | null,
  options: Array<DropdownOption | DropdownOptionGroup> | undefined,
): DropdownOption | undefined => {
  if (value === null || value === undefined || !options) {
    return undefined;
  }

  for (const item of options) {
    if ("options" in item && Array.isArray(item.options)) {
      const found: DropdownOption | undefined = item.options.find(
        (opt: DropdownOption): boolean => {
          return opt.value === value;
        },
      );

      if (found) {
        return found;
      }
    } else if ((item as DropdownOption).value === value) {
      return item as DropdownOption;
    }
  }

  return undefined;
};

export interface InlineEditableFieldProps<TBaseModel extends BaseModel> {
  fieldKey: string;
  fieldTitle: string;
  formField: FormField<TBaseModel>;
  item: TBaseModel;
  modelType: { new (): TBaseModel };
  modelId: ObjectID;
  modelAPI?: typeof ModelAPI | undefined;
  createOrUpdateApiUrl?: URL | undefined;
  renderedValue: ReactElement;
  isEditing: boolean;
  onStartEdit: () => void;
  onCancelEdit: () => void;
  onSaved: (updatedModel: TBaseModel) => void;
}

const InlineEditableField: <TBaseModel extends BaseModel>(
  props: InlineEditableFieldProps<TBaseModel>,
) => ReactElement = <TBaseModel extends BaseModel>(
  props: InlineEditableFieldProps<TBaseModel>,
): ReactElement => {
  const translator: Translator = useTranslator();
  const fieldType: FormFieldSchemaType | undefined = props.formField.fieldType;
  const rawValue: unknown = (props.item as unknown as Record<string, unknown>)[
    props.fieldKey
  ];

  const [draftValue, setDraftValue] = useState<
    string | number | boolean | null
  >(() => {
    return extractInitialDraftValue(rawValue, fieldType);
  });
  const [error, setError] = useState<string>("");
  const [isSaving, setIsSaving] = useState<boolean>(false);

  useEffect(() => {
    if (props.isEditing) {
      setDraftValue(extractInitialDraftValue(rawValue, fieldType));
      setError("");
    }
  }, [props.isEditing, rawValue, fieldType]);

  const editAriaLabel: string = translateNamedAction(translator, {
    template: "Edit {{itemName}}",
    itemName: props.fieldTitle || props.fieldKey,
  });

  if (!props.isEditing) {
    return (
      <div className="group/inline-edit flex w-full items-start gap-2">
        <div className="min-w-0 flex-1">{props.renderedValue}</div>
        <button
          type="button"
          aria-label={editAriaLabel}
          data-testid={`inline-edit-trigger-${props.fieldKey}`}
          onClick={props.onStartEdit}
          className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded text-gray-500 transition-colors hover:bg-gray-100 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
        >
          <Icon icon={IconProp.Edit} className="h-3.5 w-3.5" />
        </button>
      </div>
    );
  }

  const isRequired: boolean =
    typeof props.formField.required === "function"
      ? props.formField.required(
          props.item as unknown as FormValues<TBaseModel>,
        )
      : Boolean(props.formField.required);

  const handleSave: () => Promise<void> = async (): Promise<void> => {
    if (isSaving) {
      return;
    }

    const normalizedField: FormField<TBaseModel> = {
      ...props.formField,
      name: props.fieldKey,
      title: props.formField.title || props.fieldTitle || props.fieldKey,
      required: isRequired,
    };

    const validationErrors: Dictionary<string> = Validation.validate({
      values: {
        [props.fieldKey]: draftValue,
      } as FormValues<TBaseModel>,
      formFields: [normalizedField],
      onValidate: undefined,
      currentFormStepId: null,
    });

    if (validationErrors[props.fieldKey]) {
      setError(validationErrors[props.fieldKey] as string);
      return;
    }

    setError("");
    setIsSaving(true);

    try {
      const tempModel: TBaseModel = new props.modelType();
      const valuesToSend: JSONObject = {
        _id: props.modelId.toString(),
        [props.fieldKey]: draftValue as unknown as JSONObject[string],
      };

      if (
        fieldType === FormFieldSchemaType.Email &&
        typeof valuesToSend[props.fieldKey] === "string"
      ) {
        valuesToSend[props.fieldKey] = (
          valuesToSend[props.fieldKey] as string
        ).toLowerCase();
      }

      clearBlankColumnValues(valuesToSend, tempModel, {
        [props.fieldKey]: rawValue,
      });

      const columnMetadata: TableColumnMetadata | undefined =
        tempModel.hasColumn(props.fieldKey)
          ? tempModel.getTableColumnMetadata(props.fieldKey)
          : undefined;

      if (
        columnMetadata &&
        columnMetadata.modelType &&
        columnMetadata.type === TableColumnType.Entity &&
        typeof valuesToSend[props.fieldKey] === "string" &&
        valuesToSend[props.fieldKey]
      ) {
        const relatedModel: BaseModel = new columnMetadata.modelType();
        relatedModel._id = valuesToSend[props.fieldKey] as string;
        valuesToSend[props.fieldKey] = relatedModel as unknown as JSONObject;
      }

      const updatedModel: TBaseModel = BaseModel.fromJSON(
        valuesToSend,
        props.modelType,
      ) as TBaseModel;

      const modelAPI: typeof ModelAPI = props.modelAPI || ModelAPI;

      await modelAPI.createOrUpdate<TBaseModel>({
        model: updatedModel,
        modelType: props.modelType,
        formType: FormType.Update,
        requestOptions: {
          overrideRequestUrl: props.createOrUpdateApiUrl,
        },
      });

      props.onSaved(updatedModel);
    } catch (err: unknown) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setIsSaving(false);
    }
  };

  const handleKeyDown: (event: React.KeyboardEvent<HTMLDivElement>) => void = (
    event: React.KeyboardEvent<HTMLDivElement>,
  ): void => {
    if (event.key === "Escape" && !event.defaultPrevented && !isSaving) {
      event.preventDefault();
      props.onCancelEdit();
    }
  };

  const renderControl: () => ReactElement = (): ReactElement => {
    if (fieldType === FormFieldSchemaType.LongText) {
      return (
        <TextArea
          autoFocus={true}
          rows={3}
          value={typeof draftValue === "string" ? draftValue : ""}
          placeholder={props.formField.placeholder}
          isPlaceholderTranslated={props.formField.isPlaceholderTranslated}
          disableSpellCheck={props.formField.disableSpellCheck}
          dataTestId={`inline-edit-input-${props.fieldKey}`}
          onChange={(value: string) => {
            setDraftValue(value);
            if (error) {
              setError("");
            }
          }}
        />
      );
    }

    if (
      fieldType === FormFieldSchemaType.Dropdown &&
      props.formField.dropdownModal?.type
    ) {
      return (
        <EntityDropdown
          autoFocus={true}
          ariaLabel={props.fieldTitle || props.fieldKey}
          dataTestId={`inline-edit-input-${props.fieldKey}`}
          disabled={isSaving}
          isClearable={!isRequired}
          isMultiSelect={false}
          modelType={props.formField.dropdownModal.type}
          modelAPI={props.modelAPI}
          labelField={props.formField.dropdownModal.labelField}
          valueField={props.formField.dropdownModal.valueField}
          query={props.formField.dropdownModal.query}
          emptyListText={props.formField.dropdownModal.emptyListText}
          notFoundLabel={props.formField.dropdownModal.notFoundLabel}
          heldValueQuery={props.formField.dropdownModal.heldValueQuery}
          searchFields={props.formField.dropdownModal.searchFields}
          descriptionField={props.formField.dropdownModal.descriptionField}
          allowQuickCreate={
            props.formField.dropdownModal.allowQuickCreate !== undefined
              ? props.formField.dropdownModal.allowQuickCreate
              : shouldAutoEnableQuickCreate({
                  modelType: props.formField.dropdownModal.type,
                  valueField: props.formField.dropdownModal.valueField,
                  query: props.formField.dropdownModal.query,
                })
          }
          options={props.formField.dropdownOptions || []}
          placeholder={props.formField.placeholder}
          isPlaceholderTranslated={props.formField.isPlaceholderTranslated}
          value={draftValue === null ? undefined : draftValue}
          onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
            setDraftValue(
              Array.isArray(value) ? value[0] ?? null : value ?? null,
            );
            if (error) {
              setError("");
            }
          }}
        />
      );
    }

    if (fieldType === FormFieldSchemaType.Dropdown) {
      return (
        <Dropdown
          ariaLabel={props.fieldTitle || props.fieldKey}
          dataTestId={`inline-edit-input-${props.fieldKey}`}
          disabled={isSaving}
          isClearable={!isRequired}
          options={props.formField.dropdownOptions || []}
          placeholder={props.formField.placeholder}
          isPlaceholderTranslated={props.formField.isPlaceholderTranslated}
          value={findSelectedDropdownOption(
            draftValue,
            props.formField.dropdownOptions,
          )}
          onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
            setDraftValue(
              Array.isArray(value) ? value[0] ?? null : value ?? null,
            );
            if (error) {
              setError("");
            }
          }}
        />
      );
    }

    return (
      <Input
        autoFocus={true}
        ariaLabel={props.fieldTitle || props.fieldKey}
        dataTestId={`inline-edit-input-${props.fieldKey}`}
        disabled={isSaving}
        type={getInputTypeForField(fieldType)}
        value={
          draftValue === null || draftValue === undefined
            ? ""
            : String(draftValue)
        }
        placeholder={props.formField.placeholder}
        isPlaceholderTranslated={props.formField.isPlaceholderTranslated}
        disableSpellCheck={props.formField.disableSpellCheck}
        onChange={(value: string) => {
          setDraftValue(value);
          if (error) {
            setError("");
          }
        }}
        onEnterPress={() => {
          void handleSave();
        }}
      />
    );
  };

  return (
    <div
      className="w-full space-y-2"
      data-testid={`inline-edit-editor-${props.fieldKey}`}
      onKeyDown={handleKeyDown}
    >
      {renderControl()}
      {error && <FieldError message={error} />}
      <div className="flex items-center gap-2">
        <Button
          title="Save"
          buttonStyle={ButtonStyleType.PRIMARY}
          buttonSize={ButtonSize.Small}
          type={ButtonType.Button}
          isLoading={isSaving}
          disabled={isSaving}
          dataTestId="inline-edit-save-button"
          onClick={() => {
            void handleSave();
          }}
        />
        <Button
          title="Cancel"
          buttonStyle={ButtonStyleType.NORMAL}
          buttonSize={ButtonSize.Small}
          type={ButtonType.Button}
          disabled={isSaving}
          dataTestId="inline-edit-cancel-button"
          onClick={props.onCancelEdit}
        />
      </div>
    </div>
  );
};

export default InlineEditableField;
