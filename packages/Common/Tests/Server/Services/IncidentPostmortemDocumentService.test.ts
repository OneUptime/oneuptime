import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentPostmortemDocumentService, {
  ClosedPostmortemEditingSession,
  MergedPostmortemNote,
  mergeNoteIntoState,
  OpenedPostmortemDocument,
  POSTMORTEM_EDITING_SESSION_IDLE_MS,
  POSTMORTEM_WRITE_BACK_MAX_WAIT_MS,
  POSTMORTEM_WRITE_BACK_QUIET_MS,
  PostmortemDocumentRow,
  PostmortemWriteBack,
  readPostmortemDocumentRow,
} from "../../../Server/Services/IncidentPostmortemDocumentService";
import IncidentService from "../../../Server/Services/IncidentService";
import { PostmortemDocumentRefusedException } from "../../../Server/Utils/Realtime/PostmortemDocumentRealtime";
import WriteSource from "../../../Types/BaseDatabase/WriteSource";
import ObjectID from "../../../Types/ObjectID";
import {
  MAX_POSTMORTEM_DOCUMENT_BYTES,
  MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES,
  PostmortemDocumentRefusal,
} from "../../../Types/Realtime/PostmortemDocumentMessages";
import {
  applyMarkdownToYDoc,
  base64ToBytes,
  bytesToBase64,
  createYDocFromMarkdown,
  createYDocFromState,
  encodeYDocState,
  yDocToMarkdown,
} from "../../../Utils/CollaborativeDocument/DocumentYjs";
import * as Y from "yjs";

/*
 * THE LIVE DOCUMENT OF AN INCIDENT'S POSTMORTEM, KEPT (#12071) - what the
 * service does with each row, its database stood in for.
 *
 *   - a row is read as the driver hands it over: dates from text, ids in
 *     lower case, a list from JSON text, anything else left out;
 *   - a note written elsewhere is merged in three ways only when it is not
 *     what the document was last written as, edits not written back kept;
 *   - an edit that is no Yjs update, or too large, is refused before the
 *     database is asked, and one that would make the document too large is
 *     refused under the row's lock, each with the refusal the page is told;
 *   - the document is written back to the incident as the postmortem
 *     editor, named for the person who edited last, only when its Markdown
 *     changed, and stored compacted;
 *   - an editing session closes only once it is idle and written back.
 *
 * The SQL itself runs against Postgres in
 * CollaborativePostmortemsPostgres.test.ts.
 */

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const INCIDENT_ID: string = "22222222-2222-4222-8222-222222222222";
const ALICE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-000000000001";
const BOB_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-000000000002";

const NOTE: string = [
  "## Summary",
  "",
  "The primary Postgres node ran out of disk space.",
].join("\n");

/*
 * The document NOTE was made into, once: every page and row below holds
 * this same document (a Yjs edit applies to the document it was made on).
 */
const BASE_STATE: string = encodeYDocState(createYDocFromMarkdown(NOTE));

interface Statement {
  sql: string;
  params: Array<unknown>;
}

/*
 * The IncidentPostmortemDocument table, as far as these tests need it: one
 * row, which the first open's INSERT makes (ON CONFLICT DO NOTHING) and the
 * locking SELECT reads. Every statement is kept, to be looked at.
 */
class FakeTable {
  public row: Record<string, unknown> | null = null;
  public statements: Array<Statement> = [];
  public transactions: number = 0;
  public settleRows: Array<{ incidentId: string }> = [];

  public query = async (
    sql: string,
    params: Array<unknown> = [],
  ): Promise<Array<Record<string, unknown>>> => {
    this.statements.push({ sql: sql, params: params });
    const statement: string = sql.trim();

    if (statement.startsWith("INSERT INTO")) {
      if (!this.row) {
        this.row = {
          projectId: params[0],
          incidentId: params[1],
          state: params[2],
          writtenMarkdown: params[3],
          isWriteBackPending: false,
          lastEditedAt: null,
          lastEditedByUserId: null,
          editingStartedAt: null,
          editingStartedMarkdown: null,
          editingUserIds: null,
          mentionedUserIds: [],
        };
      }
      return [];
    }

    if (statement.startsWith("SELECT") && statement.includes("FOR UPDATE")) {
      return this.row ? [{ ...this.row }] : [];
    }

    if (statement.startsWith('SELECT "incidentId"')) {
      return this.settleRows;
    }

    return [];
  };

  public updates(): Array<Statement> {
    return this.statements.filter((statement: Statement): boolean => {
      return statement.sql.trim().startsWith("UPDATE");
    });
  }
}

