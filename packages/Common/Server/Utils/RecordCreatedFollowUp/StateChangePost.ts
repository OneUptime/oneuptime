import Color from "../../../Types/Color";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { NotificationRuleUpdateKind } from "../../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import { FeedApiKeyActor } from "../Feed/FeedApiKeyActor";

/*
 * What an incident's or alert's state change posts, as it waits in its
 * record's line (RecordStateChangeFollowUp, #12321): its feed entry,
 * "Changed Incident INC-42 State to Resolved", posted to Slack, Microsoft
 * Teams and Mattermost as its rules say, and - for the record's last state
 * - the message its channels get before they are archived. Worked out as
 * the state changed, so the job posts what would have been posted then,
 * filed at that time, with nothing to read again.
 */
export interface StateChangePost {
  feedInfoInMarkdown: string;
  moreInformationInMarkdown?: string | undefined;
  displayColor?: Color | undefined;
  userId?: ObjectID | undefined;
  apiKeyActor?: FeedApiKeyActor | undefined;
  // When the entry is filed: when the state changed.
  postedAt: Date;
  sendWorkspaceNotification: boolean;
  updateKinds: Array<NotificationRuleUpdateKind>;
  // The message the record's channels get before they are archived, if they are.
  archiveMessageInMarkdown?: string | undefined;
}

const UPDATE_KINDS: ReadonlySet<string> = new Set<string>(
  Object.values(NotificationRuleUpdateKind),
);

export default class StateChangePostJSON {
  public static toJSON(post: StateChangePost): JSONObject {
    return {
      feedInfoInMarkdown: post.feedInfoInMarkdown,
      ...(post.moreInformationInMarkdown
        ? { moreInformationInMarkdown: post.moreInformationInMarkdown }
        : {}),
      ...(post.displayColor
        ? { displayColor: post.displayColor.toString() }
        : {}),
      ...(post.userId ? { userId: post.userId.toString() } : {}),
      ...(post.apiKeyActor?.apiKeyId
        ? {
            apiKeyActor: {
              apiKeyId: post.apiKeyActor.apiKeyId.toString(),
              ...(post.apiKeyActor.apiKeyName
                ? { apiKeyName: post.apiKeyActor.apiKeyName }
                : {}),
            },
          }
        : {}),
      postedAt: OneUptimeDate.toString(post.postedAt),
      sendWorkspaceNotification: post.sendWorkspaceNotification,
      updateKinds: [...post.updateKinds],
      ...(post.archiveMessageInMarkdown
        ? { archiveMessageInMarkdown: post.archiveMessageInMarkdown }
        : {}),
    };
  }

  // Read back: null when it does not say what to post.
  public static fromJSON(json: JSONObject): StateChangePost | null {
    const feedInfoInMarkdown: unknown = json["feedInfoInMarkdown"];

    if (typeof feedInfoInMarkdown !== "string" || !feedInfoInMarkdown) {
      return null;
    }

    const postedAt: Date | null = this.readDate(json["postedAt"]);
    const apiKeyActor: JSONObject | null =
      json["apiKeyActor"] && typeof json["apiKeyActor"] === "object"
        ? (json["apiKeyActor"] as JSONObject)
        : null;

    return {
      feedInfoInMarkdown: feedInfoInMarkdown,
      moreInformationInMarkdown: this.readText(
        json["moreInformationInMarkdown"],
      ),
      displayColor: this.readText(json["displayColor"])
        ? new Color(this.readText(json["displayColor"])!)
        : undefined,
      userId: this.readText(json["userId"])
        ? new ObjectID(this.readText(json["userId"])!)
        : undefined,
      apiKeyActor:
        apiKeyActor && this.readText(apiKeyActor["apiKeyId"])
          ? {
              apiKeyId: new ObjectID(this.readText(apiKeyActor["apiKeyId"])!),
              apiKeyName: this.readText(apiKeyActor["apiKeyName"]),
            }
          : undefined,
      postedAt: postedAt || OneUptimeDate.getCurrentDate(),
      sendWorkspaceNotification: json["sendWorkspaceNotification"] === true,
      updateKinds: Array.isArray(json["updateKinds"])
        ? (json["updateKinds"] as Array<unknown>).filter(
            (kind: unknown): kind is NotificationRuleUpdateKind => {
              return typeof kind === "string" && UPDATE_KINDS.has(kind);
            },
          )
        : [],
      archiveMessageInMarkdown: this.readText(json["archiveMessageInMarkdown"]),
    };
  }

  private static readText(value: unknown): string | undefined {
    return typeof value === "string" && value ? value : undefined;
  }

  private static readDate(value: unknown): Date | null {
    if (typeof value !== "string" || !value) {
      return null;
    }

    const date: Date = new Date(value);

    return Number.isFinite(date.getTime()) ? date : null;
  }
}
