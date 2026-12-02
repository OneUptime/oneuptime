import DatabaseService from "./DatabaseService";
import IncidentService from "./IncidentService";
import Incident from "../../Models/DatabaseModels/Incident";
import Model from "../../Models/DatabaseModels/IncidentPostmortemDocument";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import WriteSource from "../../Types/BaseDatabase/WriteSource";
import ObjectID from "../../Types/ObjectID";
import {
  MAX_POSTMORTEM_DOCUMENT_BYTES,
  MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES,
  PostmortemDocumentRefusal,
} from "../../Types/Realtime/PostmortemDocumentMessages";
import { PostmortemDocumentRefusedException } from "../Utils/Realtime/PostmortemDocumentRealtime";
import {
  base64ToBytes,
  bytesToBase64,
  createYDocFromMarkdown,
  createYDocFromState,
  encodeYDocState,
  getDocumentFragment,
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
 *   - Each edit is merged into the row under the row's lock, so two edits
 *     arriving at two App servers at once are both kept (applyUpdate).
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
 * so two App servers never write a postmortem back out of order.
 */

const TABLE: string = '"IncidentPostmortemDocument"';

// The columns read to change a row.
const ROW_COLUMNS: string = `"projectId", "incidentId", "state", "writtenMarkdown", "isWriteBackPending", "lastEditedAt", "lastEditedByUserId", "editingStartedAt", "editingStartedMarkdown", "editingUserIds", "mentionedUserIds"`;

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
}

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
  };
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
 * Whether two states of a document hold the same edits: the same content
 * from each writer, the same deleted. An edit that leaves the state as it
 * was - a page joining that sends back deletions the server has - is no
 * edit (#12071): nobody is named its editor and nothing is written back.
 */
/*
 * Whether an update brings content the stored state has not seen: a
 * struct past the state's clocks. One whose earlier edits never arrived
 * counts - it is kept, waiting for them, as it always was.
 */
export const addsContent: (update: Uint8Array, stored: Uint8Array) => boolean = (
  update: Uint8Array,
  stored: Uint8Array,
): boolean => {
  const beyond: Uint8Array = Y.diffUpdate(
    update,
    Y.encodeStateVectorFromUpdate(stored),
  );

  return Y.decodeUpdate(beyond).structs.some((struct: unknown): boolean => {
    return struct instanceof Y.Item || struct instanceof Y.GC;
  });
};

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

        const merged: MergedPostmortemNote | null = mergeNoteIntoState({
          state: row.state,
          writtenMarkdown: row.writtenMarkdown,
          note: incident.note,
        });

        if (merged) {
          await manager.query(
            `UPDATE ${TABLE} SET "state" = $2, "writtenMarkdown" = $3, "editingStartedMarkdown" = $4, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1`,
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
        }

        return {
          projectId: incident.projectId,
          state: base64ToBytes(merged ? merged.state : row.state),
          mergedUpdate: merged ? merged.update : null,
        };
      },
    );
  }

  /*
   * Keeps an edit someone made: merged into the document under its lock,
   * which then has edits to write back, the editing session open and the
   * person among its editors. Throws a BadDataException for an edit that is
   * no Yjs update, is too large, or would make the document too large.
   */
  @CaptureSpan()
  public async applyUpdate(data: {
    incidentId: ObjectID;
    update: Uint8Array;
    userId: ObjectID | null;
  }): Promise<boolean> {
    if (data.update.byteLength > MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES) {
      throw new PostmortemDocumentRefusedException(
        PostmortemDocumentRefusal.TooLarge,
        "This edit is too large to keep. Paste less at once, then try again.",
      );
    }

    try {
      Y.decodeUpdate(data.update);
    } catch {
      throw new PostmortemDocumentRefusedException(
        PostmortemDocumentRefusal.InvalidRequest,
        "This edit could not be read. Reload the postmortem, then try again.",
      );
    }

    return await this.getRepository().manager.transaction(
      async (manager: EntityManager): Promise<boolean> => {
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

        const stored: Uint8Array = base64ToBytes(row.state);
        const merged: Uint8Array = Y.mergeUpdates([stored, data.update]);

        // Nothing the document did not hold already: no edit, and nobody its editor.
        if (
          !addsContent(data.update, stored) &&
          isSameDocumentState(stored, merged)
        ) {
          return false;
        }

        if (merged.byteLength > MAX_POSTMORTEM_DOCUMENT_BYTES) {
          throw new PostmortemDocumentRefusedException(
            PostmortemDocumentRefusal.TooLarge,
            "This postmortem is too large to keep editing. Remove some of it, or move long logs to attachments.",
          );
        }

        const editor: string | null = data.userId
          ? JSON.stringify([data.userId.toString().toLowerCase()])
          : null;

        await manager.query(
          `UPDATE ${TABLE} SET
             "state" = $2,
             "isWriteBackPending" = true,
             "lastEditedAt" = now(),
             "lastEditedByUserId" = COALESCE($3::uuid, "lastEditedByUserId"),
             "editingStartedMarkdown" = CASE WHEN "editingStartedAt" IS NULL THEN "writtenMarkdown" ELSE "editingStartedMarkdown" END,
             "editingStartedAt" = COALESCE("editingStartedAt", now()),
             "editingUserIds" = CASE
               WHEN $4::jsonb IS NULL THEN "editingUserIds"
               WHEN COALESCE("editingUserIds", '[]'::jsonb) @> $4::jsonb THEN "editingUserIds"
               ELSE COALESCE("editingUserIds", '[]'::jsonb) || $4::jsonb
             END,
             "updatedAt" = now(),
             "version" = "version" + 1
           WHERE "incidentId" = $1`,
          [
            data.incidentId.toString(),
            bytesToBase64(merged),
            data.userId ? data.userId.toString() : null,
            editor,
          ],
        );

        return true;
      },
    );
  }

  /*
   * Writes what the document says to the incident's postmortem note, when it
   * has edits not written yet - as the postmortem editor, the person who
   * edited last named - and marks them written. Holds the row's lock while
   * it does, so write-backs are never out of order. A note written elsewhere
   * meanwhile is merged in first, and what that changed is handed back for
   * the pages in the room. The document is stored compacted.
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

        if (!row || !row.isWriteBackPending) {
          return { isNoteWritten: false, mergedUpdate: null };
        }

        const incident: { projectId: ObjectID; note: string } | null =
          await this.readIncident(data.incidentId);

        if (!incident) {
          return { isNoteWritten: false, mergedUpdate: null };
        }

        const merged: MergedPostmortemNote | null = mergeNoteIntoState({
          state: row.state,
          writtenMarkdown: row.writtenMarkdown,
          note: incident.note,
        });

        const document: Y.Doc = createYDocFromState(
          merged ? merged.state : row.state,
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
          `UPDATE ${TABLE} SET "state" = $2, "writtenMarkdown" = $3, "isWriteBackPending" = false, "editingStartedMarkdown" = $4, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1`,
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

        if (
          !row ||
          !row.editingStartedAt ||
          row.isWriteBackPending ||
          (row.lastEditedAt && row.lastEditedAt > data.idleBefore)
        ) {
          return null;
        }

        const state: Uint8Array = base64ToBytes(row.state);
        const mentionedNow: Array<string> = data.mentionedUserIds(state);
        const mentionedBefore: Array<string> = row.mentionedUserIds || [];
        const mentioned: Array<string> = Array.from(
          new Set<string>([...mentionedBefore, ...mentionedNow]),
        );

        await manager.query(
          `UPDATE ${TABLE} SET "editingStartedAt" = NULL, "editingStartedMarkdown" = NULL, "editingUserIds" = NULL, "mentionedUserIds" = $2::jsonb, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1`,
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

        if (!row) {
          return null;
        }

        const merged: MergedPostmortemNote | null = mergeNoteIntoState({
          state: row.state,
          writtenMarkdown: row.writtenMarkdown,
          note: data.note,
        });

        if (!merged) {
          return null;
        }

        await manager.query(
          `UPDATE ${TABLE} SET "state" = $2, "writtenMarkdown" = $3, "editingStartedMarkdown" = $4, "updatedAt" = now(), "version" = "version" + 1 WHERE "incidentId" = $1`,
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
