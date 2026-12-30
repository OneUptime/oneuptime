import FileModel from "Common/Models/DatabaseModels/File";
import { removeUnfinishedUploads } from "Common/UI/Components/Markdown.tsx/MarkdownImageUploads";
import RememberedChoice from "Common/UI/Utils/RememberedChoice";
import { isNoteBlank, NoteVisibility } from "./EventNotesUtil";

/*
 * A NOTE SOMEBODY STARTED AND HAS NOT POSTED (#21626).
 *
 * Its words are kept in the person's browser as they are typed, so a look
 * at the logs, a reload or a closed tab in the middle of an incident costs
 * nothing: the composer shows them again wherever that note is written, on
 * the event's page and on its Notes page alike.
 *
 *   - One draft for each person, project, event and kind of note: what was
 *     started as a private note is never found in a public one.
 *   - In the storage every tab of this address reads. A tab that shows the
 *     same note takes up what is written in another one
 *     (subscribeToEventNoteDraft).
 *   - For a week after its last change (EVENT_NOTE_DRAFT_LIFETIME_IN_MS). By
 *     then it is about an event long over, and it goes the next time a
 *     composer reads its draft.
 *   - Until the person signs out, which takes it with everything else that
 *     is theirs (KeptAfterSignOut): whoever signs in next on a shared
 *     computer finds nothing.
 *   - Without its files. The page holds those for as long as it is open,
 *     and the words too where the browser refuses to keep them (its storage
 *     is full, or blocked). While the page holds something nobody else has,
 *     the browser asks before the tab is closed or reloaded.
 */

export interface EventNoteDraftKey {
  userId: string;
  projectId: string;
  // The note's column that names its event: "incidentId", "alertEpisodeId".
  recordType: string;
  recordId: string;
  visibility: NoteVisibility;
}

export interface EventNoteDraft {
  note: string;
  attachments: Array<FileModel>;
  /*
   * "Notify status page subscribers", once the writer changed it. Undefined
   * is the event's own answer, whatever it is when the note is opened again.
   */
  shouldNotify?: boolean | undefined;
  // The time the writer gave the note. Null is the moment it is posted.
  postedAt: Date | null;
}

export interface StoredEventNoteDraft extends EventNoteDraft {
  // The browser keeps its words. False while only this page holds them.
  isSaved: boolean;
}

export const EVENT_NOTE_DRAFT_KEY_PREFIX: string =
  "oneuptime:event-note-draft:";

export const EVENT_NOTE_DRAFT_LIFETIME_IN_MS: number = 7 * 24 * 60 * 60 * 1000;

interface DraftWords {
  note: string;
  shouldNotify: boolean | undefined;
  postedAt: Date | null;
}

// What only this page holds, each under its draft's key.
const heldFiles: Map<string, Array<FileModel>> = new Map<
  string,
  Array<FileModel>
>();
const heldWords: Set<string> = new Set<string>();

let hasForgottenOldDrafts: boolean = false;

export function getEventNoteDraftStorageKey(key: EventNoteDraftKey): string {
  return `${EVENT_NOTE_DRAFT_KEY_PREFIX}${[
    key.userId,
    key.projectId,
    key.recordType,
    key.recordId,
    key.visibility,
  ].join(":")}`;
}

function readWords(storageKey: string, now: number): DraftWords | null {
  let kept: unknown = null;

  try {
    kept = JSON.parse(RememberedChoice.read(storageKey) || "null");
  } catch {
    return null;
  }

  if (!kept || typeof kept !== "object") {
    return null;
  }

  const draft: Record<string, unknown> = kept as Record<string, unknown>;
  const note: unknown = draft["note"];
  const savedAt: unknown = draft["savedAt"];
  const postedAt: Date | null =
    typeof draft["postedAt"] === "string" ? new Date(draft["postedAt"]) : null;

  if (
    typeof note !== "string" ||
    isNoteBlank(note) ||
    typeof savedAt !== "number" ||
    Math.abs(now - savedAt) > EVENT_NOTE_DRAFT_LIFETIME_IN_MS
  ) {
    return null;
  }

  return {
    note,
    shouldNotify:
      typeof draft["shouldNotify"] === "boolean"
        ? draft["shouldNotify"]
        : undefined,
    postedAt: postedAt && !isNaN(postedAt.getTime()) ? postedAt : null,
  };
}

/*
 * Once for each time the Dashboard is opened: every draft older than its
 * lifetime goes, whoever's and whatever event's it is, for nobody may ever
 * open that event's composer again.
 */
