import HTTPMethod from "../../../../Types/API/HTTPMethod";
import { JSONObject } from "../../../../Types/JSON";
import {
  PLAIN_TOPIC_TEXT,
  WorkspaceChannelTopicFormat,
} from "../../../../Utils/Workspace/WorkspaceChannelTopicText";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import {
  WorkspaceChannelTopicNow,
  WorkspaceChannelTopicProvider,
} from "../WorkspaceChannelTopicProvider";
import MatrixUtil from "./Matrix";
import MatrixConnection, { MatrixConnectionData } from "./MatrixConnection";
import MatrixRefusal, { MatrixAnswer } from "./MatrixRefusal";

const WHITESPACE_RUN: RegExp = /\s+/g;

/*
 * A MATRIX ROOM'S TOPIC (#13788): the line Element and other clients show
 * under the room's name, its m.room.topic state event.
 *
 * - GET /rooms/{roomId}/state/m.room.topic   the topic now (none: 404)
 * - PUT /rooms/{roomId}/state/m.room.topic   sets it
 *
 * The bot created the room, so it holds the power level that changing the
 * topic asks for. The topic is plain text, which no client reads mentions
 * in. A room OneUptime left - archiving a room is leaving it - answers 403,
 * and has no topic for OneUptime to keep. Matrix does not say who set the
 * topic here, so whether it is still the one OneUptime set is told by the
 * topic OneUptime remembers setting (WorkspaceChannelTopic).
 */
export default class MatrixRoomTopic {
  // As long as Slack's: a topic is one line, read in the room's header.
  public static readonly MAX_LENGTH: number = 250;

  public static readonly FORMAT: WorkspaceChannelTopicFormat = {
    maxLength: MatrixRoomTopic.MAX_LENGTH,
    escape: PLAIN_TOPIC_TEXT,
  };

  // A topic as it reads, on one line.
  public static normalize(topic: string): string {
    return (topic || "").replace(WHITESPACE_RUN, " ").trim();
  }

  /*
   * The room's topic: empty when it has none. Null for a room OneUptime is
   * no longer in.
   */
  @CaptureSpan()
  public static async read(data: {
    authToken: string;
    channelId: string;
  }): Promise<WorkspaceChannelTopicNow | null> {
    const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
      data.authToken,
    );
    const roomId: string = MatrixConnection.assertMatrixRoomId(data.channelId);

    let state: JSONObject;

    try {
      state = await MatrixUtil.callServer<JSONObject>({
        homeserverUrl: connection.homeserverUrl,
        accessToken: connection.accessToken,
        method: HTTPMethod.GET,
        path: MatrixRoomTopic.getStatePath(roomId),
        retry: true,
      });
    } catch (err) {
      const answer: MatrixAnswer | null = MatrixRefusal.getAnswer(err);

      if (answer?.statusCode === 403) {
        return null;
      }

      // A room whose topic was never set.
      if (answer?.statusCode === 404) {
        return { topic: "" };
      }

      throw err;
    }

    return {
      topic:
        typeof state["topic"] === "string" ? (state["topic"] as string) : "",
    };
  }

  @CaptureSpan()
  public static async write(data: {
    authToken: string;
    channelId: string;
    topic: string;
  }): Promise<void> {
    const connection: MatrixConnectionData = MatrixConnection.fromAuthToken(
      data.authToken,
    );
    const roomId: string = MatrixConnection.assertMatrixRoomId(data.channelId);

    // A state event set twice to one topic is that topic: it may be asked again.
    await MatrixUtil.callServer<JSONObject>({
      homeserverUrl: connection.homeserverUrl,
      accessToken: connection.accessToken,
      method: HTTPMethod.PUT,
      path: MatrixRoomTopic.getStatePath(roomId),
      body: { topic: data.topic },
      retry: true,
    });
  }

  public static getProvider(): WorkspaceChannelTopicProvider {
    return {
      format: MatrixRoomTopic.FORMAT,
      normalize: MatrixRoomTopic.normalize,
      read: MatrixRoomTopic.read,
      write: MatrixRoomTopic.write,
    };
  }

  private static getStatePath(roomId: string): string {
    return `/_matrix/client/v3/rooms/${encodeURIComponent(roomId)}/state/m.room.topic`;
  }
}