let table: FakeTable;
let incident: Incident | null;
let incidentWrites: Array<Record<string, unknown>>;

const incidentWith: (note: string | undefined) => Incident = (
  note: string | undefined,
): Incident => {
  const model: Incident = new Incident();
  model._id = INCIDENT_ID;
  model.projectId = new ObjectID(PROJECT_ID);

  if (note !== undefined) {
    model.postmortemNote = note;
  }

  return model;
};

// A row of the document, as the locking SELECT reads it.
const rowWith: (
  overrides?: Record<string, unknown>,
) => Record<string, unknown> = (
  overrides: Record<string, unknown> = {},
): Record<string, unknown> => {
  return {
    projectId: PROJECT_ID,
    incidentId: INCIDENT_ID,
    state: BASE_STATE,
    writtenMarkdown: NOTE,
    isWriteBackPending: false,
    lastEditedAt: null,
    lastEditedByUserId: null,
    editingStartedAt: null,
    editingStartedMarkdown: null,
    editingUserIds: null,
    mentionedUserIds: [],
    ...overrides,
  };
};

// The document `NOTE` was made into, with a paragraph more typed in it.
const stateWithEdit: (paragraph: string) => string = (
  paragraph: string,
): string => {
  const document: Y.Doc = createYDocFromState(BASE_STATE);
  applyMarkdownToYDoc({
    document: document,
    markdown: `${NOTE}\n\n${paragraph}`,
    origin: "editor",
  });
  return encodeYDocState(document);
};

const markdownOf: (state: string | Uint8Array) => string = (
  state: string | Uint8Array,
): string => {
  return yDocToMarkdown(
    createYDocFromState(
      typeof state === "string" ? state : bytesToBase64(state),
    ),
  );
};

// The refusal an edit was refused with, or null when it was kept.
const refusalOf: (
  work: Promise<unknown>,
) => Promise<PostmortemDocumentRefusal | null> = async (
  work: Promise<unknown>,
): Promise<PostmortemDocumentRefusal | null> => {
  try {
    await work;
    return null;
  } catch (error) {
    expect(error).toBeInstanceOf(PostmortemDocumentRefusedException);
    return (error as PostmortemDocumentRefusedException).refusal;
  }
};

// An edit of a page whose document came from `NOTE`: a paragraph more.
const editOf: (paragraph: string, state?: string) => Uint8Array = (
  paragraph: string,
  state: string = BASE_STATE,
): Uint8Array => {
  const document: Y.Doc = createYDocFromState(state);
  const updates: Array<Uint8Array> = [];

  document.on("update", (update: Uint8Array): void => {
    updates.push(update);
  });

  applyMarkdownToYDoc({
    document: document,
    markdown: `${yDocToMarkdown(document)}\n\n${paragraph}`,
    origin: "editor",
  });

  return Y.mergeUpdates(updates);
};

