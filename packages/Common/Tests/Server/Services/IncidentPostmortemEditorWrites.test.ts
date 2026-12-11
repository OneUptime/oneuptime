import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { IncidentFeedEventType } from "../../../Models/DatabaseModels/IncidentFeed";
import IncidentFeedService from "../../../Server/Services/IncidentFeedService";
import IncidentService from "../../../Server/Services/IncidentService";
import logger from "../../../Server/Utils/Logger";
import PostmortemCollaboration from "../../../Server/Utils/Realtime/PostmortemCollaboration";
import URL from "../../../Types/API/URL";
import { Blue500 } from "../../../Types/BrandColors";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { IncidentPostmortemStoredState } from "../../../Types/StatusPage/IncidentPostmortemPublication";

/*
 * AN INCIDENT'S POSTMORTEM NOTE, WRITTEN BY THE EDITOR OR ANYWHERE ELSE
 * (#12071).
 *
 *   - the postmortem editor writing back what people write together
 *     (WriteSource.PostmortemEditor) records nothing per save: its feed item
 *     is written once, when the editing session closes;
 *   - a note written anywhere else - the API, a template, OneUptime AI - is
 *     said in the feed as before, and merged into the live document, without
 *     holding the update up when that fails;
 *   - "Postmortem Note updated" (or "cleared") goes to the feed and the
 *     incident's channels, naming who wrote it.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const MAYA: ObjectID = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-000000000001");
const LINK: URL = URL.fromString(
  `https://oneuptime.example.com/dashboard/${PROJECT_ID.toString()}/incidents/${INCIDENT_ID.toString()}`,
);

type ApplyPostmortemUpdate = (data: {
  incidentId: ObjectID;
  projectId: ObjectID;
  incidentLabel: string;
  incidentLink: URL;
  userId: ObjectID | undefined;
  written: Record<string, unknown>;
  postmortemBeforeUpdate: IncidentPostmortemStoredState | undefined;
  isWrittenByPostmortemEditor: boolean;
}) => Promise<void>;

const applyPostmortemUpdate: ApplyPostmortemUpdate = (
  data: Parameters<ApplyPostmortemUpdate>[0],
): Promise<void> => {
  return (
    IncidentService as unknown as {
      applyPostmortemUpdate: ApplyPostmortemUpdate;
    }
  ).applyPostmortemUpdate(data);
};

// A postmortem the status page does not show: nothing to notify subscribers of.
const BEFORE: IncidentPostmortemStoredState = {
  postmortemNote: "## Summary\n\nThe disk filled up.",
  showPostmortemOnStatusPage: false,
};

let feedItems: Array<JSONObject>;
let merges: Array<{ projectId: ObjectID; incidentId: ObjectID; note: string }>;

beforeEach(() => {
  feedItems = [];
  merges = [];

  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((() => {
      return undefined;
    }) as never);
  }

  jest
    .spyOn(IncidentFeedService, "createIncidentFeedItem")
    .mockImplementation((async (data: JSONObject) => {
      feedItems.push(data);
    }) as never);

  jest
    .spyOn(PostmortemCollaboration, "onNoteWrittenElsewhere")
    .mockImplementation((async (data: {
      projectId: ObjectID;
      incidentId: ObjectID;
      note: string;
    }) => {
      merges.push(data);
    }) as never);

  jest
    .spyOn(IncidentService, "getIncidentLinkInDashboard")
    .mockResolvedValue(LINK as never);

  jest.spyOn(IncidentService, "getIncidentNumber").mockResolvedValue({
    number: 18,
    numberWithPrefix: "INC-18",
  } as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a postmortem note written", () => {
  const write: (data: {
    note: unknown;
    isWrittenByPostmortemEditor: boolean;
    before?: IncidentPostmortemStoredState | undefined;
  }) => Promise<void> = async (data: {
    note: unknown;
    isWrittenByPostmortemEditor: boolean;
    before?: IncidentPostmortemStoredState | undefined;
  }): Promise<void> => {
    await applyPostmortemUpdate({
      incidentId: INCIDENT_ID,
      projectId: PROJECT_ID,
      incidentLabel: "Incident INC-18",
      incidentLink: LINK,
      userId: MAYA,
      written: { postmortemNote: data.note },
      postmortemBeforeUpdate: "before" in data ? data.before : BEFORE,
      isWrittenByPostmortemEditor: data.isWrittenByPostmortemEditor,
    });
  };

  test("by the postmortem editor, writing back what people wrote together: no feed item, nothing merged", async () => {
    await write({
      note: "## Summary\n\nThe disk filled up.\n\nWe were paged.",
      isWrittenByPostmortemEditor: true,
    });

    expect(feedItems).toEqual([]);
    expect(merges).toEqual([]);
  });

  test("anywhere else: said in the feed as its writer, and merged into the live document", async () => {
    const note: string = "## Summary\n\nThe replica's disk filled up.";

    await write({ note: note, isWrittenByPostmortemEditor: false });

    expect(feedItems).toHaveLength(1);
    expect(feedItems[0]!["incidentId"]).toEqual(INCIDENT_ID);
    expect(feedItems[0]!["projectId"]).toEqual(PROJECT_ID);
    expect(feedItems[0]!["userId"]).toEqual(MAYA);
    expect(feedItems[0]!["incidentFeedEventType"]).toBe(
      IncidentFeedEventType.PostmortemNote,
    );
    expect(String(feedItems[0]!["feedInfoInMarkdown"])).toContain(
      `**📘 Postmortem Note updated for [Incident INC-18](${LINK.toString()})**`,
    );
    // One line and a link to the Postmortem tab, never the note (#13778).
    expect(String(feedItems[0]!["feedInfoInMarkdown"])).toContain(
      `[View postmortem](${LINK.toString()}/postmortem)`,
    );
    expect(String(feedItems[0]!["feedInfoInMarkdown"])).not.toContain(
      "The replica's disk filled up.",
    );

    expect(merges).toEqual([
      { projectId: PROJECT_ID, incidentId: INCIDENT_ID, note: note },
    ]);
  });

  test("cleared anywhere else: the feed says it was cleared, and the document is merged with nothing", async () => {
    await write({ note: "", isWrittenByPostmortemEditor: false });

    expect(String(feedItems[0]!["feedInfoInMarkdown"])).toContain(
      `**📘 Postmortem Note cleared for [Incident INC-18](${LINK.toString()})**`,
    );
    expect(merges).toEqual([
      { projectId: PROJECT_ID, incidentId: INCIDENT_ID, note: "" },
    ]);
  });

  test("the same note written again, by anyone: nothing said, nothing merged", async () => {
    for (const isWrittenByPostmortemEditor of [true, false]) {
      await write({
        note: BEFORE.postmortemNote,
        isWrittenByPostmortemEditor: isWrittenByPostmortemEditor,
      });
    }

    expect(feedItems).toEqual([]);
    expect(merges).toEqual([]);
  });

  test("a merge that fails never holds the update up: logged, and the feed still written", async () => {
    jest
      .spyOn(PostmortemCollaboration, "onNoteWrittenElsewhere")
      .mockRejectedValue(new Error("The document's row is locked.") as never);

    await expect(
      write({ note: "## From the API", isWrittenByPostmortemEditor: false }),
    ).resolves.toBeUndefined();

    // The rejection is caught once it settles.
    for (let index: number = 0; index < 10; index++) {
      await Promise.resolve();
    }

    expect(feedItems).toHaveLength(1);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(
        "Merging a postmortem note into its live document failed",
      ),
      {
        projectId: PROJECT_ID.toString(),
        incidentId: INCIDENT_ID.toString(),
      },
    );
  });

  test("an incident the read before the write did not see: a note written anywhere else is new, and merged", async () => {
    await write({
      note: "## Summary",
      isWrittenByPostmortemEditor: false,
      before: undefined,
    });

    expect(feedItems).toHaveLength(1);
    expect(merges).toHaveLength(1);
  });
});

describe("the feed item an editing session leaves", () => {
  test("names the incident by its number and links to it, as whoever edited last, and goes to its channels", async () => {
    await IncidentService.writePostmortemNoteFeedItem({
      incidentId: INCIDENT_ID,
      projectId: PROJECT_ID,
      note: "## Summary\n\nWritten together.",
      userId: MAYA,
    });

    expect(IncidentService.getIncidentNumber).toHaveBeenCalledWith({
      incidentId: INCIDENT_ID,
    });
    expect(feedItems).toHaveLength(1);
    expect(feedItems[0]).toMatchObject({
      incidentId: INCIDENT_ID,
      projectId: PROJECT_ID,
      incidentFeedEventType: IncidentFeedEventType.PostmortemNote,
      displayColor: Blue500,
      userId: MAYA,
      workspaceNotification: { sendWorkspaceNotification: true },
    });
    expect(String(feedItems[0]!["feedInfoInMarkdown"])).toContain(
      `**📘 Postmortem Note updated for [Incident INC-18](${LINK.toString()})**`,
    );
    expect(String(feedItems[0]!["feedInfoInMarkdown"])).toContain(
      `[View postmortem](${LINK.toString()}/postmortem)`,
    );
    expect(String(feedItems[0]!["feedInfoInMarkdown"])).not.toContain(
      "Written together.",
    );
  });

  test("an incident without a prefixed number is named by its number", async () => {
    jest.spyOn(IncidentService, "getIncidentNumber").mockResolvedValue({
      number: 7,
      numberWithPrefix: null,
    } as never);

    await IncidentService.writePostmortemNoteFeedItem({
      incidentId: INCIDENT_ID,
      projectId: PROJECT_ID,
      note: "",
      userId: undefined,
    });

    expect(String(feedItems[0]!["feedInfoInMarkdown"])).toContain(
      `**📘 Postmortem Note cleared for [Incident #7](${LINK.toString()})**`,
    );
    expect(String(feedItems[0]!["feedInfoInMarkdown"])).toContain(
      `The postmortem has no note now. [View postmortem](${LINK.toString()}/postmortem)`,
    );
    expect(feedItems[0]!["userId"]).toBeUndefined();
  });

  test("handed the incident's name and link, it reads neither", async () => {
    await IncidentService.writePostmortemNoteFeedItem({
      incidentId: INCIDENT_ID,
      projectId: PROJECT_ID,
      note: "## Summary",
      userId: MAYA,
      incidentLabel: "Incident INC-99",
      incidentLink: LINK,
    });

    expect(IncidentService.getIncidentNumber).not.toHaveBeenCalled();
    expect(IncidentService.getIncidentLinkInDashboard).not.toHaveBeenCalled();
    expect(String(feedItems[0]!["feedInfoInMarkdown"])).toContain(
      "[Incident INC-99]",
    );
  });
});
