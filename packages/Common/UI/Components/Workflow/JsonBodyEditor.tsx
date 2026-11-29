import CodeEditor, { CodeEditorActions } from "../CodeEditor/CodeEditor";
import DictionaryForm, { ValueType } from "../Dictionary/Dictionary";
import { DictionaryEntryValue } from "../Dictionary/DictionaryFilterOperator";
import FieldError from "../Forms/Fields/FieldError";
import Icon from "../Icon/Icon";
import { parseStringDictionaryValue } from "./Utils";
import InsertValueButton from "./ValuePicker/InsertValueButton";
import { referenceForJSON } from "./ValuePicker/TemplateText";
import ValueTextField from "./ValuePicker/ValueTextField";
import { WorkflowViewOnlyContext } from "./WorkflowViewOnly";
import CodeType from "../../../Types/Code/CodeType";
import Dictionary from "../../../Types/Dictionary";
import IconProp from "../../../Types/Icon/IconProp";
import { JSONObject } from "../../../Types/JSON";
import {
  translatableTerm,
  translationKey,
  Translator,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useContext,
  useState,
} from "react";

export interface ComponentProps {
  argumentId: string;
  argumentName: string;
  allowJSON5: boolean;
  initialValue: unknown;
  onChange: (value: string) => void;
  onBlur?: (() => void) | undefined;
  ariaLabelledby?: string | undefined;
  placeholder?: string | undefined;
  error?: string | undefined;
  tabIndex?: number | undefined;
}

const KEY_VALUE_MODE_LABEL: string = translationKey("Key-Value Builder");
const RAW_JSON_MODE_LABEL: string = translationKey("Edit as JSON");
const NESTED_JSON_NOTICE: string = translationKey(
  "This JSON contains nested objects, arrays, or a template expression, so it is shown as raw JSON.",
);

const toJsonString: (value: unknown) => string = (value: unknown): string => {
  if (value === null || value === undefined) {
    return "";
  }

  if (typeof value === "string") {
    return value;
  }

  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return "";
  }
};

const JsonBodyEditor: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isViewOnly: boolean = useContext(WorkflowViewOnlyContext);

  const initialText: string = toJsonString(props.initialValue);
  const initialDictionary: JSONObject | null = parseStringDictionaryValue(
    props.initialValue,
  );

  const [jsonText, setJsonText] = useState<string>(initialText);
  const [dictionaryValue, setDictionaryValue] = useState<
    Dictionary<DictionaryEntryValue>
  >((initialDictionary || {}) as Dictionary<DictionaryEntryValue>);
  const [mode, setMode] = useState<"kv" | "json">("json");
  const [cannotSwitchNotice, setCannotSwitchNotice] = useState<boolean>(false);

  const effectiveMode: "kv" | "json" = isViewOnly ? "json" : mode;

  const handleDictionaryChange: (
    next: Dictionary<DictionaryEntryValue>,
  ) => void = (next: Dictionary<DictionaryEntryValue>): void => {
    setDictionaryValue(next);
    const hasEntries: boolean = Object.keys(next).length > 0;
    const serialized: string = hasEntries ? JSON.stringify(next, null, 2) : "";
    setJsonText(serialized);
    setCannotSwitchNotice(false);
    props.onChange(serialized);
  };

  const handleJsonChange: (next: string) => void = (next: string): void => {
    setJsonText(next);
    setCannotSwitchNotice(false);
    props.onChange(next);
  };

  const handleToggleMode: () => void = (): void => {
    if (effectiveMode === "kv") {
      setMode("json");
      setCannotSwitchNotice(false);
      return;
    }

    const parsed: JSONObject | null = parseStringDictionaryValue(jsonText);

    if (parsed === null) {
      setCannotSwitchNotice(true);
      return;
    }

    setDictionaryValue(parsed as Dictionary<DictionaryEntryValue>);
    setCannotSwitchNotice(false);
    setMode("kv");
  };

  return (
    <div className="space-y-2">
      {!isViewOnly && (
        <div className="flex items-center justify-end gap-2">
          <button
            type="button"
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-xs font-medium text-gray-600 hover:bg-gray-100 hover:text-gray-900"
            data-testid={`workflow-argument-${props.argumentId}-json-mode-toggle`}
            onClick={handleToggleMode}
          >
            <Icon
              icon={
                effectiveMode === "kv" ? IconProp.Code : IconProp.ListBullet
              }
              className="h-3.5 w-3.5 text-gray-500"
            />
            {translator.translateText(
              effectiveMode === "kv"
                ? RAW_JSON_MODE_LABEL
                : KEY_VALUE_MODE_LABEL,
            )}
          </button>
        </div>
      )}

      {cannotSwitchNotice && !isViewOnly && (
        <p className="text-xs text-amber-700">
          {translator.translateText(NESTED_JSON_NOTICE)}
        </p>
      )}

      {effectiveMode === "kv" ? (
        <DictionaryForm
          keyPlaceholder="Key"
          valuePlaceholder="Value"
          addButtonSuffix={props.argumentName}
          readOnly={isViewOnly}
          valueTypes={[ValueType.Text, ValueType.Number, ValueType.Boolean]}
          initialValue={dictionaryValue}
          onChange={handleDictionaryChange}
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
                    name: translatableTerm(props.argumentName),
                    number: row.rowIndex + 1,
                  },
                )}
                isAriaLabelTranslated={true}
                dataTestId={`workflow-argument-${props.argumentId}-kv-value-${row.rowIndex}`}
              />
            );
          }}
        />
      ) : (
        <CodeEditor
          type={CodeType.JSON}
          tabIndex={props.tabIndex}
          error={props.error}
          initialValue={initialText}
          value={jsonText}
          readOnly={isViewOnly}
          allowJSON5={props.allowJSON5}
          ariaLabelledby={props.ariaLabelledby}
          placeholder={props.placeholder}
          onChange={handleJsonChange}
          onBlur={props.onBlur}
          toolbarActions={(editor: CodeEditorActions): ReactNode => {
            if (isViewOnly) {
              return null;
            }

            return (
              <InsertValueButton
                dataTestId={`workflow-argument-${props.argumentId}-insert-value`}
                onPick={(reference: string) => {
                  const selection: { start: number; end: number } =
                    editor.getSelection();
                  editor.insertText(
                    referenceForJSON({
                      text: editor.getText(),
                      start: selection.start,
                      end: selection.end,
                      reference: reference,
                      allowJSON5: props.allowJSON5,
                    }),
                  );
                }}
                onCloseFocus={() => {
                  editor.focus();
                }}
              />
            );
          }}
        />
      )}

      {props.error && effectiveMode === "kv" && (
        <FieldError message={props.error} announce="none" />
      )}
    </div>
  );
};

export default JsonBodyEditor;
