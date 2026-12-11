import DatabaseService from "./DatabaseService";
import IncidentService from "./IncidentService";
import Incident from "../../Models/DatabaseModels/Incident";
import Model from "../../Models/DatabaseModels/IncidentPostmortemDocument";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import WriteSource from "../../Types/BaseDatabase/WriteSource";
import Dictionary from "../../Types/Dictionary";
import ObjectID from "../../Types/ObjectID";
import {
  MAX_POSTMORTEM_DOCUMENT_BYTES,
  MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES,
  PostmortemDocumentRefusal,
} from "../../Types/Realtime/PostmortemDocumentMessages";
import {
  PostmortemDocumentKnownState,
  PostmortemDocumentRefusedException,
} from "../Utils/Realtime/PostmortemDocumentRealtime";
import {
  base64ToBytes,
  bytesToBase64,
  createYDocFromMarkdown,
  createYDocFromState,
  encodeYDocState,
  DecodedYjsUpdate,
  getDocumentFragment,
  getMentionedIdsInsertedBy,
  mergeMarkdownIntoYFragment,
  yDocToMarkdown,
} from "../../Utils/CollaborativeDocument/DocumentYjs";
import { EntityManager } from "typeorm";
import * as Y from "yjs";

/*
 * THE LIVE DOCUMENT OF AN INCIDENT'S POSTMORTEM, KEPT (#12071).
 *
 * Several people write a postmortem at once; their editors send their edits
 * (Yjs updates) over the realtime connection (PostmortemCollaboration), and
 * this keeps them: one row per incident (IncidentPostmortemDocument) holding
 * every edit merged.
 *
 *   - Opening the postmortem makes its row from the incident's note the
 *     first time, and merges in a note written somewhere else since it was
 *     last read (openDocument).
 *   - Each edit is added to the document's edit log
 *     (IncidentPostmortemDocumentEdit) as it is made, in one statement that
 *     also marks the row edited - without reading or writing the document
 *     itself, so what an edit costs is what it holds (applyUpdate, #12174).
 *     Two edits arriving at two App servers at once are both kept.
 *   - The log is folded into the row's state - merged in, then deleted -
 *     whenever the state is written anyway: the write-back, a note written
 *     elsewhere merged in, and once the log holds many edits (compact).
 *     Everything that reads the document reads its state with its log.
 *   - Once the edits settle, the document is written back to the incident's
 *     postmortem note through IncidentService - so the status page,
 *     notifications, OneUptime AI and the API read what was written - as
 *     the postmortem editor (WriteSource.PostmortemEditor), whose writes the
 *     feed does not record one by one (writeBack).
 *   - Once nobody has edited for a while, the editing session closes: the
 *     feed says once that the postmortem was updated (closeEditingSession).
 *   - A note written anywhere else is merged into the document, three ways,
 *     keeping edits not written back yet (mergeNoteWrittenElsewhere).
 *
 * Every statement that reads a row to change it locks it first (FOR
 * UPDATE), and the write-back holds that lock while it writes the incident,
 * so two App servers never write a postmortem back out of order. An edit
 * takes the same lock to mark the row, so the log never gains an edit while
 * it is folded.
 */

const TABLE: string = '"IncidentPostmortemDocument"';

// Each edit, until it is folded into its document's state.
const EDIT_TABLE: string = '"IncidentPostmortemDocumentEdit"';

// The columns read to change a row.
const ROW_COLUMNS: string = `"projectId", "incidentId", "state", "writtenMarkdown", "isWriteBackPending", "lastEditedAt", "lastEditedByUserId", "editingStartedAt", "editingStartedMarkdown", "editingUserIds", "mentionedUserIds", "mentionedByUserIds", "pendingEditCount", "pendingEditBytes"`;

/*
 * How many edits, or how many bytes of them, may wait in a document's log
 * before it is folded into the state without waiting for the write-back
 * (at least every 20 seconds while people type): a log that long would
 * slow down every page that opens the document.
 */
export const POSTMORTEM_EDIT_LOG_FOLD_EDITS: number = 1000;
export const POSTMORTEM_EDIT_LOG_FOLD_BYTES: number = 2 * 1024 * 1024;

// A row as it is read to change it.
export interface PostmortemDocumentRow {
  projectId: string;
  incidentId: string;
  state: string;
  writtenMarkdown: string | null;
  isWriteBackPending: boolean;
  lastEditedAt: Date | null;
  lastEditedByUserId: string | null;
  editingStartedAt: Date | null;
  editingStartedMarkdown: string | null;
  editingUserIds: Array<string> | null;
  mentionedUserIds: Array<string> | null;
  /*
   * Who mentioned the people the open session's edits mention (#13703): by
   * the mentioned person's id, the id of the person whose edit put the
   * first mention of them in.
   */
  mentionedByUserIds: Dictionary<string> | null;
  // The edits waiting in the document's log, and the bytes they take.
  pendingEditCount: number;
  pendingEditBytes: number;
}

// An edit in a document's log, as it is folded.
interface LoggedPostmortemEdit {
  id: string;
  update: Uint8Array;
}

// What keeping an edit did.
export interface KeptPostmortemEdit {
  // Whether the edit was kept: false when it brought nothing new.
  isChanged: boolean;
  // Whether the document's log is long enough to be folded now (compact).
  isFoldDue: boolean;
}

// An edit to add to a document's log, as it was read.
interface PostmortemEditToAdd {
  incidentId: ObjectID;
  update: Uint8Array;
  userId: ObjectID | null;
  // The people the edit itself puts a mention of in (#13703).
  mentionedUserIds: Array<string>;
}

// The edits waiting in a document's log, as adding one left them.
interface PendingPostmortemEdits {
  pendingEditCount: number;
  pendingEditBytes: number;
}

