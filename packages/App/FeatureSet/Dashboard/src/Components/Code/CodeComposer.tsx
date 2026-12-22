import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import CodeContextModal, { CodeContextDraft } from "./CodeContextModal";
import {
  CODE_TASK_CONTEXT_KINDS,
  CODE_TASK_CONTEXT_MENU_ORDER,
} from "./CodeTaskCopy";
import {
  CODE_TASK_LIMITS,
  CodeTaskContextInput,
  CodeTaskContextInputUtil,
  CodeTaskContextType,
} from "Common/Types/AI/CodeTask";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import MoreMenu from "Common/UI/Components/MoreMenu/MoreMenu";
import MoreMenuItem from "Common/UI/Components/MoreMenu/MoreMenuItem";
import MoreMenuSection from "Common/UI/Components/MoreMenu/MoreMenuSection";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import API from "Common/UI/Utils/API/API";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";

export interface ComponentProps {
  // In the reader's language: the caller translates them.
  placeholder: string;
  label: string;
  sendLabel: string;
  /*
   * Sends the request with its context; resolves once it is accepted. On a
   * refusal it throws, and the composer keeps what was typed and says why.
   */
  onSend: (data: {
    message: string;
    context: Array<CodeTaskContextInput>;
  }) => Promise<void>;
  /*
   * Why the person cannot send now, when they cannot: the composer stays on
   * screen (they can still read what they wrote) but sends nothing.
   */
  isDisabled?: boolean | undefined;
  // A request to put in the box (an example the person picked).
  prefill?: { text: string; token: number } | undefined;
  // Under the box: what happens when it is sent.
  footer?: ReactElement | undefined;
  dataTestId?: string | undefined;
  autoFocus?: boolean | undefined;
  /*
   * What the request goes to, picked in the box's bottom row beside Add
   * context - the repository and the branch, the way coding agents pick
   * them beside their prompt.
   */
  tools?: ReactElement | undefined;
  /*
   * Whatever stops the box sending, said once at its top - where it blocks
   * - with the one thing that fixes it (CodeBlockerNotice).
   */
  notice?: ReactElement | undefined;
  // Code's first page: a taller box, for a request written from scratch.
  isLarge?: boolean | undefined;
  /*
   * What the request goes to is still being read: the box takes words, and
   * sends once it is known.
   */
  isWaiting?: boolean | undefined;
}

const MAX_TEXTAREA_HEIGHT_PX: number = 320;

/*
 * The box's floor: the lines it is drawn with (rows) and their padding. The
 * box sizes itself to its text as it mounts, and on a page whose styles are
 * still being written (the Tailwind runtime) that read came before the
 * padding and the line height did, so the box was set to the bare lines and
 * its first line - the placeholder - sat half hidden until something was
 * typed, as the AI card's composer did (min-h-10 there). With the floor the
 * box opens as tall as it is drawn whatever was read, and still grows with
 * the text:
 *
 *   - two lines of 24px with 14px over them and 8px under: 70px;
 *   - Code's first page, four lines of 28px with 16px over and 8px under:
 *     136px - two of them, 80px, when the box cannot send.
 */
export const getCodeComposerFloorClassName: (data: {
  isLarge: boolean;
  isDisabled: boolean;
}) => string = (data: { isLarge: boolean; isDisabled: boolean }): string => {
  if (!data.isLarge) {
    return "min-h-[70px]";
  }

  return data.isDisabled ? "min-h-[80px]" : "min-h-[136px]";
};

/*
 * What a chip says on hover: the whole of what it stands for - a note's
 * text, a link's address - where the chip itself shows only the start.
 */
export const getChipTooltip: (draft: CodeContextDraft) => string = (
  draft: CodeContextDraft,
): string => {
  if (draft.input.type === CodeTaskContextType.Note && draft.input.text) {
    return draft.input.text;
  }

  if (draft.input.type === CodeTaskContextType.Link && draft.input.url) {
    return draft.input.url;
  }

  return draft.tooltip || draft.label;
};

/*
 * Where a person asks OneUptime AI to do something, or replies in a task:
 * one rounded box, as coding agents draw theirs. Their words first; the
 * context they add (files, notes, links, incidents, alerts, exceptions,
 * monitors, traces, logs, profiles) as chips under them; and a bottom row
 * with Add context, what the request goes to (the repository and branch
 * pickers a page hands over), and Send. Whatever stops AI is said at the
 * top of the box, where it blocks, and the box sends nothing until it is
 * fixed.
 *
 * Enter sends and Shift + Enter starts a new line, as in every OneUptime AI
 * composer. A refused send keeps the text and the chips.
 */
