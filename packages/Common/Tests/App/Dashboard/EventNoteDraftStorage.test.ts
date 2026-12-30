import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  EVENT_NOTE_DRAFT_KEY_PREFIX,
  EVENT_NOTE_DRAFT_LIFETIME_IN_MS,
  EventNoteDraft,
  EventNoteDraftKey,
  forgetEventNoteDraft,
  getEventNoteDraftStorageKey,
  keepEventNoteDraft,
  moveEventNoteDraft,
  readEventNoteDraft,
  resetEventNoteDraftsForTests,
  subscribeToEventNoteDraft,
} from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNoteDraftStorage";
import File from "../../../Models/DatabaseModels/File";
import { MARKDOWN_UPLOADING_URL_PREFIX } from "../../../Utils/Markdown/MarkdownVideo";

/*
 * What the browser keeps of a note somebody started and has not posted
 * (#21626): whose it is, for how long, what is never kept, and what happens
 * where the browser refuses to keep anything.
 */

const KEY: EventNoteDraftKey = {
  userId: "80000000-0000-4000-8000-000000000001",
  projectId: "10000000-0000-4000-8000-000000000001",
  recordType: "incidentId",
  recordId: "20000000-0000-4000-8000-000000001042",
  visibility: "private",
};

const NOW: number = new Date("2026-09-14T18:20:00.000Z").getTime();
const A_DAY: number = 24 * 60 * 60 * 1000;

function draftOf(
  note: string,
  overrides: Partial<EventNoteDraft> = {},
): EventNoteDraft {
  return {
    note,
    attachments: [],
    shouldNotify: undefined,
    postedAt: null,
    ...overrides,
  };
}

function fileNamed(name: string): File {
  const file: File = new File();
  file._id = "72000000-0000-4000-8000-000000000009";
  file.name = name;
  return file;
}

function keptByTheBrowser(): Array<string> {
  return Object.keys({ ...window.localStorage }).filter(
    (storageKey: string): boolean => {
      return storageKey.startsWith(EVENT_NOTE_DRAFT_KEY_PREFIX);
    },
  );
}

// Whether closing or reloading the tab now asks first.
function isAskedBeforeUnload(): boolean {
  const event: Event = new Event("beforeunload", { cancelable: true });
  window.dispatchEvent(event);
  return event.defaultPrevented;
}

// The page is opened anew: only what the browser keeps is left.
function reloadThePage(): void {
  resetEventNoteDraftsForTests();
}

type StorageMethod = "getItem" | "setItem" | "removeItem" | "key";

function refuseToStore(
  methods: Array<StorageMethod>,
  reason: string = "QuotaExceededError",
): void {
  for (const method of methods) {
    jest.spyOn(Storage.prototype, method).mockImplementation((): never => {
      throw new DOMException("The browser refused.", reason);
    });
  }
}

beforeEach(() => {
  window.localStorage.clear();
  resetEventNoteDraftsForTests();
});

afterEach(() => {
  jest.restoreAllMocks();
  resetEventNoteDraftsForTests();
});

describe("whose draft it is", () => {
  test("words the browser keeps cost nothing to leave: closing the tab asks nothing", () => {
    keepEventNoteDraft(KEY, draftOf("Half a note."), NOW);

    expect(isAskedBeforeUnload()).toBe(false);
  });

  test("the words come back, with when they are to be posted and whether to notify", () => {
    expect(readEventNoteDraft(KEY, NOW)).toBeNull();

    const isKept: boolean = keepEventNoteDraft(
      KEY,
      draftOf("Rolled back the deploy.", {
        shouldNotify: false,
        postedAt: new Date("2026-09-14T17:05:00.000Z"),
      }),
      NOW,
    );
    reloadThePage();

    expect(isKept).toBe(true);
    expect(readEventNoteDraft(KEY, NOW)).toEqual({
      note: "Rolled back the deploy.",
      attachments: [],
      shouldNotify: false,
      postedAt: new Date("2026-09-14T17:05:00.000Z"),
      isSaved: true,
    });
  });

  test("a notify box nobody touched, and a time nobody set, are left open", () => {
    keepEventNoteDraft(KEY, draftOf("Rolled back the deploy."), NOW);
    reloadThePage();

    // The event's own default answers when it is opened again.
    expect(readEventNoteDraft(KEY, NOW)).toMatchObject({
      shouldNotify: undefined,
      postedAt: null,
    });
  });

  test.each<[string, Partial<EventNoteDraftKey>]>([
    ["another person", { userId: "80000000-0000-4000-8000-000000000002" }],
    ["another project", { projectId: "10000000-0000-4000-8000-000000000002" }],
    ["another event", { recordId: "20000000-0000-4000-8000-000000001029" }],
    ["another kind of event", { recordType: "alertId" }],
    ["the public note of the same event", { visibility: "public" }],
  ])(
    "%s finds nothing of it",
    (_name: string, other: Partial<EventNoteDraftKey>) => {
      keepEventNoteDraft(KEY, draftOf("The new hire broke it."), NOW);

      expect(readEventNoteDraft({ ...KEY, ...other }, NOW)).toBeNull();

      // And writing or discarding there leaves this one alone.
      keepEventNoteDraft({ ...KEY, ...other }, draftOf("Another note."), NOW);
      forgetEventNoteDraft({ ...KEY, ...other });
      expect(readEventNoteDraft(KEY, NOW)?.note).toBe("The new hire broke it.");
    },
  );

  test("its key names all of that, under one prefix", () => {
    expect(getEventNoteDraftStorageKey(KEY)).toBe(
      "oneuptime:event-note-draft:80000000-0000-4000-8000-000000000001:10000000-0000-4000-8000-000000000001:incidentId:20000000-0000-4000-8000-000000001042:private",
    );
  });
});

