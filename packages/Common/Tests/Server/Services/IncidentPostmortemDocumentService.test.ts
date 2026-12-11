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
  addsContent,
  ClosedPostmortemEditingSession,
  isKnownToDocument,
  KeptPostmortemEdit,
  mergeEditLog,
  MergedPostmortemNote,
  mergeNoteIntoState,
  OpenedPostmortemDocument,
  POSTMORTEM_EDIT_LOG_FOLD_BYTES,
  POSTMORTEM_EDIT_LOG_FOLD_EDITS,
  POSTMORTEM_EDITING_SESSION_IDLE_MS,
  POSTMORTEM_WRITE_BACK_MAX_WAIT_MS,
  POSTMORTEM_WRITE_BACK_QUIET_MS,
  PostmortemDocumentRow,
  PostmortemWriteBack,
  isSameDocumentState,
  readKnownDocumentState,
  readPostmortemDocumentRow,
  toMentionedByUserIdsJson,
} from "../../../Server/Services/IncidentPostmortemDocumentService";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import IncidentService from "../../../Server/Services/IncidentService";
import {
  PostmortemDocumentKnownState,
  PostmortemDocumentRefusedException,
} from "../../../Server/Utils/Realtime/PostmortemDocumentRealtime";
import WriteSource from "../../../Types/BaseDatabase/WriteSource";
import ObjectID from "../../../Types/ObjectID";
import {
  MAX_POSTMORTEM_DOCUMENT_BYTES,
  MAX_POSTMORTEM_DOCUMENT_UPDATE_BYTES,
  PostmortemDocumentRefusal,
} from "../../../Types/Realtime/PostmortemDocumentMessages";
import {
  createDocument,
  DocumentNode,
  DocumentNodeType,
} from "../../../Utils/CollaborativeDocument/DocumentJson";
import {
  applyDocumentToYFragment,
  applyMarkdownToYDoc,
  base64ToBytes,
  bytesToBase64,
  createYDocFromMarkdown,
  createYDocFromState,
  encodeYDocState,
  getDocumentFragment,
  yDocToDocument,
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
 *     refused once its log is folded, each with the refusal the page is told;
 *   - an edit is added to the document's edit log in one statement that
 *     neither reads nor writes the document (#12174), and what a page sends
 *     back as it joins is no edit when the document holds it already;
 *   - the same statement keeps who mentioned whom: each person an edit
 *     mentions anew, as mentioned by its editor, the first edit of the
 *     session to mention them naming them (#13703);
 *   - everything that reads the document reads its state with its log, and
 *     whatever writes the state folds the log into it;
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

// An edit in the document's log, as the fake table keeps it.
interface FakeEdit {
  _id: string;
  yjsUpdate: Uint8Array;
}

/*
 * The IncidentPostmortemDocument table and its edit log, as far as these
 * tests need them: one row, which the first open's INSERT makes (ON
 * CONFLICT DO NOTHING) and the locking SELECT reads, and the edits an
 * edit's statement adds - when the document has room for them - and a fold
 * deletes. Every statement is kept, to be looked at.
 */
class FakeTable {
  public row: Record<string, unknown> | null = null;
  public edits: Array<FakeEdit> = [];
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
          mentionedByUserIds: null,
          pendingEditCount: 0,
          pendingEditBytes: 0,
        };
      }
      return [];
    }

    // An edit: added to the log, the row marked, when there is room.
    if (statement.startsWith('WITH "kept"')) {
      return this.addEdit(params);
    }

    if (statement.startsWith("SELECT") && statement.includes("FOR UPDATE")) {
      return this.row ? [{ ...this.row }] : [];
    }

    if (statement.startsWith('SELECT "_id", "yjsUpdate"')) {
      return this.edits.map((edit: FakeEdit): Record<string, unknown> => {
        return { _id: edit._id, yjsUpdate: Buffer.from(edit.yjsUpdate) };
      });
    }

    if (statement.startsWith('SELECT "state", ARRAY(')) {
      return this.row
        ? [
            {
              state: this.row["state"],
              edits: this.edits.map((edit: FakeEdit): Buffer => {
                return Buffer.from(edit.yjsUpdate);
              }),
            },
          ]
        : [];
    }

    if (statement.startsWith("DELETE FROM")) {
      const ids: Array<string> = params[0] as Array<string>;
      this.edits = this.edits.filter((edit: FakeEdit): boolean => {
        return !ids.includes(edit._id);
      });
      return [];
    }

    // A state written, its log folded in: as the row reads after.
    if (statement.startsWith("UPDATE") && this.row) {
      if (statement.includes('"state" = $2')) {
        this.row["state"] = params[1];
      }

      if (statement.includes('"pendingEditCount" = 0')) {
        this.row["pendingEditCount"] = 0;
        this.row["pendingEditBytes"] = 0;
      }

      return [];
    }

    if (statement.startsWith('SELECT "incidentId"')) {
      return this.settleRows;
    }

    return [];
  };

  // What the edit's statement does, as Postgres would.
  private addEdit(params: Array<unknown>): Array<Record<string, unknown>> {
    const row: Record<string, unknown> | null = this.row;
    const bytes: number = params[3] as number;

    if (!row) {
      return [];
    }

    const stateBytes: number = Math.floor(String(row["state"]).length / 4) * 3;

    if (
      stateBytes + (row["pendingEditBytes"] as number) + bytes >
      (params[4] as number)
    ) {
      return [];
    }

    const editor: Array<string> = params[2]
      ? (JSON.parse(params[2] as string) as Array<string>)
      : [];
    const editors: Array<string> =
      (row["editingUserIds"] as Array<string> | null) || [];

    /*
     * Who mentioned whom (#13703): started afresh by a session's first edit;
     * after it, the first edit to mention someone names them.
     */
    const mentionedBy: Record<string, string> | null = params[6]
      ? (JSON.parse(params[6] as string) as Record<string, string>)
      : null;

    if (!row["editingStartedAt"]) {
      row["mentionedByUserIds"] = mentionedBy;
    } else if (mentionedBy) {
      row["mentionedByUserIds"] = {
        ...mentionedBy,
        ...((row["mentionedByUserIds"] as Record<string, string> | null) || {}),
      };
    }

    row["isWriteBackPending"] = true;
    row["lastEditedAt"] = new Date();
    row["lastEditedByUserId"] = params[1] || row["lastEditedByUserId"];

    if (!row["editingStartedAt"]) {
      row["editingStartedMarkdown"] = row["writtenMarkdown"];
      row["editingStartedAt"] = new Date();
    }

    if (editor.length > 0 && !editors.includes(editor[0]!)) {
      row["editingUserIds"] = [...editors, ...editor];
    }

    row["pendingEditCount"] = (row["pendingEditCount"] as number) + 1;
    row["pendingEditBytes"] = (row["pendingEditBytes"] as number) + bytes;

    this.edits.push({
      _id: ObjectID.generate().toString(),
      yjsUpdate: new Uint8Array(params[5] as Uint8Array),
    });

    return [
      {
        pendingEditCount: row["pendingEditCount"],
        pendingEditBytes: row["pendingEditBytes"],
      },
    ];
  }

  public updates(): Array<Statement> {
    return this.statements.filter((statement: Statement): boolean => {
      return statement.sql.trim().startsWith("UPDATE");
    });
  }

  // Each statement's first words: what was asked of the database, in order.
  public asked(): Array<string> {
    return this.statements.map((statement: Statement): string => {
      return statement.sql.trim().split(/\s+/).slice(0, 4).join(" ");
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
    mentionedByUserIds: null,
    pendingEditCount: 0,
    pendingEditBytes: 0,
    ...overrides,
  };
};

// Edits waiting in the document's log, the row counting them.
const logEdits: (...edits: Array<Uint8Array>) => void = (
  ...edits: Array<Uint8Array>
): void => {
  for (const edit of edits) {
    table.edits.push({ _id: ObjectID.generate().toString(), yjsUpdate: edit });
  }

  table.row!["pendingEditCount"] = table.edits.length;
  table.row!["pendingEditBytes"] = table.edits.reduce(
    (bytes: number, edit: FakeEdit): number => {
      return bytes + edit.yjsUpdate.byteLength;
    },
    0,
  );
};

// What the server held of the document `state`, as a page joined.
const knownOf: (state: string) => PostmortemDocumentKnownState = (
  state: string,
): PostmortemDocumentKnownState => {
  return readKnownDocumentState(base64ToBytes(state));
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

// What keeping an edit did; it throws the refusal of one not kept.
const keep: (
  update: Uint8Array,
  userId?: string | null,
  known?: PostmortemDocumentKnownState,
) => Promise<KeptPostmortemEdit> = async (
  update: Uint8Array,
  userId: string | null = ALICE_ID,
  known?: PostmortemDocumentKnownState,
): Promise<KeptPostmortemEdit> => {
  return await IncidentPostmortemDocumentService.applyUpdate({
    incidentId: new ObjectID(INCIDENT_ID),
    update: update,
    userId: userId ? new ObjectID(userId) : null,
    known: known,
  });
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

/*
 * An edit of a page whose document is `state` that mentions people, as the
 * editor writes a mention: a paragraph more, a "mention" in it for each.
 */
const mentionEditOf: (people: Array<string>, state?: string) => Uint8Array = (
  people: Array<string>,
  state: string = BASE_STATE,
): Uint8Array => {
  const document: Y.Doc = createYDocFromState(state);
  const updates: Array<Uint8Array> = [];

  document.on("update", (update: Uint8Array): void => {
    updates.push(update);
  });

  applyDocumentToYFragment({
    fragment: getDocumentFragment(document),
    document: createDocument([
      ...(yDocToDocument(document).content || []),
      {
        type: DocumentNodeType.Paragraph,
        content: [
          { type: DocumentNodeType.Text, text: "Over to " },
          ...people.map((id: string): DocumentNode => {
            return {
              type: DocumentNodeType.Mention,
              attrs: { id: id, label: `Person ${id.slice(-2)}` },
            };
          }),
        ],
      },
    ]),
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
          const row: Record<string, unknown> | null = table.row
            ? { ...table.row }
            : null;
          const edits: Array<FakeEdit> = [...table.edits];

          try {
            return await work({ query: table.query });
          } catch (error) {
            // Undone, as Postgres undoes a transaction that throws.
            table.row = row;
            table.edits = edits;
            throw error;
          }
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
        mentionedByUserIds: { [BOB_ID]: ALICE_ID },
        pendingEditCount: 3,
        pendingEditBytes: 120,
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
      mentionedByUserIds: { [BOB_ID]: ALICE_ID },
      pendingEditCount: 3,
      pendingEditBytes: 120,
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
        mentionedByUserIds: null,
        pendingEditCount: 0,
        pendingEditBytes: 0,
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
      mentionedByUserIds: null,
      pendingEditCount: 0,
      pendingEditBytes: 0,
    });
  });

  // pg hands an integer over as a number, a bigint as text.
  test("the edits waiting in the log are counted; anything else is none", () => {
    expect(
      readPostmortemDocumentRow({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
        pendingEditCount: "12",
        pendingEditBytes: 4096,
      }),
    ).toMatchObject({ pendingEditCount: 12, pendingEditBytes: 4096 });

    for (const value of [null, undefined, "many", -3, Number.NaN, {}]) {
      expect(
        readPostmortemDocumentRow({
          projectId: PROJECT_ID,
          incidentId: INCIDENT_ID,
          pendingEditCount: value,
          pendingEditBytes: value,
        }),
      ).toMatchObject({ pendingEditCount: 0, pendingEditBytes: 0 });
    }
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

  test("who mentioned whom is ids to ids, each in lower case; any other entry is left out", () => {
    const CAROL_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-000000000003";

    const row: PostmortemDocumentRow = readPostmortemDocumentRow({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      mentionedByUserIds: {
        [BOB_ID.toUpperCase()]: ALICE_ID.toUpperCase(),
        [CAROL_ID]: "not-an-id",
        "not-an-id": ALICE_ID,
        [ALICE_ID]: 42,
      },
    });

    expect(row.mentionedByUserIds).toEqual({ [BOB_ID]: ALICE_ID });

    // A jsonb column read as text by some drivers.
    expect(
      readPostmortemDocumentRow({
        projectId: PROJECT_ID,
        incidentId: INCIDENT_ID,
        mentionedByUserIds: JSON.stringify({ [CAROL_ID]: BOB_ID }),
      }).mentionedByUserIds,
    ).toEqual({ [CAROL_ID]: BOB_ID });
  });

  test("who mentioned whom that is no map, or text that is no JSON, is none", () => {
    for (const value of [
      null,
      undefined,
      "{",
      "not json",
      7,
      [BOB_ID],
      JSON.stringify([BOB_ID]),
    ]) {
      expect(
        readPostmortemDocumentRow({
          projectId: PROJECT_ID,
          incidentId: INCIDENT_ID,
          mentionedByUserIds: value,
        }).mentionedByUserIds,
      ).toBeNull();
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

  // The edits kept since the state was last written are in its log (#12174).
  test("with edits waiting in its log: the document is its state with them, and nothing is written", async () => {
    table.row = rowWith({ isWriteBackPending: true });
    logEdits(
      editOf("We were paged at 09:14 UTC."),
      editOf("The replica kept serving reads."),
    );

    const opened: OpenedPostmortemDocument | null =
      await IncidentPostmortemDocumentService.openDocument({
        incidentId: new ObjectID(INCIDENT_ID),
      });

    const markdown: string = markdownOf(opened!.state);
    expect(markdown).toContain("We were paged at 09:14 UTC.");
    expect(markdown).toContain("The replica kept serving reads.");
    expect(opened!.mergedUpdate).toBeNull();

    // Read with the row locked, so the log is all of it; nothing written.
    expect(table.asked()).toEqual([
      'INSERT INTO "IncidentPostmortemDocument" ("projectId",',
      'SELECT "projectId", "incidentId", "state",',
      'SELECT "_id", "yjsUpdate" FROM',
    ]);
    expect(table.edits).toHaveLength(2);
  });

  test("after a note was written elsewhere, with edits in its log: the note is merged into them, and the log folded into the state", async () => {
    const changed: string = `${NOTE}\n\n## Timeline\n\n09:12 UTC: the disk filled up.`;
    table.row = rowWith({ isWriteBackPending: true });
    logEdits(editOf("We were paged at 09:14 UTC."));
    incident = incidentWith(changed);

    const opened: OpenedPostmortemDocument | null =
      await IncidentPostmortemDocumentService.openDocument({
        incidentId: new ObjectID(INCIDENT_ID),
      });

    const markdown: string = markdownOf(opened!.state);
    expect(markdown).toContain("We were paged at 09:14 UTC.");
    expect(markdown).toContain("09:12 UTC: the disk filled up.");

    const [update] = table.updates();
    expect(update!.sql).toContain('"pendingEditCount" = 0');
    expect(update!.sql).toContain('"pendingEditBytes" = 0');
    expect(markdownOf(update!.params[1] as string)).toBe(markdown);

    // The edits now in the state are out of the log.
    expect(table.asked().slice(-1)).toEqual([
      'DELETE FROM "IncidentPostmortemDocumentEdit" WHERE',
    ]);
    expect(table.edits).toEqual([]);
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

  test("that would make the document too large is refused, with a message the person can act on, the row locked to fold its log first", async () => {
    const huge: Y.Doc = new Y.Doc();
    huge.getText("log").insert(0, "x".repeat(MAX_POSTMORTEM_DOCUMENT_BYTES));
    table.row = rowWith({ state: encodeYDocState(huge) });

    await expect(keep(editOf("One line more."))).rejects.toThrow(
      new PostmortemDocumentRefusedException(
        PostmortemDocumentRefusal.TooLarge,
        "This postmortem is too large to keep editing. Remove some of it, or move long logs to attachments.",
      ),
    );
    await expect(apply(editOf("One line more."))).resolves.toBe(
      PostmortemDocumentRefusal.TooLarge,
    );

    // Not added; nothing in the log to fold, so nothing written.
    expect(table.asked().slice(0, 3)).toEqual([
      'WITH "kept" AS (',
      'SELECT "projectId", "incidentId", "state",',
      'SELECT "_id", "yjsUpdate" FROM',
    ]);
    expect(table.updates()).toEqual([]);
    expect(table.edits).toEqual([]);
  });

  /*
   * Edits in the log take more room than they do merged - typed, then
   * deleted again - so near the limit the log is folded, and the edit kept
   * when the document then has room for it (#12174).
   */
  test("that would make the document too large with its log: kept once the log is folded into the state", async () => {
    table.row = rowWith({ isWriteBackPending: true });
    const typed: Uint8Array = editOf("We were paged at 09:14 UTC.");
    logEdits(typed);
    // As if the log held far more than what it merges into.
    table.row["pendingEditBytes"] = MAX_POSTMORTEM_DOCUMENT_BYTES;

    const edit: Uint8Array = editOf("The replica kept serving reads.");
    await expect(keep(edit)).resolves.toEqual({
      isChanged: true,
      isFoldDue: false,
    });

    expect(table.asked()).toEqual([
      'WITH "kept" AS (',
      'SELECT "projectId", "incidentId", "state",',
      'SELECT "_id", "yjsUpdate" FROM',
      'UPDATE "IncidentPostmortemDocument" SET "state"',
      'DELETE FROM "IncidentPostmortemDocumentEdit" WHERE',
      'WITH "kept" AS (',
    ]);
    expect(table.transactions).toBe(1);

    // The log folded into the state, the counts back to none ...
    const [fold] = table.updates();
    expect(fold!.sql).toContain('"pendingEditCount" = 0');
    expect(fold!.sql).toContain('"pendingEditBytes" = 0');
    expect(markdownOf(fold!.params[1] as string)).toBe(
      `${NOTE}\n\nWe were paged at 09:14 UTC.`,
    );

    // ... and the edit the only one in it now.
    expect(table.edits).toHaveLength(1);
    expect(Array.from(table.edits[0]!.yjsUpdate)).toEqual(Array.from(edit));
    expect(table.row["pendingEditCount"]).toBe(1);
    expect(table.row["pendingEditBytes"]).toBe(edit.byteLength);
  });

  test("too large even once its log is folded: refused, the fold kept, so the next refusal folds nothing", async () => {
    const huge: Y.Doc = new Y.Doc();
    huge.getText("log").insert(0, "x".repeat(MAX_POSTMORTEM_DOCUMENT_BYTES));
    table.row = rowWith({
      state: encodeYDocState(huge),
      isWriteBackPending: true,
    });
    logEdits(editOf("We were paged at 09:14 UTC."));

    await expect(apply(editOf("One line more."))).resolves.toBe(
      PostmortemDocumentRefusal.TooLarge,
    );

    // Folded, and kept folded: the refusal did not undo the transaction.
    expect(table.updates()).toHaveLength(1);
    expect(table.edits).toEqual([]);
    expect(table.row["pendingEditCount"]).toBe(0);
    expect(table.row["pendingEditBytes"]).toBe(0);

    // The next: nothing to fold, nothing written.
    table.statements = [];
    await expect(apply(editOf("One line more."))).resolves.toBe(
      PostmortemDocumentRefusal.TooLarge,
    );
    expect(table.asked()).toEqual([
      'WITH "kept" AS (',
      'SELECT "projectId", "incidentId", "state",',
      'SELECT "_id", "yjsUpdate" FROM',
    ]);
  });

  /*
   * What an edit costs is what it holds (#12174): one statement adds it to
   * the log and marks the row; the document's state is neither read nor
   * written - only its length is asked, for the limit.
   */
  test("is added to the document's log in one statement, as the person who made it, the document neither read nor written", async () => {
    table.row = rowWith();
    const edit: Uint8Array = editOf("We were paged at 09:14 UTC.");

    await expect(keep(edit, ALICE_ID.toUpperCase())).resolves.toEqual({
      isChanged: true,
      isFoldDue: false,
    });

    expect(table.statements).toHaveLength(1);
    expect(table.transactions).toBe(0);

    const [statement] = table.statements;
    expect(statement!.sql).toMatch(
      /^WITH "kept" AS \(\s+UPDATE "IncidentPostmortemDocument" SET/,
    );
    expect(statement!.sql).toContain('"isWriteBackPending" = true');
    expect(statement!.sql).toContain(
      'INSERT INTO "IncidentPostmortemDocumentEdit" ("projectId", "incidentId", "yjsUpdate", "version")',
    );
    expect(statement!.sql.match(/"state"/g)).toEqual(['"state"']);
    expect(statement!.sql).toContain('octet_length("state")');

    expect(statement!.params).toEqual([
      INCIDENT_ID,
      ALICE_ID.toUpperCase(),
      // Among the session's editors, in lower case: one person is one id.
      JSON.stringify([ALICE_ID]),
      edit.byteLength,
      MAX_POSTMORTEM_DOCUMENT_BYTES,
      Buffer.from(edit),
      // It mentions nobody.
      null,
    ]);

    // In the log as it was made; the row counts it.
    expect(table.edits).toHaveLength(1);
    expect(Array.from(table.edits[0]!.yjsUpdate)).toEqual(Array.from(edit));
    expect(table.row["pendingEditCount"]).toBe(1);
    expect(table.row["pendingEditBytes"]).toBe(edit.byteLength);
    expect(table.row["isWriteBackPending"]).toBe(true);
    expect(table.row["editingUserIds"]).toEqual([ALICE_ID]);
  });

  test("the edits already kept stay: one made on a page that had not heard of them is kept beside them", async () => {
    table.row = rowWith({
      state: stateWithEdit("We were paged at 09:14 UTC."),
    });

    // Made on a page that had not heard of the first edit yet.
    await keep(editOf("The replica kept serving reads."), BOB_ID);
    await keep(editOf("Writes failed for 9 minutes."), ALICE_ID);

    const markdown: string = markdownOf(
      (await IncidentPostmortemDocumentService.readDocumentState({
        incidentId: new ObjectID(INCIDENT_ID),
      }))!,
    );
    expect(markdown).toContain("We were paged at 09:14 UTC.");
    expect(markdown).toContain("The replica kept serving reads.");
    expect(markdown).toContain("Writes failed for 9 minutes.");
    expect(table.row["editingUserIds"]).toEqual([BOB_ID, ALICE_ID]);
  });

  test("by nobody in particular names no editor", async () => {
    table.row = rowWith();

    await apply(editOf("Written by OneUptime."), null);

    const [statement] = table.statements;
    expect(statement!.params[1]).toBeNull();
    expect(statement!.params[2]).toBeNull();
  });

  /*
   * Who mentioned whom is kept edit by edit (#13703): the message that
   * tells a person they were mentioned names whoever's edit mentioned
   * them, not whoever edited last.
   */
  describe("that mentions people", () => {
    const CAROL_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-000000000003";
    const DAVE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-000000000004";

    const inSession: () => Record<string, unknown> = (): Record<
      string,
      unknown
    > => {
      return rowWith({
        editingStartedAt: new Date("2026-12-02T10:00:00.000Z"),
        editingStartedMarkdown: NOTE,
      });
    };

    test("keeps each person it mentions as mentioned by its editor, in the same statement, in lower case", async () => {
      table.row = inSession();
      const edit: Uint8Array = mentionEditOf([CAROL_ID.toUpperCase(), DAVE_ID]);

      await keep(edit, BOB_ID.toUpperCase());

      expect(table.statements).toHaveLength(1);
      expect(table.statements[0]!.params[6]).toBe(
        JSON.stringify({ [CAROL_ID]: BOB_ID, [DAVE_ID]: BOB_ID }),
      );
      expect(table.row["mentionedByUserIds"]).toEqual({
        [CAROL_ID]: BOB_ID,
        [DAVE_ID]: BOB_ID,
      });
    });

    test("whoever edits after them never becomes who mentioned them", async () => {
      table.row = inSession();

      // Bob mentions Carol; Alice edits last, mentioning no one.
      await keep(mentionEditOf([CAROL_ID]), BOB_ID);
      await keep(editOf("Reviewed."), ALICE_ID);

      expect(table.statements[1]!.params[6]).toBeNull();
      expect(table.row["lastEditedByUserId"]).toBe(ALICE_ID);
      expect(table.row["mentionedByUserIds"]).toEqual({ [CAROL_ID]: BOB_ID });
    });

    test("the first edit to mention someone names them, so a later mention of them by someone else does not take it over", async () => {
      table.row = inSession();

      await keep(mentionEditOf([CAROL_ID]), BOB_ID);
      await keep(mentionEditOf([CAROL_ID, DAVE_ID]), ALICE_ID);

      expect(table.row["mentionedByUserIds"]).toEqual({
        [CAROL_ID]: BOB_ID,
        [DAVE_ID]: ALICE_ID,
      });
    });

    test("the statement keeps the first mentioner, and starts a session's list afresh with its first edit", async () => {
      table.row = inSession();

      await keep(mentionEditOf([CAROL_ID]), BOB_ID);

      const sql: string = table.statements[0]!.sql;
      expect(sql).toContain('WHEN "editingStartedAt" IS NULL THEN $7::jsonb');
      expect(sql).toContain('WHEN $7::jsonb IS NULL THEN "mentionedByUserIds"');
      // jsonb's || keeps the right-hand side's value of a key both hold.
      expect(sql).toContain(
        `ELSE $7::jsonb || COALESCE("mentionedByUserIds", '{}'::jsonb)`,
      );
    });

    test("the first edit of a session starts who mentioned whom afresh", async () => {
      // Left by a session that closed on an App server of the release before.
      table.row = rowWith({ mentionedByUserIds: { [CAROL_ID]: ALICE_ID } });

      await keep(mentionEditOf([DAVE_ID]), BOB_ID);
      expect(table.row["mentionedByUserIds"]).toEqual({ [DAVE_ID]: BOB_ID });

      table.row = rowWith({ mentionedByUserIds: { [CAROL_ID]: ALICE_ID } });

      await keep(editOf("No one mentioned."), BOB_ID);
      expect(table.row["mentionedByUserIds"]).toBeNull();
    });

    test("an edit by nobody in particular is no one's mention", async () => {
      table.row = inSession();

      await keep(mentionEditOf([CAROL_ID]), null);

      expect(table.statements[0]!.params[6]).toBeNull();
      expect(table.row["mentionedByUserIds"]).toBeNull();
    });

    test("an edit the document holds already is no one's mention", async () => {
      const edit: Uint8Array = mentionEditOf([CAROL_ID]);
      const document: Y.Doc = createYDocFromState(BASE_STATE);
      Y.applyUpdate(document, edit);
      const held: string = encodeYDocState(document);
      table.row = rowWith({ state: held });

      await expect(keep(edit, BOB_ID, knownOf(held))).resolves.toEqual({
        isChanged: false,
        isFoldDue: false,
      });

      expect(table.statements).toEqual([]);
      expect(table.row["mentionedByUserIds"]).toBeNull();
    });

    test("an edit kept once its log is folded still names who it mentions", async () => {
      table.row = rowWith({ isWriteBackPending: true });
      logEdits(editOf("We were paged at 09:14 UTC."));
      // As if the log held far more than what it merges into.
      table.row["pendingEditBytes"] = MAX_POSTMORTEM_DOCUMENT_BYTES;

      await keep(mentionEditOf([CAROL_ID]), BOB_ID);

      const edits: Array<Statement> = table.statements.filter(
        (statement: Statement): boolean => {
          return statement.sql.trim().startsWith('WITH "kept"');
        },
      );
      expect(edits).toHaveLength(2);
      expect(edits[1]!.params[6]).toBe(JSON.stringify({ [CAROL_ID]: BOB_ID }));
      expect(table.row["mentionedByUserIds"]).toEqual({ [CAROL_ID]: BOB_ID });
    });

    test("what an edit merges in: each person it mentions, by its editor, in lower case; nothing without both", () => {
      expect(
        toMentionedByUserIdsJson({
          mentionedUserIds: [CAROL_ID.toUpperCase(), DAVE_ID],
          editorUserId: new ObjectID(BOB_ID.toUpperCase()),
        }),
      ).toBe(JSON.stringify({ [CAROL_ID]: BOB_ID, [DAVE_ID]: BOB_ID }));
      expect(
        toMentionedByUserIdsJson({
          mentionedUserIds: [],
          editorUserId: new ObjectID(BOB_ID),
        }),
      ).toBeNull();
      expect(
        toMentionedByUserIdsJson({
          mentionedUserIds: [CAROL_ID],
          editorUserId: null,
        }),
      ).toBeNull();
    });
  });

  test("that brings nothing at all is no edit, and the database is not asked", async () => {
    table.row = rowWith();

    await expect(keep(Y.encodeStateAsUpdate(new Y.Doc()))).resolves.toEqual({
      isChanged: false,
      isFoldDue: false,
    });
    expect(table.statements).toEqual([]);
  });

  test("that makes the log long asks for it to be folded: 1000 edits, or 2 MB of them", async () => {
    expect(POSTMORTEM_EDIT_LOG_FOLD_EDITS).toBe(1000);
    expect(POSTMORTEM_EDIT_LOG_FOLD_BYTES).toBe(2 * 1024 * 1024);

    const edit: Uint8Array = editOf("A line.");

    table.row = rowWith({
      pendingEditCount: POSTMORTEM_EDIT_LOG_FOLD_EDITS - 2,
    });
    await expect(keep(edit)).resolves.toEqual({
      isChanged: true,
      isFoldDue: false,
    });
    await expect(keep(edit)).resolves.toEqual({
      isChanged: true,
      isFoldDue: true,
    });

    table.row = rowWith({
      pendingEditBytes: POSTMORTEM_EDIT_LOG_FOLD_BYTES - edit.byteLength - 1,
    });
    await expect(keep(edit)).resolves.toEqual({
      isChanged: true,
      isFoldDue: false,
    });
    await expect(keep(edit)).resolves.toEqual({
      isChanged: true,
      isFoldDue: true,
    });
  });
});

/*
 * A page's first edit since it joined comes with what the server held then
 * (#12174): what a page sends back as it joins is no edit when the document
 * holds all of it - nobody named its editor, nothing to write back.
 */
describe("the first edit since a page joined", () => {
  // The document as the server held it: typed in, a line typed and deleted again.
  const held: () => string = (): string => {
    const document: Y.Doc = createYDocFromState(BASE_STATE);
    applyMarkdownToYDoc({
      document: document,
      markdown: `${NOTE}\n\nA typo.`,
      origin: "editor",
    });
    applyMarkdownToYDoc({
      document: document,
      markdown: `${NOTE}\n\nWe were paged at 09:14 UTC.`,
      origin: "editor",
    });
    return encodeYDocState(document);
  };

  test("sending back only what it was given - every deletion it knows - is no edit, and the database is not asked", async () => {
    const state: string = held();
    table.row = rowWith({ state: state });

    // A page that held the document before, joining again.
    const page: Y.Doc = createYDocFromState(state);
    const resend: Uint8Array = Y.encodeStateAsUpdate(
      page,
      Y.encodeStateVectorFromUpdate(base64ToBytes(state)),
    );

    await expect(keep(resend, ALICE_ID, knownOf(state))).resolves.toEqual({
      isChanged: false,
      isFoldDue: false,
    });
    expect(table.statements).toEqual([]);
  });

  test("sending back edits of others that reached it as it joined: the document as it is now is asked, and it is no edit", async () => {
    const state: string = held();
    table.row = rowWith({ state: state, isWriteBackPending: true });
    const known: PostmortemDocumentKnownState = knownOf(state);

    // Kept after the document was read for the page, and delivered to it.
    const others: Uint8Array = editOf("The replica kept serving reads.", state);
    logEdits(others);

    const page: Y.Doc = createYDocFromState(state);
    Y.applyUpdate(page, others);
    const resend: Uint8Array = Y.encodeStateAsUpdate(page, known.stateVector);

    // Not told from what the page was given ...
    expect(isKnownToDocument(resend, known)).toBe(false);

    // ... so the document is read, once, and holds all of it.
    await expect(keep(resend, ALICE_ID, known)).resolves.toEqual({
      isChanged: false,
      isFoldDue: false,
    });
    expect(table.asked()).toEqual(['SELECT "state", ARRAY(SELECT "yjsUpdate"']);
    expect(table.edits).toHaveLength(1);
    expect(table.row["editingUserIds"]).toBeNull();
  });

  test("bringing what the page made offline is kept, the document read once to tell", async () => {
    const state: string = held();
    table.row = rowWith({ state: state });
    const known: PostmortemDocumentKnownState = knownOf(state);

    const page: Y.Doc = createYDocFromState(state);
    Y.applyUpdate(page, editOf("Typed offline.", state));
    const resend: Uint8Array = Y.encodeStateAsUpdate(page, known.stateVector);

    await expect(keep(resend, ALICE_ID, known)).resolves.toEqual({
      isChanged: true,
      isFoldDue: false,
    });
    expect(table.asked()).toEqual([
      'SELECT "state", ARRAY(SELECT "yjsUpdate"',
      'WITH "kept" AS (',
    ]);
    expect(table.row["editingUserIds"]).toEqual([ALICE_ID]);
  });

  test("of a document gone since the page joined is refused as not joined", async () => {
    const state: string = held();

    await expect(
      refusalOf(
        IncidentPostmortemDocumentService.applyUpdate({
          incidentId: new ObjectID(INCIDENT_ID),
          update: editOf("Typed offline.", state),
          userId: new ObjectID(ALICE_ID),
          known: knownOf(state),
        }),
      ),
    ).resolves.toBe(PostmortemDocumentRefusal.NotJoined);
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

  // The edits kept since the state was last written wait in its log (#12174).
  test("the edits in its log are written back with its state, and the log folded into it", async () => {
    table.row = rowWith({
      isWriteBackPending: true,
      lastEditedByUserId: ALICE_ID,
    });
    logEdits(
      editOf("We were paged at 09:14 UTC."),
      editOf("The replica kept serving reads."),
    );

    await expect(writeBack()).resolves.toEqual({
      isNoteWritten: true,
      mergedUpdate: null,
    });

    const written: string = (
      incidentWrites[0]!["data"] as { postmortemNote: string }
    ).postmortemNote;
    expect(written).toContain("We were paged at 09:14 UTC.");
    expect(written).toContain("The replica kept serving reads.");

    // The state written is the document, the counts back to none, the log empty.
    const [update] = table.updates();
    expect(update!.sql).toContain('"pendingEditCount" = 0');
    expect(update!.sql).toContain('"pendingEditBytes" = 0');
    expect(markdownOf(update!.params[1] as string)).toBe(written);
    expect(update!.params[2]).toBe(written);
    expect(table.asked().slice(-1)).toEqual([
      'DELETE FROM "IncidentPostmortemDocumentEdit" WHERE',
    ]);
    expect(table.edits).toEqual([]);
  });

  /*
   * An App server of an earlier release, which knows no log, writes a
   * document back from its state alone, and marks it written: the edits in
   * the log are written back still.
   */
  test("edits in its log are written back even when the row says nothing is pending", async () => {
    table.row = rowWith({ isWriteBackPending: false });
    logEdits(editOf("We were paged at 09:14 UTC."));

    await expect(writeBack()).resolves.toEqual({
      isNoteWritten: true,
      mergedUpdate: null,
    });
    expect(incidentWrites[0]!["data"]).toEqual({
      postmortemNote: `${NOTE}\n\nWe were paged at 09:14 UTC.`,
    });
    expect(table.edits).toEqual([]);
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
      // Alice's edit mentioned Bob (#13703).
      mentionedByUserIds: { [BOB_ID]: ALICE_ID },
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

    // Edits in the log are not written back yet either (#12174).
    table.row = inSession({ pendingEditCount: 2, pendingEditBytes: 40 });
    await expect(close()).resolves.toBeNull();

    table.row = inSession({ pendingEditCount: 0, pendingEditBytes: 1 });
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
      // Who mentioned whom, as the session's edits said (#13703).
      mentionedByUserIds: { [BOB_ID]: ALICE_ID },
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
    // Who mentioned whom goes with the session (#13703).
    expect(update!.sql).toContain('"mentionedByUserIds" = NULL');
    expect(update!.params).toEqual([
      INCIDENT_ID,
      JSON.stringify([ALICE_ID, BOB_ID]),
    ]);
  });

  test("a session whose edits said nothing of who mentioned whom hands back no one", async () => {
    for (const mentionedByUserIds of [null, "not json", [BOB_ID]]) {
      table.row = inSession({ mentionedByUserIds: mentionedByUserIds });

      const closed: ClosedPostmortemEditingSession | null = await close([
        BOB_ID,
      ]);

      expect(closed!.mentionedByUserIds).toEqual({});
    }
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

  test("that is what the document was written as: nothing changes, and the document is not read", async () => {
    table.row = rowWith();
    logEdits(editOf("We were paged at 09:14 UTC."));

    await expect(merge(NOTE)).resolves.toBeNull();
    expect(table.updates()).toEqual([]);
    expect(table.asked()).toEqual([
      'SELECT "projectId", "incidentId", "state",',
    ]);
    expect(table.edits).toHaveLength(1);
  });

  // The edits kept since the state was last written are in its log (#12174).
  test("is merged into the edits in the log too, which are folded into the state with it", async () => {
    const changed: string = `${NOTE}\n\n## Timeline\n\n09:12 UTC: the disk filled up.`;
    const typed: Uint8Array = editOf("We were paged at 09:14 UTC.");
    table.row = rowWith({ isWriteBackPending: true });
    logEdits(typed);

    const update: Uint8Array | null = await merge(changed);

    const [write] = table.updates();
    expect(write!.sql).toContain('"pendingEditCount" = 0');
    expect(write!.sql).toContain('"pendingEditBytes" = 0');

    const kept: string = markdownOf(write!.params[1] as string);
    expect(kept).toContain("We were paged at 09:14 UTC.");
    expect(kept).toContain("## Timeline");
    expect(table.edits).toEqual([]);

    // A page that held the document with the edit hears the merge, and reads the same.
    const page: Y.Doc = createYDocFromState(BASE_STATE);
    Y.applyUpdate(page, typed);
    Y.applyUpdate(page, update!);
    expect(yDocToMarkdown(page)).toBe(kept);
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

describe("folding the edit log into the document", () => {
  const compact: () => Promise<boolean> = async (): Promise<boolean> => {
    return await IncidentPostmortemDocumentService.compact({
      incidentId: new ObjectID(INCIDENT_ID),
    });
  };

  test("of a document nobody opened: nothing to fold", async () => {
    await expect(compact()).resolves.toBe(false);
    expect(table.asked()).toEqual([
      'SELECT "projectId", "incidentId", "state",',
    ]);
  });

  test("with nothing in its log: nothing is written", async () => {
    table.row = rowWith({ isWriteBackPending: true });

    await expect(compact()).resolves.toBe(false);
    expect(table.updates()).toEqual([]);
    expect(table.transactions).toBe(1);
  });

  test("its edits are merged into the state, stored compacted, and out of the log; the incident is not written", async () => {
    table.row = rowWith({ isWriteBackPending: true });
    logEdits(
      editOf("We were paged at 09:14 UTC."),
      editOf("The replica kept serving reads."),
    );

    await expect(compact()).resolves.toBe(true);

    const [update] = table.updates();
    expect(update!.sql).toContain('"pendingEditCount" = 0');
    expect(update!.sql).toContain('"pendingEditBytes" = 0');
    // Still to write back: folding is not writing back.
    expect(update!.sql).not.toContain("isWriteBackPending");

    const markdown: string = markdownOf(update!.params[1] as string);
    expect(markdown).toContain("We were paged at 09:14 UTC.");
    expect(markdown).toContain("The replica kept serving reads.");

    expect(table.edits).toEqual([]);
    expect(incidentWrites).toEqual([]);
  });

  test("counts left with no edits are put right", async () => {
    table.row = rowWith({ pendingEditCount: 3, pendingEditBytes: 90 });

    await expect(compact()).resolves.toBe(true);
    expect(table.row["pendingEditCount"]).toBe(0);
    expect(table.row["pendingEditBytes"]).toBe(0);
    expect(markdownOf(table.row["state"] as string)).toBe(NOTE);
  });
});

describe("the document as it is now", () => {
  const read: () => Promise<string | null> = async (): Promise<
    string | null
  > => {
    return await IncidentPostmortemDocumentService.readDocumentState({
      incidentId: new ObjectID(INCIDENT_ID),
    });
  };

  test("of a document nobody opened: none", async () => {
    await expect(read()).resolves.toBeNull();
  });

  test("is its state, when nothing waits in its log", async () => {
    const state: string = stateWithEdit("We were paged at 09:14 UTC.");
    table.row = rowWith({ state: state });

    await expect(read()).resolves.toBe(state);
  });

  test("is its state with the edits in its log, read in one statement, and nothing written", async () => {
    table.row = rowWith();
    logEdits(
      editOf("We were paged at 09:14 UTC."),
      editOf("The replica kept serving reads."),
    );

    const markdown: string = markdownOf((await read())!);
    expect(markdown).toContain("We were paged at 09:14 UTC.");
    expect(markdown).toContain("The replica kept serving reads.");

    expect(table.statements).toHaveLength(1);
    expect(table.statements[0]!.params).toEqual([INCIDENT_ID]);
    expect(table.transactions).toBe(0);
    expect(table.edits).toHaveLength(2);
  });
});

describe("the edits in a log, merged into a state", () => {
  test("none: the state as it is", () => {
    expect(mergeEditLog(BASE_STATE, [])).toBe(BASE_STATE);
    expect(mergeEditLog("", [])).toBe("");
  });

  test("in any order, and an edit merged twice merged once", () => {
    const first: Uint8Array = editOf("We were paged at 09:14 UTC.");
    const second: Uint8Array = editOf(
      "The replica kept serving reads.",
      stateWithEdit("We were paged at 09:14 UTC."),
    );

    const inOrder: string = mergeEditLog(BASE_STATE, [first, second]);

    expect(markdownOf(mergeEditLog(BASE_STATE, [second, first]))).toBe(
      markdownOf(inOrder),
    );
    expect(markdownOf(mergeEditLog(BASE_STATE, [first, second, first]))).toBe(
      markdownOf(inOrder),
    );
    expect(markdownOf(inOrder)).toContain("We were paged at 09:14 UTC.");
  });

  test("into no state: the edits alone", () => {
    const document: Y.Doc = new Y.Doc();
    const edits: Array<Uint8Array> = [];
    document.on("update", (update: Uint8Array): void => {
      edits.push(update);
    });
    applyMarkdownToYDoc({
      document: document,
      markdown: NOTE,
      origin: "editor",
    });

    expect(markdownOf(mergeEditLog("", edits))).toBe(NOTE);
  });
});

describe("what the server held, and an edit it holds already", () => {
  // A document of one writer, typed in, and some of it deleted.
  const written: () => { document: Y.Doc; state: Uint8Array } = (): {
    document: Y.Doc;
    state: Uint8Array;
  } => {
    const document: Y.Doc = new Y.Doc();
    document.clientID = 101;
    document.getText("t").insert(0, "0123456789");
    document.getText("t").delete(2, 3);
    document.getText("t").delete(3, 1);

    return { document: document, state: Y.encodeStateAsUpdate(document) };
  };

  test("the state's clocks, and each writer's deleted ranges, merged and in order", () => {
    const { state } = written();
    const known: PostmortemDocumentKnownState = readKnownDocumentState(state);

    expect(Array.from(known.stateVector)).toEqual(
      Array.from(Y.encodeStateVectorFromUpdate(state)),
    );
    // "01" kept, "234" deleted, "5" kept, "6" deleted: clocks 2 to 5, 6 to 7.
    expect(known.deleted).toEqual(
      new Map<number, Array<number>>([[101, [2, 5, 6, 7]]]),
    );
  });

  test("an update with nothing past the clocks, and only what was deleted, is held", () => {
    const { document, state } = written();
    const known: PostmortemDocumentKnownState = readKnownDocumentState(state);

    expect(
      isKnownToDocument(
        Y.encodeStateAsUpdate(document, known.stateVector),
        known,
      ),
    ).toBe(true);
    expect(isKnownToDocument(state, known)).toBe(true);
  });

  test("anything typed past the clocks is not", () => {
    const { document, state } = written();
    const known: PostmortemDocumentKnownState = readKnownDocumentState(state);

    document.getText("t").insert(0, "x");

    expect(
      isKnownToDocument(
        Y.encodeStateAsUpdate(document, known.stateVector),
        known,
      ),
    ).toBe(false);
  });

  test("nor a deletion of something kept, even one next to what was deleted", () => {
    const { document, state } = written();
    const known: PostmortemDocumentKnownState = readKnownDocumentState(state);

    // "5", between the two deleted ranges: they then read as one.
    document.getText("t").delete(2, 1);

    expect(
      isKnownToDocument(
        Y.encodeStateAsUpdate(document, known.stateVector),
        known,
      ),
    ).toBe(false);
  });

  test("nor anything of a writer the server never heard of", () => {
    const { state } = written();
    const known: PostmortemDocumentKnownState = readKnownDocumentState(state);
    const stranger: Y.Doc = new Y.Doc();
    stranger.clientID = 202;
    stranger.getText("t").insert(0, "ab");
    stranger.getText("t").delete(0, 1);

    expect(
      isKnownToDocument(
        Y.encodeStateAsUpdate(stranger, Y.encodeStateVector(stranger)),
        known,
      ),
    ).toBe(false);
  });

  /*
   * Whatever the server held - some of the writers' edits, in any order,
   * some waiting for others that never came - an update it calls held
   * changes nothing merged in. And what a page that holds the document
   * sends back as it joins is called held.
   */
  test("is never an edit: what it calls held, merged into the state, changes nothing", () => {
    const random: SeededRandom = seededRandom(12174);
    let calledHeld: number = 0;
    let calledNotHeld: number = 0;
    let wholeStates: number = 0;

    for (let round: number = 0; round < 60; round++) {
      const writers: Array<Y.Doc> = [0, 1, 2].map((index: number): Y.Doc => {
        const writer: Y.Doc = new Y.Doc();
        writer.clientID = round * 10 + index + 1;
        return writer;
      });
      const updates: Array<Uint8Array> = [];

      for (const writer of writers) {
        writer.on("update", (update: Uint8Array): void => {
          updates.push(update);
        });
      }

      for (let step: number = 0; step < 24; step++) {
        const writer: Y.Doc = writers[random(writers.length)]!;
        const text: Y.Text = writer.getText("t");

        if (text.length > 0 && random(3) === 0) {
          const at: number = random(text.length);
          text.delete(at, 1 + random(Math.min(4, text.length - at)));
        } else {
          text.insert(
            random(text.length + 1),
            "abcdefgh".slice(0, 1 + random(8)),
          );
        }

        // Now and then two writers hear one another.
        if (random(4) === 0) {
          const other: Y.Doc = writers[random(writers.length)]!;
          Y.applyUpdate(other, Y.encodeStateAsUpdate(writer));
          Y.applyUpdate(writer, Y.encodeStateAsUpdate(other));
        }
      }

      const held: Array<Uint8Array> = updates.filter((): boolean => {
        return random(3) !== 0;
      });

      if (held.length === 0) {
        continue;
      }

      const state: Uint8Array = Y.mergeUpdates(held);
      const known: PostmortemDocumentKnownState = readKnownDocumentState(state);

      /*
       * A page that holds the document, joining, sends back its deletions:
       * held - unless the server waits for edits that never came, which the
       * page sends back too, and which are not called held.
       */
      const page: Y.Doc = new Y.Doc();
      Y.applyUpdate(page, state);
      const resend: Uint8Array = Y.encodeStateAsUpdate(page, known.stateVector);

      if (!addsContent(state, state)) {
        wholeStates++;
        expect(isKnownToDocument(resend, known)).toBe(true);
      }

      for (const candidate of [
        ...updates,
        resend,
        ...writers.map((writer: Y.Doc): Uint8Array => {
          return Y.encodeStateAsUpdate(writer, known.stateVector);
        }),
        ...writers.map((writer: Y.Doc): Uint8Array => {
          return Y.encodeStateAsUpdate(writer);
        }),
      ]) {
        if (isKnownToDocument(candidate, known)) {
          calledHeld++;
          expect(
            isSameDocumentState(state, Y.mergeUpdates([state, candidate])),
          ).toBe(true);
        } else {
          calledNotHeld++;
        }
      }
    }

    // Both answers were given, many times, of states whole and not.
    expect(calledHeld).toBeGreaterThan(100);
    expect(calledNotHeld).toBeGreaterThan(100);
    expect(wholeStates).toBeGreaterThan(5);
    expect(wholeStates).toBeLessThan(60);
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
