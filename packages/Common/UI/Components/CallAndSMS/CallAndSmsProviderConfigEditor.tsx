import React, { FunctionComponent, ReactElement, useState } from "react";
import CallAndSmsProviderTypes, {
  CallAndSmsProviderCapabilities,
  CallAndSmsProviderType,
} from "../../../Types/CallAndSMS/CallAndSmsProviderType";
import { TwilioMessageKind } from "../../../Utils/Project/TwilioAccount";
import {
  CallAndSmsProviderFieldSpec,
  ProviderFieldSelectOption,
  getProviderChannelLabel,
  getProviderFieldSpecs,
  getProvidersByCategory,
  isProviderMoved,
  isProviderTitleProductName,
  isProviderValueBlank,
} from "./CallAndSmsProviderFormFields";
import { SavedCredentialNotice } from "../Forms/Utils/SavedCredentialField";
import { JSONObject } from "../../../Types/JSON";
import { removeStoredFieldName } from "../../../Utils/SavedCredentials";
import { getHandDrawnButtonStateClassName } from "../Button/ButtonStates";
import Dropdown, { DropdownOption, DropdownValue } from "../Dropdown/Dropdown";
import useTranslator from "../../Utils/UseTranslator";
import { translatableTerm, Translator } from "../../Utils/TranslateTemplate";

export interface CallAndSmsProviderConfigEditorProps {
  channel?: TwilioMessageKind | undefined;
  excludeTwilio?: boolean | undefined;
  disableProviderSelection?: boolean | undefined;
  isEditing?: boolean | undefined;
  /*
   * The saved settings of a project's provider. At another address than
   * theirs the editor asks for its credentials again.
   */
  savedConfig?: JSONObject | undefined;
  providerType: CallAndSmsProviderType;
  values: Record<string, string | number | boolean | undefined>;
  onProviderTypeChange: (providerType: CallAndSmsProviderType) => void;
  onChange: (
    values: Record<string, string | number | boolean | undefined>,
  ) => void;
}

const CallAndSmsProviderConfigEditor: FunctionComponent<
  CallAndSmsProviderConfigEditorProps