beforeEach(() => {
  table = new FakeTable();
  incident = incidentWith(NOTE);
  incidentWrites = [];

  jest
    .spyOn(IncidentPostmortemDocumentService, "getRepository")
    .mockReturnValue({
      manager: {
        query: table.query,
        transaction: async (
          work: (manager: { query: FakeTable["query"] }) => Promise<unknown>,
        ): Promise<unknown> => {
          table.transactions++;
          return await work({ query: table.query });
        },
      },
    } as never);

  jest.spyOn(IncidentService, "findOneById").mockImplementation((async () => {
    return incident;
  }) as never);

  jest.spyOn(IncidentService, "updateOneById").mockImplementation((async (
    args: Record<string, unknown>,
  ) => {
    incidentWrites.push(args);
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("how long edits settle", () => {
  test("written back 3 seconds after the last edit, 20 at most, the session closed after 2 quiet minutes", () => {
    expect(POSTMORTEM_WRITE_BACK_QUIET_MS).toBe(3000);
    expect(POSTMORTEM_WRITE_BACK_MAX_WAIT_MS).toBe(20000);
    expect(POSTMORTEM_EDITING_SESSION_IDLE_MS).toBe(120000);
  });
});

describe("a row, as the driver hands it over", () => {
  test("is read whole", () => {
    const lastEditedAt: Date = new Date("2026-12-02T10:05:00.000Z");

    expect(
      readPostmortemDocumentRow({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
        state: "AAAA",
        writtenMarkdown: NOTE,
        isWriteBackPending: true,
        lastEditedAt: lastEditedAt,
        lastEditedByUserId: ALICE_ID,
        editingStartedAt: "2026-12-02T10:00:00.000Z",
        editingStartedMarkdown: "",
        editingUserIds: [ALICE_ID, BOB_ID],
        mentionedUserIds: [BOB_ID],
      }),
    ).toEqual({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      state: "AAAA",
      writtenMarkdown: NOTE,
      isWriteBackPending: true,
      lastEditedAt: lastEditedAt,
      lastEditedByUserId: ALICE_ID,
      editingStartedAt: new Date("2026-12-02T10:00:00.000Z"),
      editingStartedMarkdown: "",
      editingUserIds: [ALICE_ID, BOB_ID],
      mentionedUserIds: [BOB_ID],
    } as PostmortemDocumentRow);
  });

  test("a row of a document nobody edited yet: no dates, no people, nothing pending", () => {
    expect(
      readPostmortemDocumentRow({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
        state: null,
        writtenMarkdown: null,
        isWriteBackPending: false,
        lastEditedAt: null,
        lastEditedByUserId: null,
        editingStartedAt: null,
        editingStartedMarkdown: null,
        editingUserIds: null,
        mentionedUserIds: null,
      }),
    ).toEqual({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      state: "",
      writtenMarkdown: null,
      isWriteBackPending: false,
      lastEditedAt: null,
      lastEditedByUserId: null,
      editingStartedAt: null,
      editingStartedMarkdown: null,
      editingUserIds: null,
      mentionedUserIds: null,
    });
  });

  test("the people in it are ids, each in lower case; anything else is left out", () => {
    const row: PostmortemDocumentRow = readPostmortemDocumentRow({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      editingUserIds: [ALICE_ID.toUpperCase(), "not-an-id", 42, null, BOB_ID],
      // A jsonb column read as text by some drivers.
      mentionedUserIds: JSON.stringify([BOB_ID.toUpperCase(), {}]),
    });

    expect(row.editingUserIds).toEqual([ALICE_ID, BOB_ID]);
    expect(row.mentionedUserIds).toEqual([BOB_ID]);
  });

  test("a list that is no list, or text that is no JSON, is no list", () => {
    for (const value of ["[", '{"id":1}', 7, "not json", { length: 1 }]) {
      const row: PostmortemDocumentRow = readPostmortemDocumentRow({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
        editingUserIds: value,
        mentionedUserIds: value,
      });

      expect(row.editingUserIds).toBeNull();
      expect(row.mentionedUserIds).toBeNull();
    }
  });

  test("a date that is no date is none", () => {
    const row: PostmortemDocumentRow = readPostmortemDocumentRow({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      lastEditedAt: "not a date",
      editingStartedAt: new Date(Number.NaN),
    });

    expect(row.lastEditedAt).toBeNull();
    expect(row.editingStartedAt).toBeNull();
  });

  test("only a true flag is pending, and only text is Markdown", () => {
    const row: PostmortemDocumentRow = readPostmortemDocumentRow({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      isWriteBackPending: "true",
      writtenMarkdown: 42,
      editingStartedMarkdown: { text: NOTE },
    });

    expect(row.isWriteBackPending).toBe(false);
    expect(row.writtenMarkdown).toBeNull();
    expect(row.editingStartedMarkdown).toBeNull();
  });
});

describe("a note merged into the document", () => {
  test("the note the document was last written as is merged into nothing", () => {
    expect(
      mergeNoteIntoState({
        state: encodeYDocState(createYDocFromMarkdown(NOTE)),
        writtenMarkdown: NOTE,
        note: NOTE,
      }),
    ).toBeNull();

    expect(
      mergeNoteIntoState({
        state: encodeYDocState(createYDocFromMarkdown("")),
        writtenMarkdown: null,
        note: "",
      }),
    ).toBeNull();
  });

  test("a note written elsewhere is merged in, keeping the edits not written back yet", () => {
    const state: string = stateWithEdit("We were paged at 09:14 UTC.");

    const merged: MergedPostmortemNote | null = mergeNoteIntoState({
      state: state,
      writtenMarkdown: NOTE,
      note: `${NOTE}\n\n## Timeline\n\n09:12 UTC: the disk filled up.`,
    });

    expect(merged).not.toBeNull();
    // What they added goes right after the block it followed in their note.
    expect(markdownOf(merged!.state)).toBe(
      [
        "## Summary",
        "",
        "The primary Postgres node ran out of disk space.",
        "",
        "## Timeline",
        "",
        "09:12 UTC: the disk filled up.",
        "",
        "We were paged at 09:14 UTC.",
      ].join("\n"),
    );
  });

  test("what the merge changed brings a page that held the document before to the same document", () => {
    const state: string = stateWithEdit("We were paged at 09:14 UTC.");
    const merged: MergedPostmortemNote | null = mergeNoteIntoState({
      state: state,
      writtenMarkdown: NOTE,
      note: "## Summary\n\nThe replica's disk filled up, not the primary's.",
    });

    const page: Y.Doc = createYDocFromState(state);
    Y.applyUpdate(page, merged!.update!);

    expect(yDocToMarkdown(page)).toBe(markdownOf(merged!.state));
    expect(yDocToMarkdown(page)).toContain("We were paged at 09:14 UTC.");
    expect(yDocToMarkdown(page)).toContain(
      "The replica's disk filled up, not the primary's.",
    );
  });

  test("the first note of a document that was never written is merged as written from nothing", () => {
    const merged: MergedPostmortemNote | null = mergeNoteIntoState({
      state: encodeYDocState(new Y.Doc()),
      writtenMarkdown: null,
      note: NOTE,
    });

    expect(markdownOf(merged!.state)).toBe(NOTE);
    expect(merged!.update).not.toBeNull();
  });

  test("a note that reads as the same blocks changes nothing, and says so", () => {
    const state: string = encodeYDocState(createYDocFromMarkdown(NOTE));

    const merged: MergedPostmortemNote | null = mergeNoteIntoState({
      state: state,
      writtenMarkdown: NOTE,
      note: `${NOTE}\n`,
    });

    expect(merged).not.toBeNull();
    expect(merged!.update).toBeNull();
    expect(markdownOf(merged!.state)).toBe(NOTE);
  });
});

describe("opening the document", () => {
  test("of an incident that is gone: nothing, and the table is not touched", async () => {
    incident = null;

    await expect(
      IncidentPostmortemDocumentService.openDocument({
        incidentId: new ObjectID(INCIDENT_ID),
      }),
    ).resolves.toBeNull();
    expect(table.statements).toEqual([]);
  });

  test("the first time: made from the incident's note, then locked and read", async () => {
    const opened: OpenedPostmortemDocument | null =
      await IncidentPostmortemDocumentService.openDocument({
        incidentId: new ObjectID(INCIDENT_ID),
      });

    expect(opened).not.toBeNull();
    expect(opened!.projectId.toString()).toBe(PROJECT_ID);
    expect(markdownOf(opened!.state)).toBe(NOTE);
    expect(opened!.mergedUpdate).toBeNull();

    const [insert, lock] = table.statements;
    expect(insert!.sql).toContain('ON CONFLICT ("incidentId") DO NOTHING');
    expect(insert!.params.slice(0, 2)).toEqual([PROJECT_ID, INCIDENT_ID]);
    expect(markdownOf(insert!.params[2] as string)).toBe(NOTE);
    expect(insert!.params[3]).toBe(NOTE);
    expect(lock!.sql).toContain("FOR UPDATE");
    expect(table.updates()).toEqual([]);
    expect(table.transactions).toBe(1);
  });

  test("an incident with no note yet opens as an empty document", async () => {
    incident = incidentWith(undefined);

    const opened: OpenedPostmortemDocument | null =
      await IncidentPostmortemDocumentService.openDocument({
        incidentId: new ObjectID(INCIDENT_ID),
      });

    expect(markdownOf(opened!.state)).toBe("");
    expect(table.statements[0]!.params[3]).toBe("");
  });

  test("again: the document as it is, edits not written back yet included", async () => {
    const state: string = stateWithEdit("We were paged at 09:14 UTC.");
    table.row = rowWith({ state: state, isWriteBackPending: true });

    const opened: OpenedPostmortemDocument | null =
      await IncidentPostmortemDocumentService.openDocument({
        incidentId: new ObjectID(INCIDENT_ID),
      });

    expect(bytesToBase64(opened!.state)).toBe(state);
    expect(opened!.mergedUpdate).toBeNull();
    expect(table.updates()).toEqual([]);
  });

  test("after a note was written elsewhere: merged in first, kept, and what it changed handed back", async () => {
    const changed: string = `${NOTE}\n\n## Timeline\n\n09:12 UTC: the disk filled up.`;
    table.row = rowWith();
    incident = incidentWith(changed);

    const opened: OpenedPostmortemDocument | null =
      await IncidentPostmortemDocumentService.openDocument({
        incidentId: new ObjectID(INCIDENT_ID),
      });

    expect(markdownOf(opened!.state)).toBe(changed);
    expect(opened!.mergedUpdate).not.toBeNull();

    const [update] = table.updates();
    expect(update!.params).toEqual([
      INCIDENT_ID,
      bytesToBase64(opened!.state),
      changed,
      // No editing session open: no start to rebase onto the note.
      null,
    ]);
  });
});

describe("an edit", () => {
  const apply: (
    update: Uint8Array,
    userId?: string | null,
  ) => Promise<PostmortemDocumentRefusal | null> = async (
    update: Uint8Array,
    userId: string | null = ALICE_ID,
  ): Promise<PostmortemDocumentRefusal | null> => {
    return await refusalOf(
      IncidentPostmortemDocumentService.applyUpdate({
        incidentId: new ObjectID(INCIDENT_ID),
        update: update,
        userId: userId ? new ObjectID(userId) : null,
      }),
    );
  };

  test("larger than one edit may be is refused as too large, before the database is asked", async () => {
    table.row = rowWith();

    await expect(
      apply(new Uint8Array(MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES + 1)),
    ).resolves.toBe(PostmortemDocumentRefusal.TooLarge);
    expect(table.statements).toEqual([]);
  });

  test("that is no Yjs update is refused as unreadable, before the database is asked", async () => {
    table.row = rowWith();

    for (const bytes of [
      new Uint8Array([]),
      new Uint8Array([255, 255, 255]),
      new TextEncoder().encode("this is not a yjs update at all"),
    ]) {
      await expect(apply(bytes)).resolves.toBe(
        PostmortemDocumentRefusal.InvalidRequest,
      );
    }

    expect(table.statements).toEqual([]);
  });

  test("to a document nobody opened is refused as not joined", async () => {
    await expect(apply(editOf("A paragraph."))).resolves.toBe(
      PostmortemDocumentRefusal.NotJoined,
    );
    expect(table.updates()).toEqual([]);
  });

  test("is refused with a message the person can act on", async () => {
    await expect(
      IncidentPostmortemDocumentService.applyUpdate({
        incidentId: new ObjectID(INCIDENT_ID),
        update: new Uint8Array(MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES + 1),
        userId: null,
      }),
    ).rejects.toThrow(
      "This edit is too large to keep. Paste less at once, then try again.",
    );
  });

  test("that would make the document too large is refused under the row's lock", async () => {
    const huge: Y.Doc = new Y.Doc();
    huge.getText("log").insert(0, "x".repeat(MAX_POSTMORTEM_DOCUMENT_BYTES));
    table.row = rowWith({ state: encodeYDocState(huge) });

    await expect(apply(editOf("One line more."))).resolves.toBe(
      PostmortemDocumentRefusal.TooLarge,
    );
    expect(table.statements).toHaveLength(1);
    expect(table.statements[0]!.sql).toContain("FOR UPDATE");
    expect(table.updates()).toEqual([]);
  });

  test("is merged into the document under the row's lock, as the person who made it", async () => {
    table.row = rowWith();

    await expect(
      apply(editOf("We were paged at 09:14 UTC."), ALICE_ID.toUpperCase()),
    ).resolves.toBeNull();

    expect(table.transactions).toBe(1);
    expect(table.statements[0]!.sql).toContain("FOR UPDATE");

    const [update] = table.updates();
    expect(update!.sql).toContain('"isWriteBackPending" = true');
    expect(update!.params[0]).toBe(INCIDENT_ID);
    expect(markdownOf(update!.params[1] as string)).toBe(
      `${NOTE}\n\nWe were paged at 09:14 UTC.`,
    );
    expect(update!.params[2]).toBe(ALICE_ID.toUpperCase());
    // Among the session's editors, in lower case: one person is one id.
    expect(update!.params[3]).toBe(JSON.stringify([ALICE_ID]));
  });

  test("the edits already kept stay: an edit is merged, never written over them", async () => {
    const kept: string = stateWithEdit("We were paged at 09:14 UTC.");
    table.row = rowWith({ state: kept });

    // Made on a page that had not heard of the first edit yet.
    await apply(editOf("The replica kept serving reads."), BOB_ID);

    const markdown: string = markdownOf(
      table.updates()[0]!.params[1] as string,
    );
    expect(markdown).toContain("We were paged at 09:14 UTC.");
    expect(markdown).toContain("The replica kept serving reads.");
  });

  test("by nobody in particular names no editor", async () => {
    table.row = rowWith();

    await apply(editOf("Written by OneUptime."), null);

    const [update] = table.updates();
    expect(update!.params[2]).toBeNull();
    expect(update!.params[3]).toBeNull();
  });
});

describe("writing the document back to the incident", () => {
  const writeBack: () => Promise<PostmortemWriteBack> =
    async (): Promise<PostmortemWriteBack> => {
      return await IncidentPostmortemDocumentService.writeBack({
        incidentId: new ObjectID(INCIDENT_ID),
      });
    };

  test("of a document nobody opened: nothing is written", async () => {
    await expect(writeBack()).resolves.toEqual({
      isNoteWritten: false,
      mergedUpdate: null,
    });
    expect(incidentWrites).toEqual([]);
    expect(table.updates()).toEqual([]);
  });

  test("with nothing to write back: nothing is read or written", async () => {
    table.row = rowWith({ state: stateWithEdit("Not pending.") });

    await expect(writeBack()).resolves.toEqual({
      isNoteWritten: false,
      mergedUpdate: null,
    });
    expect(IncidentService.findOneById).not.toHaveBeenCalled();
    expect(incidentWrites).toEqual([]);
    expect(table.updates()).toEqual([]);
  });

  test("of an incident that is gone: nothing is written", async () => {
    table.row = rowWith({
      state: stateWithEdit("Pending."),
      isWriteBackPending: true,
    });
    incident = null;

    await expect(writeBack()).resolves.toEqual({
      isNoteWritten: false,
      mergedUpdate: null,
    });
    expect(incidentWrites).toEqual([]);
    expect(table.updates()).toEqual([]);
  });

  test("its Markdown is written as the postmortem editor, named for whoever edited last, and marked written", async () => {
    table.row = rowWith({
      state: stateWithEdit("We were paged at 09:14 UTC."),
      isWriteBackPending: true,
      lastEditedByUserId: BOB_ID,
    });

    await expect(writeBack()).resolves.toEqual({
      isNoteWritten: true,
      mergedUpdate: null,
    });

    const markdown: string = `${NOTE}\n\nWe were paged at 09:14 UTC.`;

    expect(incidentWrites).toHaveLength(1);
    expect(incidentWrites[0]!["id"]).toEqual(new ObjectID(INCIDENT_ID));
    expect(incidentWrites[0]!["data"]).toEqual({ postmortemNote: markdown });
    expect(incidentWrites[0]!["props"]).toEqual({
      isRoot: true,
      tenantId: new ObjectID(PROJECT_ID),
      userId: new ObjectID(BOB_ID),
      writeSource: WriteSource.PostmortemEditor,
    });

    const [update] = table.updates();
    expect(update!.sql).toContain('"isWriteBackPending" = false');
    expect(update!.params[0]).toBe(INCIDENT_ID);
    expect(markdownOf(update!.params[1] as string)).toBe(markdown);
    expect(update!.params[2]).toBe(markdown);
  });

  test("Markdown that is what the incident holds is not written again, but the edits are marked written", async () => {
    // Typed, then deleted again: the document reads as the note.
    const document: Y.Doc = createYDocFromMarkdown(NOTE);
    applyMarkdownToYDoc({
      document: document,
      markdown: `${NOTE}\n\nA typo.`,
      origin: "editor",
    });
    applyMarkdownToYDoc({
      document: document,
      markdown: NOTE,
      origin: "editor",
    });

    table.row = rowWith({
      state: encodeYDocState(document),
      isWriteBackPending: true,
      lastEditedByUserId: ALICE_ID,
    });

    await expect(writeBack()).resolves.toEqual({
      isNoteWritten: false,
      mergedUpdate: null,
    });
    expect(incidentWrites).toEqual([]);
    expect(table.updates()).toHaveLength(1);
    expect(table.updates()[0]!.params[2]).toBe(NOTE);
  });

  test("with nobody named as the last editor, it is written by nobody in particular", async () => {
    table.row = rowWith({
      state: stateWithEdit("Written by OneUptime."),
      isWriteBackPending: true,
      lastEditedByUserId: null,
    });

    await writeBack();

    expect(
      (incidentWrites[0]!["props"] as Record<string, unknown>)["userId"],
    ).toBeUndefined();
  });

  test("a note written elsewhere meanwhile is merged in first, and what that changed handed back for the room", async () => {
    const changed: string = `${NOTE}\n\n## Timeline\n\n09:12 UTC: the disk filled up.`;
    const state: string = stateWithEdit("We were paged at 09:14 UTC.");
    table.row = rowWith({
      state: state,
      isWriteBackPending: true,
      lastEditedByUserId: ALICE_ID,
    });
    incident = incidentWith(changed);

    const result: PostmortemWriteBack = await writeBack();

    expect(result.isNoteWritten).toBe(true);
    expect(result.mergedUpdate).not.toBeNull();

    const written: string = (
      incidentWrites[0]!["data"] as { postmortemNote: string }
    ).postmortemNote;
    expect(written).toContain("We were paged at 09:14 UTC.");
    expect(written).toContain("09:12 UTC: the disk filled up.");

    // A page that held the document before hears the merge and reads the same.
    const page: Y.Doc = createYDocFromState(state);
    Y.applyUpdate(page, result.mergedUpdate!);
    expect(yDocToMarkdown(page)).toBe(written);
  });

  test("the document is stored compacted: what was deleted is not kept", async () => {
    const document: Y.Doc = createYDocFromMarkdown(NOTE);
    const updates: Array<Uint8Array> = [Y.encodeStateAsUpdate(document)];
    document.on("update", (update: Uint8Array): void => {
      updates.push(update);
    });
    applyMarkdownToYDoc({
      document: document,
      markdown: `${NOTE}\n\n${"A pasted log line. ".repeat(2000)}`,
      origin: "editor",
    });
    applyMarkdownToYDoc({
      document: document,
      markdown: NOTE,
      origin: "editor",
    });

    // As the edits arrive: merged, the deleted paste still in them.
    const merged: string = bytesToBase64(Y.mergeUpdates(updates));
    table.row = rowWith({ state: merged, isWriteBackPending: true });

    await writeBack();

    const stored: string = table.updates()[0]!.params[1] as string;
    expect(base64ToBytes(stored).byteLength).toBeLessThan(
      base64ToBytes(merged).byteLength / 10,
    );
    expect(markdownOf(stored)).toBe(NOTE);
  });
});

describe("closing an editing session", () => {
  const IDLE_BEFORE: Date = new Date("2026-12-02T10:10:00.000Z");
  let askedWith: Array<Uint8Array>;

  const close: (
    mentioned?: Array<string>,
  ) => Promise<ClosedPostmortemEditingSession | null> = async (
    mentioned: Array<string> = [],
  ): Promise<ClosedPostmortemEditingSession | null> => {
    return await IncidentPostmortemDocumentService.closeEditingSession({
      incidentId: new ObjectID(INCIDENT_ID),
      idleBefore: IDLE_BEFORE,
      mentionedUserIds: (state: Uint8Array): Array<string> => {
        askedWith.push(state);
        return mentioned;
      },
    });
  };

  const inSession: (
    overrides?: Record<string, unknown>,
  ) => Record<string, unknown> = (
    overrides: Record<string, unknown> = {},
  ): Record<string, unknown> => {
    return rowWith({
      state: stateWithEdit("We were paged at 09:14 UTC."),
      writtenMarkdown: `${NOTE}\n\nWe were paged at 09:14 UTC.`,
      isWriteBackPending: false,
      lastEditedAt: new Date("2026-12-02T10:05:00.000Z"),
      lastEditedByUserId: BOB_ID,
      editingStartedAt: new Date("2026-12-02T10:00:00.000Z"),
      editingStartedMarkdown: NOTE,
      editingUserIds: [ALICE_ID, BOB_ID],
      mentionedUserIds: [ALICE_ID],
      ...overrides,
    });
  };

  beforeEach(() => {
    askedWith = [];
  });

  test("there is none to close: no document, no session open, edits still to write back, or edited since", async () => {
    await expect(close()).resolves.toBeNull();

    table.row = inSession({ editingStartedAt: null });
    await expect(close()).resolves.toBeNull();

    table.row = inSession({ isWriteBackPending: true });
    await expect(close()).resolves.toBeNull();

    table.row = inSession({
      lastEditedAt: new Date(IDLE_BEFORE.getTime() + 1),
    });
    await expect(close()).resolves.toBeNull();

    expect(table.updates()).toEqual([]);
    expect(askedWith).toEqual([]);
  });

  test("an idle session closes, handing back what it did", async () => {
    table.row = inSession();

    const closed: ClosedPostmortemEditingSession | null = await close([
      BOB_ID,
      ALICE_ID,
    ]);

    expect(closed).toEqual({
      projectId: new ObjectID(PROJECT_ID),
      incidentId: new ObjectID(INCIDENT_ID),
      markdown: `${NOTE}\n\nWe were paged at 09:14 UTC.`,
      markdownBefore: NOTE,
      editorUserIds: [new ObjectID(ALICE_ID), new ObjectID(BOB_ID)],
      lastEditedByUserId: new ObjectID(BOB_ID),
      startedAt: new Date("2026-12-02T10:00:00.000Z"),
      endedAt: new Date("2026-12-02T10:05:00.000Z"),
      state: base64ToBytes(table.row["state"] as string),
      mentionedUserIdsBefore: [ALICE_ID],
      mentionedUserIds: [BOB_ID, ALICE_ID],
    });

    // The people it mentions are read from the document as it was left.
    expect(askedWith).toHaveLength(1);
    expect(bytesToBase64(askedWith[0]!)).toBe(table.row["state"]);
  });

  test("a session idle since exactly then closes", async () => {
    table.row = inSession({ lastEditedAt: IDLE_BEFORE });

    await expect(close()).resolves.not.toBeNull();
  });

  test("closing clears the session and remembers everyone the document ever mentioned", async () => {
    table.row = inSession();

    await close([BOB_ID]);

    const [update] = table.updates();
    expect(update!.sql).toContain('"editingStartedAt" = NULL');
    expect(update!.sql).toContain('"editingUserIds" = NULL');
    expect(update!.params).toEqual([
      INCIDENT_ID,
      JSON.stringify([ALICE_ID, BOB_ID]),
    ]);
  });

  test("a session that began on an empty postmortem began from nothing", async () => {
    table.row = inSession({
      editingStartedMarkdown: null,
      editingUserIds: null,
      lastEditedByUserId: null,
      mentionedUserIds: null,
    });

    const closed: ClosedPostmortemEditingSession | null = await close();

    expect(closed!.markdownBefore).toBe("");
    expect(closed!.editorUserIds).toEqual([]);
    expect(closed!.lastEditedByUserId).toBeNull();
    expect(closed!.mentionedUserIdsBefore).toEqual([]);
  });
});

describe("a note written elsewhere", () => {
  const merge: (note: string) => Promise<Uint8Array | null> = async (
    note: string,
  ): Promise<Uint8Array | null> => {
    return await IncidentPostmortemDocumentService.mergeNoteWrittenElsewhere({
      incidentId: new ObjectID(INCIDENT_ID),
      note: note,
    });
  };

  test("of an incident nobody opened to write together: nothing to merge into", async () => {
    await expect(merge("## Anything")).resolves.toBeNull();
    expect(table.updates()).toEqual([]);
  });

  test("that is what the document was written as: nothing changes", async () => {
    table.row = rowWith();

    await expect(merge(NOTE)).resolves.toBeNull();
    expect(table.updates()).toEqual([]);
  });

  test("is merged in, three ways, and what it changed handed back for the pages editing it", async () => {
    const state: string = stateWithEdit("We were paged at 09:14 UTC.");
    const changed: string = `${NOTE}\n\n## Timeline\n\n09:12 UTC: the disk filled up.`;
    table.row = rowWith({ state: state, isWriteBackPending: true });

    const update: Uint8Array | null = await merge(changed);

    expect(update).not.toBeNull();

    const [write] = table.updates();
    expect(write!.params[0]).toBe(INCIDENT_ID);
    expect(write!.params[2]).toBe(changed);

    const kept: string = markdownOf(write!.params[1] as string);
    expect(kept).toContain("We were paged at 09:14 UTC.");
    expect(kept).toContain("## Timeline");

    const page: Y.Doc = createYDocFromState(state);
    Y.applyUpdate(page, update!);
    expect(yDocToMarkdown(page)).toBe(kept);
  });
});

describe("the documents a stopped App server left", () => {
  test("are asked for as the sweep says, and named by incident", async () => {
    const writeBackBefore: Date = new Date("2026-12-02T10:00:00.000Z");
    const idleBefore: Date = new Date("2026-12-02T09:58:00.000Z");
    table.settleRows = [
      { incidentId: INCIDENT_ID },
      { incidentId: BOB_ID.toUpperCase() },
    ];

    const found: Array<ObjectID> =
      await IncidentPostmortemDocumentService.findDocumentsToSettle({
        writeBackBefore: writeBackBefore,
        idleBefore: idleBefore,
        limit: 50,
      });

    expect(
      found.map((id: ObjectID): string => {
        return id.toString();
      }),
    ).toEqual([INCIDENT_ID, BOB_ID.toUpperCase()]);
    expect(table.statements[0]!.params).toEqual([
      writeBackBefore,
      idleBefore,
      50,
    ]);
    expect(table.statements[0]!.sql).toContain('ORDER BY "lastEditedAt" ASC');
  });
});