function forgetOldDrafts(now: number): void {
  if (hasForgottenOldDrafts || typeof window === "undefined") {
    return;
  }

  hasForgottenOldDrafts = true;

  const storageKeys: Array<string> = [];

  try {
    for (let index: number = 0; index < window.localStorage.length; index++) {
      const storageKey: string | null = window.localStorage.key(index);

      if (storageKey?.startsWith(EVENT_NOTE_DRAFT_KEY_PREFIX)) {
        storageKeys.push(storageKey);
      }
    }
  } catch {
    // Storage this browser refuses: it keeps no drafts either.
    return;
  }

  for (const storageKey of storageKeys) {
    if (!readWords(storageKey, now)) {
      RememberedChoice.forget(storageKey);
    }
  }
}

function askBeforeUnload(event: BeforeUnloadEvent): void {
  event.preventDefault();
  // Older browsers ask only when returnValue is set.
  event.returnValue = "";
}

// The browser asks for exactly as long as the page holds something it alone has.
function updateUnloadQuestion(): void {
  if (typeof window === "undefined") {
    return;
  }

  if (heldFiles.size > 0 || heldWords.size > 0) {
    // Added again, the same listener is still added once.
    window.addEventListener("beforeunload", askBeforeUnload);
    return;
  }

  window.removeEventListener("beforeunload", askBeforeUnload);
}

// The draft, or null when nothing was started or it has outlived its time.
export function readEventNoteDraft(
  key: EventNoteDraftKey,
  now: number = Date.now(),
): StoredEventNoteDraft | null {
  const storageKey: string = getEventNoteDraftStorageKey(key);

  forgetOldDrafts(now);

  const words: DraftWords | null = readWords(storageKey, now);
  const attachments: Array<FileModel> = heldFiles.get(storageKey) || [];

  if (!words && attachments.length === 0) {
    return null;
  }

  return {
    note: words?.note || "",
    attachments,
    shouldNotify: words?.shouldNotify,
    postedAt: words?.postedAt || null,
    isSaved: Boolean(words) && !heldWords.has(storageKey),
  };
}

/*
 * Keeps what the writer has now, in place of what was kept before. Returns
 * whether the browser keeps its words: only then does the composer say
 * "Draft saved". A note with no words left in it is not a draft any more.
 */
export function keepEventNoteDraft(
  key: EventNoteDraftKey,
  draft: EventNoteDraft,
  now: number = Date.now(),
): boolean {
  const storageKey: string = getEventNoteDraftStorageKey(key);
  const note: string = removeUnfinishedUploads(draft.note);
  const hasWords: boolean = !isNoteBlank(note);
  let isSaved: boolean = false;

  if (hasWords) {
    isSaved = RememberedChoice.remember(
      storageKey,
      JSON.stringify({
        note,
        savedAt: now,
        shouldNotify: draft.shouldNotify,
        postedAt: draft.postedAt?.toISOString(),
      }),
    );
  } else {
    RememberedChoice.forget(storageKey);
  }

  if (hasWords && !isSaved) {
    heldWords.add(storageKey);
  } else {
    heldWords.delete(storageKey);
  }

  if (draft.attachments.length > 0) {
    heldFiles.set(storageKey, draft.attachments);
  } else {
    heldFiles.delete(storageKey);
  }

  updateUnloadQuestion();

  return isSaved;
}

// Posted, or discarded.
export function forgetEventNoteDraft(key: EventNoteDraftKey): void {
  const storageKey: string = getEventNoteDraftStorageKey(key);

  RememberedChoice.forget(storageKey);
  heldWords.delete(storageKey);
  heldFiles.delete(storageKey);
  updateUnloadQuestion();
}

// The writer made it the other kind of note: its words go along, all of them.
export function moveEventNoteDraft(
  from: EventNoteDraftKey,
  to: EventNoteDraftKey,
): void {
  const draft: StoredEventNoteDraft | null = readEventNoteDraft(from);

  if (!draft) {
    return;
  }

  keepEventNoteDraft(to, draft);
  forgetEventNoteDraft(from);
}

/*
 * Tells onChange when another tab writes, posts or discards the note, or
 * signs the person out. Returns the unsubscribe.
 */
export function subscribeToEventNoteDraft(
  key: EventNoteDraftKey,
  onChange: () => void,
): () => void {
  return RememberedChoice.subscribe(getEventNoteDraftStorageKey(key), onChange);
}

// For tests: a page opened anew.
export function resetEventNoteDraftsForTests(): void {
  heldFiles.clear();
  heldWords.clear();
  RememberedChoice.clearHeldForThisPage();
  hasForgottenOldDrafts = false;
  updateUnloadQuestion();
}