> = (props: CallAndSmsProviderConfigEditorProps): ReactElement => {
  const translator: Translator = useTranslator();
  const [showAdvanced, setShowAdvanced] = useState<boolean>(false);

  const grouped: {
    cloud: Array<CallAndSmsProviderType>;
    selfHosted: Array<CallAndSmsProviderType>;
  } = getProvidersByCategory(props.channel, {
    excludeTwilio: props.excludeTwilio,
  });

  const allFields: Array<CallAndSmsProviderFieldSpec> = getProviderFieldSpecs(
    props.providerType,
    props.channel,
  ).filter((f: CallAndSmsProviderFieldSpec): boolean => {
    return !f.showIf || f.showIf(props.values);
  });
  const basicFields: Array<CallAndSmsProviderFieldSpec> = allFields.filter(
    (f: CallAndSmsProviderFieldSpec): boolean => {
      return !f.advanced;
    },
  );
  const advancedFields: Array<CallAndSmsProviderFieldSpec> = allFields.filter(
    (f: CallAndSmsProviderFieldSpec): boolean => {
      return Boolean(f.advanced);
    },
  );

  const updateField: (
    key: string,
    value: string | number | boolean | undefined,
  ) => void = (
    key: string,
    value: string | number | boolean | undefined,
  ): void => {
    props.onChange({
      ...props.values,
      [key]: value,
    });
  };

  const isMoved: boolean = isProviderMoved({
    providerType: props.providerType,
    savedConfig: props.savedConfig,
    values: props.values,
  });

  // Under a credential left blank at another address: enter it again, or remove it.
  const renderAskedAgain: (
    spec: CallAndSmsProviderFieldSpec,
  ) => ReactElement = (spec: CallAndSmsProviderFieldSpec): ReactElement => {
    if (
      !isMoved ||
      !spec.isSecret ||
      !isProviderValueBlank(props.values, spec.key)
    ) {
      return <></>;
    }

    const removeKey: string = removeStoredFieldName(spec.key);
    const isRemoved: boolean = props.values[removeKey] === true;

    return (
      <>
        {!isRemoved ? (
          <SavedCredentialNotice isNeeded={spec.required} />
        ) : (
          <></>
        )}
        {!spec.required ? (
          <label className="mt-2 flex items-center justify-between rounded-md border border-gray-200 px-3 py-2">
            <span className="text-sm font-medium text-gray-700">
              {translator.translateTemplate("Remove the stored {{field}}", {
                field: translatableTerm(spec.title),
              })}
            </span>
            <input
              type="checkbox"
              checked={isRemoved}
              data-testid={`provider-field-${removeKey}`}
              onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
                updateField(removeKey, e.target.checked);
              }}
              className="h-4 w-4 rounded border-gray-300 text-indigo-600"
            />
          </label>
        ) : (
          <></>
        )}
      </>
    );
  };

  const renderProviderButton: (
    providerType: CallAndSmsProviderType,
  ) => ReactElement = (providerType: CallAndSmsProviderType): ReactElement => {
    const cap: CallAndSmsProviderCapabilities =
      CallAndSmsProviderTypes.getCapabilities(providerType);
    const isSelected: boolean = props.providerType === providerType;
    const title: string = isProviderTitleProductName(providerType)
      ? cap.label
      : translator.translateText(cap.label) || cap.label;

    return (
      <button
        key={providerType}
        type="button"
        disabled={props.disableProviderSelection}
        data-testid={`provider-option-${providerType}`}
        onClick={() => {
          props.onProviderTypeChange(providerType);
        }}
        className={`rounded-lg border p-3 text-left transition ${
          isSelected
            ? "border-indigo-600 bg-indigo-50 ring-1 ring-indigo-600"
            : "border-gray-200 bg-white"
        } ${getHandDrawnButtonStateClassName({
          isLocked: props.disableProviderSelection,
          hoverClassName: isSelected ? "" : "hover:border-gray-300",
        })}`}
      >
        <div className="text-sm font-semibold text-gray-900">{title}</div>
        <div className="mt-0.5 text-xs text-gray-500">
          {translator.translateText(getProviderChannelLabel(cap)) ||
            getProviderChannelLabel(cap)}
        </div>
      </button>
    );
  };

  const renderField: (spec: CallAndSmsProviderFieldSpec) => ReactElement = (
    spec: CallAndSmsProviderFieldSpec,
  ): ReactElement => {
    const rawValue: string | number | boolean | undefined =
      props.values[spec.key];
    const labelText: string =
      translator.translateText(spec.title) || spec.title;
    const placeholderText: string =
      spec.isSecret && props.isEditing && !isMoved
        ? translator.translateText("Leave blank to keep current value") ||
          "Leave blank to keep current value"
        : spec.exampleValue || "";

    if (spec.inputType === "toggle") {
      return (
        <label
          key={spec.key}
          className="flex items-center justify-between rounded-md border border-gray-200 px-3 py-2"
        >
          <span className="text-sm font-medium text-gray-700">{labelText}</span>
          <input
            type="checkbox"
            checked={Boolean(rawValue)}
            data-testid={`provider-field-${spec.key}`}
            onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
              updateField(spec.key, e.target.checked);
            }}
            className="h-4 w-4 rounded border-gray-300 text-indigo-600"
          />
        </label>
      );
    }

    if (spec.inputType === "select") {
      const options: Array<DropdownOption> = (spec.options || []).map(
        (opt: ProviderFieldSelectOption): DropdownOption => {
          return { value: opt.value, label: opt.label };
        },
      );
      const inputId: string = `provider-field-${spec.key}-input`;

      /*
       * A field never set shows its first choice, the one the provider
       * uses when none is given, as the browser's own select did.
       */
      const selected: DropdownOption | undefined =
        options.find((option: DropdownOption): boolean => {
          return option.value === rawValue;
        }) || options[0];

      return (
        <div key={spec.key}>
          <label
            htmlFor={inputId}
            className="block text-sm font-medium text-gray-700"
          >
            {labelText}
          </label>
          <Dropdown
            inputId={inputId}
            className="mt-1"
            options={options}
            value={selected}
            dataTestId={`provider-field-${spec.key}`}
            isClearable={false}
            onChange={(value: DropdownValue | Array<DropdownValue> | null) => {
              if (value === null || Array.isArray(value)) {
                return;
              }

              updateField(spec.key, String(value));
            }}
          />
        </div>
      );
    }

    if (spec.inputType === "textarea") {
      return (
        <div key={spec.key}>
          <label className="block text-sm font-medium text-gray-700">
            {labelText}
          </label>
          <textarea
            rows={3}
            value={typeof rawValue === "string" ? rawValue : ""}
            placeholder={placeholderText}
            data-testid={`provider-field-${spec.key}`}
            onChange={(e: React.ChangeEvent<HTMLTextAreaElement>) => {
              updateField(spec.key, e.target.value);
            }}
            className="mt-1 block w-full rounded-md border border-gray-300 px-3 py-2 font-mono text-xs text-gray-900 shadow-sm focus:border-indigo-500 focus:outline-none"
          />
          {renderAskedAgain(spec)}
        </div>
      );
    }

    return (
      <div key={spec.key}>
        <label className="block text-sm font-medium text-gray-700">
          {labelText}
        </label>
        <input
          type={
            spec.inputType === "password"
              ? "password"
              : spec.inputType === "number"
                ? "number"
                : spec.inputType === "url"
                  ? "url"
                  : "text"
          }
          value={
            rawValue !== undefined && rawValue !== null ? String(rawValue) : ""
          }
          placeholder={placeholderText}
          data-testid={`provider-field-${spec.key}`}
          onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
            updateField(spec.key, e.target.value);
          }}
          className="mt-1 block w-full rounded-md border border-gray-300 px-3 py-2 text-sm text-gray-900 shadow-sm focus:border-indigo-500 focus:outline-none"
        />
        {renderAskedAgain(spec)}
      </div>
    );
  };

  return (
    <div className="space-y-4">
      {!props.disableProviderSelection ? (
        <div className="space-y-3">
          {grouped.cloud.length > 0 ? (
            <div>
              <div className="mb-2 text-xs font-semibold uppercase tracking-wide text-gray-500">
                {translator.translateText("Cloud Providers")}
              </div>
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                {grouped.cloud.map(renderProviderButton)}
              </div>
            </div>
          ) : (
            <></>
          )}
          {grouped.selfHosted.length > 0 ? (
            <div>
              <div className="mb-2 text-xs font-semibold uppercase tracking-wide text-gray-500">
                {translator.translateText("Self-Hosted and Air-Gapped")}
              </div>
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                {grouped.selfHosted.map(renderProviderButton)}
              </div>
            </div>
          ) : (
            <></>
          )}
        </div>
      ) : (
        <></>
      )}

      {basicFields.length > 0 ? (
        <div className="space-y-3 pt-2">{basicFields.map(renderField)}</div>
      ) : (
        <></>
      )}

      {advancedFields.length > 0 ? (
        <div className="border-t border-gray-200 pt-3">
          <button
            type="button"
            data-testid="provider-toggle-advanced"
            onClick={() => {
              setShowAdvanced((prev: boolean): boolean => {
                return !prev;
              });
            }}
            className="text-sm font-medium text-indigo-600 hover:text-indigo-500"
          >
            {showAdvanced
              ? translator.translateText("Hide Advanced")
              : translator.translateText("Advanced")}
          </button>
          {showAdvanced ? (
            <div className="mt-3 space-y-3">
              {advancedFields.map(renderField)}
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
};

export default CallAndSmsProviderConfigEditor;
