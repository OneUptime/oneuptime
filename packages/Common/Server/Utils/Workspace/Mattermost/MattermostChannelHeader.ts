import HTTPMethod from "../../../../Types/API/HTTPMethod";
import { JSONObject } from "../../../../Types/JSON";
import { mdText } from "../../../../Utils/Markdown/FeedMarkdown";
import { WorkspaceChannelTopicFormat } from "../../../../Utils/Workspace/WorkspaceChannelTopicText";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import {
  WorkspaceChannelTopicNow,
  WorkspaceChannelTopicProvider,
} from "../WorkspaceChannelTopicProvider";
import MattermostUtil from "./Mattermost";
import MattermostConnection, {
  MattermostConnectionData,
} from "./MattermostConnection";

const WHITESPACE_RUN: RegExp = /\s+/g;

/*
 * A MATTERMOST CHANNEL'S HEADER (#13788): the line under the channel's name,
 * Mattermost's twin of a Slack channel's topic.
 *
 * - GET /api/v4/channels/{id}         the header now, and whether the channel
 *                                     is archived
 * - PUT /api/v4/channels/{id}/patch   sets it
 *
 * The bot created the channel and is in it, which is what Mattermost asks
 * of whoever changes a channel's header (manage_public_channel_properties
 * or manage_private_channel_properties, which every member of a channel
 * has unless an admin took them away). Mattermost reads Markdown and
 * mentions in a header, so the text is escaped as Markdown and its "@"s are
 * broken, as in every post: it reads as written and notifies nobody.
 * Mattermost does not say who set a header, so whether it is still the one
 * OneUptime set is told by the header OneUptime remembers setting
 * (WorkspaceChannelTopic).
 */
export default class MattermostChannelHeader {
  // The longest header Mattermost takes.
  public static readonly MAX_LENGTH: number = 1024;

  public static readonly FORMAT: WorkspaceChannelTopicFormat = {
    maxLength: MattermostChannelHeader.MAX_LENGTH,
    escape: (text: string): string => {
      return MattermostChannelHeader.escape(text);
    },
  };

  // As every post places text: mdText escapes it for the start of a line.
  public static escape(text: string): string {
    return MattermostUtil.neutralizeMentions(mdText`${text}`.toString());
  }

  // A header as it reads, on one line.
  public static normalize(header: string): string {
    return (header || "").replace(WHITESPACE_RUN, " ").trim();
  }

  /*
   * The channel's header. Null for a channel that is archived, deleted, or
   * that the bot can no longer see.
   */
  @CaptureSpan()
  public static async read(data: {
    authToken: string;
    channelId: string;
  }): Promise<WorkspaceChannelTopicNow | null> {
    const connection: MattermostConnectionData =
      MattermostConnection.fromAuthToken(data.authToken);
    const channelId: string = MattermostConnection.assertMattermostId(
      data.channelId,
      "channel",
    );

    let channel: JSONObject;

    try {
      channel = await MattermostUtil.callServer<JSONObject>({
        ...connection,
        method: HTTPMethod.GET,
        path: `/api/v4/channels/${channelId}`,
        retry: true,
      });
    } catch (err) {
      if (
        MattermostUtil.isNotFoundError(err) ||
        MattermostUtil.isForbiddenError(err)
      ) {
        return null;
      }

      throw err;
    }

    const deletedAt: unknown = channel["delete_at"];

    if (typeof deletedAt === "number" && deletedAt > 0) {
      return null;
    }

    return {
      topic:
        typeof channel["header"] === "string"
          ? (channel["header"] as string)
          : "",
    };
  }

  @CaptureSpan()
  public static async write(data: {
    authToken: string;
    channelId: string;
    topic: string;
  }): Promise<void> {
    const connection: MattermostConnectionData =
      MattermostConnection.fromAuthToken(data.authToken);
    const channelId: string = MattermostConnection.assertMattermostId(
      data.channelId,
      "channel",
    );

    // Setting the same header twice sets it once: it may be asked again.
    await MattermostUtil.callServer<JSONObject>({
      ...connection,
      method: HTTPMethod.PUT,
      path: `/api/v4/channels/${channelId}/patch`,
      body: { header: data.topic },
      retry: true,
    });
  }

  public static getProvider(): WorkspaceChannelTopicProvider {
    return {
      format: MattermostChannelHeader.FORMAT,
      normalize: MattermostChannelHeader.normalize,
      read: MattermostChannelHeader.read,
      write: MattermostChannelHeader.write,
    };
  }
}
