import Entities from "../../../Models/DatabaseModels/Index";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentPostmortemComment from "../../../Models/DatabaseModels/IncidentPostmortemComment";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import IncidentPostmortemCommentService from "../../../Server/Services/IncidentPostmortemCommentService";
import IncidentPostmortemDocumentService, {
  ClosedPostmortemEditingSession,
  KeptPostmortemEdit,
  OpenedPostmortemDocument,
  PostmortemWriteBack,
  readKnownDocumentState,
} from "../../../Server/Services/IncidentPostmortemDocumentService";
import IncidentPostmortemVersionService from "../../../Server/Services/IncidentPostmortemVersionService";
import IncidentService from "../../../Server/Services/IncidentService";
import PostmortemMentionNotifications from "../../../Server/Utils/Incident/PostmortemMentionNotifications";
import logger from "../../../Server/Utils/Logger";
import PostmortemCollaboration from "../../../Server/Utils/Realtime/PostmortemCollaboration";
import {
  PostmortemDocumentKnownState,
  PostmortemDocumentRefusedException,
} from "../../../Server/Utils/Realtime/PostmortemDocumentRealtime";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import WriteSource from "../../../Types/BaseDatabase/WriteSource";
import ObjectID from "../../../Types/ObjectID";
import {
  MAX_POSTMORTEM_DOCUMENT_BYTES,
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
  createYDocFromState,
  encodeYDocState,
  getDocumentFragment,
  getMentionedIds,
  yDocToDocument,
  yDocToMarkdown,
} from "../../../Utils/CollaborativeDocument/DocumentYjs";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { IntervalHistogram, monitorEventLoopDelay } from "perf_hooks";
import { DataSource, QueryRunner } from "typeorm";
import * as Y from "yjs";

/*
 * A POSTMORTEM WRITTEN TOGETHER, ON A REAL POSTGRES (#12071, #12073).
 *
 * The guarantees of the collaborative postmortem are those of its SQL, so
 * here the real services run it against a database every registered
 * migration has been applied to, the races on several connections at once:
 *
 *   - the first opens of one postmortem make one row, and every page gets
 *     the same document;
 *   - edits arriving at once, as at several App servers, are all kept
 *     (each added to the document's edit log), and the session's editors
 *     are each named once, in the order they first edited;
 *   - an edit is one statement that neither reads nor writes the stored
 *     document: its WAL and its CPU are what it holds, on a 1 MB document
 *     as on a short one, and the 16 MB limit holds (#12174);
 *   - the log is folded into the document whenever the state is written,
 *     racing edits losing none, and every reader reads the log with it;
 *   - a write-back racing an edit never marks that edit written when it
 *     is not;
 *   - the Workers' sweep finds exactly the documents a stopped App server
 *     left: edits settled but not written back, or a session idle but not
 *     closed - the oldest first;
 *   - a comment's mentions are claimed by one run alone, once, each comment
 *     coming back with the people it had told before, and a comment
 *     another run holds is skipped, not waited for.
 *
 * The incident itself is read and written by raw SQL here
 * (IncidentService's reads and writes stand in): what is under test is the
 * postmortem's own tables.
 *
 * Opt in with RUN_POSTGRES_COLLABORATIVE_POSTMORTEM_TESTS=true against a
 * database the registered migrations have been applied to, e.g.
 *
 *   RUN_POSTGRES_COLLABORATIVE_POSTMORTEM_TESTS=true \
 *   COLLABORATIVE_POSTMORTEM_TEST_DATABASE_HOST=127.0.0.1 \
 *   COLLABORATIVE_POSTMORTEM_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/CollaborativePostmortemsPostgres.test.ts
 *
 * Its rows belong to a project of its own, deleted (and everything of it
 * with it) when it is done.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_COLLABORATIVE_POSTMORTEM_TESTS"] === "true"
    ? describe
    : describe.skip;

const id: () => string = (): string => {
  return ObjectID.generate().toString();
};

const NOTE: string = [
  "## Summary",
  "",
  "The primary Postgres node ran out of disk space.",
].join("\n");

// A page with the postmortem open: its own copy of the document.
interface Page {
  document: Y.Doc;
}

const openPage: (state: Uint8Array) => Page = (state: Uint8Array): Page => {
  const document: Y.Doc = new Y.Doc();
  Y.applyUpdate(document, state);
  return { document: document };
};

// What typing a paragraph at the end of the page's document sends.
const typeParagraph: (page: Page, paragraph: string) => Uint8Array = (
  page: Page,
  paragraph: string,
): Uint8Array => {
  const updates: Array<Uint8Array> = [];
  const listener: (update: Uint8Array) => void = (update: Uint8Array): void => {
    updates.push(update);
  };

  page.document.on("update", listener);
  applyMarkdownToYDoc({
    document: page.document,
    markdown: `${yDocToMarkdown(page.document)}\n\n${paragraph}`,
    origin: "editor",
  });
  page.document.off("update", listener);

  return Y.mergeUpdates(updates);
};

/*
 * What mentioning people at the end of the page's document sends, as the
 * editor writes a mention: a paragraph more, a "mention" in it for each.
 */
const mentionPeople: (
  page: Page,
  people: Array<{ id: string; label: string }>,
) => Uint8Array = (
  page: Page,
  people: Array<{ id: string; label: string }>,
): Uint8Array => {
  const updates: Array<Uint8Array> = [];
  const listener: (update: Uint8Array) => void = (update: Uint8Array): void => {
    updates.push(update);
  };

  page.document.on("update", listener);
  applyDocumentToYFragment({
    fragment: getDocumentFragment(page.document),
    document: createDocument([
      ...(yDocToDocument(page.document).content || []),
      {
        type: DocumentNodeType.Paragraph,
        content: people.map(
          (person: { id: string; label: string }): DocumentNode => {
            return {
              type: DocumentNodeType.Mention,
              attrs: { id: person.id, label: person.label },
            };
          },
        ),
      },
    ]),
    origin: "editor",
  });
  page.document.off("update", listener);

  return Y.mergeUpdates(updates);
};

