import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import URL from "../../../../Types/API/URL";
import { JSONObject } from "../../../../Types/JSON";
import API from "../../../../Utils/API";
import { WorkspaceChannelTopicFormat } from "../../../../Utils/Workspace/WorkspaceChannelTopicText";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import {
  WorkspaceChannelTopicNow,
  WorkspaceChannelTopicProvider,
} from "../WorkspaceChannelTopicProvider";
import SlackRefusal from "./SlackRefusal";

// What Slack escapes in text, and how (Slack's "Escaping text").
const SLACK_ESCAPES: Readonly<Record<string, string>> = {
  "&": "&amp;",
  "<": "&lt;",
  ">": "&gt;",
};

// And back: the character each escape stands for.
const SLACK_UNESCAPES: Readonly<Record<string, string>> = {
  amp: "&",
  lt: "<",
  gt: ">",
};

const SLACK_ESCAPED_CHARACTER: RegExp = /[&<>]/g;
const SLACK_ESCAPE_SEQUENCE: RegExp = /&(amp|lt|gt);/g;
const WHITESPACE_RUN: RegExp = /\s+/g;

/*
 * A SLACK CHANNEL'S TOPIC (#13788): what its header shows beside its name.
 *
 * - conversations.info      the topic now, who set it, and whether the
 *                           channel is archived (channels:read,
 *                           groups:read)
 * - conversations.setTopic  sets it (channels:manage for a public channel,
 *                           groups:write for a private one)
 *
 * Every one of them is a scope the app asks for already
 * (app-manifest.json), so nothing here asks a workspace to install the app
 * again. Slack takes a topic of at most 250 characters and reads no
 * formatting in it; it shows the characters it escapes (&, < and >) as
 * typed, and a "<" left as it is could start a mention, so they are sent
 * escaped as Slack escapes them. Slack posts "set the channel topic" in the
 * channel each time, which is why WorkspaceChannelTopic changes a topic only
 * when what it says changes.
 */
export default class SlackChannelTopic {
  // The longest topic Slack takes (conversations.setTopic: too_long).
  public static readonly MAX_LENGTH: number = 250;

  // How long one call may take: SlackUtil.SLACK_API_TIMEOUT_MS.
  private static readonly TIMEOUT_IN_MS: number = 30_000;

  public static readonly FORMAT: WorkspaceChannelTopicFormat = {
    maxLength: SlackChannelTopic.MAX_LENGTH,
    escape: (text: string): string => {
      return SlackChannelTopic.escape(text);
    },
  };

  public static escape(text: string): string {
    return text.replace(SLACK_ESCAPED_CHARACTER, (character: string) => {
      return SLACK_ESCAPES[character] || character;
    });
  }

  // A topic as it reads: Slack's escapes undone, on one line.
  public static normalize(topic: string): string {
    return (topic || "")
      .replace(
        SLACK_ESCAPE_SEQUENCE,
        (sequence: string, name: string): string => {
          return SLACK_UNESCAPES[name] || sequence;
        },
      )
      .replace(WHITESPACE_RUN, " ")
      .trim();
  }

  /*
   * The channel's topic, and whether OneUptime's app set it (Slack names
   * who set a topic: its creator). Null for a channel that is archived, or
   * that OneUptime can no longer see - deleted, or a private one it was
   * taken out of (channel_not_found).
   */
  @CaptureSpan()
  public static async read(data: {
    authToken: string;
    channelId: string;
    botUserId?: string | undefined;
  }): Promise<WorkspaceChannelTopicNow | null> {
    let answer: JSONObject;

    try {
      answer = await SlackChannelTopic.call({
        authToken: data.authToken,
        method: "conversations.info",
        body: { channel: data.channelId },
      });
    } catch (err) {
      if (SlackRefusal.getCode(err) === "channel_not_found") {
        return null;
      }

      throw err;
    }

    const channel: JSONObject = (answer["channel"] || {}) as JSONObject;

    if (channel["is_archived"] === true) {
      return null;
    }

    const topic: JSONObject = (channel["topic"] || {}) as JSONObject;
    const value: string =
      typeof topic["value"] === "string" ? (topic["value"] as string) : "";
    const creator: string =
      typeof topic["creator"] === "string" ? (topic["creator"] as string) : "";

    return {
      topic: value,
      ...(data.botUserId && creator
        ? { isSetByOneUptime: creator === data.botUserId }
        : {}),
    };
  }

  @CaptureSpan()
  public static async write(data: {
    authToken: string;
    channelId: string;
    topic: string;
  }): Promise<void> {
    await SlackChannelTopic.call({
      authToken: data.authToken,
      method: "conversations.setTopic",
      body: { channel: data.channelId, topic: data.topic },
    });
  }

  public static getProvider(): WorkspaceChannelTopicProvider {
    return {
      format: SlackChannelTopic.FORMAT,
      normalize: SlackChannelTopic.normalize,
      read: SlackChannelTopic.read,
      write: SlackChannelTopic.write,
    };
  }

  /*
   * One Web API call: Slack's answer when it says ok, its refusal
   * (SlackRefusal) otherwise. Asked again, as Slack asks, when it is busy
   * (429 and its Retry-After) or briefly unreachable: nobody waits on a
   * topic.
   */
  private static async call(data: {
    authToken: string;
    method: string;
    body: JSONObject;
  }): Promise<JSONObject> {
    const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
      await API.post<JSONObject>({
        url: URL.fromString(`https://slack.com/api/${data.method}`),
        data: data.body,
        headers: {
          Authorization: `Bearer ${data.authToken}`,
          ["Content-Type"]: "application/x-www-form-urlencoded",
        },
        options: {
          retries: 3,
          exponentialBackoff: true,
          retryOnlyOnRetryableErrors: true,
          timeout: SlackChannelTopic.TIMEOUT_IN_MS,
        },
      });

    if (response instanceof HTTPErrorResponse) {
      throw SlackRefusal.fromHttpError(response);
    }

    const body: JSONObject = (response.jsonData || {}) as JSONObject;

    if (body["ok"] !== true) {
      throw SlackRefusal.fromAnswer(body);
    }

    return body;
  }
}