const isFoldDue: (pending: PendingPostmortemEdits) => boolean = (
  pending: PendingPostmortemEdits,
): boolean => {
  return (
    pending.pendingEditCount >= POSTMORTEM_EDIT_LOG_FOLD_EDITS ||
    pending.pendingEditBytes >= POSTMORTEM_EDIT_LOG_FOLD_BYTES
  );
};

export interface OpenedPostmortemDocument {
  projectId: ObjectID;
  // The whole document, as one Yjs update.
  state: Uint8Array;
  // What merging a note written elsewhere changed, for the pages already in.
  mergedUpdate: Uint8Array | null;
}

export interface PostmortemWriteBack {
  // Whether the incident's note was written.
  isNoteWritten: boolean;
  // What merging a note written elsewhere changed, for the pages in the room.
  mergedUpdate: Uint8Array | null;
}

export interface ClosedPostmortemEditingSession {
  projectId: ObjectID;
  incidentId: ObjectID;
  // The postmortem as the session left it, and as it began.
  markdown: string;
  markdownBefore: string;
  // Who edited in the session, the one who edited last among them.
  editorUserIds: Array<ObjectID>;
  lastEditedByUserId: ObjectID | null;
  startedAt: Date | null;
  endedAt: Date | null;
  // The whole document as the session left it.
  state: Uint8Array;
  // The people the document mentioned before this session, and now.
  mentionedUserIdsBefore: Array<string>;
  mentionedUserIds: Array<string>;
  /*
   * Who mentioned whom, as the session's edits said (#13703): by the
   * mentioned person's id, the id of the person whose edit put the first
   * mention of them in. Someone mentioned by no edit the session's App
   * servers read - one of the release before kept it - is not here.
   */
  mentionedByUserIds: Dictionary<string>;
}

export interface MergedPostmortemNote {
  // The document's state with it merged.
  state: string;
  // What merging it changed, as a Yjs update; null when nothing did.
  update: Uint8Array | null;
}

// How long the edits of a postmortem settle before they are written back.
export const POSTMORTEM_WRITE_BACK_QUIET_MS: number = 3000;

// How long typing may go on before what is written is written back anyway.
export const POSTMORTEM_WRITE_BACK_MAX_WAIT_MS: number = 20000;

/*
 * How long nobody edits before an editing session closes: the feed says
 * once that the postmortem was updated, and a version is kept.
 */
export const POSTMORTEM_EDITING_SESSION_IDLE_MS: number = 2 * 60 * 1000;

const toDate: (value: unknown) => Date | null = (
  value: unknown,
): Date | null => {
  if (!value) {
    return null;
  }

  const date: Date = value instanceof Date ? value : new Date(String(value));

  return Number.isNaN(date.getTime()) ? null : date;
};

const toIdList: (value: unknown) => Array<string> | null = (
  value: unknown,
): Array<string> | null => {
  let list: unknown = value;

  if (typeof value === "string") {
    try {
      list = JSON.parse(value);
    } catch {
      return null;
    }
  }

  if (!Array.isArray(list)) {
    return null;
  }

  return list
    .filter((id: unknown): boolean => {
      return typeof id === "string" && ObjectID.isValidUUID(id);
    })
    .map((id: unknown): string => {
      return String(id).toLowerCase();
    });
};

/*
 * A map of ids to ids as the driver hands it over (jsonb: an object, or text
 * of one): each key and value an id, in lower case; any other entry left
 * out. Null for anything that is no such map.
 */
const toIdMap: (value: unknown) => Dictionary<string> | null = (
  value: unknown,
): Dictionary<string> | null => {
  let map: unknown = value;

  if (typeof value === "string") {
    try {
      map = JSON.parse(value);
    } catch {
      return null;
    }
  }

  if (!map || typeof map !== "object" || Array.isArray(map)) {
    return null;
  }

  const ids: Dictionary<string> = {};

  for (const [key, id] of Object.entries(map as Record<string, unknown>)) {
    if (
      ObjectID.isValidUUID(key) &&
      typeof id === "string" &&
      ObjectID.isValidUUID(id)
    ) {
      ids[key.toLowerCase()] = id.toLowerCase();
    }
  }

  return ids;
};

/*
 * The people an edit mentions anew, each as mentioned by its editor, as the
 * jsonb an edit merges in; null when it mentions nobody, or nobody edited.
 */
export const toMentionedByUserIdsJson: (data: {
  mentionedUserIds: Array<string>;
  editorUserId: ObjectID | null;
}) => string | null = (data: {
  mentionedUserIds: Array<string>;
  editorUserId: ObjectID | null;
}): string | null => {
  if (!data.editorUserId || data.mentionedUserIds.length === 0) {
    return null;
  }

  const editor: string = data.editorUserId.toString().toLowerCase();
  const mentionedBy: Dictionary<string> = {};

  for (const id of data.mentionedUserIds) {
    mentionedBy[id.toLowerCase()] = editor;
  }

  return JSON.stringify(mentionedBy);
};

// A count as the driver hands it over: a number, or text of one; else none.
const toCount: (value: unknown) => number = (value: unknown): number => {
  const count: number = Number(value);

  return Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
};

