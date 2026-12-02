import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentPostmortemDocument from "../../../Models/DatabaseModels/IncidentPostmortemDocument";
import IncidentPostmortemVersion from "../../../Models/DatabaseModels/IncidentPostmortemVersion";
import IncidentPostmortemDocumentService from "../../../Server/Services/IncidentPostmortemDocumentService";
import IncidentPostmortemVersionService, {
  MAX_POSTMORTEM_VERSION_NAME_LENGTH,
  normalizeVersionName,
  readVersionKind,
} from "../../../Server/Services/IncidentPostmortemVersionService";
import IncidentService from "../../../Server/Services/IncidentService";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import FindBy from "../../../Server/Types/Database/FindBy";
import {
  OnCreate,
  OnDelete,
  OnFind,
} from "../../../Server/Types/Database/Hooks";
import ProjectReferenceCheck from "../../../Server/Utils/Database/ProjectReferenceCheck";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../Types/Exception/BadDataException";
import PostmortemVersionKind from "../../../Types/Incident/PostmortemVersionKind";
import ObjectID from "../../../Types/ObjectID";
import {
  applyMarkdownToYDoc,
  createYDocFromMarkdown,
  encodeYDocState,
} from "../../../Utils/CollaborativeDocument/DocumentYjs";
import * as Y from "yjs";

