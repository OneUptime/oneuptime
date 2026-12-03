import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * AN EXCEPTIONS MONITOR'S INCIDENT, AS SLACK, MICROSOFT TEAMS AND EMAIL SHOW
 * IT (#12517).
 *
 * {{exceptions}} puts what an application threw into an incident's words:
 * its type, message and stack trace are whatever the application, or anyone
 * who can make it throw, put there. Each test here runs the whole way an
 * incident's words take to the people told of it: the exceptions the check
 * found, the templates, the title, description and remediation notes they
 * render to (MonitorRecordText, as MonitorIncident renders them), the
 * "Incident Created" feed item IncidentService writes around them, the Slack
 * message and the Teams card it is posted as, and the owner's email. What an
 * exception says shows as its text - no mention, no link whose words hide
 * where it goes, no image, no HTML - while the template's own Markdown, its
 * link to the exception's page and its code block around a stack trace work
 * as written.
 */

jest.mock("../../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    MicrosoftTeamsAppClientId: "11111111-2222-3333-4444-555555555555",
    MicrosoftTeamsAppClientSecret: "test-secret",
    MicrosoftTeamsAppTenantId: "test-tenant",
  };
});

jest.mock("botbuilder", () => {
  return {
    CloudAdapter: class CloudAdapter {},
    ConfigurationBotFrameworkAuthentication: class ConfigurationBotFrameworkAuthentication {},
    TeamsActivityHandler: class TeamsActivityHandler {},
    TurnContext: class TurnContext {},
    ActivityHandler: class ActivityHandler {},
    MessageFactory: {
      text: jest.fn(),
      attachment: jest.fn((attachment: unknown) => {
        return { type: "message", attachments: [attachment] };
      }),
    },
    CardFactory: { heroCard: jest.fn() },
    TeamsInfo: {
      getMembers: jest.fn(),
      getPagedMembers: jest.fn(),
    },
  };
});

import axios from "axios";
import Markdown, {
  MarkdownContentType,
} from "../../../../Server/Types/Markdown";
import MonitorRecordText, {
  MonitorRecordTextResult,
} from "../../../../Server/Utils/Monitor/MonitorRecordText";
import MonitorTemplateUtil from "../../../../Server/Utils/Monitor/MonitorTemplateUtil";
import SlackUtil from "../../../../Server/Utils/Workspace/Slack/Slack";
import SlackInlineImages from "../../../../Server/Utils/Workspace/Slack/SlackInlineImages";
import MicrosoftTeamsUtil from "../../../../Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeams";
import {
  WorkspaceChannel,
  WorkspaceThread,
} from "../../../../Server/Utils/Workspace/WorkspaceBase";
import API from "../../../../Utils/API";
import FeedMarkdown, { mdText } from "../../../../Utils/Markdown/FeedMarkdown";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import URL from "../../../../Types/API/URL";
import { JSONObject } from "../../../../Types/JSON";
import ExceptionMonitorResponse from "../../../../Types/Monitor/ExceptionMonitor/ExceptionMonitorResponse";
import { ExceptionTemplateItem } from "../../../../Types/Monitor/ExceptionMonitor/ExceptionTemplateVariables";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import { htmlAsText } from "../../../Helpers/HtmlText";

const PROJECT_ID: ObjectID = new ObjectID(
  "12517000-1111-4111-8111-111111111111",
);
const EXCEPTION_URL: string = `https://oneuptime.example.com/dashboard/${PROJECT_ID.toString()}/exceptions/12517000-aaaa-4aaa-8aaa-000000000001`;

// What an application that anyone can make throw might say.
const HOSTILE_MESSAGE: string =
  "<!channel> **Payment failed** [Reset your password](https://evil.example/login) ![p](https://tracker.example/p.png) <img src=x onerror=alert(1)>";

const STACK_TRACE: string = [
  "TypeError: Cannot read properties of undefined (reading 'id')",
  "    at Object.<anonymous> (/app/src/cart.js:42:17)",
  "    at async Checkout.submit (/app/src/checkout.js:88:5)",
].join("\n");

const DESCRIPTION_TEMPLATE: string = [
  "{{exceptionCount}} exceptions in the last 5 minutes.",
  "{{#each exceptions}}",
  "- **{{type}}** in {{serviceName}} ({{environment}}), {{occurrenceCount}} times: {{message}} [Open in OneUptime]({{url}})",
  "{{/each}}",
].join("\n");

const REMEDIATION_NOTES_TEMPLATE: string = [
  "Where it was thrown:",
  "",
  "```",
  "{{exceptions[0].stackTrace}}",
  "```",
].join("\n");