export const readPostmortemDocumentRow: (
  raw: Record<string, unknown>,
) => PostmortemDocumentRow = (
  raw: Record<string, unknown>,
): PostmortemDocumentRow => {
  return {
    projectId: String(raw["projectId"]),
    incidentId: String(raw["incidentId"]),
    state: String(raw["state"] || ""),
    writtenMarkdown:
      typeof raw["writtenMarkdown"] === "string"
        ? (raw["writtenMarkdown"] as string)
        : null,
    isWriteBackPending: raw["isWriteBackPending"] === true,
    lastEditedAt: toDate(raw["lastEditedAt"]),
    lastEditedByUserId: raw["lastEditedByUserId"]
      ? String(raw["lastEditedByUserId"])
      : null,
    editingStartedAt: toDate(raw["editingStartedAt"]),
    editingStartedMarkdown:
      typeof raw["editingStartedMarkdown"] === "string"
        ? (raw["editingStartedMarkdown"] as string)
        : null,
    editingUserIds: toIdList(raw["editingUserIds"]),
    mentionedUserIds: toIdList(raw["mentionedUserIds"]),
    mentionedByUserIds: toIdMap(raw["mentionedByUserIds"]),
    pendingEditCount: toCount(raw["pendingEditCount"]),
    pendingEditBytes: toCount(raw["pendingEditBytes"]),
  };
};

/*
 * The bytes of an edit as the driver hands them over (bytea: a Buffer),
 * read where they are. A Buffer of another realm - a test's - is not an
 * instance of this one's Uint8Array, so any view of bytes is taken.
 */
const toBytes: (value: unknown) => Uint8Array = (
  value: unknown,
): Uint8Array => {
  if (ArrayBuffer.isView(value)) {
    return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
  }

  throw new Error("An edit of a postmortem's document is not bytes.");
};

/*
 * A document's state with the edits waiting in its log merged in: the
 * document. Merging is the same in any order, and an edit merged twice is
 * merged once.
 */
export const mergeEditLog: (
  state: string,
  edits: Array<Uint8Array>,
) => string = (state: string, edits: Array<Uint8Array>): string => {
  if (edits.length === 0) {
    return state;
  }

  return bytesToBase64(
    Y.mergeUpdates(state ? [base64ToBytes(state), ...edits] : edits),
  );
};

/*
 * The note merged into the document when it is not what the document was
 * last written as (or read as): it was written somewhere else. Null when it
 * is the same.
 */
export const mergeNoteIntoState: (data: {
  state: string;
  writtenMarkdown: string | null;
  note: string;
}) => MergedPostmortemNote | null = (data: {
  state: string;
  writtenMarkdown: string | null;
  note: string;
}): MergedPostmortemNote | null => {
  if ((data.writtenMarkdown ?? "") === data.note) {
    return null;
  }

  const document: Y.Doc = createYDocFromState(data.state);
  const updates: Array<Uint8Array> = [];

  document.on("update", (update: Uint8Array): void => {
    updates.push(update);
  });

  mergeMarkdownIntoYFragment({
    fragment: getDocumentFragment(document),
    base: data.writtenMarkdown,
    theirs: data.note,
  });

  return {
    state: encodeYDocState(document),
    update: updates.length > 0 ? Y.mergeUpdates(updates) : null,
  };
};

/*
 * Where an editing session started, with a note written elsewhere merged
 * in as the document merges it (#12071). What the session changed is then
 * told apart from what the note changed: a session that typed a line and
 * deleted it again ends with nothing to report, however the note moved
 * meanwhile. Null when no session is open.
 */
export const rebaseEditingStartedMarkdown: (data: {
  editingStartedMarkdown: string | null;
  writtenMarkdown: string | null;
  note: string;
}) => string | null = (data: {
  editingStartedMarkdown: string | null;
  writtenMarkdown: string | null;
  note: string;
}): string | null => {
  if (data.editingStartedMarkdown === null) {
    return null;
  }

  const start: Y.Doc = createYDocFromMarkdown(data.editingStartedMarkdown);

  mergeMarkdownIntoYFragment({
    fragment: getDocumentFragment(start),
    base: data.writtenMarkdown,
    theirs: data.note,
  });

  return yDocToMarkdown(start);
};

// Each client's clock, and each client's deleted ranges merged, of an update.
const readStateVector: (update: Uint8Array) => Map<number, number> = (
  update: Uint8Array,
): Map<number, number> => {
  return Y.decodeStateVector(Y.encodeStateVectorFromUpdate(update));
};

const readDeletedRanges: (
  update: Uint8Array,
) => Map<number, Array<[number, number]>> = (
  update: Uint8Array,
): Map<number, Array<[number, number]>> => {
  const ranges: Map<number, Array<[number, number]>> = new Map<
    number,
    Array<[number, number]>
  >();
  const clients: Map<number, Array<{ clock: number; len: number }>> = (
    Y.decodeUpdate(update).ds as unknown as {
      clients: Map<number, Array<{ clock: number; len: number }>>;
    }
  ).clients;

  for (const [client, items] of clients) {
    const sorted: Array<[number, number]> = items
      .map((item: { clock: number; len: number }): [number, number] => {
        return [item.clock, item.clock + item.len];
      })
      .sort((a: [number, number], b: [number, number]): number => {
        return a[0] - b[0];
      });
    const merged: Array<[number, number]> = [];

    for (const [start, end] of sorted) {
      const last: [number, number] | undefined = merged[merged.length - 1];

      if (last && start <= last[1]) {
        last[1] = Math.max(last[1], end);
      } else {
        merged.push([start, end]);
      }
    }

    if (merged.length > 0) {
      ranges.set(client, merged);
    }
  }

  return ranges;
};

/*
 * Whether an update brings content the stored state has not seen: a
 * struct past the state's clocks. One whose earlier edits never arrived
 * counts - it is kept, waiting for them, as it always was.
 */
const addsContentBeyond: (
  update: Uint8Array,
  stateVector: Uint8Array,
) => boolean = (update: Uint8Array, stateVector: Uint8Array): boolean => {
  const beyond: Uint8Array = Y.diffUpdate(update, stateVector);

  return Y.decodeUpdate(beyond).structs.some((struct: unknown): boolean => {
    return struct instanceof Y.Item || struct instanceof Y.GC;
  });
};

