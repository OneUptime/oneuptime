import { removeUnfinishedUploads } from "Common/UI/Components/Markdown.tsx/MarkdownImageUploads";
import React, { useEffect, useRef, useState } from "react";
import {
  EventNoteDraft,
  EventNoteDraftKey,
  StoredEventNoteDraft,
  forgetEventNoteDraft,
  getEventNoteDraftStorageKey,
  keepEventNoteDraft,
  readEventNoteDraft,
  subscribeToEventNoteDraft,
} from "./EventNoteDraftStorage";
import { isNoteBlank } from "./EventNotesUtil";

/*
 * Somebody writing in another tab changes the draft with every key they
 * press: it is taken up once they pause, not letter by letter.
 */
export const OTHER_TAB_PAUSE_IN_MS: number = 250;

const EMPTY_DRAFT: EventNoteDraft = {
  note: "",
  attachments: [],
  shouldNotify: undefined,
  postedAt: null,
};

interface ShownDraft {
  // Whose draft it is: the key it is kept under.
  storageKey: string;
  draft: EventNoteDraft;
  isSaved: boolean;
  revision: number;
}

export interface EventNoteDraftHandle {
  draft: EventNoteDraft;
  // There is something to come back to, or to discard.
  hasDraft: boolean;
  // The browser keeps its words, so they are here again after a reload.
  isSaved: boolean;
  /*
   * Goes up when the note on the screen becomes another one than the writer
   * typed there: a template was put in, another tab wrote on, it was posted
   * or discarded. The editor is drawn anew for it, for a rich text editor
   * does not repaint its text while the cursor is in it.
   */
  revision: number;
  // The writer's own change, from the editor.
  write: (draft: EventNoteDraft) => void;
  /*
   * A change of its words by something else: a template, or an AI draft.
   * Returns whether it was made: not once another note is shown.
   */
  rewrite: (getNote: (note: string) => string) => boolean;
  discard: () => void;
  forgetPosted: (posted: EventNoteDraft) => void;
}

// The same words, but for a picture that is still on its way into the shown ones.
function areSameWords(shown: string, kept: string): boolean {
  const words: string = removeUnfinishedUploads(shown);

  return words === kept || (isNoteBlank(words) && isNoteBlank(kept));
}

function isSameDraft(shown: EventNoteDraft, kept: EventNoteDraft): boolean {
  return (
    areSameWords(shown.note, kept.note) &&
    (shown.attachments === kept.attachments ||
      (shown.attachments.length === 0 && kept.attachments.length === 0))
  );
}

/*
 * What is kept under the key, in place of what is shown. Where they are the
 * same note, the editor it is in goes on as it is, with its cursor and a
 * picture it is uploading.
 */
function showKeptDraft(key: EventNoteDraftKey, shown: ShownDraft): ShownDraft {
  const kept: StoredEventNoteDraft | null = readEventNoteDraft(key);
  const draft: EventNoteDraft = kept || EMPTY_DRAFT;
  const isSame: boolean = isSameDraft(shown.draft, draft);

  return {
    storageKey: getEventNoteDraftStorageKey(key),
    draft: isSame ? { ...draft, note: shown.draft.note } : draft,
    isSaved: Boolean(kept?.isSaved),
    revision: isSame ? shown.revision : shown.revision + 1,
  };
}

/*
 * THE NOTE BEING WRITTEN, KEPT AS IT IS TYPED (EventNoteDraftStorage).
 *
 * It starts as what was kept for this person, event and kind of note. Every
 * change is kept at once, so there is no moment at which leaving the page
 * loses the last words. A change of key - the note is made the other kind,
 * or the page goes on to another event - shows what is kept under the new
 * one. The same note open in another tab follows what is written here, and
 * this one follows that.
 */
