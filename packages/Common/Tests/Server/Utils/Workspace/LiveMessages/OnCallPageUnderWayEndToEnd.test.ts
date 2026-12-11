import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import HTTPResponse from "../../../../../Types/API/HTTPResponse";
import { OnCallPageChannel } from "../../../../../Types/OnCallDutyPolicy/OnCallPageChannel";
import { JSONObject } from "../../../../../Types/JSON";
import WorkspaceType from "../../../../../Types/Workspace/WorkspaceType";
import API from "../../../../../Utils/API";
import QuietChannelsWorld, {
  FeedEntry,
  NITIN,
  STATE_IDENTIFIED,
  WORKSPACE_RULE_ID,
} from "./QuietChannelsWorld";

jest.mock("../../../../../Server/Utils/Logger");

/*
 * A PAGE IS UNDER WAY UNTIL ITS PROVIDERS ANSWER (#13776), END TO END.
 *
 * A customer's incident feed said "On-call policy Payments paged Nitin via
 * SMS and email" and, in the same minute, "could not page Nitin via email":
 * the first read as a page that had reached Nitin by email, the second took
 * it back. The page's entry is written the moment its notifications are
 * handed to their senders - each is sent without waiting for its provider's
 * answer - so it cannot know whether they arrive.
 *
 * Here an incident's on-call run goes through OneUptime's real code - the
 * run's timeline and its hooks, each notification's own hooks, the feed,
 * the run's live message and SlackUtil - in QuietChannelsWorld's in-memory
 * database, with the senders answering after the page's step is marked
 * sent, as they do in production (sendersAnswerLater): PolicyX's first rule
 * pages Nitin by SMS and email; Twilio takes the SMS; the mail server
 * refuses the email. Wherever OneUptime tells of the page, nothing says the
 * email reached Nitin:
 *
 *   - the feed says the page is under way, then what became of the email;
 *   - the run's Execution Timeline ("Notified Via", which Who Was Told reads
 *     too) lists a channel once its provider takes it, so never the email;
 *   - the run's Slack message names the SMS alone.
 */

const SLACK_INCIDENT_CHANNEL: string = "C0INC8";

// The zero-width space Slack's bold and links are wrapped in, taken out.
const ZERO_WIDTH_SPACE: string = String.fromCharCode(0x200b);

// A feed entry that says the page reached Nitin, as the feed said before.
const PAGED_NITIN_PATTERN: RegExp = /\bpaged \*\*Nitin\*\*/;

interface SlackRequest {
  method: string;
  ts: string;
  text: string;
}

// The Slack API, as far as the run's message goes, recording every call.
class FakeSlack {
  public requests: Array<SlackRequest> = [];
  private nextTs: number = 1;

  public install(): void {
    jest.spyOn(API, "post").mockImplementation((async (data: {
      url: { toString: () => string };
      data: JSONObject;
    }): Promise<HTTPResponse<JSONObject>> => {
      const method: string = data.url.toString().split("/api/")[1] || "";
      const body: JSONObject = data.data || {};
      const blocks: Array<JSONObject> =
        (body["blocks"] as Array<JSONObject> | undefined) || [];

      let ts: string = String(body["ts"] || "");
      let answer: JSONObject = { ok: true };

      switch (method) {
        case "conversations.info":
          answer = {
            ok: true,
            channel: { id: body["channel"], name: "inc-inc-8" },
          };
          break;
        case "conversations.members":
          answer = {
            ok: true,
            members: ["B0BOT"],
            response_metadata: { next_cursor: "" },
          };
          break;
        case "chat.postMessage":
          ts = `1760000000.${String(this.nextTs++).padStart(6, "0")}`;
          answer = { ok: true, ts: ts, channel: body["channel"] };
          break;
        case "chat.update":
          answer = { ok: true, ts: ts, channel: body["channel"] };
          break;
        default:
          break;
      }

      this.requests.push({
        method: method,
        ts: ts,
        text: blocks
          .map((block: JSONObject): string => {
            return String(
              (block["text"] as JSONObject | undefined)?.["text"] || "",
            );
          })
          .join("\n")
          .split(ZERO_WIDTH_SPACE)
          .join(""),
      });

      return {
        jsonData: answer,
        data: answer,
      } as unknown as HTTPResponse<JSONObject>;
    }) as never);
  }

  // The run's message as it stands now: its last edit, or its post.
  public runMessageNow(): string {
    const posted: SlackRequest | undefined = this.requests.find(
      (request: SlackRequest): boolean => {
        return (
          request.method === "chat.postMessage" &&
          request.text.indexOf("See every step in OneUptime") !== -1
        );
      },
    );

    const edits: Array<SlackRequest> = this.requests.filter(
      (request: SlackRequest): boolean => {
        return request.method === "chat.update" && request.ts === posted?.ts;
      },
    );

    return (edits[edits.length - 1] || posted)?.text || "";
  }
}

let slack: FakeSlack;
let world: QuietChannelsWorld;