// The same, past the state vector of a stored state.
export const addsContent: (
  update: Uint8Array,
  stored: Uint8Array,
) => boolean = (update: Uint8Array, stored: Uint8Array): boolean => {
  return addsContentBeyond(update, Y.encodeStateVectorFromUpdate(stored));
};

/*
 * Whether two states of a document hold the same edits: the same content
 * from each writer, the same deleted. An edit that leaves the state as it
 * was - a page joining that sends back deletions the server has - is no
 * edit (#12071): nobody is named its editor and nothing is written back.
 */
export const isSameDocumentState: (
  before: Uint8Array,
  after: Uint8Array,
) => boolean = (before: Uint8Array, after: Uint8Array): boolean => {
  const clocksBefore: Map<number, number> = readStateVector(before);
  const clocksAfter: Map<number, number> = readStateVector(after);

  if (clocksBefore.size !== clocksAfter.size) {
    return false;
  }

  for (const [client, clock] of clocksAfter) {
    if (clocksBefore.get(client) !== clock) {
      return false;
    }
  }

  const deletedBefore: Map<number, Array<[number, number]>> = readDeletedRanges(
    before,
  );
  const deletedAfter: Map<number, Array<[number, number]>> = readDeletedRanges(
    after,
  );

  if (deletedBefore.size !== deletedAfter.size) {
    return false;
  }

  for (const [client, ranges] of deletedAfter) {
    if (JSON.stringify(deletedBefore.get(client)) !== JSON.stringify(ranges)) {
      return false;
    }
  }

  return true;
};

/*
 * What a document's state holds, for the edits of a page it is opened for
 * (#12174): its state vector, and each writer's deleted ranges.
 */
export const readKnownDocumentState: (
  state: Uint8Array,
) => PostmortemDocumentKnownState = (
  state: Uint8Array,
): PostmortemDocumentKnownState => {
  const stateVector: Uint8Array = Y.encodeStateVectorFromUpdate(state);
  const deleted: Map<number, Array<number>> = new Map<number, Array<number>>();

  // The state past its own state vector: no content, all of its deletions.
  for (const [client, ranges] of readDeletedRanges(
    Y.diffUpdate(state, stateVector),
  )) {
    deleted.set(client, ranges.flat());
  }

  return { stateVector: stateVector, deleted: deleted };
};

// Nothing known: only an edit that brings nothing at all brings nothing new.
const NOTHING_KNOWN: PostmortemDocumentKnownState = {
  stateVector: Y.encodeStateVector(new Y.Doc()),
  deleted: new Map<number, Array<number>>(),
};

// Whether start..end lies in one of the ranges (start, end, start, end...).
const isWithinRanges: (
  ranges: Array<number>,
  start: number,
  end: number,
) => boolean = (ranges: Array<number>, start: number, end: number): boolean => {
  // The last range that starts at or before `start`.
  let low: number = 0;
  let high: number = ranges.length / 2 - 1;
  let found: number = -1;

  while (low <= high) {
    const middle: number = (low + high) >> 1;

    if (ranges[middle * 2]! <= start) {
      found = middle;
      low = middle + 1;
    } else {
      high = middle - 1;
    }
  }

  return found >= 0 && ranges[found * 2 + 1]! >= end;
};

/*
 * Whether an edit brings nothing the server is known to hold already: no
 * content past the known state vector, and nothing deleted that was not.
 * The known state is all held by the server (the document only grows), so
 * such an edit changes nothing - and the stored document need not be read
 * to say so. One that may bring something is no edit only if the server
 * turns out to hold it, which is never asked: it is kept.
 */
