import CodeContextRecordPicker, {
  RECORD_KIND_COPY,
} from "./CodeContextRecordPicker";
import {
  CodeContextRecordItem,
  CodeContextRecordKind,
} from "./CodeContextRecordPickerApi";
import {
  CODE_TASK_CONTEXT_KINDS,
  CODE_TASK_PROFILE_CHIP_LABEL,
  CodeTaskContextKindCopy,
} from "./CodeTaskCopy";
import Service from "Common/Models/DatabaseModels/Service";
import {
  CODE_TASK_LIMITS,
  CODE_TASK_LOG_WINDOWS_IN_HOURS,
  CodeTaskContextInput,
  CodeTaskContextInputUtil,
  CodeTaskContextType,
  DEFAULT_CODE_TASK_LOG_WINDOW_IN_HOURS,
  DEFAULT_CODE_TASK_PROFILE_WINDOW_IN_HOURS,
} from "Common/Types/AI/CodeTask";
import Exception from "Common/Types/Exception/Exception";
import { DropdownValue } from "Common/UI/Components/Dropdown/Dropdown";
import EntityDropdown from "Common/UI/Components/EntityDropdown/EntityDropdown";
import FieldLabelElement from "Common/UI/Components/Forms/Fields/FieldLabel";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { ProfileCategory } from "Common/Utils/Profiles/ProfileTypes";
import { PROFILE_FIX_CATEGORIES } from "Common/Utils/Suggestions/ProfileFixSuggestion";
import React, { FunctionComponent, ReactElement, useState } from "react";
import { PROFILE_KIND_LABELS } from "../../Utils/ProfilesView";

/*
 * A piece of context a person is adding to a request, before it is sent:
 * what goes to the server, what its chip says meanwhile, and its optional
 * full hover text when the chip is shortened.
 */
export interface CodeContextDraft {
  input: CodeTaskContextInput;
  label: string;
  tooltip?: string | undefined;
}

const isRecordContextKind: (
  kind: CodeTaskContextType,
) => kind is CodeContextRecordKind = (
  kind: CodeTaskContextType,
): kind is CodeContextRecordKind => {
  return (
    kind === CodeTaskContextType.Exception ||
    kind === CodeTaskContextType.Incident ||
    kind === CodeTaskContextType.Alert ||
    kind === CodeTaskContextType.Monitor
  );
};

// What each kind's dialog says it is for.
const KIND_DESCRIPTIONS: Record<CodeTaskContextType, string> = {
  [CodeTaskContextType.File]: translationKey(
    "A file or folder in this repository. AI reads it first.",
  ),
  [CodeTaskContextType.Note]: translationKey(
    "Text AI should know: an error, a spec, a log line.",
  ),
  [CodeTaskContextType.Link]: translationKey(
    "A web address, given to AI as a reference.",
  ),
  /*
   * A task that carries a private incident or alert is read only by those
   * who may read it (#9186), so the dialog says so where it is added.
   */
  [CodeTaskContextType.Incident]: translationKey(
    "AI reads the incident as it is now: its state, description and root cause. If it is private, only those who can see it will see this task.",
  ),
  [CodeTaskContextType.Alert]: translationKey(
    "AI reads the alert as it is now: its state, description and root cause. If it is private, only those who can see it will see this task.",
  ),
  [CodeTaskContextType.Exception]: translationKey(
    "AI reads the exception's message and stack trace.",
  ),
  [CodeTaskContextType.Monitor]: translationKey(
    "AI reads the monitor's type, status and description.",
  ),
  [CodeTaskContextType.Trace]: translationKey(
    "AI reads the trace's spans: their names, timings and errors.",
  ),
  [CodeTaskContextType.Logs]: translationKey(
    "AI reads the latest log lines that contain your search.",
  ),
  [CodeTaskContextType.Profile]: translationKey(
    "AI reads where the function's time goes in the service's profiles: who calls it, what it calls and its hottest lines.",
  ),
};

// How much of a note its chip shows, cut at a word.
export const NOTE_CHIP_LENGTH: number = 60;

/*
 * A note's chip: its first words on one line, ending in "…" when there is
 * more. The whole note is the chip's tooltip.
 */
