import IconProp from "Common/Types/Icon/IconProp";
import { RunbookVariableScope } from "Common/Types/Runbook/RunbookVariableReference";
import Icon, { SizeProp } from "Common/UI/Components/Icon/Icon";
import Input from "Common/UI/Components/Input/Input";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useClipboardCopy, {
  ClipboardCopy,
  ClipboardCopyStatus,
} from "Common/UI/Utils/UseClipboardCopy";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import {
  RunbookVariableChoice,
  RunbookVariableChoices,
} from "./RunbookVariableChoices";
import { COPY_REFERENCE_TITLE } from "../RunbookVariableCopy";

/*
 * Under a step's script, in the panel beside its examples: the variables it
 * can use, as chips that insert what to write ({{global.variables.NAME}}) into
 * the active script/prompt when onInsert is provided, or copy it to the
 * clipboard otherwise. When a project has more than MAX_VARIABLE_CHIPS
 * variables, the overflow expands in place with a quick filter.
 */

export interface ComponentProps {
  choices: RunbookVariableChoices;
  dataTestId: string;
  // When provided, clicking a chip inserts the reference directly instead of copying.
  onInsert?: ((reference: string) => void) | undefined;
}

// The most chips shown while collapsed; clicking "+N more" expands all with a filter.
export const MAX_VARIABLE_CHIPS: number = 12;

const INSERTED_FEEDBACK_MS: number = 1500;