const CodeComposer: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const textareaRef: React.RefObject<HTMLTextAreaElement> =
    useRef<HTMLTextAreaElement>(null);

  const [message, setMessage] = useState<string>("");
  const [drafts, setDrafts] = useState<Array<CodeContextDraft>>([]);
  const [addingKind, setAddingKind] = useState<CodeTaskContextType | null>(
    null,
  );
  const [isSending, setIsSending] = useState<boolean>(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (props.prefill?.text) {
      setMessage(props.prefill.text);
      textareaRef.current?.focus();
    }
  }, [props.prefill?.token]);

  /*
   * Grow with the text, up to about thirteen lines - and fit again when the
   * box's own height changes (a box that cannot send is shorter).
   */
  useEffect(() => {
    const textarea: HTMLTextAreaElement | null = textareaRef.current;

    if (!textarea) {
      return;
    }

    textarea.style.height = "auto";
    textarea.style.height = `${Math.min(
      textarea.scrollHeight,
      MAX_TEXTAREA_HEIGHT_PX,
    )}px`;
  }, [message, props.isDisabled, props.isLarge]);

  const canSend: boolean =
    Boolean(message.trim()) &&
    !isSending &&
    !props.isDisabled &&
    !props.isWaiting;

  const send: () => Promise<void> = async (): Promise<void> => {
    if (!canSend) {
      return;
    }

    setIsSending(true);
    setError(null);

    try {
      await props.onSend({
        message: message.trim(),
        context: drafts.map((draft: CodeContextDraft): CodeTaskContextInput => {
          return draft.input;
        }),
      });

      setMessage("");
      setDrafts([]);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsSending(false);
  };

  const addDrafts: (incoming: Array<CodeContextDraft>) => void = (
    incoming: Array<CodeContextDraft>,
  ): void => {
    setDrafts((current: Array<CodeContextDraft>) => {
      const next: Array<CodeContextDraft> = [...current];
      const existingKeys: Set<string> = new Set(
        current.map((existing: CodeContextDraft): string => {
          return CodeTaskContextInputUtil.getKey(existing.input);
        }),
      );

      for (const draft of incoming) {
        if (next.length >= CODE_TASK_LIMITS.maxContextItems) {
          break;
        }

        const key: string = CodeTaskContextInputUtil.getKey(draft.input);

        if (existingKeys.has(key)) {
          continue;
        }

        existingKeys.add(key);
        next.push(draft);
      }

      return next;
    });

    setAddingKind(null);
    textareaRef.current?.focus();
  };

  const addDraft: (draft: CodeContextDraft) => void = (
    draft: CodeContextDraft,
  ): void => {
    addDrafts([draft]);
  };

  const existingRecordIdsForAddingKind: ReadonlySet<string> = new Set(
    drafts
      .filter((draft: CodeContextDraft): boolean => {
        return draft.input.type === addingKind && Boolean(draft.input.id);
      })
      .map((draft: CodeContextDraft): string => {
        return draft.input.id as string;
      }),
  );

  const remainingContextSlots: number = Math.max(
    0,
    CODE_TASK_LIMITS.maxContextItems - drafts.length,
  );

  const isContextFull: boolean =
    drafts.length >= CODE_TASK_LIMITS.maxContextItems;
  const isContextLocked: boolean = Boolean(props.isDisabled) || isContextFull;

  const renderMenuItem: (kind: CodeTaskContextType) => ReactElement = (
    kind: CodeTaskContextType,
  ): ReactElement => {
    return (
      <MoreMenuItem
        key={kind}
        text={CODE_TASK_CONTEXT_KINDS[kind].label}
        icon={CODE_TASK_CONTEXT_KINDS[kind].icon}
        dataTestId={`code-add-context-${kind}`}
        onClick={() => {
          setAddingKind(kind);
        }}
      />
    );
  };

  return (
    <div data-testid={props.dataTestId || "code-composer"}>
      {/*
       * No overflow clip on the box: the menus of Add context and the
       * pickers open out of it. The notice rounds its own top corners.
       */}
      <div
        data-testid="code-composer-box"
        data-disabled={props.isDisabled ? "true" : undefined}
        className={`rounded-2xl border bg-white shadow-sm transition-shadow ${
          props.isDisabled
            ? "border-gray-200"
            : "border-gray-300 focus-within:border-indigo-400 focus-within:ring-4 focus-within:ring-indigo-500/10"
        }`}
      >
        {props.notice ? (
          <div
            data-testid="code-composer-notice"
            className="rounded-t-2xl border-b border-gray-200"
          >
            {props.notice}
          </div>
        ) : (
          <></>
        )}

        <textarea
          ref={textareaRef}
          rows={props.isLarge && !props.isDisabled ? 4 : 2}
          value={message}
          disabled={props.isDisabled}
          aria-label={props.label}
          placeholder={props.placeholder}
          autoFocus={props.autoFocus}
          maxLength={CODE_TASK_LIMITS.maxMessageLength}
          data-testid="code-composer-input"
          onChange={(event: React.ChangeEvent<HTMLTextAreaElement>) => {
            setMessage(event.target.value);
          }}
          onKeyDown={(event: React.KeyboardEvent<HTMLTextAreaElement>) => {
            if (
              event.key === "Enter" &&
              !event.shiftKey &&
              !event.nativeEvent.isComposing
            ) {
              event.preventDefault();
              void send();
            }
          }}
          className={`block w-full resize-none border-0 bg-transparent px-4 pb-2 text-gray-900 placeholder-gray-400 focus:outline-none focus:ring-0 disabled:cursor-not-allowed disabled:opacity-60 ${getCodeComposerFloorClassName(
            {
              isLarge: Boolean(props.isLarge),
              isDisabled: Boolean(props.isDisabled),
            },
          )} ${props.notice ? "" : "rounded-t-2xl"} ${
            props.isLarge
              ? "pt-4 text-base leading-7 sm:text-[15px]"
              : "pt-3.5 text-sm leading-6"
          }`}
        />

        {drafts.length > 0 ? (
          <ul
            data-testid="code-composer-context"
            aria-label={translator.translateText("Context")}
            className="flex flex-wrap gap-1.5 px-3 pb-2.5"
          >
            {drafts.map((draft: CodeContextDraft) => {
              const kind: CodeTaskContextType = draft.input.type;

              return (
                <li
                  key={CodeTaskContextInputUtil.getKey(draft.input)}
                  data-testid="code-composer-context-chip"
                  className="inline-flex max-w-full items-center gap-1.5 rounded-lg border border-gray-200 bg-gray-50 py-1 pl-2 pr-1 text-xs text-gray-700"
                >
                  <Icon
                    icon={CODE_TASK_CONTEXT_KINDS[kind].icon}
                    className="h-3.5 w-3.5 flex-shrink-0 text-gray-400"
                  />
                  <span
                    className={`truncate ${
                      kind === CodeTaskContextType.File ||
                      kind === CodeTaskContextType.Exception
                        ? "font-mono"
                        : ""
                    }`}
                    title={getChipTooltip(draft)}
                  >
                    {draft.label}
                  </span>
                  <button
                    type="button"
                    title={translator.translateText("Remove")}
                    aria-label={translator.translateTemplate(
                      "Remove {{name}}",
                      {
                        name: draft.label,
                      },
                    )}
                    onClick={() => {
                      setDrafts((current: Array<CodeContextDraft>) => {
                        return current.filter(
                          (existing: CodeContextDraft): boolean => {
                            return existing !== draft;
                          },
                        );
                      });
                    }}
                    className="flex h-5 w-5 flex-shrink-0 items-center justify-center rounded text-gray-400 hover:bg-gray-200 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                  >
                    <Icon icon={IconProp.Close} className="h-3 w-3" />
                  </button>
                </li>
              );
            })}
          </ul>
        ) : (
          <></>
        )}

        {/*
         * Add context and what the request goes to on the left, Send on the
         * right - one line on any screen: names too long for it are cut
         * short with "…" (each picker says its whole name on hover and in
         * its list) rather than pushing Send onto a line of its own.
         */}
        <div
          data-testid="code-composer-toolbar"
          className="flex items-center gap-1.5 rounded-b-2xl border-t border-gray-100 bg-gray-50 px-2.5 py-2"
        >
          <MoreMenu
            isDisabled={isContextLocked}
            isMenuLeftAligned={true}
            dataTestId="code-add-context"
            elementToBeShownInsteadOfButton={
              <span
                className={`inline-flex h-8 items-center gap-1.5 whitespace-nowrap rounded-lg px-2 text-xs font-medium ${
                  isContextLocked
                    ? "text-gray-300"
                    : "text-gray-600 hover:bg-gray-100 hover:text-gray-900"
                }`}
              >
                <Icon icon={IconProp.Add} className="h-4 w-4" />
                <span className={props.tools ? "max-sm:hidden" : ""}>
                  {translator.translateText("Add context")}
                </span>
              </span>
            }
            ariaLabel="Add context"
          >
            <MoreMenuSection title="From you">
              {CODE_TASK_CONTEXT_MENU_ORDER.filter(
                (kind: CodeTaskContextType): boolean => {
                  return !CODE_TASK_CONTEXT_KINDS[kind].isRecord;
                },
              ).map(renderMenuItem)}
            </MoreMenuSection>
            <MoreMenuSection title="From OneUptime">
              {CODE_TASK_CONTEXT_MENU_ORDER.filter(
                (kind: CodeTaskContextType): boolean => {
                  return CODE_TASK_CONTEXT_KINDS[kind].isRecord;
                },
              ).map(renderMenuItem)}
            </MoreMenuSection>
          </MoreMenu>

          {props.tools ? (
            /*
             * Columns that share a short row fairly: each grows toward its
             * whole name in turn, so a short one ("main") stays whole while
             * a long one gives up the room.
             */
            <div
              data-testid="code-composer-tools"
              className="grid min-w-0 auto-cols-[minmax(0,max-content)] grid-flow-col items-center gap-1"
            >
              {props.tools}
            </div>
          ) : (
            <></>
          )}

          {/*
           * How to send, and Send, at the end of the row. The hint shows
           * only where the row has room for it: it lies over what is left
           * of the line (taking no room of its own) and, given too little -
           * a long language, a narrow window - wraps under itself, where the
           * row's height hides it. It never pushes Send onto a line of its
           * own. A phone or a tablet has no Enter to tell about.
           */}
          <div
            data-testid="code-composer-send-row"
            className="ml-auto flex min-w-min flex-1 basis-0 items-center justify-end gap-3"
          >
            {props.isDisabled ? (
              <></>
            ) : (
              <div className="relative h-8 min-w-0 flex-1 overflow-hidden max-lg:hidden">
                <div className="absolute inset-0 flex flex-wrap items-center justify-end">
                  <span aria-hidden="true" className="h-8 w-0" />
                  <span
                    data-testid="code-composer-keys"
                    className="whitespace-nowrap text-[11px] text-gray-500 max-lg:hidden"
                  >
                    <TranslatedSentence
                      template="{{enter}} to send · {{shiftEnter}} for a new line"
                      slots={{
                        enter: (
                          <kbd className="font-sans font-medium text-gray-600">
                            Enter
                          </kbd>
                        ),
                        shiftEnter: (
                          <kbd className="font-sans font-medium text-gray-600">
                            Shift + Enter
                          </kbd>
                        ),
                      }}
                    />
                  </span>
                </div>
              </div>
            )}
            {/*
             * Beside the pickers on a phone, Send is its arrow alone - its
             * word is still read out - so the row stays one line.
             */}
            <Button
              title={props.sendLabel}
              isTitleTranslated={true}
              icon={IconProp.ArrowUp}
              buttonStyle={ButtonStyleType.PRIMARY}
              buttonSize={ButtonSize.Small}
              className="flex-shrink-0 whitespace-nowrap"
              isTitleHiddenOnPhone={Boolean(props.tools)}
              // Faded with nothing to send; as it is while it sends.
              disabled={!canSend}
              isLoading={isSending}
              dataTestId="code-composer-send"
              onClick={() => {
                void send();
              }}
            />
          </div>
        </div>
      </div>

      {error ? (
        <div
          role="alert"
          data-testid="code-composer-error"
          className="mt-2 flex items-start gap-1.5 text-sm text-red-700"
        >
          <Icon
            icon={IconProp.ExclaimationCircle}
            className="mt-0.5 h-4 w-4 flex-shrink-0"
          />
          <span>
            <ErrorInSentence message={error} showWhereToLook={true} />
          </span>
        </div>
      ) : (
        <></>
      )}

      {props.footer ? <div className="mt-2 px-1">{props.footer}</div> : <></>}

      {addingKind ? (
        <CodeContextModal
          kind={addingKind}
          onAdd={addDraft}
          onAddMany={addDrafts}
          existingRecordIds={existingRecordIdsForAddingKind}
          maxAddCount={remainingContextSlots}
          onClose={() => {
            setAddingKind(null);
          }}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

export default CodeComposer;
