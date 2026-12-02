import Entities from "../../../Models/DatabaseModels/Index";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentPostmortemComment from "../../../Models/DatabaseModels/IncidentPostmortemComment";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import IncidentPostmortemCommentService from "../../../Server/Services/IncidentPostmortemCommentService";
import IncidentPostmortemDocumentService, {
  ClosedPostmortemEditingSession,
  OpenedPostmortemDocument,
  PostmortemWriteBack,
} from "../../../Server/Services/IncidentPostmortemDocumentService";
import IncidentPostmortemVersionService from "../../../Server/Services/IncidentPostmortemVersionService";
import IncidentService from "../../../Server/Services/IncidentService";
import logger from "../../../Server/Utils/Logger";
import PostmortemCollaboration from "../../../Server/Utils/Realtime/PostmortemCollaboration";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import WriteSource from "../../../Types/BaseDatabase/WriteSource";
import ObjectID from "../../../Types/ObjectID";
import {
  applyMarkdownToYDoc,
  base64ToBytes,
  createYDocFromState,
  getMentionedIds,
  yDocToDocument,
  yDocToMarkdown,
} from "../../../Utils/CollaborativeDocument/DocumentYjs";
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
 *     (each merged under the row's lock), and the session's editors are
 *     each named once, in the order they first edited;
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

  beforeAll(async () => {
    database = new DataSource({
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
    await database.initialize();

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

  const markdownOfRow: (row: Record<string, unknown>) => string = (
    row: Record<string, unknown>,
  ): string => {
    return yDocToMarkdown(createYDocFromState(String(row["state"])));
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

  const edit: (
    incidentId: ObjectID,
    update: Uint8Array,
    userId: string | null,
  ) => Promise<void> = async (
    incidentId: ObjectID,
    update: Uint8Array,
    userId: string | null,
  ): Promise<void> => {
    await IncidentPostmortemDocumentService.applyUpdate({
      incidentId: incidentId,
      update: update,
      userId: userId ? new ObjectID(userId) : null,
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
        updates.map((update: Uint8Array, index: number): Promise<void> => {
          return edit(incidentId, update, PEOPLE[index % PEOPLE.length]!);
        }),
      );

      const row: Record<string, unknown> = await rowOf(incidentId);
      const markdown: string = markdownOfRow(row);

      for (const paragraph of paragraphs) {
        expect(markdown).toContain(paragraph);
      }

      expect(markdown.startsWith(NOTE)).toBe(true);
      expect(row["version"]).toBe(1 + updates.length);
      expect(row["isWriteBackPending"]).toBe(true);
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
      expect(markdownOfRow(row)).toBe(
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
      expect(markdownOfRow(row)).toContain("Written by OneUptime.");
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

      // Alice opens it, as her page joins: what the server is missing.
      const reopened: OpenedPostmortemDocument = await open(incidentId);
      const alice: Y.Doc = new Y.Doc();
      Y.applyUpdate(alice, reopened.state);
      await edit(
        incidentId,
        Y.encodeStateAsUpdate(
          alice,
          Y.encodeStateVectorFromUpdate(reopened.state),
        ),
        ALICE,
      );

      const row: Record<string, unknown> = await rowOf(incidentId);
      // Alice changed nothing...
      expect(markdownOfRow(row)).toBe(`${NOTE}\n\nBob was here.`);
      // ... so she is not who edited it, and there is nothing to write back.
      expect(row["lastEditedByUserId"]).toBe(BOB);
      expect(row["editingUserIds"]).toEqual([BOB]);
      expect(row["isWriteBackPending"]).toBe(false);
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
        const markdown: string = markdownOfRow(row);

        expect(markdown).toContain("Second, racing.");

        // Either the racing edit is still to write back, or it was written.
        if (row["isWriteBackPending"] === false) {
          expect(row["writtenMarkdown"]).toBe(markdown);
        } else {
          expect(row["isWriteBackPending"]).toBe(true);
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
