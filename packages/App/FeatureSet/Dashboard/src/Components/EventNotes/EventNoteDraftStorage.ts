import FileModel from "Common/Models/DatabaseModels/File";
import MimeType from "Common/Types/File/MimeType";
import ObjectID from "Common/Types/ObjectID";
import { isNoteBlank, NoteVisibility } from "./EventNotesUtil";

export interface EventNoteDraftKey {
  recordType: string;
  recordId: string;
  visibility: NoteVisibility;
}

export interface PersistedAttachment {
  id: string;
  name?: string | undefined;
  fileType?: string | undefined;
}

export interface PersistedEventNoteDraft {
  note: string;
  attachments: Array<PersistedAttachment>;
  shouldNotify?: boolean | undefined;
}

export interface RestoredEventNoteDraft {
  note: string;
  attachments: Array<FileModel>;
  shouldNotify?: boolean | undefined;
}

const STORAGE_KEY_PREFIX: string = "oneuptime:event-note-draft";

export function getEventNoteDraftStorageKey(key: EventNoteDraftKey): string {
  return `${STORAGE_KEY_PREFIX}:${key.recordType}:${key.recordId}:${key.visibility}`;
}

function getSessionStorage(): Storage | null {
  if (typeof window === "undefined") {
    return null;
  }

  try {
    return window.sessionStorage || null;
  } catch {
    return null;
  }
}

export function loadEventNoteDraft(
  key: EventNoteDraftKey,
): RestoredEventNoteDraft | null {
  const storage: Storage | null = getSessionStorage();

  if (!storage || !key.recordType || !key.recordId) {
    return null;
  }

  try {
    const raw: string | null = storage.getItem(
      getEventNoteDraftStorageKey(key),
    );

    if (!raw) {
      return null;
    }

    const parsed: unknown = JSON.parse(raw);

    if (!parsed || typeof parsed !== "object") {
      return null;
    }

    const record: Record<string, unknown> = parsed as Record<string, unknown>;
    const note: string =
      typeof record["note"] === "string" ? record["note"] : "";
    const rawAttachments: Array<unknown> = Array.isArray(record["attachments"])
      ? record["attachments"]
      : [];

    const attachments: Array<FileModel> = [];

    for (const item of rawAttachments) {
      if (!item || typeof item !== "object") {
        continue;
      }

      const attachmentRecord: Record<string, unknown> = item as Record<
        string,
        unknown
      >;
      const id: string =
        typeof attachmentRecord["id"] === "string"
          ? attachmentRecord["id"]
          : "";

      if (!id) {
        continue;
      }

      const file: FileModel = new FileModel();
      file._id = id;
      file.id = new ObjectID(id);

      if (typeof attachmentRecord["name"] === "string") {
        file.name = attachmentRecord["name"];
      }

      const rawFileType: unknown = attachmentRecord["fileType"];

      if (
        typeof rawFileType === "string" &&
        (Object.values(MimeType) as Array<string>).includes(rawFileType)
      ) {
        file.fileType = rawFileType as MimeType;
      }

      attachments.push(file);
    }

    if (isNoteBlank(note) && attachments.length === 0) {
      return null;
    }

    return {
      note,
      attachments,
      shouldNotify:
        typeof record["shouldNotify"] === "boolean"
          ? record["shouldNotify"]
          : undefined,
    };
  } catch {
    return null;
  }
}

export function saveEventNoteDraft(
  key: EventNoteDraftKey,
  draft: {
    note: string;
    attachments: Array<FileModel>;
    shouldNotify?: boolean | undefined;
  },
): void {
  const storage: Storage | null = getSessionStorage();

  if (!storage || !key.recordType || !key.recordId) {
    return;
  }

  const storageKey: string = getEventNoteDraftStorageKey(key);

  if (isNoteBlank(draft.note) && draft.attachments.length === 0) {
    try {
      storage.removeItem(storageKey);
    } catch {
      // Ignore storage errors (e.g. private browsing restrictions).
    }

    return;
  }

  const attachments: Array<PersistedAttachment> = draft.attachments
    .map((file: FileModel): PersistedAttachment | null => {
      const id: string = file._id?.toString() || file.id?.toString() || "";

      if (!id) {
        return null;
      }

      return {
        id,
        name: file.name,
        fileType: file.fileType,
      };
    })
    .filter((file: PersistedAttachment | null): file is PersistedAttachment => {
      return file !== null;
    });

  const payload: PersistedEventNoteDraft = {
    note: draft.note,
    attachments,
    shouldNotify: draft.shouldNotify,
  };

  try {
    storage.setItem(storageKey, JSON.stringify(payload));
  } catch {
    // Ignore storage quota or security errors.
  }
}

export function clearEventNoteDraft(key: EventNoteDraftKey): void {
  const storage: Storage | null = getSessionStorage();

  if (!storage || !key.recordType || !key.recordId) {
    return;
  }

  try {
    storage.removeItem(getEventNoteDraftStorageKey(key));
  } catch {
    // Ignore storage errors.
  }
}
