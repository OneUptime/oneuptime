import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import TextArea from "Common/UI/Components/TextArea/TextArea";
import LayeredPopover from "Common/UI/Components/Tooltip/LayeredPopover";
import PeopleAvatar from "Common/UI/Components/PeoplePicker/PeopleAvatar";
import { PeoplePickerKind } from "Common/UI/Components/PeoplePicker/PeoplePickerTypes";
import { MentionCandidate } from "Common/UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import React, {
  FunctionComponent,
  ReactElement,
  RefObject,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * WRITING A COMMENT ON A POSTMORTEM (#12073, #12074).
 *
 * A box that grows as it is written, with "@" to mention someone: typing @
 * and some of a name lists the project's people who match, and picking one
 * writes "@Name". The people still named in the text when it is posted are
 * the ones the comment mentions, and so the ones told. Mod-Enter posts.
 *
 * The list is the box's, shown while it is being written in: a press
 * elsewhere, or the focus going anywhere else - a dialog that opens takes
 * it - puts the list away, and coming back to the box brings it back
 * (#13598). It stayed up, over the Version History dialog among others.
 */

export const WRITE_A_COMMENT: string = translationKey(
  "Write a comment. Type @ to mention someone.",
);
export const WRITE_A_REPLY: string = translationKey(
  "Reply, or type @ to mention someone.",
);
export const POST_COMMENT: string = translationKey("Comment");
export const POST_REPLY: string = translationKey("Reply");
export const SAVE_COMMENT: string = translationKey("Save");

export interface PostmortemCommentDraft {
  note: string;
  mentionedUserIds: Array<string>;
}

export interface ComponentProps {
  // In English, looked up by the button - unless isSubmitTitleTranslated says otherwise.
  submitTitle: string;
  isSubmitTitleTranslated?: boolean | undefined;
  placeholder: string;
  initialNote?: string | undefined;
  initialMentions?: Array<MentionCandidate> | undefined;
  getMentionCandidates: (query: string) => Promise<Array<MentionCandidate>>;
  onSubmit: (draft: PostmortemCommentDraft) => Promise<void>;
  onCancel?: (() => void) | undefined;
  autoFocus?: boolean | undefined;
  dataTestId: string;
}

const WHITESPACE_PATTERN: RegExp = /\s/;

// The "@" being typed at the end of the text, and what follows it so far.
export const getMentionQuery: (text: string) => string | null = (
  text: string,
): string | null => {
  const at: number = text.lastIndexOf("@");

  if (at === -1) {
    return null;
  }

  const before: string | undefined = text[at - 1];

  if (before !== undefined && !WHITESPACE_PATTERN.test(before)) {
    return null;
  }

  const query: string = text.slice(at + 1);

  // A name is a few words at most, and a mention never spans lines.
  if (
    query.length > 40 ||
    query.includes("\n") ||
    query.split(" ").length > 3
  ) {
    return null;
  }

  return query;
};

// The people still named in the text: each picked person whose "@Name" is in it.
export const getMentionedUserIds: (
  note: string,
  picked: Array<MentionCandidate>,
) => Array<string> = (
  note: string,
  picked: Array<MentionCandidate>,
): Array<string> => {
  const ids: Array<string> = [];

  for (const person of picked) {
    if (note.includes(`@${person.label}`) && !ids.includes(person.id)) {
      ids.push(person.id);
    }
  }

  return ids;
};

const PostmortemCommentComposer: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [note, setNote] = useState<string>(props.initialNote || "");
  const [picked, setPicked] = useState<Array<MentionCandidate>>(
    props.initialMentions || [],
  );
  const [candidates, setCandidates] = useState<Array<MentionCandidate>>([]);
  const [selectedIndex, setSelectedIndex] = useState<number>(0);
  const [isPosting, setIsPosting] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  // Whether the box has the focus: the list of people is shown only then.
  const [isWriting, setIsWriting] = useState<boolean>(Boolean(props.autoFocus));
  const boxRef: RefObject<HTMLDivElement> = useRef<HTMLDivElement>(null);

  const query: string | null = getMentionQuery(note);
  const isSuggesting: boolean =
    isWriting && query !== null && candidates.length > 0;

  useEffect(() => {
    if (query === null) {
      setCandidates([]);
      return;
    }

    let isCurrent: boolean = true;

    props
      .getMentionCandidates(query)
      .then((found: Array<MentionCandidate>): void => {
        if (isCurrent) {
          setCandidates(found.slice(0, 6));
          setSelectedIndex(0);
        }
      })
      .catch((): void => {
        if (isCurrent) {
          setCandidates([]);
        }
      });

    return (): void => {
      isCurrent = false;
    };
  }, [query]);

  const pick: (person: MentionCandidate) => void = (
    person: MentionCandidate,
  ): void => {
    const at: number = note.lastIndexOf("@");
    setNote(`${note.slice(0, at)}@${person.label} `);
    setPicked((current: Array<MentionCandidate>): Array<MentionCandidate> => {
      return current.some((item: MentionCandidate): boolean => {
        return item.id === person.id;
      })
        ? current
        : [...current, person];
    });
    setCandidates([]);
  };

  const submit: () => Promise<void> = async (): Promise<void> => {
    const trimmed: string = note.trim();

    if (!trimmed || isPosting) {
      return;
    }

    setIsPosting(true);
    setError("");

    try {
      await props.onSubmit({
        note: trimmed,
        mentionedUserIds: getMentionedUserIds(trimmed, picked),
      });
      setNote("");
      setPicked([]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setIsPosting(false);
    }
  };

  const onKeyDown: (event: React.KeyboardEvent<HTMLTextAreaElement>) => void = (
    event: React.KeyboardEvent<HTMLTextAreaElement>,
  ): void => {
    if (!isSuggesting) {
      return;
    }

    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const step: number = event.key === "ArrowDown" ? 1 : -1;
      setSelectedIndex((index: number): number => {
        return (index + step + candidates.length) % candidates.length;
      });
    } else if (event.key === "Enter" || event.key === "Tab") {
      event.preventDefault();
      pick(candidates[selectedIndex]!);
    } else if (event.key === "Escape") {
      event.preventDefault();
      setCandidates([]);
    }
  };

  return (
    <div className="space-y-2" data-testid={props.dataTestId}>
      <div
        ref={boxRef}
        onFocus={(): void => {
          setIsWriting(true);
        }}
        onBlur={(event: React.FocusEvent<HTMLDivElement>): void => {
          const next: EventTarget | null = event.relatedTarget;

          if (!(next instanceof Node) || !event.currentTarget.contains(next)) {
            setIsWriting(false);
          }
        }}
      >
        <TextArea
          value={note}
          placeholder={props.placeholder}
          autoGrow={true}
          rows={2}
          maxRows={10}
          autoFocus={props.autoFocus}
          onChange={(value: string): void => {
            setNote(value);
          }}
          onKeyDown={onKeyDown}
          onSubmitShortcut={(): void => {
            void submit();
          }}
          error={error || undefined}
          dataTestId={`${props.dataTestId}-text`}
        />
      </div>
      {isSuggesting ? (
        <LayeredPopover
          anchorRef={boxRef}
          isFieldPopup={true}
          dataTestId={`${props.dataTestId}-mentions`}
        >
          <div
            role="listbox"
            aria-label={translator.translateText("People to mention")}
            className="w-72 max-w-[calc(100vw-1rem)] rounded-lg border border-gray-200 bg-white p-1 shadow-lg"
          >
            {candidates.map(
              (person: MentionCandidate, index: number): ReactElement => {
                const isSelected: boolean = index === selectedIndex;

                return (
                  <button
                    key={person.id}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    tabIndex={-1}
                    onMouseDown={(event: React.MouseEvent): void => {
                      event.preventDefault();
                    }}
                    onClick={(): void => {
                      pick(person);
                    }}
                    className={`flex w-full items-center gap-3 rounded-md px-3 py-2 text-left text-sm [@media(pointer:coarse)]:min-h-11 ${
                      isSelected
                        ? "bg-indigo-50 text-indigo-900"
                        : "text-gray-700 hover:bg-gray-50"
                    }`}
                  >
                    <PeopleAvatar
                      item={{
                        kind: PeoplePickerKind.User,
                        name: person.label,
                        userId: person.id,
                      }}
                      size="xs"
                    />
                    <span className="min-w-0">
                      <span className="block truncate font-medium text-gray-900">
                        {person.label}
                      </span>
                      {person.detail ? (
                        <span className="block truncate text-xs text-gray-500">
                          {person.detail}
                        </span>
                      ) : (
                        <></>
                      )}
                    </span>
                  </button>
                );
              },
            )}
          </div>
        </LayeredPopover>
      ) : (
        <></>
      )}
      <div className="flex justify-end gap-2">
        {props.onCancel ? (
          <Button
            title="Cancel"
            buttonStyle={ButtonStyleType.NORMAL}
            onClick={props.onCancel}
            dataTestId={`${props.dataTestId}-cancel`}
          />
        ) : (
          <></>
        )}
        <Button
          title={props.submitTitle}
          isTitleTranslated={props.isSubmitTitleTranslated}
          buttonStyle={ButtonStyleType.PRIMARY}
          disabled={!note.trim() || isPosting}
          isLoading={isPosting}
          onClick={(): void => {
            void submit();
          }}
          dataTestId={`${props.dataTestId}-submit`}
        />
      </div>
    </div>
  );
};

export default PostmortemCommentComposer;