describe("when it is no draft", () => {
  test.each(["", "   \n\t ", "\n\n"])(
    "a note with nothing in it (%j) is not kept, and what was kept goes",
    (blank: string) => {
      keepEventNoteDraft(KEY, draftOf("Half a note."), NOW);

      expect(keepEventNoteDraft(KEY, draftOf(blank), NOW)).toBe(false);
      expect(readEventNoteDraft(KEY, NOW)).toBeNull();
      expect(keptByTheBrowser()).toEqual([]);
    },
  );

  test("posted or discarded, nothing is left in the browser", () => {
    keepEventNoteDraft(KEY, draftOf("Half a note."), NOW);
    forgetEventNoteDraft(KEY);

    expect(readEventNoteDraft(KEY, NOW)).toBeNull();
    expect(keptByTheBrowser()).toEqual([]);
  });

  test.each<[string, string]>([
    ["not JSON", "Half a note."],
    ["null", "null"],
    ["a list", "[]"],
    ["a word", '"Half a note."'],
    ["no words", `{"savedAt":${NOW}}`],
    ["words that are not text", `{"note":{"a":1},"savedAt":${NOW}}`],
    ["blank words", `{"note":"  ","savedAt":${NOW}}`],
    ["no time it was saved", '{"note":"Half a note."}'],
    ["a time that is text", '{"note":"Half a note.","savedAt":"today"}'],
  ])(
    "a value no composer wrote (%s) is no draft",
    (_name: string, value: string) => {
      window.localStorage.setItem(getEventNoteDraftStorageKey(KEY), value);

      expect(readEventNoteDraft(KEY, NOW)).toBeNull();
    },
  );

  test("a broken time or notify choice beside good words loses only itself", () => {
    window.localStorage.setItem(
      getEventNoteDraftStorageKey(KEY),
      JSON.stringify({
        note: "Half a note.",
        savedAt: NOW,
        postedAt: "yesterday-ish",
        shouldNotify: "no",
      }),
    );

    expect(readEventNoteDraft(KEY, NOW)).toEqual({
      note: "Half a note.",
      attachments: [],
      shouldNotify: undefined,
      postedAt: null,
      isSaved: true,
    });
  });
});

