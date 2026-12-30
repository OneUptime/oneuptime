import ObjectID from "Common/Types/ObjectID";
import IsolatedLine from "Common/UI/Components/IsolatedText/IsolatedLine";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import useTranslateValue from "Common/UI/Utils/Translation";
import User from "Common/UI/Utils/User";
import { getMarkdownFirstWords } from "Common/Utils/Markdown/MarkdownFirstWords";
import React, { FunctionComponent, ReactElement } from "react";
import NoteAvatar from "./NoteAvatar";

export interface ComponentProps {
  // "Write a private note…", in English: looked up here.
  prompt: string;
  // A note was started and not posted: the line shows it, not the prompt.
  isStarted: boolean;
  startedNote: string;
  onOpen: () => void;
  openButtonRef: React.RefObject<HTMLButtonElement>;
  // What else can be done from here, at the end of the line.
  actions?: ReactElement | undefined;
}

// "Draft", beside what was started and not posted.
export const NoteDraftPill: FunctionComponent = (): ReactElement => {
  return (
    <Pill
      text="Draft"
      tone={PillTone.Info}
      size={PillSize.Small}
      isDotHidden={true}
      className="shrink-0"
      dataTestId="note-draft-pill"
    />
  );
};

/*
 * The one line a note's composer is folded to: who is writing, and what
 * there is to write - or, once a note was started, its first words marked
 * as a draft, so nobody has to open it to know it is still there. Pressed
 * anywhere, it opens into the composer where it is.
 *
 * It is laid out by its own width, not the window's. Beside a record's side
 * menu a 768 px window leaves it some 420 px, where the prompt sat beside
 * its actions cut down to its first word ("Write a…", "Eine …"). Narrower
 * than 36rem the actions go under the prompt, and they wrap rather than
 * squeeze: side by side on a German phone, Draft with AI broke its label in
 * two and ran out of its button.
 */
const NotePrompt: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const firstWords: string = props.isStarted
    ? getMarkdownFirstWords(props.startedNote)
    : "";

  return (
    <div className="[container-type:inline-size]">
      <div
        className="flex flex-col gap-2 rounded-xl border border-gray-200 bg-white p-2 shadow-sm [@container(min-width:36rem)]:flex-row [@container(min-width:36rem)]:items-center"
        data-testid="note-composer-prompt"
      >
        <button
          ref={props.openButtonRef}
          type="button"
          onClick={props.onOpen}
          className="flex min-w-0 flex-1 items-center gap-3 rounded-lg px-2 py-1.5 text-start transition hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
        >
          <NoteAvatar userId={safeUserId()} name={safeUserName()} size="sm" />
          {props.isStarted ? <NoteDraftPill /> : <></>}
          {firstWords ? (
            <IsolatedLine
              as="span"
              text={firstWords}
              className="min-w-0 truncate text-sm text-gray-700"
            />
          ) : (
            <span className="min-w-0 truncate text-sm text-gray-500">
              {translateString(props.prompt) || props.prompt}
            </span>
          )}
        </button>
        {props.actions ? (
          <div
            className="flex flex-wrap items-center gap-1 ps-10 [@container(min-width:36rem)]:ps-0"
            data-testid="note-composer-prompt-actions"
          >
            {props.actions}
          </div>
        ) : (
          <></>
        )}
      </div>
    </div>
  );
};

function safeUserId(): ObjectID | null {
  try {
    return User.getUserId();
  } catch {
    return null;
  }
}

function safeUserName(): string {
  try {
    const name: string = User.getName()?.toString() || "";

    if (name) {
      return name;
    }

    return User.getEmail()?.toString() || "You";
  } catch {
    return "You";
  }
}

export default NotePrompt;
