import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  renderHook,
  RenderHookResult,
} from "@testing-library/react";
import {
  EventNoteDraft,
  EventNoteDraftKey,
  forgetEventNoteDraft,
  getEventNoteDraftStorageKey,
  keepEventNoteDraft,
  readEventNoteDraft,
  resetEventNoteDraftsForTests,
  StoredEventNoteDraft,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNoteDraftStorage";
import useEventNoteDraft, {
  EventNoteDraftHandle,
  OTHER_TAB_PAUSE_IN_MS,
  useKeptEventNoteDraft,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/useEventNoteDraft";
import { MARKDOWN_UPLOADING_URL_PREFIX } from "../../../Utils/Markdown/MarkdownVideo";

/*
 * The note being written, kept as it is typed (#21626): what the composer
 * shows as the writer types, puts in a template, posts, discards, makes it
 * the other kind of note, goes to another event, or writes the same note in
 * another tab.
 */

const PRIVATE_KEY: EventNoteDraftKey = {
  userId: "80000000-0000-4000-8000-000000000001",
  projectId: "10000000-0000-4000-8000-000000000001",
  recordType: "incidentId",
  recordId: "20000000-0000-4000-8000-000000001042",
  visibility: "private",
};
const PUBLIC_KEY: EventNoteDraftKey = { ...PRIVATE_KEY, visibility: "public" };
const OTHER_EVENT_KEY: EventNoteDraftKey = {
  ...PRIVATE_KEY,
  recordId: "20000000-0000-4000-8000-000000001029",
};

const UPLOADING: string = `![Uploading shot.png…](${MARKDOWN_UPLOADING_URL_PREFIX}1)`;
const UPLOADED: string = "![shot.png](https://oneuptime.example.com/shot)";

function draftOf(note: string): EventNoteDraft {
  return { note, attachments: [], shouldNotify: undefined, postedAt: null };
}

interface Shown {
  recordId: string;
  visibility: string;
  note: string;
}

interface HookProps {
  key: EventNoteDraftKey;
  isPosting: boolean;
}

interface Writing {
  // What the composer has now.
  handle: () => EventNoteDraftHandle;
  // Everything that was ever drawn, and for which note.
  shown: Array<Shown>;
  show: (props: Partial<HookProps>) => void;
  leave: () => void;
}

function write(key: EventNoteDraftKey = PRIVATE_KEY): Writing {
  const shown: Array<Shown> = [];
  let props: HookProps = { key, isPosting: false };

  const hook: RenderHookResult<EventNoteDraftHandle, HookProps> = renderHook(
    (given: HookProps): EventNoteDraftHandle => {
      const handle: EventNoteDraftHandle = useEventNoteDraft(given);

      shown.push({
        recordId: given.key.recordId,
        visibility: given.key.visibility,
        note: handle.draft.note,
      });

      return handle;
    },
    { initialProps: props },
  );

  return {
    handle: (): EventNoteDraftHandle => {
      return hook.result.current;
    },
    shown,
    show: (next: Partial<HookProps>): void => {
      props = { ...props, ...next };
      hook.rerender(props);
    },
    leave: hook.unmount,
  };
}

function type(writing: Writing, note: string): void {
  act(() => {
    writing.handle().write({ ...writing.handle().draft, note });
  });
}

/*
 * What another tab does: it writes the browser's storage, and this one
 * hears of it from the browser.
 */
function inAnotherTab(key: EventNoteDraftKey, note: string | null): void {
  const storageKey: string = getEventNoteDraftStorageKey(key);

  if (note === null) {
    window.localStorage.removeItem(storageKey);
  } else {
    window.localStorage.setItem(
      storageKey,
      JSON.stringify({ note, savedAt: Date.now() }),
    );
  }

  act(() => {
    window.dispatchEvent(new StorageEvent("storage", { key: storageKey }));
  });
}

function wait(milliseconds: number): void {
  act(() => {
    jest.advanceTimersByTime(milliseconds);
  });
}

beforeEach(() => {
  jest.useFakeTimers();
  window.localStorage.clear();
  resetEventNoteDraftsForTests();
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  resetEventNoteDraftsForTests();
});

describe("writing", () => {
  test("starts empty, with nothing saved and nothing to discard", () => {
    expect(write().handle()).toMatchObject({
      draft: { note: "", attachments: [], postedAt: null },
      hasDraft: false,
      isSaved: false,
    });
  });

  test("starts from what was kept, from the first thing it draws", () => {
    keepEventNoteDraft(PRIVATE_KEY, draftOf("Half a note."));

    const writing: Writing = write();

    expect(writing.shown[0]!.note).toBe("Half a note.");
    expect(writing.handle()).toMatchObject({ hasDraft: true, isSaved: true });
  });

  test("every change is kept at once, and the editor goes on as it is", () => {
    const writing: Writing = write();
    const revision: number = writing.handle().revision;

    type(writing, "H");
    expect(readEventNoteDraft(PRIVATE_KEY)?.note).toBe("H");
    type(writing, "Half a note.");
    expect(readEventNoteDraft(PRIVATE_KEY)?.note).toBe("Half a note.");

    expect(writing.handle()).toMatchObject({
      hasDraft: true,
      isSaved: true,
      revision,
    });
  });

  test("emptied again, there is no draft left", () => {
    const writing: Writing = write();

    type(writing, "H");
    type(writing, "");

    expect(writing.handle()).toMatchObject({ hasDraft: false, isSaved: false });
    expect(readEventNoteDraft(PRIVATE_KEY)).toBeNull();
  });

  test("a picture still uploading stays in the editor, and out of what is kept", () => {
    const writing: Writing = write();

    type(writing, `Look: ${UPLOADING}`);

    expect(writing.handle().draft.note).toBe(`Look: ${UPLOADING}`);
    expect(readEventNoteDraft(PRIVATE_KEY)?.note).toBe("Look: ");
  });
});

describe("a template or an AI draft put in", () => {
  test("goes to what is there, is kept, and draws the editor anew", () => {
    const writing: Writing = write();
    type(writing, "Our words first.");
    const revision: number = writing.handle().revision;

    act(() => {
      expect(
        writing.handle().rewrite((note: string): string => {
          return `${note}\n\nThe template.`;
        }),
      ).toBe(true);
    });

    expect(writing.handle().draft.note).toBe(
      "Our words first.\n\nThe template.",
    );
    expect(writing.handle().revision).toBeGreaterThan(revision);
    expect(readEventNoteDraft(PRIVATE_KEY)?.note).toBe(
      "Our words first.\n\nThe template.",
    );
  });

  test("takes out a picture that was still uploading: its editor is gone", () => {
    const writing: Writing = write();
    type(writing, `Look: ${UPLOADING}`);

    act(() => {
      writing.handle().rewrite((note: string): string => {
        return `${note}and more.`;
      });
    });

    expect(writing.handle().draft.note).toBe("Look: and more.");
  });

  test("is not put into another note than the one it was picked for", () => {
    const writing: Writing = write();
    type(writing, "The first event.");
    const picked: EventNoteDraftHandle = writing.handle();

    writing.show({ key: OTHER_EVENT_KEY });
    type(writing, "The second event.");
    act(() => {
      expect(
        picked.rewrite((): string => {
          return "The template.";
        }),
      ).toBe(false);
    });

    expect(writing.handle().draft.note).toBe("The second event.");
    expect(readEventNoteDraft(PRIVATE_KEY)?.note).toBe("The first event.");
  });

  test("comes to nothing once the page is left", () => {
    const writing: Writing = write();
    type(writing, "Half a note.");
    const picked: EventNoteDraftHandle = writing.handle();
    writing.leave();

    expect(
      picked.rewrite((): string => {
        return "The template.";
      }),
    ).toBe(false);
    expect(readEventNoteDraft(PRIVATE_KEY)?.note).toBe("Half a note.");
  });
});

describe("done with it", () => {
  test("discarded, it is empty at once and gone from the browser", () => {
    const writing: Writing = write();
    type(writing, "Half a note.");
    const revision: number = writing.handle().revision;

    act(() => {
      writing.handle().discard();
    });

    expect(writing.handle()).toMatchObject({
      draft: { note: "" },
      hasDraft: false,
      isSaved: false,
    });
    expect(writing.handle().revision).toBeGreaterThan(revision);
    expect(readEventNoteDraft(PRIVATE_KEY)).toBeNull();
  });

  test("posted, it is empty for the next one", () => {
    const writing: Writing = write();
    type(writing, "Rolled back the deploy.");
    const posted: EventNoteDraft = writing.handle().draft;

    act(() => {
      writing.handle().forgetPosted(posted);
    });

    expect(writing.handle()).toMatchObject({
      draft: { note: "" },
      hasDraft: false,
    });
    expect(readEventNoteDraft(PRIVATE_KEY)).toBeNull();
  });

  test("what another tab wrote on while it was sent is the next note", () => {
    const writing: Writing = write();
    type(writing, "Rolled back the deploy.");
    const posted: EventNoteDraft = writing.handle().draft;
    writing.show({ isPosting: true });

    inAnotherTab(PRIVATE_KEY, "Rolled back the deploy. All is well again.");
    wait(OTHER_TAB_PAUSE_IN_MS * 4);
    // What is on its way to the server is not changed under the writer.
    expect(writing.handle().draft.note).toBe("Rolled back the deploy.");

    act(() => {
      writing.handle().forgetPosted(posted);
    });
    writing.show({ isPosting: false });

    expect(writing.handle().draft.note).toBe(
      "Rolled back the deploy. All is well again.",
    );
  });

  test("posted from one event after the page went on to another, only the posted one goes", () => {
    const writing: Writing = write();
    type(writing, "The first event.");
    const posting: EventNoteDraftHandle = writing.handle();

    writing.show({ key: OTHER_EVENT_KEY });
    type(writing, "The second event.");
    act(() => {
      posting.forgetPosted(posting.draft);
    });

    expect(readEventNoteDraft(PRIVATE_KEY)).toBeNull();
    expect(writing.handle().draft.note).toBe("The second event.");
    expect(readEventNoteDraft(OTHER_EVENT_KEY)?.note).toBe("The second event.");
  });
});

describe("another note in its place", () => {
  test.each<[string, EventNoteDraftKey]>([
    ["the other kind", PUBLIC_KEY],
    ["another event's", OTHER_EVENT_KEY],
  ])(
    "%s: the words of the one are never drawn as the other, not even for a moment",
    (_name: string, other: EventNoteDraftKey) => {
      keepEventNoteDraft(other, draftOf("The other note."));
      const writing: Writing = write();
      type(writing, "The new hire broke it.");

      writing.show({ key: other });

      expect(writing.handle().draft.note).toBe("The other note.");
      expect(
        writing.shown.filter((shown: Shown): boolean => {
          return (
            shown.recordId === other.recordId &&
            shown.visibility === other.visibility &&
            shown.note === "The new hire broke it."
          );
        }),
      ).toEqual([]);

      writing.show({ key: PRIVATE_KEY });
      expect(writing.handle().draft.note).toBe("The new hire broke it.");
    },
  );

  test("the editor is drawn anew, with the other note in it", () => {
    keepEventNoteDraft(PUBLIC_KEY, draftOf("The public note."));
    const writing: Writing = write();
    type(writing, "The private note.");
    const revision: number = writing.handle().revision;

    writing.show({ key: PUBLIC_KEY });

    expect(writing.handle().revision).not.toBe(revision);
  });
});

describe("a picture that arrives after its editor was put away", () => {
  test("goes into the draft it was uploaded for, shown or not", () => {
    const writing: Writing = write();
    type(writing, `Look: ${UPLOADING}`);
    const editor: EventNoteDraftHandle = writing.handle();

    writing.show({ key: OTHER_EVENT_KEY });
    act(() => {
      editor.write({ ...editor.draft, note: `Look: ${UPLOADED}` });
    });

    expect(readEventNoteDraft(PRIVATE_KEY)?.note).toBe(`Look: ${UPLOADED}`);
    expect(writing.handle().draft.note).toBe("");
    expect(readEventNoteDraft(OTHER_EVENT_KEY)).toBeNull();
  });

  test("the composer was closed: it is there when it opens again", () => {
    const writing: Writing = write();
    type(writing, `Look: ${UPLOADING}`);
    const editor: EventNoteDraftHandle = writing.handle();
    writing.leave();

    editor.write({ ...editor.draft, note: `Look: ${UPLOADED}` });

    expect(write().handle().draft.note).toBe(`Look: ${UPLOADED}`);
  });

  test("never brings back a note that was discarded or posted since", () => {
    const writing: Writing = write();
    type(writing, `Look: ${UPLOADING}`);
    const editor: EventNoteDraftHandle = writing.handle();
    writing.leave();
    forgetEventNoteDraft(PRIVATE_KEY);

    editor.write({ ...editor.draft, note: `Look: ${UPLOADED}` });

    expect(readEventNoteDraft(PRIVATE_KEY)).toBeNull();
  });

  test("never undoes what was written since", () => {
    const writing: Writing = write();
    type(writing, `Look: ${UPLOADING}`);
    const editor: EventNoteDraftHandle = writing.handle();
    writing.leave();
    keepEventNoteDraft(PRIVATE_KEY, draftOf("Something else by now."));

    editor.write({ ...editor.draft, note: `Look: ${UPLOADED}` });

    expect(readEventNoteDraft(PRIVATE_KEY)?.note).toBe(
      "Something else by now.",
    );
  });
});

describe("the same note open in another tab", () => {
  test("is taken up once they pause there, not letter by letter", () => {
    const writing: Writing = write();
    const revision: number = writing.handle().revision;

    for (const note of ["R", "Ro", "Rolled back."]) {
      inAnotherTab(PRIVATE_KEY, note);
      wait(OTHER_TAB_PAUSE_IN_MS / 5);
    }
    expect(writing.handle().draft.note).toBe("");

    wait(OTHER_TAB_PAUSE_IN_MS);
    expect(writing.handle()).toMatchObject({
      draft: { note: "Rolled back." },
      isSaved: true,
      revision: revision + 1,
    });
  });

  test("posted or discarded there, it is gone here", () => {
    const writing: Writing = write();
    type(writing, "Rolled back.");

    inAnotherTab(PRIVATE_KEY, null);
    wait(OTHER_TAB_PAUSE_IN_MS);

    expect(writing.handle()).toMatchObject({
      draft: { note: "" },
      hasDraft: false,
    });
  });

  test("signed out there, nothing is left here either", () => {
    const writing: Writing = write();
    type(writing, "Rolled back.");

    window.localStorage.clear();
    act(() => {
      window.dispatchEvent(new StorageEvent("storage", { key: null }));
    });
    wait(OTHER_TAB_PAUSE_IN_MS);

    expect(writing.handle().draft.note).toBe("");
  });

  test("with the same words, the editor here keeps its cursor and the picture it uploads", () => {
    const writing: Writing = write();
    type(writing, `Look: ${UPLOADING}`);
    const revision: number = writing.handle().revision;

    inAnotherTab(PRIVATE_KEY, "Look: ");
    wait(OTHER_TAB_PAUSE_IN_MS);

    expect(writing.handle()).toMatchObject({
      draft: { note: `Look: ${UPLOADING}` },
      revision,
    });
  });

  test("another note there changes nothing here", () => {
    const writing: Writing = write();
    type(writing, "The private note.");

    inAnotherTab(PUBLIC_KEY, "The public note.");
    wait(OTHER_TAB_PAUSE_IN_MS);

    expect(writing.handle().draft.note).toBe("The private note.");
  });

  test("a change heard just before the page went on is not shown on the next event", () => {
    const writing: Writing = write();

    inAnotherTab(PRIVATE_KEY, "The first event.");
    writing.show({ key: OTHER_EVENT_KEY });
    wait(OTHER_TAB_PAUSE_IN_MS);

    expect(writing.handle().draft.note).toBe("");
  });
});

describe("the line the composer is folded to", () => {
  test("says what was started, and follows another tab", () => {
    keepEventNoteDraft(PRIVATE_KEY, draftOf("Half a note."));

    const line: RenderHookResult<
      StoredEventNoteDraft | null,
      EventNoteDraftKey
    > = renderHook(
      (key: EventNoteDraftKey): StoredEventNoteDraft | null => {
        return useKeptEventNoteDraft(key);
      },
      { initialProps: PRIVATE_KEY },
    );

    expect(line.result.current?.note).toBe("Half a note.");

    inAnotherTab(PRIVATE_KEY, "Half a note, and more.");
    expect(line.result.current?.note).toBe("Half a note, and more.");

    inAnotherTab(PRIVATE_KEY, null);
    expect(line.result.current).toBeNull();

    // The page goes on to another event.
    keepEventNoteDraft(OTHER_EVENT_KEY, draftOf("The second event."));
    line.rerender(OTHER_EVENT_KEY);
    expect(line.result.current?.note).toBe("The second event.");
  });
});