describe("how long it lives", () => {
  test("a week since its last change, and not longer", () => {
    keepEventNoteDraft(KEY, draftOf("Half a note."), NOW);

    expect(EVENT_NOTE_DRAFT_LIFETIME_IN_MS).toBe(7 * A_DAY);
    expect(readEventNoteDraft(KEY, NOW + 7 * A_DAY)?.note).toBe("Half a note.");
    expect(readEventNoteDraft(KEY, NOW + 7 * A_DAY + 1)).toBeNull();
  });

  test("written on, it lives a week from then", () => {
    keepEventNoteDraft(KEY, draftOf("Half a note."), NOW);
    keepEventNoteDraft(KEY, draftOf("Half a note, and more."), NOW + 5 * A_DAY);

    expect(readEventNoteDraft(KEY, NOW + 11 * A_DAY)?.note).toBe(
      "Half a note, and more.",
    );
  });

  test("a clock that was set back does not keep it for ever", () => {
    keepEventNoteDraft(KEY, draftOf("Half a note."), NOW + 400 * A_DAY);

    expect(readEventNoteDraft(KEY, NOW)).toBeNull();
  });

  test("the first composer opened clears away every old one, whoever's and whatever event's it is", () => {
    const old: EventNoteDraftKey = {
      ...KEY,
      userId: "80000000-0000-4000-8000-000000000002",
      recordType: "alertId",
      recordId: "30000000-0000-4000-8000-000000000001",
    };
    const recent: EventNoteDraftKey = {
      ...KEY,
      recordId: "20000000-0000-4000-8000-000000001029",
    };

    keepEventNoteDraft(old, draftOf("An old note."), NOW - 8 * A_DAY);
    keepEventNoteDraft(recent, draftOf("A recent note."), NOW - 6 * A_DAY);
    window.localStorage.setItem(
      `${EVENT_NOTE_DRAFT_KEY_PREFIX}broken`,
      "not a draft",
    );
    window.localStorage.setItem("oneuptime-dashboard-theme", "dark");
    window.localStorage.setItem("another-app", "not a draft either");
    reloadThePage();

    // Another event's composer altogether.
    readEventNoteDraft(KEY, NOW);

    expect(keptByTheBrowser()).toEqual([getEventNoteDraftStorageKey(recent)]);
    expect(window.localStorage.getItem("oneuptime-dashboard-theme")).toBe(
      "dark",
    );
    expect(window.localStorage.getItem("another-app")).toBe(
      "not a draft either",
    );
  });

  test("it is looked for once, not with every note that is read", () => {
    readEventNoteDraft(KEY, NOW);

    const looked: jest.SpiedFunction<Storage["key"]> = jest.spyOn(
      Storage.prototype,
      "key",
    );

    readEventNoteDraft(KEY, NOW);
    readEventNoteDraft({ ...KEY, visibility: "public" }, NOW);

    expect(looked).not.toHaveBeenCalled();
  });
});

describe("its files", () => {
  test("are never kept by the browser, only by the page while it is open", () => {
    const file: File = fileNamed("trace.log");

    keepEventNoteDraft(
      KEY,
      draftOf("With a log.", { attachments: [file] }),
      NOW,
    );

    expect(
      window.localStorage.getItem(getEventNoteDraftStorageKey(KEY)),
    ).not.toContain("trace.log");
    expect(
      window.localStorage.getItem(getEventNoteDraftStorageKey(KEY)),
    ).not.toContain("72000000-0000-4000-8000-000000000009");
    expect(readEventNoteDraft(KEY, NOW)?.attachments).toEqual([file]);

    reloadThePage();
    expect(readEventNoteDraft(KEY, NOW)).toMatchObject({
      note: "With a log.",
      attachments: [],
    });
  });

  test("a file with no words is held too, but nothing says it is saved", () => {
    const file: File = fileNamed("trace.log");

    expect(
      keepEventNoteDraft(KEY, draftOf("", { attachments: [file] }), NOW),
    ).toBe(false);
    expect(readEventNoteDraft(KEY, NOW)).toMatchObject({
      note: "",
      attachments: [file],
      isSaved: false,
    });
    expect(keptByTheBrowser()).toEqual([]);
  });

  test("the browser asks before the tab is closed while a file is only here", () => {
    expect(isAskedBeforeUnload()).toBe(false);

    keepEventNoteDraft(
      KEY,
      draftOf("With a log.", { attachments: [fileNamed("trace.log")] }),
      NOW,
    );
    expect(isAskedBeforeUnload()).toBe(true);

    // The file is taken out again, or the note posted.
    keepEventNoteDraft(KEY, draftOf("With a log."), NOW);
    expect(isAskedBeforeUnload()).toBe(false);

    keepEventNoteDraft(
      KEY,
      draftOf("With a log.", { attachments: [fileNamed("trace.log")] }),
      NOW,
    );
    forgetEventNoteDraft(KEY);
    expect(isAskedBeforeUnload()).toBe(false);
  });

  test("a picture that is still uploading is left out of what is kept", () => {
    const uploading: string = `![Uploading shot.png…](${MARKDOWN_UPLOADING_URL_PREFIX}1)`;

    keepEventNoteDraft(KEY, draftOf(`Before.${uploading}After.`), NOW);
    expect(readEventNoteDraft(KEY, NOW)?.note).toBe("Before.After.");

    // And with nothing else in the note, there is nothing to keep.
    expect(keepEventNoteDraft(KEY, draftOf(uploading), NOW)).toBe(false);
    expect(readEventNoteDraft(KEY, NOW)).toBeNull();
  });
});

