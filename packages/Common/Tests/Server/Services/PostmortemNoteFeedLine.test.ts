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
import IncidentService, {
  Service as IncidentServiceClass,
} from "../../../Server/Services/IncidentService";
import SlackUtil from "../../../Server/Utils/Workspace/Slack/Slack";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

/*
 * A postmortem note's feed item is one line and a link to the incident's
 * Postmortem tab, never the note (#13704, #13778). The note runs to pages:
 * placed in the feed it buried the incident's timeline, and posted to the
 * incident's Slack channel it filled screens with tables and sections chat
 * shows badly. Who wrote it and when, the feed says already.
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
const POSTMORTEM_LINK: string = `${LINK.toString()}/postmortem`;

// A postmortem as long as the ones the issue was about, pasted from Jira.
const LONG_NOTE: string = [
  "### **Executive Summary**",
  "",
  "Checkout returned errors for 12 minutes after a bad deploy.",
  "",
  "| Key | Owner | Status |",
  "| --- | --- | --- |",
  ...Array.from({ length: 200 }, (_: unknown, index: number): string => {
    return `| [<u>OPS-${index}</u>](https://jira.example.com/browse/OPS-${index}) | Maya | Open |`;
  }),
  "",
  "## Timeline",
  "",
  "Lorem ipsum dolor sit amet. ".repeat(500),
].join("\n");

describe("the words of a postmortem note's feed item", () => {
  test("an updated note: what happened, for which incident, and a link to its Postmortem tab", () => {
    expect(
      IncidentServiceClass.getPostmortemNoteFeedMarkdown({
        hasNote: true,
        incidentLabel: "Incident INC-18",
        incidentLink: LINK,
      }),
    ).toBe(
      `**📘 Postmortem Note updated for [Incident INC-18](${LINK.toString()})**\n\n[View postmortem](${POSTMORTEM_LINK})`,
    );
  });

  test("a cleared note says so, with the same link", () => {
    expect(
      IncidentServiceClass.getPostmortemNoteFeedMarkdown({
        hasNote: false,
        incidentLabel: "Incident INC-18",
        incidentLink: LINK,
      }),
    ).toBe(
      `**📘 Postmortem Note cleared for [Incident INC-18](${LINK.toString()})**\n\nThe postmortem has no note now. [View postmortem](${POSTMORTEM_LINK})`,
    );
  });

  test("the incident's name is text: nothing in it acts as Markdown", () => {
    const markdown: string = IncidentServiceClass.getPostmortemNoteFeedMarkdown(
      {
        hasNote: true,
        incidentLabel: "Incident *INC-18*](https://evil.example)",
        incidentLink: LINK,
      },
    );

    expect(markdown).not.toContain("](https://evil.example)");
    expect(markdown).toContain(`[View postmortem](${POSTMORTEM_LINK})`);
  });

  test("the link goes to the Postmortem tab of an incident linked with a trailing slash too", () => {
    const markdown: string = IncidentServiceClass.getPostmortemNoteFeedMarkdown(
      {
        hasNote: true,
        incidentLabel: "Incident INC-18",
        incidentLink: URL.fromString(`${LINK.toString()}/`),
      },
    );

    expect(markdown).toContain(`[View postmortem](${POSTMORTEM_LINK})`);
  });
});

describe("writePostmortemNoteFeedItem", () => {
  let feedItems: Array<JSONObject>;

  beforeEach(() => {
    feedItems = [];

    jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockImplementation(async (item: unknown) => {
        feedItems.push(item as JSONObject);

        return undefined as never;
      });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a long note is never in the feed or its channels: one line and a link", async () => {
    await IncidentService.writePostmortemNoteFeedItem({
      incidentId: INCIDENT_ID,
      projectId: PROJECT_ID,
      note: LONG_NOTE,
      userId: MAYA,
      incidentLabel: "Incident INC-18",
      incidentLink: LINK,
    });

    expect(feedItems).toHaveLength(1);

    const markdown: string = String(feedItems[0]!["feedInfoInMarkdown"]);

    expect(markdown.length).toBeLessThan(400);
    expect(markdown).not.toContain("Executive Summary");
    expect(markdown).not.toContain("OPS-1");
    expect(markdown).toContain(`[View postmortem](${POSTMORTEM_LINK})`);
    expect(feedItems[0]!["moreInformationInMarkdown"]).toBeUndefined();
    expect(feedItems[0]!["incidentFeedEventType"]).toBe(
      IncidentFeedEventType.PostmortemNote,
    );
    // Who wrote it is the feed item's own: the feed and its channels name them.
    expect(feedItems[0]!["userId"]).toEqual(MAYA);
    expect(feedItems[0]!["workspaceNotification"]).toEqual({
      sendWorkspaceNotification: true,
    });
  });

  test("in Slack it is one short message with a link to the postmortem", async () => {
    await IncidentService.writePostmortemNoteFeedItem({
      incidentId: INCIDENT_ID,
      projectId: PROJECT_ID,
      note: LONG_NOTE,
      userId: MAYA,
      incidentLabel: "Incident INC-18",
      incidentLink: LINK,
    });

    const slack: string = SlackUtil.slackify(
      String(feedItems[0]!["feedInfoInMarkdown"]),
    );

    expect(slack).toContain(`<${POSTMORTEM_LINK}|View postmortem>`);
    expect(slack).toContain(`<${LINK.toString()}|Incident INC-18>`);
    expect(slack).not.toContain("|Open");
    expect(slack.length).toBeLessThan(400);
  });

  test("a note of whitespace is cleared", async () => {
    await IncidentService.writePostmortemNoteFeedItem({
      incidentId: INCIDENT_ID,
      projectId: PROJECT_ID,
      note: "  \n\n ",
      userId: MAYA,
      incidentLabel: "Incident INC-18",
      incidentLink: LINK,
    });

    expect(String(feedItems[0]!["feedInfoInMarkdown"])).toContain(
      "Postmortem Note cleared",
    );
  });
});
