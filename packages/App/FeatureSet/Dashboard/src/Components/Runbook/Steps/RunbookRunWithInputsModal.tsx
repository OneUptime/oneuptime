import CodeType from "Common/Types/Code/CodeType";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import {
  RunbookInputsReadResult,
  RunbookInputsRefusal,
  hasRunbookInputs,
  readRunbookInputs,
} from "Common/Types/Runbook/RunbookInputs";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import CodeEditor from "Common/UI/Components/CodeEditor/CodeEditor";
import FieldError from "Common/UI/Components/Forms/Fields/FieldError";
import Input from "Common/UI/Components/Input/Input";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import UUID from "Common/Utils/UUID";
import React, { FunctionComponent, ReactElement, useState } from "react";

export interface ComponentProps {
  hasUnsaved: boolean;
  isRunning: boolean;
  error?: string | undefined;
  onClose: () => void;
  onRun: (inputs: JSONObject | undefined) => Promise<void>;
}

interface InputRow {
  id: string;
  key: string;
  value: string;
}

type InputsEditorMode = "kv" | "json";

const JSON_INPUTS_PLACEHOLDER: string = '{\n  "host": "web-1"\n}';

function createEmptyRow(): InputRow {
  return {
    id: UUID.generate(),
    key: "",
    value: "",
  };
}

function rowsToObject(rows: Array<InputRow>): JSONObject {
  const result: JSONObject = {};

  for (const row of rows) {
    const trimmedKey: string = row.key.trim();
    if (trimmedKey.length > 0) {
      result[trimmedKey] = row.value;
    }
  }

  return result;
}

function objectToRows(obj: JSONObject): Array<InputRow> {
  const entries: Array<[string, unknown]> = Object.entries(obj);

  if (entries.length === 0) {
    return [createEmptyRow()];
  }

  return entries.map(([key, value]: [string, unknown]): InputRow => {
    return {
      id: UUID.generate(),
      key,
      value:
        typeof value === "string"
          ? value
          : value === null || value === undefined
            ? ""
            : JSON.stringify(value),
    };
  });
}

function getInputsRefusalMessage(
  translator: Translator,
  refusal: RunbookInputsRefusal,
): string {
  switch (refusal) {
    case RunbookInputsRefusal.TooLarge:
      return (
        translator.translateText("Inputs must be 64 KB or smaller.") ||
        "Inputs must be 64 KB or smaller."
      );
    case RunbookInputsRefusal.TooDeep:
      return (
        translator.translateText(
          "Inputs are nested too deeply. Simplify the JSON object.",
        ) || "Inputs are nested too deeply. Simplify the JSON object."
      );
    case RunbookInputsRefusal.NulCharacter:
      return (
        translator.translateText("Inputs cannot contain NUL characters.") ||
        "Inputs cannot contain NUL characters."
      );
    case RunbookInputsRefusal.NotAnObject:
    default:
      return (
        translator.translateText(
          'Write inputs as a JSON object, such as {"host": "web-1"}.',
        ) || 'Write inputs as a JSON object, such as {"host": "web-1"}.'
      );
  }
}

const RunbookRunWithInputsModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [mode, setMode] = useState<InputsEditorMode>("kv");
  const [rows, setRows] = useState<Array<InputRow>>([createEmptyRow()]);
  const [jsonText, setJsonText] = useState<string>("");
  const [validationError, setValidationError] = useState<string>("");

  const switchMode: (nextMode: InputsEditorMode) => void = (
    nextMode: InputsEditorMode,
  ): void => {
    if (nextMode === mode) {
      return;
    }

    setValidationError("");

    if (nextMode === "json") {
      const obj: JSONObject = rowsToObject(rows);
      setJsonText(hasRunbookInputs(obj) ? JSON.stringify(obj, null, 2) : "");
      setMode("json");
      return;
    }

    if (jsonText.trim().length > 0) {
      try {
        const parsed: unknown = JSON.parse(jsonText);
        if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
          setRows(objectToRows(parsed as JSONObject));
        }
      } catch {
        // Keep existing rows if JSON wasn't valid yet.
      }
    }

    setMode("kv");
  };

  const handleSubmit: () => void = (): void => {
    setValidationError("");

    let candidate: unknown = undefined;

    if (mode === "kv") {
      const obj: JSONObject = rowsToObject(rows);
      candidate = hasRunbookInputs(obj) ? obj : undefined;
    } else if (jsonText.trim().length > 0) {
      try {
        candidate = JSON.parse(jsonText);
      } catch {
        setValidationError(
          translator.translateText(
            'Write inputs as a JSON object, such as {"host": "web-1"}.',
          ) || 'Write inputs as a JSON object, such as {"host": "web-1"}.',
        );
        return;
      }
    }

    if (candidate !== undefined) {
      const read: RunbookInputsReadResult = readRunbookInputs(candidate);
      if (read.isRefused) {
        setValidationError(getInputsRefusalMessage(translator, read.refusal));
        return;
      }

      void props.onRun(hasRunbookInputs(read.inputs) ? read.inputs : undefined);
      return;
    }

    void props.onRun(undefined);
  };

  return (
    <Modal
      title="Run Runbook"
      description={
        props.hasUnsaved
          ? "Saves your steps first, then starts a run. Add optional test inputs below."
          : "Starts a new run of this runbook. Add optional test inputs below."
      }
      modalWidth={ModalWidth.Medium}
      onClose={props.onClose}
      closeButtonText="Cancel"
      submitButtonText={props.hasUnsaved ? "Save & Run" : "Run Now"}
      submitButtonStyleType={ButtonStyleType.PRIMARY}
      isLoading={props.isRunning}
      onSubmit={handleSubmit}
    >
      <div className="space-y-4" data-testid="runbook-run-with-inputs-modal">
        {props.error ? (
          <Alert
            type={AlertType.DANGER}
            title={props.error}
            dataTestId="runbook-run-with-inputs-error"
          />
        ) : null}

        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="text-xs font-medium text-gray-700">
            {translator.translateText("Test inputs (optional)")}
          </div>
          <div
            role="group"
            aria-label={translator.translateText("Input format")}
            className="inline-flex rounded-md border border-gray-200 bg-gray-50 p-0.5"
          >
            <button
              type="button"
              aria-pressed={mode === "kv"}
              data-testid="runbook-run-inputs-mode-kv"
              onClick={() => {
                switchMode("kv");
              }}
              className={`rounded px-2.5 py-1 text-xs font-medium transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                mode === "kv"
                  ? "bg-white text-gray-900 shadow-sm"
                  : "text-gray-600 hover:text-gray-900"
              }`}
            >
              {translator.translateText("Key-Value")}
            </button>
            <button
              type="button"
              aria-pressed={mode === "json"}
              data-testid="runbook-run-inputs-mode-json"
              onClick={() => {
                switchMode("json");
              }}
              className={`rounded px-2.5 py-1 text-xs font-medium transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                mode === "json"
                  ? "bg-white text-gray-900 shadow-sm"
                  : "text-gray-600 hover:text-gray-900"
              }`}
            >
              {translator.translateText("JSON")}
            </button>
          </div>
        </div>

        <p className="text-xs text-gray-500">
          <TranslatedSentence
            template="Bash steps read top-level keys as environment variables such as {{bash}}; JavaScript steps read {{javascript}}."
            slots={{
              bash: (
                <code className="rounded bg-gray-100 px-1 py-0.5 font-mono text-gray-800">
                  ONEUPTIME_INPUT_HOST
                </code>
              ),
              javascript: (
                <code className="rounded bg-gray-100 px-1 py-0.5 font-mono text-gray-800">
                  args.inputs
                </code>
              ),
            }}
          />
        </p>

        {mode === "kv" ? (
          <div className="space-y-2" data-testid="runbook-run-inputs-kv">
            {rows.map((row: InputRow, idx: number): ReactElement => {
              return (
                <div key={row.id} className="flex items-center gap-2">
                  <div className="min-w-0 flex-1">
                    <label
                      htmlFor={`runbook-input-key-${idx}`}
                      className="sr-only"
                    >
                      {translator.translateText("Input key")}
                    </label>
                    <Input
                      id={`runbook-input-key-${idx}`}
                      dataTestId={`runbook-input-key-${idx}`}
                      value={row.key}
                      placeholder="Key"
                      onChange={(value: string) => {
                        setValidationError("");
                        setRows((prev: Array<InputRow>) => {
                          return prev.map((item: InputRow): InputRow => {
                            return item.id === row.id
                              ? { ...item, key: value }
                              : item;
                          });
                        });
                      }}
                    />
                  </div>
                  <div className="min-w-0 flex-1">
                    <label
                      htmlFor={`runbook-input-value-${idx}`}
                      className="sr-only"
                    >
                      {translator.translateText("Input value")}
                    </label>
                    <Input
                      id={`runbook-input-value-${idx}`}
                      dataTestId={`runbook-input-value-${idx}`}
                      value={row.value}
                      placeholder="Value"
                      onChange={(value: string) => {
                        setValidationError("");
                        setRows((prev: Array<InputRow>) => {
                          return prev.map((item: InputRow): InputRow => {
                            return item.id === row.id
                              ? { ...item, value: value }
                              : item;
                          });
                        });
                      }}
                    />
                  </div>
                  <Button
                    icon={IconProp.Trash}
                    buttonStyle={ButtonStyleType.ICON}
                    buttonSize={ButtonSize.Small}
                    ariaLabel={translator.translateTemplate(
                      "Remove input {{number}}",
                      { number: idx + 1 },
                    )}
                    isAriaLabelTranslated={true}
                    disabled={rows.length === 1 && !row.key && !row.value}
                    onClick={() => {
                      setRows((prev: Array<InputRow>) => {
                        if (prev.length === 1) {
                          return [createEmptyRow()];
                        }
                        return prev.filter((item: InputRow): boolean => {
                          return item.id !== row.id;
                        });
                      });
                    }}
                  />
                </div>
              );
            })}
            <div>
              <Button
                title="Add Input"
                icon={IconProp.Add}
                buttonStyle={ButtonStyleType.OUTLINE}
                buttonSize={ButtonSize.Small}
                dataTestId="runbook-run-inputs-add-row"
                onClick={() => {
                  setRows((prev: Array<InputRow>) => {
                    return [...prev, createEmptyRow()];
                  });
                }}
              />
            </div>
          </div>
        ) : (
          <div>
            <label htmlFor="runbook-run-inputs-json" className="sr-only">
              {translator.translateText("Inputs (JSON)")}
            </label>
            <CodeEditor
              id="runbook-run-inputs-json"
              dataTestId="runbook-run-inputs-json"
              type={CodeType.JSON}
              value={jsonText}
              onChange={(value: string) => {
                setValidationError("");
                setJsonText(value);
              }}
              placeholder={JSON_INPUTS_PLACEHOLDER}
              isPlaceholderTranslated={true}
            />
          </div>
        )}

        {validationError ? (
          <FieldError
            message={validationError}
            dataTestId="runbook-run-inputs-validation-error"
          />
        ) : null}
      </div>
    </Modal>
  );
};

export default RunbookRunWithInputsModal;