/*
 * THE EARLIER VERSIONS OF A POSTMORTEM (#12076), as their hooks keep them:
 *
 *   - a person keeps a Saved version, or a BeforeReplace one; an
 *     EditingSession version is OneUptime's alone;
 *   - its name is trimmed, at most 100 characters, and a blank one is none;
 *   - what it says is read by OneUptime as it is kept - from the live
 *     document, edits not written back yet included, else the incident's
 *     note - never taken from the page, and it names the person who kept it
 *     as its editor;
 *   - an editing session that changed the postmortem leaves a version, as
 *     the last of its editors.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const MAYA: string = "aaaaaaaa-aaaa-4aaa-8aaa-000000000001";
const ANA: string = "aaaaaaaa-aaaa-4aaa-8aaa-000000000002";

const NOTE: string = "## Summary\n\nThe primary ran out of disk.";

type Hooks = {
  onBeforeFind: (
    findBy: FindBy<IncidentPostmortemVersion>,
  ) => Promise<OnFind<IncidentPostmortemVersion>>;
  onBeforeCreate: (
    createBy: CreateBy<IncidentPostmortemVersion>,
  ) => Promise<OnCreate<IncidentPostmortemVersion>>;
  onBeforeDelete: (
    deleteBy: DeleteBy<IncidentPostmortemVersion>,
  ) => Promise<OnDelete<IncidentPostmortemVersion>>;
};

const hooks: Hooks = IncidentPostmortemVersionService as unknown as Hooks;

const MAYA_PROPS: DatabaseCommonInteractionProps = {
  userId: new ObjectID(MAYA),
  tenantId: PROJECT_ID,
};

const ONEUPTIME: DatabaseCommonInteractionProps = {
  isRoot: true,
  tenantId: PROJECT_ID,
};

// The live document, as the version service reads it; null when none.
let liveState: string | null;
let incident: Incident | null;
let documentReads: number;

const version: (
  overrides?: Partial<IncidentPostmortemVersion>,
) => IncidentPostmortemVersion = (
  overrides: Partial<IncidentPostmortemVersion> = {},
): IncidentPostmortemVersion => {
  const model: IncidentPostmortemVersion = new IncidentPostmortemVersion();
  model.projectId = PROJECT_ID;
  model.incidentId = INCIDENT_ID;
  Object.assign(model, overrides);
  return model;
};

const keep: (
  data: IncidentPostmortemVersion,
  props?: DatabaseCommonInteractionProps,
) => Promise<IncidentPostmortemVersion> = async (
  data: IncidentPostmortemVersion,
  props: DatabaseCommonInteractionProps = MAYA_PROPS,
): Promise<IncidentPostmortemVersion> => {
  await hooks.onBeforeCreate({ data: data, props: props });
  return data;
};

beforeEach(() => {
  liveState = null;
  incident = new Incident();
  incident.postmortemNote = NOTE;
  documentReads = 0;

  jest
    .spyOn(ProjectReferenceCheck, "validateCreate")
    .mockResolvedValue(undefined as never);

  jest
    .spyOn(IncidentPostmortemDocumentService, "findOneBy")
    .mockImplementation((async (data: {
      query: { incidentId: ObjectID };
      props: DatabaseCommonInteractionProps;
    }) => {
      documentReads++;
      expect(data.query.incidentId.toString()).toBe(INCIDENT_ID.toString());
      expect(data.props.isRoot).toBe(true);

      if (liveState === null) {
        return null;
      }

      const document: IncidentPostmortemDocument =
        new IncidentPostmortemDocument();
      document.state = liveState;
      return document;
    }) as never);

  jest.spyOn(IncidentService, "findOneById").mockImplementation((async () => {
    return incident;
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("why a version is kept", () => {
  test("a person keeps a Saved version unless they say otherwise", () => {
    for (const value of [undefined, null, ""]) {
      expect(readVersionKind(value)).toBe(PostmortemVersionKind.Saved);
    }
  });

  test("or a BeforeReplace one, as a template or a draft is about to replace what is written", () => {
    expect(readVersionKind("Saved")).toBe(PostmortemVersionKind.Saved);
    expect(readVersionKind("BeforeReplace")).toBe(
      PostmortemVersionKind.BeforeReplace,
    );
  });

  test("an editing session's version is OneUptime's alone, and nothing else is a kind", () => {
    for (const value of ["EditingSession", "saved", "Draft", 1, true, {}]) {
      expect(() => {
        return readVersionKind(value);
      }).toThrow(
        new BadDataException(
          "A version you keep is Saved or BeforeReplace. OneUptime keeps the versions of editing sessions itself.",
        ),
      );
    }
  });
});

describe("a version's name", () => {
  test("is trimmed", () => {
    expect(normalizeVersionName("  Sent to the customer ")).toBe(
      "Sent to the customer",
    );
  });

  test("blank, or none, is no name", () => {
    for (const value of ["", "   ", undefined, null, 7, ["name"]]) {
      expect(normalizeVersionName(value)).toBeUndefined();
    }
  });

  test("is at most 100 characters", () => {
    expect(MAX_POSTMORTEM_VERSION_NAME_LENGTH).toBe(100);
    expect(normalizeVersionName("n".repeat(100))).toBe("n".repeat(100));
    expect(normalizeVersionName(`  ${"n".repeat(100)}  `)).toBe(
      "n".repeat(100),
    );

    expect(() => {
      return normalizeVersionName("n".repeat(101));
    }).toThrow(
      "A version's name is at most 100 characters. Shorten it, then save the version again.",
    );
  });
});

describe("a version a person keeps", () => {
  test("says what the live document says - edits not written back yet included - not what the page sent", async () => {
    const document: Y.Doc = createYDocFromMarkdown(NOTE);
    applyMarkdownToYDoc({
      document: document,
      markdown: `${NOTE}\n\nNot written back yet.`,
      origin: "editor",
    });
    liveState = encodeYDocState(document);

    const kept: IncidentPostmortemVersion = await keep(
      version({ markdown: "Whatever the page claims.", name: "  Draft 2 " }),
    );

    expect(kept.markdown).toBe(`${NOTE}\n\nNot written back yet.`);
    expect(kept.name).toBe("Draft 2");
    expect(kept.kind).toBe(PostmortemVersionKind.Saved);
    expect(IncidentService.findOneById).not.toHaveBeenCalled();
  });

  test("of a postmortem nobody opened to write together says what the incident's note says", async () => {
    const kept: IncidentPostmortemVersion = await keep(
      version({ markdown: "Whatever the page claims." }),
    );

    expect(kept.markdown).toBe(NOTE);
    expect(documentReads).toBe(1);
  });

  test("of an incident with no note, or gone, says nothing", async () => {
    incident = new Incident();
    expect((await keep(version())).markdown).toBe("");

    incident = null;
    expect((await keep(version())).markdown).toBe("");
  });

  test("names the person who kept it as its editor, whoever the page named", async () => {
    const kept: IncidentPostmortemVersion = await keep(
      version({ editorUserIds: [ANA, "someone-else"] }),
      { userId: new ObjectID(MAYA.toUpperCase()), tenantId: PROJECT_ID },
    );

    expect(kept.editorUserIds).toEqual([MAYA]);
  });

  test("kept as a BeforeReplace version, says so", async () => {
    const kept: IncidentPostmortemVersion = await keep(
      version({ kind: PostmortemVersionKind.BeforeReplace }),
    );

    expect(kept.kind).toBe(PostmortemVersionKind.BeforeReplace);
  });

  test("may not be an editing session's", async () => {
    await expect(
      keep(version({ kind: PostmortemVersionKind.EditingSession })),
    ).rejects.toThrow("A version you keep is Saved or BeforeReplace.");
  });

  test("with a blank name has none", async () => {
    const kept: IncidentPostmortemVersion = await keep(
      version({ name: "   " }),
    );

    expect(kept.name).toBeNull();
  });

  test("with a name too long is refused", async () => {
    await expect(keep(version({ name: "n".repeat(101) }))).rejects.toThrow(
      "A version's name is at most 100 characters.",
    );
  });

  test("must name the incident whose postmortem it keeps", async () => {
    const data: IncidentPostmortemVersion = version();
    delete data.incidentId;

    await expect(keep(data)).rejects.toThrow(
      "A version names the incident whose postmortem it keeps.",
    );
  });

  test("may name its incident as the relation itself, by its _id", async () => {
    const data: IncidentPostmortemVersion = version({
      incident: { _id: INCIDENT_ID.toString() } as Incident,
    });
    delete data.incidentId;

    const kept: IncidentPostmortemVersion = await keep(data);

    expect(kept.incidentId?.toString()).toBe(INCIDENT_ID.toString());
    expect(kept.markdown).toBe(NOTE);
  });

  test("with conflicting incidentId and incident is refused", async () => {
    const otherIncidentId: ObjectID = new ObjectID(
      "22222222-2222-4222-8222-000000000002",
    );

    await expect(
      keep(
        version({
          incidentId: INCIDENT_ID,
          incident: { _id: otherIncidentId.toString() } as Incident,
        }),
      ),
    ).rejects.toThrow("Conflicting Incident references were provided.");
  });
});

describe("a version OneUptime keeps", () => {
  test("may be an editing session's, and says what it was handed, with the editors it was handed", async () => {
    const kept: IncidentPostmortemVersion = await keep(
      version({
        kind: PostmortemVersionKind.EditingSession,
        markdown: "What the session left.",
        editorUserIds: [MAYA, ANA],
      }),
      ONEUPTIME,
    );

    expect(kept.kind).toBe(PostmortemVersionKind.EditingSession);
    expect(kept.markdown).toBe("What the session left.");
    expect(kept.editorUserIds).toEqual([MAYA, ANA]);
    expect(documentReads).toBe(0);
  });

  test("handed no Markdown, reads it as a person's version is", async () => {
    const kept: IncidentPostmortemVersion = await keep(
      version({ kind: PostmortemVersionKind.Saved }),
      ONEUPTIME,
    );

    expect(kept.markdown).toBe(NOTE);
    // Nobody signed in kept it: it names no editor.
    expect(kept.editorUserIds).toEqual([]);
  });

  test("a master admin keeps one as OneUptime does", async () => {
    const kept: IncidentPostmortemVersion = await keep(
      version({
        kind: PostmortemVersionKind.EditingSession,
        markdown: "Kept by an admin.",
      }),
      { isMasterAdmin: true, userId: new ObjectID(ANA) },
    );

    expect(kept.kind).toBe(PostmortemVersionKind.EditingSession);
    expect(kept.markdown).toBe("Kept by an admin.");
    expect(kept.editorUserIds).toEqual([ANA]);
  });
});

describe("the version an editing session leaves", () => {
  test("is kept as OneUptime, as the last of its editors, with everyone who wrote it", async () => {
    const created: Array<{
      data: IncidentPostmortemVersion;
      props: DatabaseCommonInteractionProps;
    }> = [];

    jest
      .spyOn(IncidentPostmortemVersionService, "create")
      .mockImplementation((async (createBy: {
        data: IncidentPostmortemVersion;
        props: DatabaseCommonInteractionProps;
      }) => {
        created.push(createBy);
        return createBy.data;
      }) as never);

    await IncidentPostmortemVersionService.keepEditingSessionVersion({
      projectId: PROJECT_ID,
      incidentId: INCIDENT_ID,
      markdown: `${NOTE}\n\nWhat the session wrote.`,
      editorUserIds: [new ObjectID(MAYA.toUpperCase()), new ObjectID(ANA)],
      lastEditedByUserId: new ObjectID(ANA),
    });

    expect(created).toHaveLength(1);
    expect(created[0]!.data.projectId).toEqual(PROJECT_ID);
    expect(created[0]!.data.incidentId).toEqual(INCIDENT_ID);
    expect(created[0]!.data.kind).toBe(PostmortemVersionKind.EditingSession);
    expect(created[0]!.data.markdown).toBe(
      `${NOTE}\n\nWhat the session wrote.`,
    );
    expect(created[0]!.data.editorUserIds).toEqual([MAYA, ANA]);
    expect(created[0]!.props).toEqual({
      isRoot: true,
      tenantId: PROJECT_ID,
      userId: new ObjectID(ANA),
    });
  });

  test("its hooks keep what it was handed: an editing session's, its Markdown and its editors", async () => {
    // keepEditingSessionVersion's create, through the real create hook.
    const data: IncidentPostmortemVersion = version({
      kind: PostmortemVersionKind.EditingSession,
      markdown: "What the session left.",
      editorUserIds: [MAYA, ANA],
    });

    await keep(data, {
      isRoot: true,
      tenantId: PROJECT_ID,
      userId: new ObjectID(ANA),
    });

    expect(data.kind).toBe(PostmortemVersionKind.EditingSession);
    expect(data.markdown).toBe("What the session left.");
    expect(data.editorUserIds).toEqual([MAYA, ANA]);
  });
});

describe("reading the postmortem as it is now", () => {
  test("the live document when there is one, the note when there is not", async () => {
    liveState = encodeYDocState(createYDocFromMarkdown("## Live"));
    await expect(
      IncidentPostmortemVersionService.readPostmortemMarkdown(INCIDENT_ID),
    ).resolves.toBe("## Live");

    liveState = null;
    await expect(
      IncidentPostmortemVersionService.readPostmortemMarkdown(INCIDENT_ID),
    ).resolves.toBe(NOTE);
  });
});

describe("who reads and deletes versions", () => {
  test("a person: only the versions of incidents they may read", async () => {
    const findBy: FindBy<IncidentPostmortemVersion> = {
      query: { incidentId: INCIDENT_ID },
      props: MAYA_PROPS,
      limit: 10,
      skip: 0,
    } as FindBy<IncidentPostmortemVersion>;
    const deleteBy: DeleteBy<IncidentPostmortemVersion> = {
      query: { incidentId: INCIDENT_ID },
      props: MAYA_PROPS,
      limit: 10,
      skip: 0,
    } as DeleteBy<IncidentPostmortemVersion>;

    await hooks.onBeforeFind(findBy);
    await hooks.onBeforeDelete(deleteBy);

    expect((findBy.query as Record<string, unknown>)["incidentId"]).not.toEqual(
      INCIDENT_ID,
    );
    expect(
      (deleteBy.query as Record<string, unknown>)["incidentId"],
    ).not.toEqual(INCIDENT_ID);
    expect(
      IncidentPostmortemVersionService.getColumnsReadHooksNarrowBy(),
    ).toEqual(["incidentId"]);
  });
});