describePostgres("a postmortem written together, against Postgres", () => {
  let database: DataSource;

  const projectId: string = id();
  const stateId: string = id();
  const severityId: string = id();
  const ALICE: string = id();
  const BOB: string = id();
  const CAROL: string = id();
  const PEOPLE: Array<string> = [ALICE, BOB, CAROL];

  // The incident's note writes the editor made, as IncidentService was asked.
  let incidentWrites: Array<{
    incidentId: string;
    note: string;
    props: DatabaseCommonInteractionProps;
  }> = [];

  // Connections of an App server of its own.
  const connect: () => Promise<DataSource> = async (): Promise<DataSource> => {
    const connected: DataSource = new DataSource({
      type: "postgres",
      host:
        process.env["COLLABORATIVE_POSTMORTEM_TEST_DATABASE_HOST"] ||
        "localhost",
      port: Number(
        process.env["COLLABORATIVE_POSTMORTEM_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["COLLABORATIVE_POSTMORTEM_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      synchronize: false,
      // Several connections: the races below run side by side.
      extra: { max: 12 },
    });
    await connected.initialize();
    return connected;
  };

  beforeAll(async () => {
    database = await connect();

    for (const userId of PEOPLE) {
      await database.query(
        `INSERT INTO "User" ("_id","email","slug","version") VALUES ($1,$2,$3,1)`,
        [userId, `postmortem-${userId}@example.com`, `s${userId}`],
      );
    }

    await database.query(
      `INSERT INTO "Project" ("_id","name","slug","version") VALUES ($1,'Collaborative postmortems',$2,1)`,
      [projectId, `s${projectId}`],
    );
    await database.query(
      `INSERT INTO "IncidentState" ("_id","projectId","name","color","order","slug","version") VALUES ($1,$2,'Open','#fff',1,$3,1)`,
      [stateId, projectId, `s${stateId}`],
    );
    await database.query(
      `INSERT INTO "IncidentSeverity" ("_id","projectId","name","slug","color","order","version") VALUES ($1,$2,'High',$3,'#fff',1,1)`,
      [severityId, projectId, `s${severityId}`],
    );
  }, 120_000);

  afterAll(async () => {
    jest.restoreAllMocks();

    if (database?.isInitialized) {
      await database.query(`DELETE FROM "Project" WHERE "_id" = $1`, [
        projectId,
      ]);
      await database.query(`DELETE FROM "User" WHERE "_id" = ANY($1)`, [
        PEOPLE,
      ]);
      await database.destroy();
    }
  }, 120_000);

  beforeEach(() => {
    incidentWrites = [];

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);

    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation((() => {
        return undefined;
      }) as never);
    }

    // The incident, as OneUptime reads it.
    jest
      .spyOn(IncidentService, "findOneById")
      .mockImplementation((async (data: { id: ObjectID }) => {
        const rows: Array<Record<string, unknown>> = await database.query(
          `SELECT "_id", "projectId", "postmortemNote" FROM "Incident" WHERE "_id" = $1`,
          [data.id.toString()],
        );

        if (!rows[0]) {
          return null;
        }

        const incident: Incident = new Incident();
        incident._id = String(rows[0]["_id"]);
        incident.projectId = new ObjectID(String(rows[0]["projectId"]));
        incident.postmortemNote = (rows[0]["postmortemNote"] as string) || "";
        return incident;
      }) as never);

    // The note written back, as IncidentService would write it.
    jest
      .spyOn(IncidentService, "updateOneById")
      .mockImplementation((async (data: {
        id: ObjectID;
        data: { postmortemNote: string };
        props: DatabaseCommonInteractionProps;
      }) => {
        incidentWrites.push({
          incidentId: data.id.toString(),
          note: data.data.postmortemNote,
          props: data.props,
        });
        await database.query(
          `UPDATE "Incident" SET "postmortemNote" = $2 WHERE "_id" = $1`,
          [data.id.toString(), data.data.postmortemNote],
        );
      }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  const createIncident: (note?: string) => Promise<ObjectID> = async (
    note: string = NOTE,
  ): Promise<ObjectID> => {
    const incidentId: string = id();

    await database.query(
      `INSERT INTO "Incident" ("_id","projectId","title","currentIncidentStateId","incidentSeverityId","isPrivate","slug","version","postmortemNote") VALUES ($1,$2,'The disk filled up',$3,$4,false,$5,1,$6)`,
      [incidentId, projectId, stateId, severityId, `s${incidentId}`, note],
    );

    return new ObjectID(incidentId);
  };

  const rowOf: (
    incidentId: ObjectID,
  ) => Promise<Record<string, unknown>> = async (
    incidentId: ObjectID,
  ): Promise<Record<string, unknown>> => {
    const rows: Array<Record<string, unknown>> = await database.query(
      `SELECT * FROM "IncidentPostmortemDocument" WHERE "incidentId" = $1`,
      [incidentId.toString()],
    );

    expect(rows).toHaveLength(1);
    return rows[0]!;
  };

  // What the row's state says: the document, once its edit log is folded in.
  const markdownOfRow: (row: Record<string, unknown>) => string = (
    row: Record<string, unknown>,
  ): string => {
    return yDocToMarkdown(createYDocFromState(String(row["state"])));
  };

  // What the document says now: its state with the edits in its log (#12174).
  const markdownNow: (incidentId: ObjectID) => Promise<string> = async (
    incidentId: ObjectID,
  ): Promise<string> => {
    const state: string | null =
      await IncidentPostmortemDocumentService.readDocumentState({
        incidentId: incidentId,
      });

    expect(state).not.toBeNull();
    return yDocToMarkdown(createYDocFromState(state!));
  };

  // The edits waiting in the document's log.
  const loggedEdits: (incidentId: ObjectID) => Promise<number> = async (
    incidentId: ObjectID,
  ): Promise<number> => {
    const rows: Array<{ count: string }> = await database.query(
      `SELECT count(*) AS "count" FROM "IncidentPostmortemDocumentEdit" WHERE "incidentId" = $1`,
      [incidentId.toString()],
    );

    return Number(rows[0]!.count);
  };

  const open: (
    incidentId: ObjectID,
  ) => Promise<OpenedPostmortemDocument> = async (
    incidentId: ObjectID,
  ): Promise<OpenedPostmortemDocument> => {
    const opened: OpenedPostmortemDocument | null =
      await IncidentPostmortemDocumentService.openDocument({
        incidentId: incidentId,
      });

    expect(opened).not.toBeNull();
    return opened!;
  };

  /*
   * An edit, as a page sends it. A page's first edit since it joined comes
   * with what the server held as it did (`known`).
   */
  const edit: (
    incidentId: ObjectID,
    update: Uint8Array,
    userId: string | null,
    known?: PostmortemDocumentKnownState,
  ) => Promise<KeptPostmortemEdit> = async (
    incidentId: ObjectID,
    update: Uint8Array,
    userId: string | null,
    known?: PostmortemDocumentKnownState,
  ): Promise<KeptPostmortemEdit> => {
    return await IncidentPostmortemDocumentService.applyUpdate({
      incidentId: incidentId,
      update: update,
      userId: userId ? new ObjectID(userId) : null,
      known: known,
    });
  };

  test("the tables are as the migration made them: one document per incident, the sweep's and the claim's indexes", async () => {
    const indexes: Array<{ indexdef: string }> = await database.query(
      `SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND tablename IN ('IncidentPostmortemDocument', 'IncidentPostmortemComment')`,
    );
    const definitions: Array<string> = indexes.map(
      (index: { indexdef: string }): string => {
        return index.indexdef.replace(/"/g, "");
      },
    );

    expect(
      definitions.some((definition: string): boolean => {
        return (
          definition.includes("UNIQUE INDEX") &&
          definition.includes("ON public.IncidentPostmortemDocument") &&
          definition.includes("(incidentId)")
        );
      }),
    ).toBe(true);
    expect(
      definitions.some((definition: string): boolean => {
        return (
          definition.includes("IncidentPostmortemDocument") &&
          definition.includes("(lastEditedAt)") &&
          definition.includes("isWriteBackPending = true") &&
          definition.includes("editingStartedAt IS NOT NULL")
        );
      }),
    ).toBe(true);
    expect(
      definitions.some((definition: string): boolean => {
        return (
          definition.includes("IncidentPostmortemComment") &&
          definition.includes("(createdAt)") &&
          definition.includes("isMentionNotificationPending = true")
        );
      }),
    ).toBe(true);
  });

  describe("the document", () => {
    test("opened by several pages at once for the first time: one row, the same document for every page", async () => {
      const incidentId: ObjectID = await createIncident();

      const opened: Array<OpenedPostmortemDocument> = await Promise.all(
        [1, 2, 3, 4, 5, 6].map((): Promise<OpenedPostmortemDocument> => {
          return open(incidentId);
        }),
      );

      const row: Record<string, unknown> = await rowOf(incidentId);

      for (const document of opened) {
        expect(Buffer.from(document.state).toString("base64")).toBe(
          row["state"],
        );
        expect(document.projectId.toString()).toBe(projectId);
        expect(document.mergedUpdate).toBeNull();
      }

      expect(markdownOfRow(row)).toBe(NOTE);
      expect(row["writtenMarkdown"]).toBe(NOTE);
      expect(row["isWriteBackPending"]).toBe(false);
      expect(row["mentionedUserIds"]).toEqual([]);
      expect(row["version"]).toBe(1);
    });

    test("edits arriving at once, as at several App servers, are all kept", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);

      const paragraphs: Array<string> = [];
      const updates: Array<Uint8Array> = [];

      for (let index: number = 0; index < 10; index++) {
        const paragraph: string = `Page ${index} wrote this at once.`;
        paragraphs.push(paragraph);
        updates.push(typeParagraph(openPage(opened.state), paragraph));
      }

      await Promise.all(
        updates.map(
          (update: Uint8Array, index: number): Promise<KeptPostmortemEdit> => {
            return edit(incidentId, update, PEOPLE[index % PEOPLE.length]!);
          },
        ),
      );

      const row: Record<string, unknown> = await rowOf(incidentId);
      const markdown: string = await markdownNow(incidentId);

      for (const paragraph of paragraphs) {
        expect(markdown).toContain(paragraph);
      }

      expect(markdown.startsWith(NOTE)).toBe(true);
      expect(row["version"]).toBe(1 + updates.length);
      expect(row["isWriteBackPending"]).toBe(true);
      // Each in the log, counted on the row (#12174).
      expect(await loggedEdits(incidentId)).toBe(updates.length);
      expect(row["pendingEditCount"]).toBe(updates.length);
      expect(row["pendingEditBytes"]).toBe(
        updates.reduce((bytes: number, update: Uint8Array): number => {
          return bytes + update.byteLength;
        }, 0),
      );
      // Each person once, however many of their edits raced.
      expect([...(row["editingUserIds"] as Array<string>)].sort()).toEqual(
        [...PEOPLE].sort(),
      );
    });

    test("a session's editors are named once each, in the order they first edited; the last editor is the last one named", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);
      const page: Page = openPage(opened.state);

      await edit(incidentId, typeParagraph(page, "Bob was here."), BOB);
      const afterFirst: Record<string, unknown> = await rowOf(incidentId);

      await edit(incidentId, typeParagraph(page, "Alice was here."), ALICE);
      await edit(incidentId, typeParagraph(page, "Bob again."), BOB);
      await edit(incidentId, typeParagraph(page, "Alice again."), ALICE);

      const row: Record<string, unknown> = await rowOf(incidentId);

      expect(row["editingUserIds"]).toEqual([BOB, ALICE]);
      expect(row["lastEditedByUserId"]).toBe(ALICE);
      // The session began once, from what was written when it did.
      expect(row["editingStartedAt"]).toEqual(afterFirst["editingStartedAt"]);
      expect(row["editingStartedMarkdown"]).toBe(NOTE);
      expect((row["lastEditedAt"] as Date).getTime()).toBeGreaterThanOrEqual(
        (afterFirst["lastEditedAt"] as Date).getTime(),
      );
      expect(await markdownNow(incidentId)).toBe(
        `${NOTE}\n\nBob was here.\n\nAlice was here.\n\nBob again.\n\nAlice again.`,
      );
    });

    test("an edit by nobody in particular changes the document, not who edited it", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);
      const page: Page = openPage(opened.state);

      await edit(incidentId, typeParagraph(page, "Carol was here."), CAROL);
      await edit(
        incidentId,
        typeParagraph(page, "Written by OneUptime."),
        null,
      );

      const row: Record<string, unknown> = await rowOf(incidentId);

      expect(row["editingUserIds"]).toEqual([CAROL]);
      expect(row["lastEditedByUserId"]).toBe(CAROL);
      expect(await markdownNow(incidentId)).toContain("Written by OneUptime.");
    });

    /*
     * BUG, with the page's DocumentSyncSession: a page joining sends
     * Y.encodeStateAsUpdate(its document, the server's state vector) as
     * what the server is missing, and that always carries the document's
     * whole delete set. On a document anyone ever deleted from, opening
     * the postmortem - typing nothing - is an edit here: the document is
     * marked to write back, and the person who only opened it is named its
     * last editor (the write-back, the feed item and the mention
     * notifications are theirs) and one of the session's editors. See
     * DocumentSyncSession.test.ts.
     */
    test("a page that opens the postmortem and types nothing is not named its last editor", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);
      const bob: Page = openPage(opened.state);

      // Bob writes a line, then takes a word out: the document has deletions.
      await edit(incidentId, typeParagraph(bob, "Bob was here, maybe."), BOB);
      const updates: Array<Uint8Array> = [];
      bob.document.on("update", (update: Uint8Array): void => {
        updates.push(update);
      });
      applyMarkdownToYDoc({
        document: bob.document,
        markdown: `${NOTE}\n\nBob was here.`,
        origin: "editor",
      });
      await edit(incidentId, Y.mergeUpdates(updates), BOB);
      await IncidentPostmortemDocumentService.writeBack({
        incidentId: incidentId,
      });

      /*
       * Alice opens it, as her page joins: what the server is missing - her
       * first edit since, with what the server held as she joined (#12174).
       */
      const reopened: OpenedPostmortemDocument = await open(incidentId);
      const alice: Y.Doc = new Y.Doc();
      Y.applyUpdate(alice, reopened.state);
      await expect(
        edit(
          incidentId,
          Y.encodeStateAsUpdate(
            alice,
            Y.encodeStateVectorFromUpdate(reopened.state),
          ),
          ALICE,
          readKnownDocumentState(reopened.state),
        ),
      ).resolves.toEqual({ isChanged: false, isFoldDue: false });

      const row: Record<string, unknown> = await rowOf(incidentId);
      // Alice changed nothing...
      expect(await markdownNow(incidentId)).toBe(`${NOTE}\n\nBob was here.`);
      // ... so she is not who edited it, and there is nothing to write back.
      expect(row["lastEditedByUserId"]).toBe(BOB);
      expect(row["editingUserIds"]).toEqual([BOB]);
      expect(row["isWriteBackPending"]).toBe(false);
      expect(await loggedEdits(incidentId)).toBe(0);
    });

    /*
     * Bob types as Alice opens the postmortem: his edit, kept after the
     * document was read for her, reaches her page before her join is
     * answered, and her page sends it back with her deletions (#12169).
     * The document is asked, and holds all of it: still no edit of hers.
     */
    test("a page that opens the postmortem while another types, and types nothing, is not named its editor", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);
      const bob: Page = openPage(opened.state);

      await edit(incidentId, typeParagraph(bob, "Bob was here, maybe."), BOB);
      const deletions: Array<Uint8Array> = [];
      const listener: (update: Uint8Array) => void = (
        update: Uint8Array,
      ): void => {
        deletions.push(update);
      };
      bob.document.on("update", listener);
      applyMarkdownToYDoc({
        document: bob.document,
        markdown: `${NOTE}\n\nBob was here.`,
        origin: "editor",
      });
      bob.document.off("update", listener);
      await edit(incidentId, Y.mergeUpdates(deletions), BOB);

      // Read for Alice; then Bob types on, and his page hands it to hers.
      const reopened: OpenedPostmortemDocument = await open(incidentId);
      const typedOn: Uint8Array = typeParagraph(bob, "Bob typed on.");
      await edit(incidentId, typedOn, BOB);

      const alice: Y.Doc = new Y.Doc();
      Y.applyUpdate(alice, typedOn);
      Y.applyUpdate(alice, reopened.state);

      await expect(
        edit(
          incidentId,
          Y.encodeStateAsUpdate(
            alice,
            Y.encodeStateVectorFromUpdate(reopened.state),
          ),
          ALICE,
          readKnownDocumentState(reopened.state),
        ),
      ).resolves.toEqual({ isChanged: false, isFoldDue: false });

      const row: Record<string, unknown> = await rowOf(incidentId);
      expect(await markdownNow(incidentId)).toBe(
        `${NOTE}\n\nBob was here.\n\nBob typed on.`,
      );
      expect(row["lastEditedByUserId"]).toBe(BOB);
      expect(row["editingUserIds"]).toEqual([BOB]);
      expect(await loggedEdits(incidentId)).toBe(3);
    });

    test("written back as the postmortem editor, named for the last editor, and marked written", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);
      const page: Page = openPage(opened.state);

      await edit(incidentId, typeParagraph(page, "We were paged."), ALICE);
      await edit(incidentId, typeParagraph(page, "Bob took over."), BOB);

      const result: PostmortemWriteBack =
        await IncidentPostmortemDocumentService.writeBack({
          incidentId: incidentId,
        });

      const markdown: string = `${NOTE}\n\nWe were paged.\n\nBob took over.`;
      expect(result).toEqual({ isNoteWritten: true, mergedUpdate: null });
      expect(incidentWrites).toHaveLength(1);
      expect(incidentWrites[0]!.note).toBe(markdown);
      expect(incidentWrites[0]!.props.writeSource).toBe(
        WriteSource.PostmortemEditor,
      );
      expect(incidentWrites[0]!.props.userId?.toString()).toBe(BOB);

      const row: Record<string, unknown> = await rowOf(incidentId);
      expect(row["isWriteBackPending"]).toBe(false);
      expect(row["writtenMarkdown"]).toBe(markdown);
      expect(markdownOfRow(row)).toBe(markdown);
      // The log folded into the state as it was written (#12174).
      expect(row["pendingEditCount"]).toBe(0);
      expect(row["pendingEditBytes"]).toBe(0);
      expect(await loggedEdits(incidentId)).toBe(0);

      // Nothing more to write: a second write-back writes nothing.
      await expect(
        IncidentPostmortemDocumentService.writeBack({ incidentId: incidentId }),
      ).resolves.toEqual({ isNoteWritten: false, mergedUpdate: null });
      expect(incidentWrites).toHaveLength(1);
    });

    test("a write-back racing an edit never marks that edit written when it is not", async () => {
      for (let round: number = 0; round < 5; round++) {
        const incidentId: ObjectID = await createIncident();
        const opened: OpenedPostmortemDocument = await open(incidentId);
        const page: Page = openPage(opened.state);

        await edit(incidentId, typeParagraph(page, "First."), ALICE);

        await Promise.all([
          IncidentPostmortemDocumentService.writeBack({
            incidentId: incidentId,
          }),
          edit(incidentId, typeParagraph(page, "Second, racing."), BOB),
        ]);

        const row: Record<string, unknown> = await rowOf(incidentId);
        const markdown: string = await markdownNow(incidentId);

        expect(markdown).toContain("Second, racing.");

        // Either the racing edit is still to write back, or it was written.
        if (row["isWriteBackPending"] === false) {
          expect(row["writtenMarkdown"]).toBe(markdown);
          expect(await loggedEdits(incidentId)).toBe(0);
        } else {
          expect(row["isWriteBackPending"]).toBe(true);
          expect(await loggedEdits(incidentId)).toBe(1);
        }
      }
    });

    test("a note written elsewhere is merged into the document, keeping what is not written back yet", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);
      const page: Page = openPage(opened.state);

      await edit(incidentId, typeParagraph(page, "Not written back yet."), BOB);

      const note: string = `${NOTE}\n\n## Timeline\n\n09:12 UTC: the disk filled up.`;
      await database.query(
        `UPDATE "Incident" SET "postmortemNote" = $2 WHERE "_id" = $1`,
        [incidentId.toString(), note],
      );

      const update: Uint8Array | null =
        await IncidentPostmortemDocumentService.mergeNoteWrittenElsewhere({
          incidentId: incidentId,
          note: note,
        });

      expect(update).not.toBeNull();

      const row: Record<string, unknown> = await rowOf(incidentId);
      const markdown: string = markdownOfRow(row);
      expect(markdown).toContain("Not written back yet.");
      expect(markdown).toContain("09:12 UTC: the disk filled up.");
      expect(row["writtenMarkdown"]).toBe(note);
      expect(row["isWriteBackPending"]).toBe(true);
      // The edit in the log was folded into the state with the note (#12174).
      expect(await loggedEdits(incidentId)).toBe(0);
      expect(await markdownNow(incidentId)).toBe(markdown);

      // The page hears what the merge changed, and holds the same document.
      Y.applyUpdate(page.document, update!);
      expect(yDocToMarkdown(page.document)).toBe(markdown);

      // The same note again changes nothing.
      await expect(
        IncidentPostmortemDocumentService.mergeNoteWrittenElsewhere({
          incidentId: incidentId,
          note: note,
        }),
      ).resolves.toBeNull();
    });

    test("an incident nobody opened to write together has no document to merge a note into", async () => {
      const incidentId: ObjectID = await createIncident();

      await expect(
        IncidentPostmortemDocumentService.mergeNoteWrittenElsewhere({
          incidentId: incidentId,
          note: "## Written by the API",
        }),
      ).resolves.toBeNull();

      const rows: Array<Record<string, unknown>> = await database.query(
        `SELECT 1 FROM "IncidentPostmortemDocument" WHERE "incidentId" = $1`,
        [incidentId.toString()],
      );
      expect(rows).toEqual([]);
    });

    test("an editing session, settled as the sweep does: written back, then closed once idle", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);
      const page: Page = openPage(opened.state);

      await edit(incidentId, typeParagraph(page, "Bob was here."), BOB);
      await edit(incidentId, typeParagraph(page, "Alice was here."), ALICE);

      const later: Date = new Date(Date.now() + 60_000);
      const isFound: () => Promise<boolean> = async (): Promise<boolean> => {
        const found: Array<ObjectID> =
          await IncidentPostmortemDocumentService.findDocumentsToSettle({
            writeBackBefore: later,
            idleBefore: later,
            limit: 1000,
          });

        return found.some((foundId: ObjectID): boolean => {
          return foundId.toString() === incidentId.toString();
        });
      };

      // Edits not written back: found, and not closed before written back.
      expect(await isFound()).toBe(true);
      await expect(
        IncidentPostmortemDocumentService.closeEditingSession({
          incidentId: incidentId,
          idleBefore: later,
          mentionedUserIds: (): Array<string> => {
            return [];
          },
        }),
      ).resolves.toBeNull();

      await IncidentPostmortemDocumentService.writeBack({
        incidentId: incidentId,
      });

      // Written back, the session still open: found again.
      expect(await isFound()).toBe(true);

      const closed: ClosedPostmortemEditingSession | null =
        await IncidentPostmortemDocumentService.closeEditingSession({
          incidentId: incidentId,
          idleBefore: later,
          mentionedUserIds: (state: Uint8Array): Array<string> => {
            return getMentionedIds(
              yDocToDocument(
                createYDocFromState(Buffer.from(state).toString("base64")),
              ),
            );
          },
        });

      expect(closed).not.toBeNull();
      expect(closed!.markdownBefore).toBe(NOTE);
      expect(closed!.markdown).toBe(
        `${NOTE}\n\nBob was here.\n\nAlice was here.`,
      );
      expect(
        closed!.editorUserIds.map((editor: ObjectID): string => {
          return editor.toString();
        }),
      ).toEqual([BOB, ALICE]);
      expect(closed!.lastEditedByUserId?.toString()).toBe(ALICE);

      const row: Record<string, unknown> = await rowOf(incidentId);
      expect(row["editingStartedAt"]).toBeNull();
      expect(row["editingStartedMarkdown"]).toBeNull();
      expect(row["editingUserIds"]).toBeNull();
      expect(row["mentionedUserIds"]).toEqual([]);

      // Settled: the sweep no longer finds it, and there is nothing to close.
      expect(await isFound()).toBe(false);
      await expect(
        IncidentPostmortemDocumentService.closeEditingSession({
          incidentId: incidentId,
          idleBefore: later,
          mentionedUserIds: (): Array<string> => {
            return [];
          },
        }),
      ).resolves.toBeNull();
    });

    /*
     * Who mentioned whom is kept edit by edit, in the statement that keeps
     * the edit (#13703): the first edit of the session to mention someone
     * names them, whoever edits after; it goes with the session.
     */
    test("who mentioned whom: kept edit by edit, the first to mention someone naming them, and gone with the session", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);
      const bob: Page = openPage(opened.state);
      const alice: Page = openPage(opened.state);

      // Bob mentions Carol and himself; Alice, on her own page, mentions Carol too.
      await edit(
        incidentId,
        mentionPeople(bob, [
          { id: CAROL.toUpperCase(), label: "Carol" },
          { id: BOB, label: "Bob" },
        ]),
        BOB,
      );
      await edit(
        incidentId,
        mentionPeople(alice, [{ id: CAROL, label: "Carol" }]),
        ALICE,
      );
      // Then Alice types, last, mentioning no one.
      await edit(incidentId, typeParagraph(alice, "Reviewed."), ALICE);

      const row: Record<string, unknown> = await rowOf(incidentId);
      expect(row["lastEditedByUserId"]).toBe(ALICE);
      expect(row["mentionedByUserIds"]).toEqual({
        [CAROL.toLowerCase()]: BOB,
        [BOB]: BOB,
      });

      await IncidentPostmortemDocumentService.writeBack({
        incidentId: incidentId,
      });

      const closed: ClosedPostmortemEditingSession | null =
        await IncidentPostmortemDocumentService.closeEditingSession({
          incidentId: incidentId,
          idleBefore: new Date(Date.now() + 60_000),
          mentionedUserIds: (state: Uint8Array): Array<string> => {
            return getMentionedIds(
              yDocToDocument(
                createYDocFromState(Buffer.from(state).toString("base64")),
              ),
            );
          },
        });

      expect(closed!.mentionedUserIds.sort()).toEqual(
        [BOB, CAROL.toLowerCase()].sort(),
      );
      expect(closed!.mentionedByUserIds).toEqual({
        [CAROL.toLowerCase()]: BOB,
        [BOB]: BOB,
      });
      expect((await rowOf(incidentId))["mentionedByUserIds"]).toBeNull();

      // The next session starts its own: Alice mentions Carol again.
      await edit(
        incidentId,
        mentionPeople(alice, [{ id: CAROL, label: "Carol" }]),
        ALICE,
      );
      expect((await rowOf(incidentId))["mentionedByUserIds"]).toEqual({
        [CAROL.toLowerCase()]: ALICE,
      });
    });

    test("the first edit of a session starts who mentioned whom afresh, whatever was left", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);

      // As a session closed by an App server of the release before leaves it.
      await database.query(
        `UPDATE "IncidentPostmortemDocument" SET "mentionedByUserIds" = $2::jsonb WHERE "incidentId" = $1`,
        [incidentId.toString(), JSON.stringify({ [CAROL]: ALICE })],
      );

      await edit(
        incidentId,
        typeParagraph(openPage(opened.state), "Nobody mentioned."),
        BOB,
      );

      expect((await rowOf(incidentId))["mentionedByUserIds"]).toBeNull();
    });

    test("a session still being edited is not closed", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);

      await edit(
        incidentId,
        typeParagraph(openPage(opened.state), "Still typing."),
        ALICE,
      );
      await IncidentPostmortemDocumentService.writeBack({
        incidentId: incidentId,
      });

      await expect(
        IncidentPostmortemDocumentService.closeEditingSession({
          incidentId: incidentId,
          idleBefore: new Date(Date.now() - 60_000),
          mentionedUserIds: (): Array<string> => {
            return [];
          },
        }),
      ).resolves.toBeNull();
      expect((await rowOf(incidentId))["editingStartedAt"]).not.toBeNull();
    });

    describe("an editing session settled by PostmortemCollaboration", () => {
      let feedItems: Array<{ note: string; userId: ObjectID | undefined }>;
      let versions: Array<{
        markdown: string;
        editorUserIds: Array<ObjectID>;
      }>;

      beforeEach(() => {
        feedItems = [];
        versions = [];

        jest
          .spyOn(IncidentService, "writePostmortemNoteFeedItem")
          .mockImplementation((async (data: {
            note: string;
            userId: ObjectID | undefined;
          }) => {
            feedItems.push({ note: data.note, userId: data.userId });
          }) as never);

        jest
          .spyOn(IncidentPostmortemVersionService, "keepEditingSessionVersion")
          .mockImplementation((async (data: {
            markdown: string;
            editorUserIds: Array<ObjectID>;
          }) => {
            versions.push({
              markdown: data.markdown,
              editorUserIds: data.editorUserIds,
            });
          }) as never);
      });

      // The session's last edit, long enough ago for it to close.
      const idleSince: (incidentId: ObjectID) => Promise<void> = async (
        incidentId: ObjectID,
      ): Promise<void> => {
        await database.query(
          `UPDATE "IncidentPostmortemDocument" SET "lastEditedAt" = now() - interval '10 minutes' WHERE "incidentId" = $1`,
          [incidentId.toString()],
        );
      };

      test("a session that changed the postmortem says so once, as its last editor, and is kept as a version", async () => {
        const incidentId: ObjectID = await createIncident();
        const opened: OpenedPostmortemDocument = await open(incidentId);
        const page: Page = openPage(opened.state);

        await edit(incidentId, typeParagraph(page, "Alice was here."), ALICE);
        await idleSince(incidentId);

        await PostmortemCollaboration.settle(incidentId);

        const markdown: string = `${NOTE}\n\nAlice was here.`;
        expect(incidentWrites).toHaveLength(1);
        expect(incidentWrites[0]!.note).toBe(markdown);
        expect(feedItems).toEqual([
          { note: markdown, userId: new ObjectID(ALICE) },
        ]);
        expect(versions).toEqual([
          { markdown: markdown, editorUserIds: [new ObjectID(ALICE)] },
        ]);
        expect((await rowOf(incidentId))["editingStartedAt"]).toBeNull();

        // Settled: settling again says nothing more.
        await PostmortemCollaboration.settle(incidentId);
        expect(feedItems).toHaveLength(1);
      });

      /*
       * The issue (#13703): Bob mentions Alice, Carol and himself, and
       * Alice edits after him, last. The people he mentioned are told as
       * Bob - who is never told of his own mention - not as Alice.
       */
      test("the people one editor mentioned are told as that editor, though another edited last", async () => {
        const told: Array<{
          userIds: Array<string>;
          mentionedByUserId: string | null;
        }> = [];
        jest
          .spyOn(PostmortemMentionNotifications, "notify")
          .mockImplementation((async (data: {
            userIds: Array<string>;
            mentionedByUserId: ObjectID | null;
          }) => {
            told.push({
              userIds: data.userIds,
              mentionedByUserId: data.mentionedByUserId
                ? data.mentionedByUserId.toString()
                : null,
            });
            return [];
          }) as never);

        const incidentId: ObjectID = await createIncident();
        const opened: OpenedPostmortemDocument = await open(incidentId);
        const bob: Page = openPage(opened.state);
        const alice: Page = openPage(opened.state);

        await edit(
          incidentId,
          mentionPeople(bob, [
            { id: ALICE, label: "Alice" },
            { id: CAROL, label: "Carol" },
            { id: BOB, label: "Bob" },
          ]),
          BOB,
        );
        await edit(incidentId, typeParagraph(alice, "Reviewed."), ALICE);
        await idleSince(incidentId);

        await PostmortemCollaboration.settle(incidentId);

        expect(told).toEqual([
          { userIds: [ALICE, CAROL, BOB], mentionedByUserId: BOB },
        ]);
        // The feed still says the session's last editor updated it.
        expect(feedItems).toHaveLength(1);
        expect(feedItems[0]!.userId).toEqual(new ObjectID(ALICE));

        const row: Record<string, unknown> = await rowOf(incidentId);
        expect(row["editingStartedAt"]).toBeNull();
        expect(row["mentionedByUserIds"]).toBeNull();
        expect((row["mentionedUserIds"] as Array<string>).sort()).toEqual(
          [ALICE, BOB, CAROL].sort(),
        );
      });

      /*
       * BUG: a note written elsewhere while an editing session is open is
       * merged in (mergeNoteWrittenElsewhere moves writtenMarkdown to it),
       * but the session's editingStartedMarkdown stays where the session
       * began. A session whose editors changed nothing then closes with
       * markdown !== markdownBefore, and PostmortemCollaboration says in
       * the feed - and the incident's Slack and Teams channels - that its
       * last editor updated the note, and keeps a version naming them its
       * editor: the API's own write already said it, as its writer.
       */
      test("a session whose editors changed nothing says nothing, though a note was written elsewhere meanwhile", async () => {
        const incidentId: ObjectID = await createIncident();
        const opened: OpenedPostmortemDocument = await open(incidentId);
        const alice: Page = openPage(opened.state);

        // Alice types a line, then takes it out again: she changed nothing.
        await edit(incidentId, typeParagraph(alice, "Maybe the disk?"), ALICE);
        const updates: Array<Uint8Array> = [];
        alice.document.on("update", (update: Uint8Array): void => {
          updates.push(update);
        });
        applyMarkdownToYDoc({
          document: alice.document,
          markdown: NOTE,
          origin: "editor",
        });
        await edit(incidentId, Y.mergeUpdates(updates), ALICE);
        await IncidentPostmortemDocumentService.writeBack({
          incidentId: incidentId,
        });
        expect(incidentWrites).toEqual([]);

        // Meanwhile the API writes the note (which says so in the feed itself).
        const note: string = `${NOTE}\n\n## Timeline\n\n09:12 UTC: the disk filled up.`;
        await database.query(
          `UPDATE "Incident" SET "postmortemNote" = $2 WHERE "_id" = $1`,
          [incidentId.toString(), note],
        );
        await IncidentPostmortemDocumentService.mergeNoteWrittenElsewhere({
          incidentId: incidentId,
          note: note,
        });

        await idleSince(incidentId);
        await PostmortemCollaboration.settle(incidentId);

        // The session is closed...
        expect((await rowOf(incidentId))["editingStartedAt"]).toBeNull();
        // ... and Alice is not said to have written the API's note.
        expect(feedItems).toEqual([]);
        expect(versions).toEqual([]);
      });
    });

    test("the sweep finds edits settled but not written back, and sessions idle but not closed, the oldest first", async () => {
      // Long ago, so no other document comes first.
      const now: number = Date.parse("2001-01-01T12:00:00.000Z");
      const seconds: (offset: number) => Date = (offset: number): Date => {
        return new Date(now + offset * 1000);
      };

      const documents: Record<string, ObjectID> = {};

      const seed: (
        name: string,
        columns: {
          isWriteBackPending: boolean;
          lastEditedAt: Date | null;
          editingStartedAt: Date | null;
        },
      ) => Promise<void> = async (
        name: string,
        columns: {
          isWriteBackPending: boolean;
          lastEditedAt: Date | null;
          editingStartedAt: Date | null;
        },
      ): Promise<void> => {
        const incidentId: ObjectID = await createIncident();
        documents[name] = incidentId;

        await database.query(
          `INSERT INTO "IncidentPostmortemDocument" ("projectId","incidentId","state","writtenMarkdown","isWriteBackPending","lastEditedAt","editingStartedAt","version") VALUES ($1,$2,'',$3,$4,$5,$6,1)`,
          [
            projectId,
            incidentId.toString(),
            NOTE,
            columns.isWriteBackPending,
            columns.lastEditedAt,
            columns.editingStartedAt,
          ],
        );
      };

      await seed("settledNotWrittenBack", {
        isWriteBackPending: true,
        lastEditedAt: seconds(-10),
        editingStartedAt: seconds(-60),
      });
      await seed("stillBeingTyped", {
        isWriteBackPending: true,
        lastEditedAt: seconds(-1),
        editingStartedAt: seconds(-60),
      });
      await seed("idleSession", {
        isWriteBackPending: false,
        lastEditedAt: seconds(-180),
        editingStartedAt: seconds(-600),
      });
      await seed("recentSession", {
        isWriteBackPending: false,
        lastEditedAt: seconds(-60),
        editingStartedAt: seconds(-600),
      });
      await seed("settled", {
        isWriteBackPending: false,
        lastEditedAt: seconds(-900),
        editingStartedAt: null,
      });

      const find: (limit: number) => Promise<Array<string>> = async (
        limit: number,
      ): Promise<Array<string>> => {
        const found: Array<ObjectID> =
          await IncidentPostmortemDocumentService.findDocumentsToSettle({
            writeBackBefore: seconds(-3),
            idleBefore: seconds(-120),
            limit: limit,
          });

        const names: Array<string> = [];

        for (const foundId of found) {
          for (const [name, incidentId] of Object.entries(documents)) {
            if (incidentId.toString() === foundId.toString()) {
              names.push(name);
            }
          }
        }

        return names;
      };

      expect(await find(100)).toEqual(["idleSession", "settledNotWrittenBack"]);
      expect(await find(1)).toEqual(["idleSession"]);
    });
  });

  /*
   * EACH EDIT, ADDED TO THE DOCUMENT'S LOG (#12174): what an edit costs is
   * what it holds, not the document - one statement that neither reads nor
   * writes the stored state - and the log is folded into the state whenever
   * the state is written anyway, so nothing is lost and every reader reads
   * the whole document.
   */
  describe("each edit, added to the document's log", () => {
    // A paragraph more at the end of a page's document, as the page sends it.
    const appendParagraph: (document: Y.Doc, text: string) => Uint8Array = (
      document: Y.Doc,
      text: string,
    ): Uint8Array => {
      const updates: Array<Uint8Array> = [];
      const listener: (update: Uint8Array) => void = (
        update: Uint8Array,
      ): void => {
        updates.push(update);
      };

      document.on("update", listener);
      const paragraph: Y.XmlElement = new Y.XmlElement("paragraph");
      paragraph.insert(0, [new Y.XmlText(text)]);
      getDocumentFragment(document).push([paragraph]);
      document.off("update", listener);

      return Y.mergeUpdates(updates);
    };

    /*
     * A postmortem grown past 1 MB - a long log pasted in, line by line -
     * as its row holds it, written back.
     */
    let largeState: string | null = null;

    const growLarge: (incidentId: ObjectID) => Promise<string> = async (
      incidentId: ObjectID,
    ): Promise<string> => {
      if (!largeState) {
        const random: SeededRandom = seededRandom(12174);
        const document: Y.Doc = new Y.Doc();
        const paragraphs: Array<Y.XmlElement> = [];

        for (let line: number = 0; line < 9000; line++) {
          const words: Array<string> = [];

          for (let word: number = 0; word < 12; word++) {
            words.push(random(2 ** 31).toString(36));
          }

          const paragraph: Y.XmlElement = new Y.XmlElement("paragraph");
          paragraph.insert(0, [new Y.XmlText(`${line} ${words.join(" ")}`)]);
          paragraphs.push(paragraph);
        }

        getDocumentFragment(document).insert(0, paragraphs);
        largeState = encodeYDocState(document);
      }

      await open(incidentId);
      await database.query(
        `UPDATE "IncidentPostmortemDocument" SET "state" = $2 WHERE "incidentId" = $1`,
        [incidentId.toString(), largeState],
      );

      return largeState;
    };

    // The WAL Postgres wrote while `work` ran: what it cost the disks and the replicas.
    const walWrittenBy: (
      work: () => Promise<unknown>,
    ) => Promise<number> = async (
      work: () => Promise<unknown>,
    ): Promise<number> => {
      const before: Array<{ lsn: string }> = await database.query(
        `SELECT pg_current_wal_insert_lsn()::text AS "lsn"`,
      );
      await work();
      const after: Array<{ bytes: string }> = await database.query(
        `SELECT pg_wal_lsn_diff(pg_current_wal_insert_lsn(), $1::pg_lsn)::text AS "bytes"`,
        [before[0]!.lsn],
      );

      return Number(after[0]!.bytes);
    };

    test("is one statement, which adds it to the log and marks the row: the stored document is neither read nor written", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);
      const page: Page = openPage(opened.state);
      const update: Uint8Array = typeParagraph(page, "We were paged.");

      // Every statement asked of the database, and what it answered.
      const asked: Array<string> = [];
      const answered: Array<unknown> = [];
      const query: DataSource["query"] = database.query.bind(database);
      jest.spyOn(database, "query").mockImplementation((async (
        sql: string,
        parameters?: Array<unknown>,
      ) => {
        asked.push(sql);
        const answer: unknown = await query(sql, parameters);
        answered.push(answer);
        return answer;
      }) as never);

      await expect(edit(incidentId, update, ALICE)).resolves.toEqual({
        isChanged: true,
        isFoldDue: false,
      });

      // What the edit asked, before anything below asks more.
      const statements: Array<string> = [...asked];
      const answers: Array<unknown> = [...answered];

      expect(statements).toHaveLength(1);
      expect(statements[0]).toMatch(/^WITH "kept" AS \(/);
      // The state is named once: its length, asked for the limit.
      expect(statements[0]!.match(/"state"/g)).toEqual(['"state"']);
      expect(statements[0]).toContain('octet_length("state")');
      // What came back is two counts, not the document.
      expect(answers).toEqual([
        [{ pendingEditCount: 1, pendingEditBytes: update.byteLength }],
      ]);

      const logged: Array<{ yjsUpdate: Buffer }> = await database.query(
        `SELECT "yjsUpdate" FROM "IncidentPostmortemDocumentEdit" WHERE "incidentId" = $1`,
        [incidentId.toString()],
      );
      expect(logged).toHaveLength(1);
      expect(Array.from(logged[0]!.yjsUpdate)).toEqual(Array.from(update));

      // The row's state is as it was opened; the document has the edit.
      expect(markdownOfRow(await rowOf(incidentId))).toBe(NOTE);
      expect(await markdownNow(incidentId)).toBe(`${NOTE}\n\nWe were paged.`);
    });

    test("writes WAL for what it holds: a few KB on a 1 MB document, which folding writes all of", async () => {
      const incidentId: ObjectID = await createIncident();
      const state: string = await growLarge(incidentId);
      expect(state.length).toBeGreaterThan(1024 * 1024);

      const page: Y.Doc = createYDocFromState(state);
      const written: Array<number> = [];

      for (let index: number = 0; index < 8; index++) {
        const update: Uint8Array = appendParagraph(page, `Edit ${index}.`);
        written.push(
          await walWrittenBy(async (): Promise<void> => {
            await edit(incidentId, update, ALICE);
          }),
        );
      }

      // Folding the log rewrites the document: what every edit cost before.
      const folded: number = await walWrittenBy(async (): Promise<void> => {
        await IncidentPostmortemDocumentService.compact({
          incidentId: incidentId,
        });
      });

      // The least of them: a checkpoint's full pages, or another session, aside.
      expect(Math.min(...written)).toBeLessThan(32 * 1024);
      expect(folded).toBeGreaterThan(256 * 1024);
      expect(Math.min(...written) * 20).toBeLessThan(folded);

      const document: Y.Doc = createYDocFromState(
        (await IncidentPostmortemDocumentService.readDocumentState({
          incidentId: incidentId,
        }))!,
      );
      expect(getDocumentFragment(document).length).toBe(9000 + 8);
      expect(await loggedEdits(incidentId)).toBe(0);
    });

    test("costs the App server as much on a 1 MB document as on a short one", async () => {
      const small: ObjectID = await createIncident();
      const smallPage: Y.Doc = createYDocFromState(
        Buffer.from((await open(small)).state).toString("base64"),
      );
      const large: ObjectID = await createIncident();
      const largePage: Y.Doc = createYDocFromState(await growLarge(large));

      // CPU time, not wall time: the same on a machine busy with other work.
      const cpuOf: (work: () => Promise<unknown>) => Promise<number> = async (
        work: () => Promise<unknown>,
      ): Promise<number> => {
        const before: NodeJS.CpuUsage = process.cpuUsage();
        await work();
        const used: NodeJS.CpuUsage = process.cpuUsage(before);
        return used.user + used.system;
      };

      let smallCpu: number = 0;
      let largeCpu: number = 0;

      for (let index: number = 0; index < 23; index++) {
        const smallUpdate: Uint8Array = appendParagraph(
          smallPage,
          `Edit ${index}.`,
        );
        const largeUpdate: Uint8Array = appendParagraph(
          largePage,
          `Edit ${index}.`,
        );

        const smallUsed: number = await cpuOf(async (): Promise<void> => {
          await edit(small, smallUpdate, ALICE);
        });
        const largeUsed: number = await cpuOf(async (): Promise<void> => {
          await edit(large, largeUpdate, ALICE);
        });

        // The first few warm up the connections and the code.
        if (index >= 3) {
          smallCpu += smallUsed;
          largeCpu += largeUsed;
        }
      }

      // Reading, merging and rewriting 1 MB twenty times would take seconds.
      expect(largeCpu).toBeLessThan(smallCpu * 3 + 50_000);
    });

    /*
     * Five people typing on a 1 MB postmortem, ten edits a second each, as
     * their pages send them: the App server's event loop is held up by
     * under 20 ms more than it is with nothing to do, at the 99th
     * percentile, and the document comes out as merging every edit into
     * it would make it.
     */
    test("five editors at ten edits a second on a 1 MB document hold the event loop up by under 20 ms at the 99th percentile, and every page comes to the same document", async () => {
      const incidentId: ObjectID = await createIncident();
      const state: string = await growLarge(incidentId);
      const editors: number = 5;
      const ticks: number = 20;

      // What each page sends, made before the clock starts: the pages' work is not the server's.
      const pages: Array<Y.Doc> = [];
      const sent: Array<Array<Uint8Array>> = [];

      for (let index: number = 0; index < editors; index++) {
        const page: Y.Doc = createYDocFromState(state);
        pages.push(page);
        sent.push(
          Array.from({ length: ticks }, (_: unknown, tick: number) => {
            return appendParagraph(page, `Page ${index}, edit ${tick}.`);
          }),
        );
      }

      const p99Of: (work: () => Promise<void>) => Promise<number> = async (
        work: () => Promise<void>,
      ): Promise<number> => {
        const histogram: IntervalHistogram = monitorEventLoopDelay({
          resolution: 10,
        });
        histogram.enable();
        await work();
        histogram.disable();
        return histogram.percentile(99) / 1_000_000;
      };

      const wait: (milliseconds: number) => Promise<void> = (
        milliseconds: number,
      ): Promise<void> => {
        return new Promise<void>((resolve: () => void): void => {
          setTimeout(resolve, milliseconds);
        });
      };

      // The loop with nothing to do, for as long: what this machine adds itself.
      const idle: number = await p99Of(async (): Promise<void> => {
        await wait(ticks * 100);
      });

      const typing: number = await p99Of(async (): Promise<void> => {
        const kept: Array<Promise<KeptPostmortemEdit>> = [];

        for (let tick: number = 0; tick < ticks; tick++) {
          for (let index: number = 0; index < editors; index++) {
            kept.push(
              edit(
                incidentId,
                sent[index]![tick]!,
                PEOPLE[index % PEOPLE.length]!,
              ),
            );
          }

          await wait(100);
        }

        await Promise.all(kept);
      });

      expect(typing).toBeLessThan(idle + 20);

      // As merging every edit into the document makes it, the way it was kept before.
      const merged: Y.Doc = createYDocFromState(state);

      for (const updates of sent) {
        for (const update of updates) {
          Y.applyUpdate(merged, update);
        }
      }

      const server: Y.Doc = createYDocFromState(
        (await IncidentPostmortemDocumentService.readDocumentState({
          incidentId: incidentId,
        }))!,
      );
      const expected: string = JSON.stringify(
        getDocumentFragment(merged).toJSON(),
      );

      expect(getDocumentFragment(server).length).toBe(9000 + editors * ticks);
      expect(JSON.stringify(getDocumentFragment(server).toJSON())).toBe(
        expected,
      );

      // Every page, hearing the others, holds the same.
      for (const page of pages) {
        for (const updates of sent) {
          for (const update of updates) {
            Y.applyUpdate(page, update);
          }
        }

        expect(JSON.stringify(getDocumentFragment(page).toJSON())).toBe(
          expected,
        );
      }
    });

    test("is in the database once it is answered: an App server started since reads it, and writes it back", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);
      await edit(
        incidentId,
        typeParagraph(openPage(opened.state), "Kept before the restart."),
        ALICE,
      );

      // Another App server - or this one, started again - on connections of its own.
      const restarted: DataSource = await connect();

      try {
        jest
          .spyOn(PostgresAppInstance, "getDataSource")
          .mockReturnValue(restarted);

        const reopened: OpenedPostmortemDocument = await open(incidentId);
        expect(
          yDocToMarkdown(
            createYDocFromState(Buffer.from(reopened.state).toString("base64")),
          ),
        ).toBe(`${NOTE}\n\nKept before the restart.`);

        await expect(
          IncidentPostmortemDocumentService.writeBack({
            incidentId: incidentId,
          }),
        ).resolves.toEqual({ isNoteWritten: true, mergedUpdate: null });
        expect(incidentWrites[0]!.note).toBe(
          `${NOTE}\n\nKept before the restart.`,
        );
        expect(incidentWrites[0]!.props.userId?.toString()).toBe(ALICE);
      } finally {
        await restarted.destroy();
      }
    });

    test("that would take the document past 16 MB is refused as before; one that fits once the log is folded is kept", async () => {
      const incidentId: ObjectID = await createIncident();
      await open(incidentId);

      // A document 8 KB short of the limit.
      const document: Y.Doc = new Y.Doc();
      document
        .getText("log")
        .insert(0, "x".repeat(MAX_POSTMORTEM_DOCUMENT_BYTES - 8000));
      await database.query(
        `UPDATE "IncidentPostmortemDocument" SET "state" = $2 WHERE "incidentId" = $1`,
        [incidentId.toString(), encodeYDocState(document)],
      );

      const typed: (change: () => void) => Uint8Array = (
        change: () => void,
      ): Uint8Array => {
        const updates: Array<Uint8Array> = [];
        const listener: (update: Uint8Array) => void = (
          update: Uint8Array,
        ): void => {
          updates.push(update);
        };
        document.on("update", listener);
        change();
        document.off("update", listener);
        return Y.mergeUpdates(updates);
      };

      const length: number = document.getText("log").length;

      // 5,000 characters pasted, then deleted again: the log holds them both.
      await edit(
        incidentId,
        typed((): void => {
          document.getText("log").insert(length, "y".repeat(5000));
        }),
        ALICE,
      );
      await edit(
        incidentId,
        typed((): void => {
          document.getText("log").delete(length, 5000);
        }),
        ALICE,
      );

      // 4,000 more do not fit beside the log, but do once it is folded.
      await expect(
        edit(
          incidentId,
          typed((): void => {
            document.getText("log").insert(length, "z".repeat(4000));
          }),
          ALICE,
        ),
      ).resolves.toEqual({ isChanged: true, isFoldDue: false });
      expect(await loggedEdits(incidentId)).toBe(1);

      // 5,000 more do not fit at all.
      await expect(
        edit(
          incidentId,
          typed((): void => {
            document.getText("log").insert(length, "w".repeat(5000));
          }),
          ALICE,
        ),
      ).rejects.toThrow(
        new PostmortemDocumentRefusedException(
          PostmortemDocumentRefusal.TooLarge,
          "This postmortem is too large to keep editing. Remove some of it, or move long logs to attachments.",
        ),
      );

      // Nothing kept of it; everything before it still there.
      expect(await loggedEdits(incidentId)).toBe(0);
      const kept: Y.Doc = createYDocFromState(
        (await IncidentPostmortemDocumentService.readDocumentState({
          incidentId: incidentId,
        }))!,
      );
      expect(kept.getText("log").length).toBe(length + 4000);
    });

    test("edits at several App servers at once, racing folds and write-backs, are all kept, and every page comes to the same document", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);
      const pages: Array<Page> = [0, 1, 2, 3, 4, 5].map((): Page => {
        return openPage(opened.state);
      });
      const sent: Array<Uint8Array> = [];

      for (let round: number = 0; round < 5; round++) {
        const work: Array<Promise<unknown>> = [];

        pages.forEach((page: Page, index: number): void => {
          const update: Uint8Array = typeParagraph(
            page,
            `Page ${index}, line ${round}.`,
          );
          sent.push(update);
          work.push(edit(incidentId, update, PEOPLE[index % PEOPLE.length]!));
        });

        work.push(
          IncidentPostmortemDocumentService.compact({ incidentId: incidentId }),
        );
        work.push(
          IncidentPostmortemDocumentService.writeBack({
            incidentId: incidentId,
          }),
        );

        await Promise.all(work);
      }

      await IncidentPostmortemDocumentService.writeBack({
        incidentId: incidentId,
      });

      const markdown: string = await markdownNow(incidentId);

      for (let round: number = 0; round < 5; round++) {
        for (let index: number = 0; index < pages.length; index++) {
          expect(markdown).toContain(`Page ${index}, line ${round}.`);
        }
      }

      // Written back whole, the log folded in.
      const row: Record<string, unknown> = await rowOf(incidentId);
      expect(row["writtenMarkdown"]).toBe(markdown);
      expect(markdownOfRow(row)).toBe(markdown);
      expect(row["isWriteBackPending"]).toBe(false);
      expect(row["pendingEditCount"]).toBe(0);
      expect(await loggedEdits(incidentId)).toBe(0);
      expect(incidentWrites[incidentWrites.length - 1]!.note).toBe(markdown);

      // Every page, hearing the others, reads what the server holds.
      for (const page of pages) {
        for (const update of sent) {
          Y.applyUpdate(page.document, update);
        }
        expect(yDocToMarkdown(page.document)).toBe(markdown);
      }
    });

    test("a version kept now says what the document says, edits in its log included", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);
      await edit(
        incidentId,
        typeParagraph(openPage(opened.state), "Only in the log so far."),
        BOB,
      );

      expect(await loggedEdits(incidentId)).toBe(1);
      await expect(
        IncidentPostmortemVersionService.readPostmortemMarkdown(incidentId),
      ).resolves.toBe(`${NOTE}\n\nOnly in the log so far.`);
    });

    /*
     * As App servers are upgraded one by one, one of the earlier release -
     * which knows no log - may still keep an edit, or write the document
     * back, from the state alone. The edits in the log are kept through it,
     * and written back by the next write-back of this release.
     */
    test("an App server of the earlier release, keeping an edit and writing back from the state alone, loses none of the log", async () => {
      const incidentId: ObjectID = await createIncident();
      const opened: OpenedPostmortemDocument = await open(incidentId);
      const page: Page = openPage(opened.state);

      await edit(incidentId, typeParagraph(page, "Kept in the log."), ALICE);

      // The earlier release keeps an edit: merged into the state, under the lock.
      const earlier: Y.Doc = createYDocFromState(
        String((await rowOf(incidentId))["state"]),
      );
      Y.applyUpdate(
        earlier,
        typeParagraph(openPage(opened.state), "Kept in the state."),
      );
      await database.query(
        `UPDATE "IncidentPostmortemDocument" SET "state" = $2, "isWriteBackPending" = true, "version" = "version" + 1 WHERE "incidentId" = $1`,
        [incidentId.toString(), encodeYDocState(earlier)],
      );

      // ... then writes it back from the state, and marks it written.
      await database.query(
        `UPDATE "IncidentPostmortemDocument" SET "writtenMarkdown" = $2, "isWriteBackPending" = false WHERE "incidentId" = $1`,
        [incidentId.toString(), yDocToMarkdown(earlier)],
      );
      await database.query(
        `UPDATE "Incident" SET "postmortemNote" = $2 WHERE "_id" = $1`,
        [incidentId.toString(), yDocToMarkdown(earlier)],
      );

      const markdown: string = await markdownNow(incidentId);
      expect(markdown).toContain("Kept in the log.");
      expect(markdown).toContain("Kept in the state.");

      // This release's write-back writes the log's edit back too.
      await expect(
        IncidentPostmortemDocumentService.writeBack({ incidentId: incidentId }),
      ).resolves.toEqual({ isNoteWritten: true, mergedUpdate: null });
      expect(incidentWrites[0]!.note).toBe(markdown);
      expect(await loggedEdits(incidentId)).toBe(0);
    });
  });

  describe("telling the people a comment mentions", () => {
    let incidentId: ObjectID;

    beforeEach(async () => {
      incidentId = await createIncident();
    });

    const comment: (data: {
      createdAt: string;
      mentioned: Array<string> | null;
      notified: Array<string> | null;
      isPending: boolean;
      isDeleted?: boolean;
    }) => Promise<string> = async (data: {
      createdAt: string;
      mentioned: Array<string> | null;
      notified: Array<string> | null;
      isPending: boolean;
      isDeleted?: boolean;
    }): Promise<string> => {
      const commentId: string = id();

      await database.query(
        `INSERT INTO "IncidentPostmortemComment" ("_id","projectId","incidentId","note","mentionedUserIds","notifiedUserIds","isMentionNotificationPending","createdByUserId","createdAt","deletedAt","version") VALUES ($1,$2,$3,$4,$5::jsonb,$6::jsonb,$7,$8,$9,$10,1)`,
        [
          commentId,
          projectId,
          incidentId.toString(),
          `Is this the root cause? (${commentId})`,
          data.mentioned === null ? null : JSON.stringify(data.mentioned),
          data.notified === null ? null : JSON.stringify(data.notified),
          data.isPending,
          ALICE,
          data.createdAt,
          data.isDeleted ? data.createdAt : null,
        ],
      );

      return commentId;
    };

    const take: (
      limit: number,
    ) => Promise<Array<IncidentPostmortemComment>> = async (
      limit: number,
    ): Promise<Array<IncidentPostmortemComment>> => {
      return await IncidentPostmortemCommentService.takeCommentsWithMentionsToTell(
        { limit: limit },
      );
    };

    // Of the comments taken, this incident's, by id.
    const ours: (
      taken: Array<IncidentPostmortemComment>,
    ) => Map<string, IncidentPostmortemComment> = (
      taken: Array<IncidentPostmortemComment>,
    ): Map<string, IncidentPostmortemComment> => {
      const byId: Map<string, IncidentPostmortemComment> = new Map<
        string,
        IncidentPostmortemComment
      >();

      for (const each of taken) {
        if (each.incidentId?.toString() === incidentId.toString()) {
          byId.set(each.id!.toString(), each);
        }
      }

      return byId;
    };

    const rowOfComment: (
      commentId: string,
    ) => Promise<Record<string, unknown>> = async (
      commentId: string,
    ): Promise<Record<string, unknown>> => {
      const rows: Array<Record<string, unknown>> = await database.query(
        `SELECT * FROM "IncidentPostmortemComment" WHERE "_id" = $1`,
        [commentId],
      );
      return rows[0]!;
    };

    test("each comment is taken once, with the people it had told before, and marked told", async () => {
      const fresh: string = await comment({
        createdAt: "2001-01-01T00:00:01Z",
        mentioned: [BOB, CAROL],
        notified: [],
        isPending: true,
      });
      const editedToMentionMore: string = await comment({
        createdAt: "2001-01-01T00:00:02Z",
        mentioned: [BOB, CAROL],
        notified: [BOB],
        isPending: true,
      });
      const neverWritten: string = await comment({
        createdAt: "2001-01-01T00:00:03Z",
        mentioned: null,
        notified: null,
        isPending: true,
      });
      const alreadyTold: string = await comment({
        createdAt: "2001-01-01T00:00:04Z",
        mentioned: [BOB],
        notified: [BOB],
        isPending: false,
      });
      const deleted: string = await comment({
        createdAt: "2001-01-01T00:00:05Z",
        mentioned: [CAROL],
        notified: [],
        isPending: true,
        isDeleted: true,
      });

      const taken: Map<string, IncidentPostmortemComment> = ours(
        await take(100),
      );

      expect(Array.from(taken.keys()).sort()).toEqual(
        [fresh, editedToMentionMore, neverWritten].sort(),
      );

      const first: IncidentPostmortemComment = taken.get(fresh)!;
      expect(first.projectId?.toString()).toBe(projectId);
      expect(first.incidentId?.toString()).toBe(incidentId.toString());
      expect(first.createdByUserId?.toString()).toBe(ALICE);
      expect(first.note).toBe(`Is this the root cause? (${fresh})`);
      expect(first.mentionedUserIds).toEqual([BOB, CAROL]);
      expect(first.notifiedUserIds).toEqual([]);

      // Bob was told before: only Carol is new.
      expect(taken.get(editedToMentionMore)!.notifiedUserIds).toEqual([BOB]);
      expect(taken.get(neverWritten)!.mentionedUserIds).toEqual([]);
      expect(taken.get(neverWritten)!.notifiedUserIds).toEqual([]);

      // Marked told, its mentions as they are now, before anything is sent.
      const told: Record<string, unknown> = await rowOfComment(fresh);
      expect(told["isMentionNotificationPending"]).toBe(false);
      expect([...(told["notifiedUserIds"] as Array<string>)].sort()).toEqual(
        [BOB, CAROL].sort(),
      );
      expect(told["version"]).toBe(2);

      const both: Record<string, unknown> =
        await rowOfComment(editedToMentionMore);
      expect([...(both["notifiedUserIds"] as Array<string>)].sort()).toEqual(
        [BOB, CAROL].sort(),
      );
      expect((await rowOfComment(neverWritten))["notifiedUserIds"]).toEqual([]);

      // Neither the comment told before nor the deleted one was touched.
      expect((await rowOfComment(alreadyTold))["version"]).toBe(1);
      expect((await rowOfComment(deleted))["version"]).toBe(1);

      // Taken once: a second run takes none of them again.
      expect(ours(await take(100)).size).toBe(0);
    });

    test("the oldest are taken first, as many as asked for", async () => {
      const older: string = await comment({
        createdAt: "2001-01-01T00:00:01Z",
        mentioned: [BOB],
        notified: [],
        isPending: true,
      });
      const newer: string = await comment({
        createdAt: "2001-01-01T00:00:09Z",
        mentioned: [CAROL],
        notified: [],
        isPending: true,
      });

      expect(Array.from(ours(await take(1)).keys())).toEqual([older]);
      expect(Array.from(ours(await take(1)).keys())).toEqual([newer]);
    });

    test("a comment another run holds is skipped, not waited for, and taken once it is let go", async () => {
      const held: string = await comment({
        createdAt: "2001-01-01T00:00:01Z",
        mentioned: [BOB],
        notified: [],
        isPending: true,
      });
      const free: string = await comment({
        createdAt: "2001-01-01T00:00:02Z",
        mentioned: [CAROL],
        notified: [],
        isPending: true,
      });

      const otherRun: QueryRunner = database.createQueryRunner();
      await otherRun.connect();
      await otherRun.startTransaction();

      try {
        await otherRun.query(
          `SELECT "_id" FROM "IncidentPostmortemComment" WHERE "_id" = $1 FOR UPDATE`,
          [held],
        );

        let timer: ReturnType<typeof setTimeout> | undefined = undefined;
        const waited: Promise<"waited"> = new Promise<"waited">(
          (resolve: (value: "waited") => void): void => {
            timer = setTimeout((): void => {
              resolve("waited");
            }, 10_000);
          },
        );

        const outcome: Array<IncidentPostmortemComment> | "waited" =
          await Promise.race([take(100), waited]);
        clearTimeout(timer);

        expect(outcome).not.toBe("waited");
        expect(
          Array.from(ours(outcome as Array<IncidentPostmortemComment>).keys()),
        ).toEqual([free]);
      } finally {
        await otherRun.rollbackTransaction();
        await otherRun.release();
      }

      expect(Array.from(ours(await take(100)).keys())).toEqual([held]);
    });

    test("runs taking at once never take the same comment, and between them take every one", async () => {
      const pending: Array<string> = [];

      for (let index: number = 0; index < 24; index++) {
        pending.push(
          await comment({
            createdAt: `2001-01-01T00:00:${String(index).padStart(2, "0")}Z`,
            mentioned: [PEOPLE[index % PEOPLE.length]!],
            notified: [],
            isPending: true,
          }),
        );
      }

      const runs: Array<Array<IncidentPostmortemComment>> = await Promise.all(
        [1, 2, 3, 4, 5, 6].map(
          (): Promise<Array<IncidentPostmortemComment>> => {
            return take(4);
          },
        ),
      );

      const takenIds: Array<string> = [];

      for (const run of runs) {
        takenIds.push(...Array.from(ours(run).keys()));
      }

      // Whatever the runs found, none twice; what is left is taken next.
      expect(new Set(takenIds).size).toBe(takenIds.length);

      takenIds.push(...Array.from(ours(await take(100)).keys()));

      expect([...takenIds].sort()).toEqual([...pending].sort());

      const rows: Array<{ version: number }> = await database.query(
        `SELECT "version" FROM "IncidentPostmortemComment" WHERE "_id" = ANY($1)`,
        [pending],
      );
      expect(
        rows.every((row: { version: number }): boolean => {
          return row.version === 2;
        }),
      ).toBe(true);
    });
  });

  test("a row's state is base64 of a Yjs update, as the editor reads it", async () => {
    const incidentId: ObjectID = await createIncident("## Root cause\n\nDisk.");
    await open(incidentId);

    const row: Record<string, unknown> = await rowOf(incidentId);
    const document: Y.Doc = new Y.Doc();
    Y.applyUpdate(document, base64ToBytes(String(row["state"])));

    expect(yDocToMarkdown(document)).toBe("## Root cause\n\nDisk.");
  });
});