describe("a browser that keeps nothing", () => {
  test("its storage is full: the page holds the words, says so, and asks before it is closed", () => {
    refuseToStore(["setItem"]);

    expect(keepEventNoteDraft(KEY, draftOf("Half a note."), NOW)).toBe(false);
    expect(readEventNoteDraft(KEY, NOW)).toMatchObject({
      note: "Half a note.",
      isSaved: false,
    });
    expect(isAskedBeforeUnload()).toBe(true);

    forgetEventNoteDraft(KEY);
    expect(readEventNoteDraft(KEY, NOW)).toBeNull();
    expect(isAskedBeforeUnload()).toBe(false);
  });

  test("room is made while the note is written: the next change is kept", () => {
    refuseToStore(["setItem"]);
    keepEventNoteDraft(KEY, draftOf("Half a note."), NOW);
    jest.restoreAllMocks();

    expect(keepEventNoteDraft(KEY, draftOf("Half a note, more."), NOW)).toBe(
      true,
    );
    expect(isAskedBeforeUnload()).toBe(false);

    reloadThePage();
    expect(readEventNoteDraft(KEY, NOW)).toMatchObject({
      note: "Half a note, more.",
      isSaved: true,
    });
  });

  test("it fills up while the note is written: the newest words are the ones shown, not the last it kept", () => {
    keepEventNoteDraft(KEY, draftOf("Half a note."), NOW);
    refuseToStore(["setItem"]);
    keepEventNoteDraft(KEY, draftOf("Half a note, more."), NOW);

    expect(readEventNoteDraft(KEY, NOW)).toMatchObject({
      note: "Half a note, more.",
      isSaved: false,
    });
  });

  test("site data is blocked: nothing throws, and the note can be written and left", () => {
    refuseToStore(["getItem", "setItem", "removeItem", "key"], "SecurityError");

    expect(readEventNoteDraft(KEY, NOW)).toBeNull();
    expect(keepEventNoteDraft(KEY, draftOf("Half a note."), NOW)).toBe(false);
    expect(readEventNoteDraft(KEY, NOW)?.note).toBe("Half a note.");

    forgetEventNoteDraft(KEY);
    expect(readEventNoteDraft(KEY, NOW)).toBeNull();
  });
});

describe("made the other kind of note", () => {
  const PUBLIC_KEY: EventNoteDraftKey = { ...KEY, visibility: "public" };

  test("the words, the files and every choice go along, and none stay behind", () => {
    const file: File = fileNamed("trace.log");
    const postedAt: Date = new Date("2026-09-14T17:05:00.000Z");

    keepEventNoteDraft(
      KEY,
      draftOf("We are looking into it.", {
        attachments: [file],
        shouldNotify: false,
        postedAt,
      }),
    );
    moveEventNoteDraft(KEY, PUBLIC_KEY);

    expect(readEventNoteDraft(KEY)).toBeNull();
    expect(readEventNoteDraft(PUBLIC_KEY)).toEqual({
      note: "We are looking into it.",
      attachments: [file],
      shouldNotify: false,
      postedAt,
      isSaved: true,
    });
    expect(keptByTheBrowser()).toEqual([
      getEventNoteDraftStorageKey(PUBLIC_KEY),
    ]);
  });

  test("with nothing started, nothing is made", () => {
    moveEventNoteDraft(KEY, PUBLIC_KEY);

    expect(keptByTheBrowser()).toEqual([]);
    expect(readEventNoteDraft(PUBLIC_KEY)).toBeNull();
  });
});

describe("another tab", () => {
  function changeInAnotherTab(storageKey: string | null): void {
    window.dispatchEvent(new StorageEvent("storage", { key: storageKey }));
  }

  test("says when it changed this note, or cleared everything, and nothing else", () => {
    const heard: jest.Mock = jest.fn();
    const unsubscribe: () => void = subscribeToEventNoteDraft(KEY, () => {
      heard();
    });

    changeInAnotherTab(
      getEventNoteDraftStorageKey({ ...KEY, visibility: "public" }),
    );
    changeInAnotherTab("oneuptime-dashboard-theme");
    expect(heard).not.toHaveBeenCalled();

    changeInAnotherTab(getEventNoteDraftStorageKey(KEY));
    expect(heard).toHaveBeenCalledTimes(1);

    // Signed out there.
    changeInAnotherTab(null);
    expect(heard).toHaveBeenCalledTimes(2);

    unsubscribe();
    changeInAnotherTab(getEventNoteDraftStorageKey(KEY));
    expect(heard).toHaveBeenCalledTimes(2);
  });
});