export default function useEventNoteDraft(data: {
  key: EventNoteDraftKey;
  // What is on its way to the server is not changed by another tab.
  isPosting: boolean;
}): EventNoteDraftHandle {
  const key: EventNoteDraftKey = data.key;
  const storageKey: string = getEventNoteDraftStorageKey(key);

  const [heldDraft, setShown] = useState<ShownDraft>((): ShownDraft => {
    return showKeptDraft(key, {
      storageKey: storageKey,
      draft: EMPTY_DRAFT,
      isSaved: false,
      revision: 0,
    });
  });

  let shown: ShownDraft = heldDraft;

  if (heldDraft.storageKey !== storageKey) {
    /*
     * Before anything is drawn, not in an effect after it: the words of a
     * private note are never on the screen, or posted, as a public one.
     */
    shown = showKeptDraft(key, heldDraft);
    setShown(shown);
  }

  const latest: React.MutableRefObject<ShownDraft> = useRef<ShownDraft>(shown);
  latest.current = shown;

  const isPosting: React.MutableRefObject<boolean> = useRef<boolean>(false);
  isPosting.current = data.isPosting;

  const isMounted: React.MutableRefObject<boolean> = useRef<boolean>(true);

  useEffect(() => {
    isMounted.current = true;

    return () => {
      isMounted.current = false;
    };
  }, []);

  useEffect(() => {
    let pause: ReturnType<typeof setTimeout> | undefined = undefined;

    const unsubscribe: () => void = subscribeToEventNoteDraft(key, () => {
      clearTimeout(pause);
      pause = setTimeout(() => {
        if (!isPosting.current) {
          setShown((current: ShownDraft): ShownDraft => {
            return showKeptDraft(key, current);
          });
        }
      }, OTHER_TAB_PAUSE_IN_MS);
    });

    return () => {
      clearTimeout(pause);
      unsubscribe();
    };
  }, [storageKey]);

  const write: (draft: EventNoteDraft) => void = (
    draft: EventNoteDraft,
  ): void => {
    const isEditorShown: boolean =
      isMounted.current &&
      latest.current.storageKey === storageKey &&
      latest.current.revision === shown.revision;

    if (isEditorShown) {
      setShown({
        storageKey: storageKey,
        draft: draft,
        isSaved: keepEventNoteDraft(key, draft),
        revision: shown.revision,
      });
      return;
    }

    /*
     * From an editor that is gone: a picture it was still uploading when it
     * was put away has arrived. It goes where the words were kept, unless
     * somebody has written on, posted or discarded them since.
     */
    const kept: StoredEventNoteDraft | null = readEventNoteDraft(key);

    if (kept && areSameWords(shown.draft.note, kept.note)) {
      keepEventNoteDraft(key, draft);
    }
  };

  const rewrite: (getNote: (note: string) => string) => boolean = (
    getNote: (note: string) => string,
  ): boolean => {
    // The page went on to another note while a template's values were read.
    if (!isMounted.current || latest.current.storageKey !== storageKey) {
      return false;
    }

    const draft: EventNoteDraft = {
      ...latest.current.draft,
      note: getNote(removeUnfinishedUploads(latest.current.draft.note)),
    };

    setShown({
      storageKey: storageKey,
      draft: draft,
      isSaved: keepEventNoteDraft(key, draft),
      revision: latest.current.revision + 1,
    });

    return true;
  };

  const showWhatIsLeft: () => void = (): void => {
    setShown((current: ShownDraft): ShownDraft => {
      return current.storageKey === storageKey
        ? showKeptDraft(key, current)
        : current;
    });
  };

  const discard: () => void = (): void => {
    forgetEventNoteDraft(key);
    showWhatIsLeft();
  };

  // Another tab may have written on while it was sent: that is the next note.
  const forgetPosted: (posted: EventNoteDraft) => void = (
    posted: EventNoteDraft,
  ): void => {
    const kept: StoredEventNoteDraft | null = readEventNoteDraft(key);

    if (!kept || areSameWords(posted.note, kept.note)) {
      forgetEventNoteDraft(key);
    }

    showWhatIsLeft();
  };

  return {
    draft: shown.draft,
    hasDraft:
      !isNoteBlank(shown.draft.note) || shown.draft.attachments.length > 0,
    isSaved: shown.isSaved,
    revision: shown.revision,
    write,
    rewrite,
    discard,
    forgetPosted,
  };
}

/*
 * A note that was started and put away, for the line its composer is folded
 * to and the switch between the two kinds of note. Null when there is none.
 */
export function useKeptEventNoteDraft(
  key: EventNoteDraftKey,
): StoredEventNoteDraft | null {
  const [, setReadCount] = useState<number>(0);
  const storageKey: string = getEventNoteDraftStorageKey(key);

  // This tab's own changes come with a render of what reads it.
  useEffect(() => {
    return subscribeToEventNoteDraft(key, () => {
      setReadCount((count: number): number => {
        return count + 1;
      });
    });
  }, [storageKey]);

  return readEventNoteDraft(key);
}