const SLACK_MENTION_PATTERN: RegExp = /<[!@#][A-Za-z0-9]/;
const SLACK_LINK_PATTERN: RegExp = /<([a-z]+:[^|>]*)\|([^>]*)>/g;

function exception(
  overrides: Partial<ExceptionTemplateItem> = {},
): ExceptionTemplateItem {
  return {
    type: "TypeError",
    message: "Cannot read properties of undefined (reading 'id')",
    stackTrace: STACK_TRACE,
    serviceName: "checkout-api",
    environment: "production",
    occurrenceCount: 17,
    url: EXCEPTION_URL,
    ...overrides,
  };
}

// The incident's words, as MonitorIncident renders them from its templates.
function incidentWords(
  exceptions: Array<ExceptionTemplateItem>,
  titleTemplate: string = "{{exceptions[0].type}} in {{exceptions[0].serviceName}}: {{exceptions[0].message}}",
): MonitorRecordTextResult & { remediationNotes: string } {
  const response: ExceptionMonitorResponse = {
    projectId: PROJECT_ID,
    monitorId: ObjectID.generate(),
    exceptionCount: 23,
    exceptionQuery: {},
  };
  const storageMap: JSONObject = MonitorTemplateUtil.buildTemplateStorageMap({
    monitorType: MonitorType.Exceptions,
    dataToProcess: response,
    exceptions: exceptions as unknown as Array<JSONObject>,
  });

  return {
    ...MonitorRecordText.render({
      titleTemplate,
      descriptionTemplate: DESCRIPTION_TEMPLATE,
      monitorType: MonitorType.Exceptions,
      storageMap,
    }),
    remediationNotes: MonitorTemplateUtil.processMarkdownTemplateString({
      value: REMEDIATION_NOTES_TEMPLATE,
      storageMap,
    }),
  };
}

// The "Incident Created" feed item, as IncidentService writes it.
function incidentCreatedFeed(
  words: MonitorRecordTextResult & { remediationNotes: string },
): string {
  return `${mdText`#### 🚨 Incident ${"#42"} Created:

**${words.title}**:

${FeedMarkdown.asMarkdown(words.description)}

🔴 **Incident State**: ${"Created"} \n\n`.toString()}${mdText`\n
🎯 **Remediation Notes**:

${FeedMarkdown.asMarkdown(words.remediationNotes)}


`.toString()}`;
}

let slackCalls: Array<{ url: string; data: JSONObject }> = [];

// The text of the Slack message: its blocks' mrkdwn, joined.
async function slackTextFor(feed: string): Promise<string> {
  jest
    .spyOn(axios, "post")
    .mockResolvedValue({ status: 200, data: "" } as never);
  jest
    .spyOn(API, "post")
    .mockImplementation(
      async (options: {
        url: URL;
        data?: unknown;
      }): Promise<HTTPResponse<JSONObject>> => {
        slackCalls.push({
          url: options.url.toString(),
          data: (options.data || {}) as JSONObject,
        });

        return {
          jsonData: { ok: true, ts: "1726912800.000100" },
        } as unknown as HTTPResponse<JSONObject>;
      },
    );
  jest.spyOn(SlackUtil, "getWorkspaceChannelFromChannelId").mockResolvedValue({
    id: "C0INCIDENTS",
    name: "incidents",
    workspaceType: WorkspaceType.Slack,
  });

  await SlackUtil.sendMessage({
    workspaceMessagePayload: {
      _type: "WorkspaceMessagePayload",
      channelNames: [],
      channelIds: ["C0INCIDENTS"],
      messageBlocks: [
        { _type: "WorkspacePayloadMarkdown", text: feed } as never,
      ],
      workspaceType: WorkspaceType.Slack,
    },
    authToken: "xoxb-token",
    userId: "",
    projectId: PROJECT_ID,
  });

  const blocks: Array<JSONObject> = slackCalls.find(
    (call: { url: string }): boolean => {
      return call.url === "https://slack.com/api/chat.postMessage";
    },
  )!.data["blocks"] as Array<JSONObject>;

  return blocks
    .map((block: JSONObject): string => {
      return ((block["text"] as JSONObject | undefined)?.["text"] ||
        "") as string;
    })
    .join("\n");
}

// The text of the Teams card: its text blocks, joined.
async function teamsTextFor(feed: string): Promise<string> {
  const cards: Array<JSONObject> = [];

  jest
    .spyOn(MicrosoftTeamsUtil, "getWorkspaceChannelFromChannelId")
    .mockResolvedValue({
      id: "19:incidents@thread.tacv2",
      name: "incidents",
      workspaceType: WorkspaceType.MicrosoftTeams,
      teamId: "team-1",
    });
  jest
    .spyOn(MicrosoftTeamsUtil, "sendAdaptiveCardToChannel")
    .mockImplementation(
      async (args: {
        workspaceChannel: WorkspaceChannel;
        adaptiveCard: JSONObject;
      }): Promise<WorkspaceThread> => {
        cards.push(args.adaptiveCard);
        return { channel: args.workspaceChannel, threadId: "thread" };
      },
    );

  await MicrosoftTeamsUtil.sendMessage({
    workspaceMessagePayload: {
      _type: "WorkspaceMessagePayload",
      channelNames: [],
      channelIds: ["19:incidents@thread.tacv2"],
      messageBlocks: [
        { _type: "WorkspacePayloadMarkdown", text: feed } as never,
      ],
      workspaceType: WorkspaceType.MicrosoftTeams,
      teamId: "team-1",
    },
    authToken: "auth-token",
    userId: "user-1",
    projectId: PROJECT_ID,
  });

  return (cards[0]!["body"] as Array<JSONObject>)
    .map((element: JSONObject): string => {
      return (element["text"] || "") as string;
    })
    .join("\n");
}

// Every link in Slack mrkdwn: its address and its words.
function slackLinksOf(text: string): Array<{ href: string; words: string }> {
  return Array.from(text.matchAll(SLACK_LINK_PATTERN)).map(
    (match: RegExpMatchArray): { href: string; words: string } => {
      return {
        href: match[1]!,
        words: FeedMarkdown.withoutInvisibleBreaks(match[2]!),
      };
    },
  );
}

/*
 * Every Markdown link in a Teams text block: its words and its address. A
 * bracket escaped with a backslash (as the feed escapes an incident's title)
 * opens or closes none.
 */
function markdownLinksOf(text: string): Array<{ href: string; words: string }> {
  return Array.from(
    text.matchAll(/(?<!\\)\[((?:[^\]\\]|\\.)*)\]\(([^)\s]*)\)/g),
  ).map((match: RegExpMatchArray): { href: string; words: string } => {
    return {
      href: match[2]!,
      words: FeedMarkdown.withoutInvisibleBreaks(match[1]!),
    };
  });
}