export const getNoteChipLabel: (text: string) => string = (
  text: string,
): string => {
  const line: string = text.split(/\s+/).join(" ").trim();

  if (line.length <= NOTE_CHIP_LENGTH) {
    return line;
  }

  const cut: string = line.substring(0, NOTE_CHIP_LENGTH);
  const lastSpace: number = cut.lastIndexOf(" ");

  return `${(lastSpace > NOTE_CHIP_LENGTH / 2 ? cut.substring(0, lastSpace) : cut).trimEnd()}…`;
};

// The kinds of profile a Code request can be given: those a fix acts on.
export const CODE_CONTEXT_PROFILE_KINDS: ReadonlyArray<ProfileCategory> =
  PROFILE_FIX_CATEGORIES;

const LOG_WINDOW_LABELS: Record<number, string> = {
  1: translationKey("Last hour"),
  24: translationKey("Last day"),
  168: translationKey("Last week"),
};

const INPUT_CLASS_NAME: string =
  "block w-full rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900 placeholder-gray-400 shadow-sm focus:border-indigo-500 focus:outline-none focus:ring-1 focus:ring-indigo-500";

export interface ComponentProps {
  kind: CodeTaskContextType;
  onAdd: (draft: CodeContextDraft) => void;
  // Optional batch callback when a person picks multiple records in one visit.
  onAddMany?: ((drafts: Array<CodeContextDraft>) => void) | undefined;
  // Record IDs of this kind already attached to the request.
  existingRecordIds?: ReadonlySet<string> | undefined;
  // Remaining context items allowed on the request.
  maxAddCount?: number | undefined;
  onClose: () => void;
}

/*
 * Adding context to a request: one focused dialog per kind — a roomy
 * searchable list for OneUptime records (exceptions, incidents, alerts,
 * monitors) or concise inputs for paths, notes, links, traces, logs and
 * profiles. What the person picks is checked with the server's own rules
 * (CodeTaskContextInputUtil) before it is added, so a mistyped path or
 * trace ID is caught here, not after sending.
 */
const CodeContextModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const kind: CodeTaskContextKindCopy = CODE_TASK_CONTEXT_KINDS[props.kind];
  const isRecordPicker: boolean = isRecordContextKind(props.kind);

  const [text, setText] = useState<string>("");
  const [title, setTitle] = useState<string>("");
  const [selectedRecords, setSelectedRecords] = useState<
    Array<CodeContextRecordItem>
  >([]);
  const [serviceId, setServiceId] = useState<string>("");
  const [hours, setHours] = useState<number>(
    props.kind === CodeTaskContextType.Profile
      ? DEFAULT_CODE_TASK_PROFILE_WINDOW_IN_HOURS
      : DEFAULT_CODE_TASK_LOG_WINDOW_IN_HOURS,
  );
  const [profileKind, setProfileKind] = useState<ProfileCategory>(
    ProfileCategory.Cpu,
  );
  const [error, setError] = useState<string | null>(null);

  const emitDrafts: (drafts: Array<CodeContextDraft>) => void = (
    drafts: Array<CodeContextDraft>,
  ): void => {
    if (drafts.length === 0) {
      return;
    }

    if (props.onAddMany) {
      props.onAddMany(drafts);
      return;
    }

    for (const draft of drafts) {
      props.onAdd(draft);
    }
  };

  const buildRecordDraft: (
    record: CodeContextRecordItem,
  ) => CodeContextDraft = (record: CodeContextRecordItem): CodeContextDraft => {
    const input: CodeTaskContextInput = CodeTaskContextInputUtil.readItem({
      type: props.kind,
      id: record.id,
    });
    const fallbackLabel: string = record.isTitleTranslatable
      ? translator.translateText(record.title) || record.title
      : translator.translateTemplate(kind.label);
    const label: string = record.chipLabel || fallbackLabel;

    return {
      input,
      label,
      tooltip: record.tooltip || label,
    };
  };

  const buildRaw: () => Record<string, unknown> = (): Record<
    string,
    unknown
  > => {
    switch (props.kind) {
      case CodeTaskContextType.File:
        return { type: props.kind, path: text };
      case CodeTaskContextType.Note:
        return { type: props.kind, text: text };
      case CodeTaskContextType.Link:
        return { type: props.kind, url: text, title: title };
      case CodeTaskContextType.Trace:
        return { type: props.kind, traceId: text };
      case CodeTaskContextType.Logs:
        return {
          type: props.kind,
          search: text,
          hours: hours,
          ...(serviceId ? { serviceId: serviceId } : {}),
        };
      case CodeTaskContextType.Profile:
        return {
          type: props.kind,
          functionName: text.trim(),
          serviceId: serviceId,
          profileType: profileKind,
          hours: hours,
        };
      default:
        return { type: props.kind, id: selectedRecords[0]?.id || "" };
    }
  };

  const describe: (input: CodeTaskContextInput) => string = (
    input: CodeTaskContextInput,
  ): string => {
    switch (input.type) {
      case CodeTaskContextType.File:
        return input.path || "";
      case CodeTaskContextType.Note:
        return getNoteChipLabel(input.text || "");
      case CodeTaskContextType.Link:
        return input.title || input.url || "";
      case CodeTaskContextType.Trace:
        return translator.translateTemplate("Trace {{traceId}}", {
          traceId: `${(input.traceId || "").substring(0, 8)}…`,
        });
      case CodeTaskContextType.Logs:
        return translator.translateTemplate('Logs matching "{{search}}"', {
          search: input.search || "",
        });
      case CodeTaskContextType.Profile:
        return translator.translateTemplate(CODE_TASK_PROFILE_CHIP_LABEL, {
          function: input.functionName || "",
        });
      default:
        return translator.translateTemplate(kind.label);
    }
  };

  const add: () => void = (): void => {
    try {
      if (isRecordPicker) {
        const drafts: Array<CodeContextDraft> =
          selectedRecords.map(buildRecordDraft);

        emitDrafts(drafts);
        return;
      }

      const input: CodeTaskContextInput =
        CodeTaskContextInputUtil.readItem(buildRaw());

      emitDrafts([{ input, label: describe(input) }]);
    } catch (err) {
      setError(
        err instanceof Exception || err instanceof Error
          ? err.message
          : String(err),
      );
    }
  };

  const handleQuickAddRecord: (record: CodeContextRecordItem) => void = (
    record: CodeContextRecordItem,
  ): void => {
    try {
      emitDrafts([buildRecordDraft(record)]);
    } catch (err) {
      setError(
        err instanceof Exception || err instanceof Error
          ? err.message
          : String(err),
      );
    }
  };

  const isEmpty: boolean = isRecordPicker
    ? selectedRecords.length === 0
    : !text.trim() ||
      (props.kind === CodeTaskContextType.Profile && !serviceId);

  const submitButtonText: string =
    isRecordContextKind(props.kind) && selectedRecords.length > 1
      ? translator.translatePlural(
          RECORD_KIND_COPY[props.kind].addPluralTemplate,
          selectedRecords.length,
        )
      : "Add";

  return (
    <Modal
      title={kind.addTitle}
      description={KIND_DESCRIPTIONS[props.kind]}
      modalWidth={isRecordPicker ? ModalWidth.Medium : ModalWidth.Normal}
      submitButtonText={submitButtonText}
      disableSubmitButton={isEmpty}
      onSubmit={add}
      onClose={props.onClose}
      error={error || undefined}
    >
      <div className="space-y-4" data-testid="code-context-modal">
        {isRecordContextKind(props.kind) ? (
          <CodeContextRecordPicker
            kind={props.kind}
            selectedItems={selectedRecords}
            onSelectedItemsChange={(items: Array<CodeContextRecordItem>) => {
              setError(null);
              setSelectedRecords(items);
            }}
            onQuickAdd={handleQuickAddRecord}
            alreadyAddedIds={props.existingRecordIds}
            maxSelectable={props.maxAddCount}
          />
        ) : (
          <></>
        )}

        {props.kind === CodeTaskContextType.File ? (
          <div>
            <FieldLabelElement
              htmlFor="code-context-path"
              title="Path in the repository"
              required={true}
            />
            <input
              id="code-context-path"
              data-testid="code-context-path"
              autoFocus={true}
              className={`${INPUT_CLASS_NAME} mt-1 font-mono`}
              placeholder="src/api/users.ts"
              maxLength={CODE_TASK_LIMITS.maxPathLength}
              value={text}
              onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                setError(null);
                setText(event.target.value);
              }}
            />
          </div>
        ) : (
          <></>
        )}

        {props.kind === CodeTaskContextType.Note ? (
          <div>
            <FieldLabelElement
              htmlFor="code-context-note"
              title="Note"
              required={true}
            />
            <textarea
              id="code-context-note"
              data-testid="code-context-note"
              autoFocus={true}
              rows={6}
              className={`${INPUT_CLASS_NAME} mt-1`}
              maxLength={CODE_TASK_LIMITS.maxNoteLength}
              value={text}
              onChange={(event: React.ChangeEvent<HTMLTextAreaElement>) => {
                setError(null);
                setText(event.target.value);
              }}
            />
          </div>
        ) : (
          <></>
        )}

        {props.kind === CodeTaskContextType.Link ? (
          <>
            <div>
              <FieldLabelElement
                htmlFor="code-context-url"
                title="Web address"
                required={true}
              />
              <input
                id="code-context-url"
                data-testid="code-context-url"
                type="url"
                autoFocus={true}
                className={`${INPUT_CLASS_NAME} mt-1`}
                placeholder="https://"
                maxLength={CODE_TASK_LIMITS.maxLinkLength}
                value={text}
                onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                  setError(null);
                  setText(event.target.value);
                }}
              />
            </div>
            <div>
              <FieldLabelElement
                htmlFor="code-context-link-title"
                title="Name"
              />
              <input
                id="code-context-link-title"
                data-testid="code-context-link-title"
                className={`${INPUT_CLASS_NAME} mt-1`}
                maxLength={CODE_TASK_LIMITS.maxLinkTitleLength}
                value={title}
                onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                  setTitle(event.target.value);
                }}
              />
            </div>
          </>
        ) : (
          <></>
        )}

        {props.kind === CodeTaskContextType.Trace ? (
          <div>
            <FieldLabelElement
              htmlFor="code-context-trace"
              title="Trace ID"
              required={true}
            />
            <input
              id="code-context-trace"
              data-testid="code-context-trace"
              autoFocus={true}
              className={`${INPUT_CLASS_NAME} mt-1 font-mono`}
              placeholder="4bf92f3577b34da6a3ce929d0e0e4736"
              maxLength={64}
              value={text}
              onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                setError(null);
                setText(event.target.value);
              }}
            />
          </div>
        ) : (
          <></>
        )}

        {props.kind === CodeTaskContextType.Logs ? (
          <>
            <div>
              <FieldLabelElement
                htmlFor="code-context-logs"
                title="Log lines that contain"
                required={true}
              />
              <input
                id="code-context-logs"
                data-testid="code-context-logs"
                autoFocus={true}
                className={`${INPUT_CLASS_NAME} mt-1`}
                maxLength={CODE_TASK_LIMITS.maxLogSearchLength}
                value={text}
                onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                  setError(null);
                  setText(event.target.value);
                }}
              />
            </div>
            <div>
              <FieldLabelElement title="Service" />
              <div className="mt-1">
                <EntityDropdown
                  modelType={Service}
                  labelField="name"
                  valueField="_id"
                  placeholder="Any service"
                  ariaLabel={translator.translateText("Service")}
                  dataTestId="code-context-logs-service"
                  value={serviceId || null}
                  onChange={(
                    value: DropdownValue | Array<DropdownValue> | null,
                  ) => {
                    setServiceId(value ? value.toString() : "");
                  }}
                />
              </div>
            </div>
            <fieldset>
              <legend className="block text-sm font-medium text-gray-700">
                {translator.translateText("Time range")}
              </legend>
              <div className="mt-2 inline-flex rounded-lg bg-gray-100 p-0.5">
                {CODE_TASK_LOG_WINDOWS_IN_HOURS.map((windowInHours: number) => {
                  const isPicked: boolean = windowInHours === hours;

                  return (
                    <button
                      key={windowInHours}
                      type="button"
                      aria-pressed={isPicked}
                      data-testid={`code-context-logs-window-${windowInHours}`}
                      onClick={() => {
                        setHours(windowInHours);
                      }}
                      className={`rounded-md px-3 py-1.5 text-xs font-medium transition ${
                        isPicked
                          ? "bg-white text-gray-900 shadow-sm"
                          : "text-gray-600 hover:text-gray-900"
                      }`}
                    >
                      {translator.translateText(
                        LOG_WINDOW_LABELS[windowInHours] || "",
                      )}
                    </button>
                  );
                })}
              </div>
            </fieldset>
          </>
        ) : (
          <></>
        )}

        {props.kind === CodeTaskContextType.Profile ? (
          <>
            <div>
              <FieldLabelElement
                htmlFor="code-context-profile-function"
                title="Function"
                required={true}
              />
              <input
                id="code-context-profile-function"
                data-testid="code-context-profile-function"
                autoFocus={true}
                className={`${INPUT_CLASS_NAME} mt-1 font-mono`}
                placeholder="parseOrder"
                maxLength={CODE_TASK_LIMITS.maxFunctionNameLength}
                value={text}
                onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                  setError(null);
                  setText(event.target.value);
                }}
              />
            </div>
            <div>
              <FieldLabelElement title="Service" required={true} />
              <div className="mt-1">
                <EntityDropdown
                  modelType={Service}
                  labelField="name"
                  valueField="_id"
                  placeholder="Pick a service"
                  ariaLabel={translator.translateText("Service")}
                  dataTestId="code-context-profile-service"
                  // Required, unlike the logs' "Any service".
                  isClearable={false}
                  value={serviceId || null}
                  onChange={(
                    value: DropdownValue | Array<DropdownValue> | null,
                  ) => {
                    setError(null);
                    setServiceId(value ? value.toString() : "");
                  }}
                />
              </div>
            </div>
            <fieldset>
              <legend className="block text-sm font-medium text-gray-700">
                {translator.translateText("What to analyze")}
              </legend>
              <div className="mt-2 inline-flex max-w-full flex-wrap rounded-lg bg-gray-100 p-0.5">
                {CODE_CONTEXT_PROFILE_KINDS.map((category: ProfileCategory) => {
                  const isPicked: boolean = category === profileKind;

                  return (
                    <button
                      key={category}
                      type="button"
                      aria-pressed={isPicked}
                      data-testid={`code-context-profile-kind-${category}`}
                      onClick={() => {
                        setProfileKind(category);
                      }}
                      className={`rounded-md px-3 py-1.5 text-xs font-medium transition ${
                        isPicked
                          ? "bg-white text-gray-900 shadow-sm"
                          : "text-gray-600 hover:text-gray-900"
                      }`}
                    >
                      {translator.translateText(PROFILE_KIND_LABELS[category])}
                    </button>
                  );
                })}
              </div>
            </fieldset>
            <fieldset>
              <legend className="block text-sm font-medium text-gray-700">
                {translator.translateText("Time range")}
              </legend>
              <div className="mt-2 inline-flex rounded-lg bg-gray-100 p-0.5">
                {CODE_TASK_LOG_WINDOWS_IN_HOURS.map((windowInHours: number) => {
                  const isPicked: boolean = windowInHours === hours;

                  return (
                    <button
                      key={windowInHours}
                      type="button"
                      aria-pressed={isPicked}
                      data-testid={`code-context-profile-window-${windowInHours}`}
                      onClick={() => {
                        setHours(windowInHours);
                      }}
                      className={`rounded-md px-3 py-1.5 text-xs font-medium transition ${
                        isPicked
                          ? "bg-white text-gray-900 shadow-sm"
                          : "text-gray-600 hover:text-gray-900"
                      }`}
                    >
                      {translator.translateText(
                        LOG_WINDOW_LABELS[windowInHours] || "",
                      )}
                    </button>
                  );
                })}
              </div>
            </fieldset>
          </>
        ) : (
          <></>
        )}
      </div>
    </Modal>
  );
};

export default CodeContextModal;