export const isKnownToDocument: (
  update: Uint8Array,
  known: PostmortemDocumentKnownState,
) => boolean = (
  update: Uint8Array,
  known: PostmortemDocumentKnownState,
): boolean => {
  if (addsContentBeyond(update, known.stateVector)) {
    return false;
  }

  for (const [client, ranges] of readDeletedRanges(update)) {
    const knownRanges: Array<number> | undefined = known.deleted.get(client);

    if (!knownRanges) {
      return false;
    }

    for (const [start, end] of ranges) {
      if (!isWithinRanges(knownRanges, start, end)) {
        return false;
      }
    }
  }

  return true;
};

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  // The incident's project and postmortem note, as OneUptime reads them.
  private async readIncident(
    incidentId: ObjectID,
  ): Promise<{ projectId: ObjectID; note: string } | null> {
    const incident: Incident | null = await IncidentService.findOneById({
      id: incidentId,
      select: {
        _id: true,
        projectId: true,
        postmortemNote: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!incident || !incident.projectId) {
      return null;
    }

    return {
      projectId: incident.projectId,
      note: incident.postmortemNote || "",
    };
  }

  private async lockRow(
    manager: EntityManager,
    incidentId: ObjectID,
  ): Promise<PostmortemDocumentRow | null> {
    const rows: Array<Record<string, unknown>> = await manager.query(
      `SELECT ${ROW_COLUMNS} FROM ${TABLE} WHERE "incidentId" = $1 FOR UPDATE`,
      [incidentId.toString()],
    );

    return rows[0] ? readPostmortemDocumentRow(rows[0]) : null;
  }

  /*
   * The edits waiting in the document's log. Read with its row locked: no
   * edit is added to the log while the lock is held, so these are all of
   * them, and the counts on the row are theirs.
   */
  private async readEditLog(
    manager: EntityManager,
    incidentId: ObjectID,
  ): Promise<Array<LoggedPostmortemEdit>> {
    const rows: Array<Record<string, unknown>> = await manager.query(
      `SELECT "_id", "yjsUpdate" FROM ${EDIT_TABLE} WHERE "incidentId" = $1`,
      [incidentId.toString()],
    );

    return rows.map((row: Record<string, unknown>): LoggedPostmortemEdit => {
      return { id: String(row["_id"]), update: toBytes(row["yjsUpdate"]) };
    });
  }

  // The edits folded into the state, out of the log: the row's lock is held.
  private async deleteFoldedEdits(
    manager: EntityManager,
    edits: Array<LoggedPostmortemEdit>,
  ): Promise<void> {
    if (edits.length === 0) {
      return;
    }

    await manager.query(
      `DELETE FROM ${EDIT_TABLE} WHERE "_id" = ANY($1::uuid[])`,
      [
        edits.map((edit: LoggedPostmortemEdit): string => {
          return edit.id;
        }),
      ],
    );
  }

  /*
   * The document of the incident's postmortem, made from its note the
   * first time anyone opens it. A note written somewhere else since the
   * document last read it is merged in first. Null when the incident is
   * gone.
   */
  @CaptureSpan()
  public async openDocument(data: {
    incidentId: ObjectID;
  }): Promise<OpenedPostmortemDocument | null> {
    const incident: { projectId: ObjectID; note: string } | null =
      await this.readIncident(data.incidentId);

    if (!incident) {
      return null;
    }

    const seed: string = encodeYDocState(createYDocFromMarkdown(incident.note));

    return await this.getRepository().manager.transaction(
      async (
        manager: EntityManager,
      ): Promise<OpenedPostmortemDocument | null> => {
        // The row exists before it is locked: two first opens lock the same one.
        await manager.query(
          `INSERT INTO ${TABLE} ("projectId", "incidentId", "state", "writtenMarkdown", "isWriteBackPending", "mentionedUserIds", "version") VALUES ($1, $2, $3, $4, false, '[]'::jsonb, 1) ON CONFLICT ("incidentId") DO NOTHING`,
          [
            incident.projectId.toString(),
            data.incidentId.toString(),
            seed,
            incident.note,
          ],
        );

        const row: PostmortemDocumentRow | null = await this.lockRow(
          manager,
          data.incidentId,
        );

        if (!row) {
          return null;
        }

        // The document: its state with the edits waiting in its log.
        const edits: Array<LoggedPostmortemEdit> = await this.readEditLog(
          manager,
          data.incidentId,
        );
        const current: string = mergeEditLog(
          row.state,
          edits.map((edit: LoggedPostmortemEdit): Uint8Array => {
            return edit.update;
          }),
        );

        const merged: MergedPostmortemNote | null = mergeNoteIntoState({
          state: current,
          writtenMarkdown: row.writtenMarkdown,
          note: incident.note,
        });

        // The state is written with the note merged in: the log is folded into it.
        if (merged) {
          await manager.query(
            `UPDATE ${TABLE} SET "state" = $2, "writtenMarkdown" = $3, "editingStartedMarkdown" = $4, "pendingEditCount" = 0, "pendingEditBytes" = 0, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1`,
            [
              data.incidentId.toString(),
              merged.state,
              incident.note,
              rebaseEditingStartedMarkdown({
                editingStartedMarkdown: row.editingStartedAt
                  ? row.editingStartedMarkdown || ""
                  : null,
                writtenMarkdown: row.writtenMarkdown,
                note: incident.note,
              }),
            ],
          );
          await this.deleteFoldedEdits(manager, edits);
        }

        return {
          projectId: incident.projectId,
          state: base64ToBytes(merged ? merged.state : current),
          mergedUpdate: merged ? merged.update : null,
        };
      },
    );
  }

  /*
   * Keeps an edit someone made (#12174): added to the document's edit log,
   * and the document marked as having edits to write back, the editing
   * session open and the person among its editors - one statement, which
   * neither reads nor writes the document's state.
   *
   * A page's first edit since it joined comes with what the server held
   * then (`known`). That edit sends back what the page holds that the
   * server did not seem to: when it brings nothing beyond `known` it is no
   * edit, and the database is not asked; when it may - edits of others that
   * reached the page as it joined - the document as it is now is read to
   * tell. No edit names nobody its editor. Throws a
   * PostmortemDocumentRefusedException for an edit that is no Yjs update,
   * is too large, or would make the document too large.
   */
  @CaptureSpan()
  public async applyUpdate(data: {
    incidentId: ObjectID;
    update: Uint8Array;
    userId: ObjectID | null;
    known?: PostmortemDocumentKnownState | undefined;
  }): Promise<KeptPostmortemEdit> {
    if (data.update.byteLength > MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES) {
      throw new PostmortemDocumentRefusedException(
        PostmortemDocumentRefusal.TooLarge,
        "This edit is too large to keep. Paste less at once, then try again.",
      );
    }

    let decoded: DecodedYjsUpdate;

    try {
      decoded = Y.decodeUpdate(data.update);
    } catch {
      throw new PostmortemDocumentRefusedException(
        PostmortemDocumentRefusal.InvalidRequest,
        "This edit could not be read. Reload the postmortem, then try again.",
      );
    }

    // Nothing the document did not hold already: no edit, and nobody its editor.
    if (isKnownToDocument(data.update, data.known || NOTHING_KNOWN)) {
      return { isChanged: false, isFoldDue: false };
    }

    if (
      data.known &&
      (await this.isHeldByDocument(data.incidentId, data.update))
    ) {
      return { isChanged: false, isFoldDue: false };
    }

    const edit: PostmortemEditToAdd = {
      incidentId: data.incidentId,
      update: data.update,
      userId: data.userId,
      mentionedUserIds: getMentionedIdsInsertedBy(decoded),
    };

    const added: PendingPostmortemEdits | null = await this.addEdit(
      this.getRepository().manager,
      edit,
    );

    if (added) {
      return { isChanged: true, isFoldDue: isFoldDue(added) };
    }

    /*
     * Not added: the document is gone, or too large with the edit. The
     * edits in its log take more room than they will once merged, so near
     * the limit the log is folded, and the edit asked for again. The fold
     * is kept even when the edit still does not fit: the next one refused
     * then has nothing to fold.
     */
    const keptOnceFolded: KeptPostmortemEdit | null =
      await this.getRepository().manager.transaction(
        async (manager: EntityManager): Promise<KeptPostmortemEdit | null> => {
          const row: PostmortemDocumentRow | null = await this.lockRow(
            manager,
            data.incidentId,
          );

          if (!row) {
            throw new PostmortemDocumentRefusedException(
              PostmortemDocumentRefusal.NotJoined,
              "This postmortem is not open for editing. Reload it, then try again.",
            );
          }

          if (!(await this.foldEditLog(manager, row))) {
            return null;
          }

          const addedOnceFolded: PendingPostmortemEdits | null =
            await this.addEdit(manager, edit);

          return addedOnceFolded
            ? { isChanged: true, isFoldDue: isFoldDue(addedOnceFolded) }
            : null;
        },
      );

    if (!keptOnceFolded) {
      throw new PostmortemDocumentRefusedException(
        PostmortemDocumentRefusal.TooLarge,
        "This postmortem is too large to keep editing. Remove some of it, or move long logs to attachments.",
      );
    }

    return keptOnceFolded;
  }

  // Whether the document as it is now - its state with its log - holds all of an update.
  private async isHeldByDocument(
    incidentId: ObjectID,
    update: Uint8Array,
  ): Promise<boolean> {
    const state: string | null = await this.readDocumentState({
      incidentId: incidentId,
    });

    if (!state) {
      return false;
    }

    return isKnownToDocument(
      update,
      readKnownDocumentState(base64ToBytes(state)),
    );
  }

  /*
   * Adds the edit to the document's log, and marks the document edited,
   * when the document with what waits in its log and the edit stays within
   * MAX_POSTMORTEM_DOCUMENT_BYTES: one statement, so both or neither. The
   * state's size is read from its length, which does not read the state.
   * Null when the edit was not added: no document, or no room for it.
   *
   * The people the edit mentions anew are kept as mentioned by its editor
   * (#13703), for the message that tells them once the session closes: who
   * edits after them in the same session never becomes who mentioned them.
   * The first edit to mention someone names them, so a page that writes a
   * mention again as it takes in someone else's edit does not take it
   * over. An edit that opens a session starts the session's list afresh.
   */
  private async addEdit(
    manager: EntityManager,
    data: PostmortemEditToAdd,
  ): Promise<PendingPostmortemEdits | null> {
    const editor: string | null = data.userId
      ? JSON.stringify([data.userId.toString().toLowerCase()])
      : null;

    const mentionedBy: string | null = toMentionedByUserIdsJson({
      mentionedUserIds: data.mentionedUserIds,
      editorUserId: data.userId,
    });

    const rows: Array<Record<string, unknown>> = await manager.query(
      `WITH "kept" AS (
         UPDATE ${TABLE} SET
           "isWriteBackPending" = true,
           "lastEditedAt" = now(),
           "lastEditedByUserId" = COALESCE($2::uuid, "lastEditedByUserId"),
           "editingStartedMarkdown" = CASE WHEN "editingStartedAt" IS NULL THEN "writtenMarkdown" ELSE "editingStartedMarkdown" END,
           "editingStartedAt" = COALESCE("editingStartedAt", now()),
           "editingUserIds" = CASE
             WHEN $3::jsonb IS NULL THEN "editingUserIds"
             WHEN COALESCE("editingUserIds", '[]'::jsonb) @> $3::jsonb THEN "editingUserIds"
             ELSE COALESCE("editingUserIds", '[]'::jsonb) || $3::jsonb
           END,
           "mentionedByUserIds" = CASE
             WHEN "editingStartedAt" IS NULL THEN $7::jsonb
             WHEN $7::jsonb IS NULL THEN "mentionedByUserIds"
             ELSE $7::jsonb || COALESCE("mentionedByUserIds", '{}'::jsonb)
           END,
           "pendingEditCount" = "pendingEditCount" + 1,
           "pendingEditBytes" = "pendingEditBytes" + $4::integer,
           "updatedAt" = now(),
           "version" = "version" + 1
         WHERE "incidentId" = $1
           AND octet_length("state") / 4 * 3 + "pendingEditBytes" + $4::integer <= $5::integer
         RETURNING "projectId", "incidentId", "pendingEditCount", "pendingEditBytes"
       ), "added" AS (
         INSERT INTO ${EDIT_TABLE} ("projectId", "incidentId", "yjsUpdate", "version")
         SELECT "projectId", "incidentId", $6::bytea, 1 FROM "kept"
       )
       SELECT "pendingEditCount", "pendingEditBytes" FROM "kept"`,
      [
        data.incidentId.toString(),
        data.userId ? data.userId.toString() : null,
        editor,
        data.update.byteLength,
        MAX_POSTMORTEM_DOCUMENT_BYTES,
        Buffer.from(data.update),
        mentionedBy,
      ],
    );

    if (!rows[0]) {
      return null;
    }

    return {
      pendingEditCount: toCount(rows[0]["pendingEditCount"]),
      pendingEditBytes: toCount(rows[0]["pendingEditBytes"]),
    };
  }

  /*
   * Folds the document's edit log into its state, with its row locked: the
   * state written compacted, the counts back to none, the edits deleted.
   * Returns whether there was anything to fold.
   */
  private async foldEditLog(
    manager: EntityManager,
    row: PostmortemDocumentRow,
  ): Promise<boolean> {
    const incidentId: ObjectID = new ObjectID(row.incidentId);
    const edits: Array<LoggedPostmortemEdit> = await this.readEditLog(
      manager,
      incidentId,
    );

    if (
      edits.length === 0 &&
      row.pendingEditCount === 0 &&
      row.pendingEditBytes === 0
    ) {
      return false;
    }

    const state: string = encodeYDocState(
      createYDocFromState(
        mergeEditLog(
          row.state,
          edits.map((edit: LoggedPostmortemEdit): Uint8Array => {
            return edit.update;
          }),
        ),
      ),
    );

    await manager.query(
      `UPDATE ${TABLE} SET "state" = $2, "pendingEditCount" = 0, "pendingEditBytes" = 0, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1`,
      [incidentId.toString(), state],
    );
    await this.deleteFoldedEdits(manager, edits);

    return true;
  }

  /*
   * Folds the document's edit log into its state now, when edits wait in
   * it: for a log that grew long before the edits were written back. Writes
   * nothing to the incident. Returns whether there was anything to fold.
   */
  @CaptureSpan()
  public async compact(data: { incidentId: ObjectID }): Promise<boolean> {
    return await this.getRepository().manager.transaction(
      async (manager: EntityManager): Promise<boolean> => {
        const row: PostmortemDocumentRow | null = await this.lockRow(
          manager,
          data.incidentId,
        );

        if (!row) {
          return false;
        }

        return await this.foldEditLog(manager, row);
      },
    );
  }

  /*
   * The document of the incident's postmortem as it is now - its state
   * with the edits waiting in its log - as base64, read in one statement.
   * Null when nobody opened it yet.
   */
  @CaptureSpan()
  public async readDocumentState(data: {
    incidentId: ObjectID;
  }): Promise<string | null> {
    const rows: Array<Record<string, unknown>> =
      await this.getRepository().manager.query(
        `SELECT "state", ARRAY(SELECT "yjsUpdate" FROM ${EDIT_TABLE} WHERE "incidentId" = $1) AS "edits" FROM ${TABLE} WHERE "incidentId" = $1`,
        [data.incidentId.toString()],
      );

    if (!rows[0]) {
      return null;
    }

    const edits: Array<unknown> = Array.isArray(rows[0]["edits"])
      ? (rows[0]["edits"] as Array<unknown>)
      : [];

    return mergeEditLog(String(rows[0]["state"] || ""), edits.map(toBytes));
  }

  /*
   * Writes what the document says to the incident's postmortem note, when it
   * has edits not written yet - as the postmortem editor, the person who
   * edited last named - and marks them written. Holds the row's lock while
   * it does, so write-backs are never out of order. A note written elsewhere
   * meanwhile is merged in first, and what that changed is handed back for
   * the pages in the room. The document is stored compacted, its edit log
   * folded into it (#12174).
   */
  @CaptureSpan()
  public async writeBack(data: {
    incidentId: ObjectID;
  }): Promise<PostmortemWriteBack> {
    return await this.getRepository().manager.transaction(
      async (manager: EntityManager): Promise<PostmortemWriteBack> => {
        const row: PostmortemDocumentRow | null = await this.lockRow(
          manager,
          data.incidentId,
        );

        /*
         * Nothing to write back. Edits in the log are written back even when
         * the row says none are pending: an App server of an earlier release,
         * which knows no log, may have marked them written during an upgrade.
         */
        if (
          !row ||
          (!row.isWriteBackPending &&
            row.pendingEditCount === 0 &&
            row.pendingEditBytes === 0)
        ) {
          return { isNoteWritten: false, mergedUpdate: null };
        }

        const incident: { projectId: ObjectID; note: string } | null =
          await this.readIncident(data.incidentId);

        if (!incident) {
          return { isNoteWritten: false, mergedUpdate: null };
        }

        const edits: Array<LoggedPostmortemEdit> = await this.readEditLog(
          manager,
          data.incidentId,
        );
        const current: string = mergeEditLog(
          row.state,
          edits.map((edit: LoggedPostmortemEdit): Uint8Array => {
            return edit.update;
          }),
        );

        const merged: MergedPostmortemNote | null = mergeNoteIntoState({
          state: current,
          writtenMarkdown: row.writtenMarkdown,
          note: incident.note,
        });

        const document: Y.Doc = createYDocFromState(
          merged ? merged.state : current,
        );
        const markdown: string = yDocToMarkdown(document);
        const isNoteWritten: boolean = markdown !== incident.note;

        if (isNoteWritten) {
          await IncidentService.updateOneById({
            id: data.incidentId,
            data: {
              postmortemNote: markdown,
            },
            props: {
              isRoot: true,
              tenantId: incident.projectId,
              userId: row.lastEditedByUserId
                ? new ObjectID(row.lastEditedByUserId)
                : undefined,
              writeSource: WriteSource.PostmortemEditor,
            },
          });
        }

        await manager.query(
          `UPDATE ${TABLE} SET "state" = $2, "writtenMarkdown" = $3, "isWriteBackPending" = false, "editingStartedMarkdown" = $4, "pendingEditCount" = 0, "pendingEditBytes" = 0, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1`,
          [
            data.incidentId.toString(),
            encodeYDocState(document),
            markdown,
            merged && row.editingStartedAt
              ? rebaseEditingStartedMarkdown({
                  editingStartedMarkdown: row.editingStartedMarkdown || "",
                  writtenMarkdown: row.writtenMarkdown,
                  note: incident.note,
                })
              : row.editingStartedMarkdown,
          ],
        );
        await this.deleteFoldedEdits(manager, edits);

        return {
          isNoteWritten: isNoteWritten,
          mergedUpdate: merged ? merged.update : null,
        };
      },
    );
  }

  /*
   * Closes the incident's editing session when nobody has edited since
   * `idleBefore` and everything is written back: hands back what the
   * session did, for the feed, the version history and the people it
   * mentioned. Null when there is no session to close yet.
   */
  @CaptureSpan()
  public async closeEditingSession(data: {
    incidentId: ObjectID;
    idleBefore: Date;
    mentionedUserIds: (state: Uint8Array) => Array<string>;
  }): Promise<ClosedPostmortemEditingSession | null> {
    return await this.getRepository().manager.transaction(
      async (
        manager: EntityManager,
      ): Promise<ClosedPostmortemEditingSession | null> => {
        const row: PostmortemDocumentRow | null = await this.lockRow(
          manager,
          data.incidentId,
        );

        // Edits still in the log are not written back yet either.
        if (
          !row ||
          !row.editingStartedAt ||
          row.isWriteBackPending ||
          row.pendingEditCount > 0 ||
          row.pendingEditBytes > 0 ||
          (row.lastEditedAt && row.lastEditedAt > data.idleBefore)
        ) {
          return null;
        }

        // Written back, so the log is folded into the state: the document.
        const state: Uint8Array = base64ToBytes(row.state);
        const mentionedNow: Array<string> = data.mentionedUserIds(state);
        const mentionedBefore: Array<string> = row.mentionedUserIds || [];
        const mentioned: Array<string> = Array.from(
          new Set<string>([...mentionedBefore, ...mentionedNow]),
        );

        await manager.query(
          `UPDATE ${TABLE} SET "editingStartedAt" = NULL, "editingStartedMarkdown" = NULL, "editingUserIds" = NULL, "mentionedUserIds" = $2::jsonb, "mentionedByUserIds" = NULL, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1`,
          [data.incidentId.toString(), JSON.stringify(mentioned)],
        );

        const editors: Array<string> = row.editingUserIds || [];

        return {
          projectId: new ObjectID(row.projectId),
          incidentId: new ObjectID(row.incidentId),
          markdown: row.writtenMarkdown || "",
          markdownBefore: row.editingStartedMarkdown || "",
          editorUserIds: editors.map((id: string): ObjectID => {
            return new ObjectID(id);
          }),
          lastEditedByUserId: row.lastEditedByUserId
            ? new ObjectID(row.lastEditedByUserId)
            : null,
          startedAt: row.editingStartedAt,
          endedAt: row.lastEditedAt,
          state: state,
          mentionedUserIdsBefore: mentionedBefore,
          mentionedUserIds: mentionedNow,
          mentionedByUserIds: row.mentionedByUserIds || {},
        };
      },
    );
  }

  /*
   * Merges a note written somewhere else - the API, a template, OneUptime
   * AI - into the document, if the incident has one: three ways, keeping
   * edits not written back yet. Hands back what it changed, for the pages
   * in the room; null when there is no document or nothing changed.
   */
  @CaptureSpan()
  public async mergeNoteWrittenElsewhere(data: {
    incidentId: ObjectID;
    note: string;
  }): Promise<Uint8Array | null> {
    return await this.getRepository().manager.transaction(
      async (manager: EntityManager): Promise<Uint8Array | null> => {
        const row: PostmortemDocumentRow | null = await this.lockRow(
          manager,
          data.incidentId,
        );

        // What the document was written as: nothing to merge, nothing read.
        if (!row || (row.writtenMarkdown ?? "") === data.note) {
          return null;
        }

        // The note is merged into the document: its state with its log.
        const edits: Array<LoggedPostmortemEdit> = await this.readEditLog(
          manager,
          data.incidentId,
        );

        const merged: MergedPostmortemNote | null = mergeNoteIntoState({
          state: mergeEditLog(
            row.state,
            edits.map((edit: LoggedPostmortemEdit): Uint8Array => {
              return edit.update;
            }),
          ),
          writtenMarkdown: row.writtenMarkdown,
          note: data.note,
        });

        if (!merged) {
          return null;
        }

        await manager.query(
          `UPDATE ${TABLE} SET "state" = $2, "writtenMarkdown" = $3, "editingStartedMarkdown" = $4, "pendingEditCount" = 0, "pendingEditBytes" = 0, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1`,
          [
            data.incidentId.toString(),
            merged.state,
            data.note,
            rebaseEditingStartedMarkdown({
              editingStartedMarkdown: row.editingStartedAt
                ? row.editingStartedMarkdown || ""
                : null,
              writtenMarkdown: row.writtenMarkdown,
              note: data.note,
            }),
          ],
        );
        await this.deleteFoldedEdits(manager, edits);

        return merged.update;
      },
    );
  }

  /*
   * The incidents whose documents have edits to write back that settled
   * before `writeBackBefore`, or an editing session idle since
   * `idleBefore`: for the Workers' sweep, which settles what an App server
   * that stopped left. The oldest first.
   */
  @CaptureSpan()
  public async findDocumentsToSettle(data: {
    writeBackBefore: Date;
    idleBefore: Date;
    limit: number;
  }): Promise<Array<ObjectID>> {
    const rows: Array<{ incidentId: string }> =
      await this.getRepository().manager.query(
        `SELECT "incidentId" FROM ${TABLE}
         WHERE ("isWriteBackPending" = true OR "editingStartedAt" IS NOT NULL)
           AND (("isWriteBackPending" = true AND "lastEditedAt" < $1) OR ("isWriteBackPending" = false AND "editingStartedAt" IS NOT NULL AND "lastEditedAt" < $2))
         ORDER BY "lastEditedAt" ASC
         LIMIT $3`,
        [data.writeBackBefore, data.idleBefore, data.limit],
      );

    return rows.map((row: { incidentId: string }): ObjectID => {
      return new ObjectID(String(row.incidentId));
    });
  }
}

export default new Service();