const RunbookVariableChips: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  /*
   * A chip says "Copied!" once its reference is on the clipboard, and "Copy
   * failed" when the browser refused it - it used to say nothing then.
   */
  const clipboard: ClipboardCopy = useClipboardCopy({ copiedForMs: 1500 });
  const [isExpanded, setIsExpanded] = useState<boolean>(false);
  const [filterQuery, setFilterQuery] = useState<string>("");
  const [insertedReference, setInsertedReference] = useState<string | null>(
    null,
  );
  const insertedTimerRef: MutableRefObject<ReturnType<
    typeof setTimeout
  > | null> = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    return () => {
      if (insertedTimerRef.current) {
        clearTimeout(insertedTimerRef.current);
        insertedTimerRef.current = null;
      }
    };
  }, []);

  const isInsertMode: boolean = typeof props.onInsert === "function";

  let statusText: string | undefined = "";

  if (isInsertMode) {
    if (insertedReference) {
      statusText = translator.translateText("Inserted!");
    }
  } else if (clipboard.isCopied) {
    statusText = translator.translateText("Copied!");
  } else if (clipboard.isFailed) {
    statusText = translator.translateText("Copy failed");
  }

  const variables: Array<RunbookVariableChoice> = props.choices.variables;

  if (variables.length === 0) {
    return (
      <p
        className="text-xs text-gray-500"
        data-testid={`${props.dataTestId}-none`}
      >
        <TranslatedSentence
          template="Use a variable in the script as {{reference}}."
          slots={{
            reference: <code>{"{{global.variables.NAME}}"}</code>,
          }}
        />
      </p>
    );
  }

  const normalizedFilter: string = filterQuery.trim().toLowerCase();
  const hasOverflow: boolean = variables.length > MAX_VARIABLE_CHIPS;
  const visibleVariables: Array<RunbookVariableChoice> = isExpanded
    ? normalizedFilter
      ? variables.filter((choice: RunbookVariableChoice): boolean => {
          const displayName: string =
            choice.scope === RunbookVariableScope.Local
              ? `local.${choice.name}`
              : choice.name;
          return (
            displayName.toLowerCase().includes(normalizedFilter) ||
            choice.reference.toLowerCase().includes(normalizedFilter)
          );
        })
      : variables
    : variables.slice(0, MAX_VARIABLE_CHIPS);

  const more: number = variables.length - MAX_VARIABLE_CHIPS;

  const handleChipClick: (choice: RunbookVariableChoice) => void = (
    choice: RunbookVariableChoice,
  ): void => {
    if (props.onInsert) {
      props.onInsert(choice.reference);
      setInsertedReference(choice.reference);
      if (insertedTimerRef.current) {
        clearTimeout(insertedTimerRef.current);
      }
      insertedTimerRef.current = setTimeout(() => {
        setInsertedReference(null);
        insertedTimerRef.current = null;
      }, INSERTED_FEEDBACK_MS);
      return;
    }

    void clipboard.copy(choice.reference, choice.reference);
  };

  return (
    <div data-testid={props.dataTestId}>
      <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5">
          <Icon
            icon={IconProp.Variable}
            size={SizeProp.Smaller}
            className="text-gray-500"
          />
          <span className="text-xs font-medium text-gray-700">
            {translator.translateText(
              isInsertMode
                ? "Variables — click to insert"
                : "Variables — click to copy",
            )}
          </span>
        </div>
        {hasOverflow && isExpanded ? (
          <button
            type="button"
            aria-expanded={isExpanded}
            data-testid={`${props.dataTestId}-toggle-more`}
            onClick={() => {
              setIsExpanded(false);
              setFilterQuery("");
            }}
            className="rounded-md px-1.5 py-0.5 text-xs font-medium text-indigo-600 hover:bg-indigo-50 hover:text-indigo-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 transition-colors"
          >
            {translator.translateText("Show less")}
          </button>
        ) : null}
      </div>

      {hasOverflow && isExpanded ? (
        <div className="mb-2 max-w-xs">
          <label htmlFor={`${props.dataTestId}-filter`} className="sr-only">
            {translator.translateText("Filter variables")}
          </label>
          <Input
            id={`${props.dataTestId}-filter`}
            dataTestId={`${props.dataTestId}-filter`}
            isSearchOrFilter={true}
            value={filterQuery}
            onChange={(value: string) => {
              setFilterQuery(value);
            }}
            placeholder="Filter variables..."
          />
        </div>
      ) : null}

      <div className="flex flex-wrap gap-1.5">
        {visibleVariables.length === 0 ? (
          <p
            className="text-xs text-gray-500"
            data-testid={`${props.dataTestId}-no-matches`}
          >
            {translator.translateText("No matching variables.")}
          </p>
        ) : (
          visibleVariables.map((choice: RunbookVariableChoice) => {
            const copyStatus: ClipboardCopyStatus = isInsertMode
              ? ClipboardCopyStatus.Idle
              : clipboard.statusOf(choice.reference);
            const isInserted: boolean =
              isInsertMode && insertedReference === choice.reference;

            return (
              <button
                key={choice.reference}
                type="button"
                title={choice.reference}
                /*
                 * Named for what pressing it does, as the variables list's
                 * copy buttons are: the chip's own words are in the name.
                 */
                aria-label={translator.translateTemplate(
                  isInsertMode ? "Insert {{reference}}" : COPY_REFERENCE_TITLE,
                  {
                    reference: choice.reference,
                  },
                )}
                onClick={() => {
                  handleChipClick(choice);
                }}
                data-copy-state={isInsertMode ? undefined : copyStatus}
                data-insert-state={
                  isInsertMode ? (isInserted ? "inserted" : "idle") : undefined
                }
                className="inline-flex max-w-full items-center gap-1 rounded-md border border-gray-300 bg-white px-2 py-1 font-mono text-xs text-gray-700 hover:border-indigo-300 hover:bg-indigo-50 hover:text-indigo-700 transition-colors"
              >
                <Icon
                  icon={choice.isSecret ? IconProp.Lock : IconProp.Variable}
                  size={SizeProp.Smaller}
                  className="h-3 w-3 flex-shrink-0"
                />
                <span className="truncate">
                  {choice.scope === RunbookVariableScope.Local
                    ? `local.${choice.name}`
                    : choice.name}
                </span>
                {isInserted ? (
                  <span
                    aria-hidden="true"
                    className="font-sans text-xs text-indigo-700"
                  >
                    {statusText}
                  </span>
                ) : copyStatus === ClipboardCopyStatus.Idle ? null : (
                  <span
                    aria-hidden="true"
                    className={`font-sans text-xs ${
                      copyStatus === ClipboardCopyStatus.Failed
                        ? "text-red-700"
                        : "text-indigo-700"
                    }`}
                  >
                    {statusText}
                  </span>
                )}
              </button>
            );
          })
        )}

        {hasOverflow && !isExpanded ? (
          <button
            type="button"
            aria-expanded={isExpanded}
            data-testid={`${props.dataTestId}-toggle-more`}
            onClick={() => {
              setIsExpanded(true);
            }}
            className="self-center rounded-md px-1.5 py-0.5 text-xs font-medium text-indigo-600 hover:bg-indigo-50 hover:text-indigo-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 transition-colors"
          >
            {translator.translatePlural(
              { one: "+{{count}} more", other: "+{{count}} more" },
              more,
            )}
          </button>
        ) : null}
      </div>
      {/* What the last copy or insert did, said to a screen reader. */}
      <span className="sr-only" role="status">
        {statusText}
      </span>
    </div>
  );
};

export default RunbookVariableChips;