beforeEach(async () => {
  slack = new FakeSlack();
  slack.install();

  world = new QuietChannelsWorld({
    workspaces: [WorkspaceType.Slack],
    channels: {
      slack: {
        id: SLACK_INCIDENT_CHANNEL,
        name: "inc-inc-8",
        workspaceType: WorkspaceType.Slack,
        notificationRuleId: WORKSPACE_RULE_ID.toString(),
      },
    },
  });
  // The SMS and the email are still with their senders as the step is marked sent.
  world.sendersAnswerLater = true;
  world.install();

  await world.incidentCreated();
  await world.incidentState({
    to: STATE_IDENTIFIED,
    name: "Identified",
    isFirst: true,
  });

  // PolicyX's first rule, "fhirst": Nitin, on call in Primary cover.
  await world.startRun();
});

afterEach(() => {
  jest.restoreAllMocks();
});

// The entries about Nitin's page, with the policy's link taken out.
function nitinsEntries(): Array<string> {
  return world.feed
    .filter((entry: FeedEntry): boolean => {
      return entry.eventType === "OnCallPolicy";
    })
    .map((entry: FeedEntry): string => {
      return entry.markdown.replace(/\*\*\[PolicyX\]\([^)]*\)\*\*/g, "PolicyX");
    })
    .filter((markdown: string): boolean => {
      return markdown.indexOf("**Nitin**") !== -1;
    });
}

// Nitin's line in the run's Slack message.
function nitinsLineInSlack(): string {
  return (
    slack
      .runMessageNow()
      .split("\n")
      .find((line: string): boolean => {
        return line.indexOf("*Nitin*") !== -1;
      }) || ""
  );
}

const LEVEL: string = "**fhirst** (Level 1 of 3, schedule **Primary cover**)";

describe("Nitin's page goes out by SMS and email, before either provider answers", () => {
  test("the feed says PolicyX is paging Nitin via SMS and email: under way, not known to have reached them", () => {
    expect(nitinsEntries()).toEqual([
      `On-call policy PolicyX is paging **Nitin** via SMS and email at ${LEVEL}.`,
    ]);
  });

  test("the Execution Timeline lists no channel yet: neither has gone out", () => {
    expect(world.notifiedVia(NITIN)).toEqual([]);
  });

  test("the Slack message says Nitin was paged, by nothing yet", () => {
    expect(nitinsLineInSlack()).toContain("paged once");
    expect(nitinsLineInSlack()).not.toContain(" by ");
  });

  describe("Twilio takes the SMS, and the mail server refuses the email", () => {
    beforeEach(async () => {
      await world.providerTakes(NITIN, "userSmsId");
      await world.failNotification(NITIN, "userEmailId");
    });

    test("the feed: the page under way, then what became of the email - and never that the email reached Nitin", () => {
      expect(nitinsEntries()).toEqual([
        `On-call policy PolicyX is paging **Nitin** via SMS and email at ${LEVEL}.`,
        `On-call policy PolicyX could not page **Nitin** via email at ${LEVEL}.`,
      ]);

      for (const markdown of nitinsEntries()) {
        expect(markdown).not.toMatch(PAGED_NITIN_PATTERN);
      }
    });

    test("the feed never says why the email could not be sent", () => {
      expect(nitinsEntries().join("\n")).not.toContain("refused");
    });

    test("the Execution Timeline lists the SMS alone: the email never went out", () => {
      expect(world.notifiedVia(NITIN)).toEqual([OnCallPageChannel.SMS]);
    });

    test("the Slack message names the SMS alone", () => {
      expect(nitinsLineInSlack()).toContain("paged once · by SMS");
      expect(nitinsLineInSlack()).not.toContain("email");
    });

    describe("and Nitin acknowledges from the SMS", () => {
      beforeEach(async () => {
        await world.acknowledge(NITIN, "userSmsId");
      });

      test("the whole story, in order: paging via SMS and email, the email could not be sent, acknowledged via SMS", () => {
        expect(nitinsEntries()).toEqual([
          `On-call policy PolicyX is paging **Nitin** via SMS and email at ${LEVEL}.`,
          `On-call policy PolicyX could not page **Nitin** via email at ${LEVEL}.`,
          `**Nitin** acknowledged the page from on-call policy PolicyX at ${LEVEL} via SMS.`,
        ]);
      });
    });
  });

  describe("the mail server refuses the email before Twilio answers", () => {
    beforeEach(async () => {
      await world.failNotification(NITIN, "userEmailId");
    });

    test("the Execution Timeline still lists nothing: the SMS is on its way, the email never went", () => {
      expect(world.notifiedVia(NITIN)).toEqual([]);
    });

    test("once Twilio takes the SMS, it is listed", async () => {
      await world.providerTakes(NITIN, "userSmsId");

      expect(world.notifiedVia(NITIN)).toEqual([OnCallPageChannel.SMS]);
    });
  });
});