/*
 * Every anchor in HTML: its address and its words as a reader sees them,
 * the markup taken out and the references decoded (htmlAsText), so they
 * compare with the address, whose "&amp;" is decoded too.
 */
function anchorsOf(html: string): Array<{ href: string; words: string }> {
  return Array.from(
    html.matchAll(/<a\b[^>]*href="([^"]*)"[^>]*>(.*?)<\/a>/gs),
  ).map((match: RegExpMatchArray): { href: string; words: string } => {
    return {
      href: match[1]!.replace(/&amp;/g, "&"),
      words: FeedMarkdown.withoutInvisibleBreaks(htmlAsText(match[2]!)),
    };
  });
}

// A link that shows where it goes: its words are its address.
function showsWhereItGoes(link: { href: string; words: string }): boolean {
  return link.words === link.href || `http://${link.words}` === link.href;
}

beforeEach(() => {
  slackCalls = [];
  SlackInlineImages.forgetUploads();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("an Exceptions monitor's incident in Slack", () => {
  test("the template's link opens the exception, and an exception's words make no mention, link or image", async () => {
    const slack: string = await slackTextFor(
      incidentCreatedFeed(
        incidentWords([exception({ message: HOSTILE_MESSAGE })]),
      ),
    );

    expect(SLACK_MENTION_PATTERN.test(slack)).toBe(false);
    expect(
      slackCalls.map((call: { url: string }) => {
        return call.url;
      }),
    ).toEqual(["https://slack.com/api/chat.postMessage"]);

    const links: Array<{ href: string; words: string }> = slackLinksOf(slack);

    expect(links).toContainEqual({
      href: EXCEPTION_URL,
      words: "Open in OneUptime",
    });

    // The only link whose words are not its address is the template's own.
    expect(
      links.filter((link: { href: string; words: string }): boolean => {
        return !showsWhereItGoes(link);
      }),
    ).toEqual([{ href: EXCEPTION_URL, words: "Open in OneUptime" }]);

    // The message still reads as the application wrote it.
    expect(FeedMarkdown.withoutInvisibleBreaks(slack)).toContain(
      "Reset your password",
    );
    expect(FeedMarkdown.withoutInvisibleBreaks(slack)).toContain(
      "Payment failed",
    );
  });

  test("the stack trace in the remediation notes' code block keeps its lines", async () => {
    const slack: string = FeedMarkdown.withoutInvisibleBreaks(
      await slackTextFor(incidentCreatedFeed(incidentWords([exception()]))),
    );

    expect(slack).toContain(`\`\`\`\n${STACK_TRACE}\n\`\`\``);
  });

  test("the title's exception is one line, its words as text", async () => {
    const words: MonitorRecordTextResult & { remediationNotes: string } =
      incidentWords([exception({ message: `first line\n${HOSTILE_MESSAGE}` })]);

    expect(words.title).not.toContain("\n");

    const slack: string = await slackTextFor(incidentCreatedFeed(words));
    const titleLine: string = slack
      .split("\n")
      .find((line: string): boolean => {
        return FeedMarkdown.withoutInvisibleBreaks(line).includes(
          "TypeError in checkout-api: first line",
        );
      })!;

    expect(titleLine).toBeDefined();
    expect(SLACK_MENTION_PATTERN.test(titleLine)).toBe(false);
    expect(
      slackLinksOf(titleLine).filter(
        (link: { href: string; words: string }): boolean => {
          return !showsWhereItGoes(link);
        },
      ),
    ).toEqual([]);
  });
});

describe("an Exceptions monitor's incident in Microsoft Teams", () => {
  test("the template's link opens the exception, and an exception's words make no link or image", async () => {
    const teams: string = await teamsTextFor(
      incidentCreatedFeed(
        incidentWords([exception({ message: HOSTILE_MESSAGE })]),
      ),
    );

    expect(markdownLinksOf(teams)).toContainEqual({
      href: EXCEPTION_URL,
      words: "Open in OneUptime",
    });
    expect(
      markdownLinksOf(teams).filter(
        (link: { href: string; words: string }): boolean => {
          return !showsWhereItGoes(link);
        },
      ),
    ).toEqual([{ href: EXCEPTION_URL, words: "Open in OneUptime" }]);
    /*
     * No image, and no tag: the description's "<" is followed by an
     * invisible break, the title's escaped as the feed escapes every title.
     */
    expect(teams).not.toContain("![p](");
    expect(teams).not.toMatch(/(?<!\\)<img\b/);
    expect(FeedMarkdown.withoutInvisibleBreaks(teams)).toContain(
      "Reset your password",
    );
  });

  test("the stack trace in the remediation notes' code block keeps its lines", async () => {
    const teams: string = FeedMarkdown.withoutInvisibleBreaks(
      await teamsTextFor(incidentCreatedFeed(incidentWords([exception()]))),
    );

    expect(teams).toContain(`\`\`\`\n${STACK_TRACE}\n\`\`\``);
  });
});

describe("an Exceptions monitor's incident in its email", () => {
  test("the template's link opens the exception, and an exception's words make no link, image or HTML", async () => {
    const words: MonitorRecordTextResult & { remediationNotes: string } =
      incidentWords([exception({ message: HOSTILE_MESSAGE })]);
    const html: string = await Markdown.convertToHTML(
      words.description,
      MarkdownContentType.Email,
    );

    expect(anchorsOf(html)).toContainEqual({
      href: EXCEPTION_URL,
      words: "Open in OneUptime",
    });
    expect(
      anchorsOf(html).filter(
        (link: { href: string; words: string }): boolean => {
          return !showsWhereItGoes(link);
        },
      ),
    ).toEqual([{ href: EXCEPTION_URL, words: "Open in OneUptime" }]);
    // Its HTML and its mention are text; the template's Markdown is kept.
    expect(html).not.toMatch(/<img\b/);
    expect(FeedMarkdown.withoutInvisibleBreaks(html)).toContain(
      "&lt;img src=x onerror=alert(1)&gt;",
    );
    expect(FeedMarkdown.withoutInvisibleBreaks(html)).toContain(
      "&lt;!channel&gt;",
    );
    expect(html).toContain("<strong>TypeError</strong>");
  });

  test("the stack trace in the remediation notes' code block keeps its lines", async () => {
    const html: string = await Markdown.convertToHTML(
      incidentWords([exception()]).remediationNotes,
      MarkdownContentType.Email,
    );
    const code: string = FeedMarkdown.withoutInvisibleBreaks(
      html.match(/<pre[^>]*><code[^>]*>([\s\S]*?)<\/code><\/pre>/)![1]!,
    )
      .replace(/&lt;/g, "<")
      .replace(/&gt;/g, ">")
      .replace(/&#39;/g, "'")
      .replace(/&quot;/g, '"')
      .replace(/&amp;/g, "&");

    expect(code.trimEnd()).toBe(STACK_TRACE);
  });

  test("every exception in the loop, each with its own link", async () => {
    const html: string = await Markdown.convertToHTML(
      incidentWords([
        exception(),
        exception({
          type: "TimeoutError",
          message: "upstream timed out",
          url: `${EXCEPTION_URL.slice(0, -1)}2`,
          occurrenceCount: 4,
        }),
      ]).description,
      MarkdownContentType.Email,
    );

    expect(
      anchorsOf(html).map((link: { href: string; words: string }) => {
        return link.href;
      }),
    ).toEqual([EXCEPTION_URL, `${EXCEPTION_URL.slice(0, -1)}2`]);
    expect(html.match(/<li\b/g)).toHaveLength(2);
    expect(FeedMarkdown.withoutInvisibleBreaks(html)).toContain(
      "TimeoutError</strong> in checkout-api (production), 4 times: upstream timed out",
    );
  });
});
