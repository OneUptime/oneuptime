/*
 * What an incident's or alert's state change posts, as it waits in its
 * record's line in Valkey (StateChangePost, #12321): written down as JSON
 * when the change is made, and read back by the record's follow-up job,
 * which posts exactly that - the same entry, author, colour, updates and
 * archive message, filed when the change was made.
 */

import StateChangePostJSON, {
  StateChangePost,
} from "../../../../Server/Utils/RecordCreatedFollowUp/StateChangePost";
import Color from "../../../../Types/Color";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { NotificationRuleUpdateKind } from "../../../../Types/Workspace/NotificationRules/NotificationRuleUpdates";
import { describe, expect, it } from "@jest/globals";

const USER_ID: ObjectID = new ObjectID("88888888-8888-4888-8888-888888888888");
const API_KEY_ID: ObjectID = new ObjectID(
  "99999999-9999-4999-8999-999999999999",
);
const MADE_AT: Date = new Date("2026-12-03T10:00:00.000Z");

// A JSON round trip, as Valkey keeps it.
function throughValkey(post: StateChangePost): JSONObject {
  return JSON.parse(
    JSON.stringify(StateChangePostJSON.toJSON(post)),
  ) as JSONObject;
}

function updateKinds(): Array<NotificationRuleUpdateKind> {
  return Object.values(NotificationRuleUpdateKind).slice(0, 1);
}

describe("StateChangePost", () => {
  it("reads back everything a resolve posts - the entry, its cause, colour, author, when it was made, its updates and the archive message", () => {
    const post: StateChangePost = {
      feedInfoInMarkdown:
        "🟢 Changed **[Incident INC-42](https://oneuptime.example/incident) State** to **Resolved**",
      moreInformationInMarkdown: "**Cause:**\nPing succeeded.",
      displayColor: new Color("#00ff00"),
      userId: USER_ID,
      apiKeyActor: { apiKeyId: API_KEY_ID, apiKeyName: "Deploys" },
      postedAt: MADE_AT,
      sendWorkspaceNotification: true,
      updateKinds: updateKinds(),
      archiveMessageInMarkdown:
        "**[Incident INC-42](https://oneuptime.example/incident)** is resolved. Archiving channel.",
    };

    const read: StateChangePost | null = StateChangePostJSON.fromJSON(
      throughValkey(post),
    );

    expect(read).not.toBeNull();
    expect(read!.feedInfoInMarkdown).toBe(post.feedInfoInMarkdown);
    expect(read!.moreInformationInMarkdown).toBe(
      post.moreInformationInMarkdown,
    );
    expect(read!.displayColor?.toString()).toBe("#00ff00");
    expect(read!.userId?.toString()).toBe(USER_ID.toString());
    expect(read!.apiKeyActor?.apiKeyId?.toString()).toBe(API_KEY_ID.toString());
    expect(read!.apiKeyActor?.apiKeyName).toBe("Deploys");
    expect(read!.postedAt.toISOString()).toBe(MADE_AT.toISOString());
    expect(read!.sendWorkspaceNotification).toBe(true);
    expect(read!.updateKinds).toEqual(post.updateKinds);
    expect(read!.archiveMessageInMarkdown).toBe(post.archiveMessageInMarkdown);
  });

  it("reads back a change with nothing optional - no cause, author, colour, or archive - as just that", () => {
    const read: StateChangePost | null = StateChangePostJSON.fromJSON(
      throughValkey({
        feedInfoInMarkdown: "Changed to **Acknowledged**",
        postedAt: MADE_AT,
        sendWorkspaceNotification: false,
        updateKinds: [],
      }),
    );

    expect(read).toEqual({
      feedInfoInMarkdown: "Changed to **Acknowledged**",
      moreInformationInMarkdown: undefined,
      displayColor: undefined,
      userId: undefined,
      apiKeyActor: undefined,
      postedAt: MADE_AT,
      sendWorkspaceNotification: false,
      updateKinds: [],
      archiveMessageInMarkdown: undefined,
    });
  });

  it("an API key with no id names no author", () => {
    const json: JSONObject = throughValkey({
      feedInfoInMarkdown: "Changed to **Resolved**",
      apiKeyActor: {},
      postedAt: MADE_AT,
      sendWorkspaceNotification: true,
      updateKinds: [],
    });

    expect(json["apiKeyActor"]).toBeUndefined();
    expect(StateChangePostJSON.fromJSON(json)?.apiKeyActor).toBeUndefined();
  });

  it("reads nothing from JSON that does not say what to post", () => {
    expect(StateChangePostJSON.fromJSON({})).toBeNull();
    expect(StateChangePostJSON.fromJSON({ feedInfoInMarkdown: "" })).toBeNull();
    expect(
      StateChangePostJSON.fromJSON({ feedInfoInMarkdown: 42 } as JSONObject),
    ).toBeNull();
  });

  it("posts to the workspace only when it was told to, and keeps only the updates it knows", () => {
    const read: StateChangePost | null = StateChangePostJSON.fromJSON({
      feedInfoInMarkdown: "Changed to **Resolved**",
      sendWorkspaceNotification: "yes",
      updateKinds: [updateKinds()[0]!, "NotAnUpdate", 7],
      postedAt: "not a date",
    } as unknown as JSONObject);

    expect(read!.sendWorkspaceNotification).toBe(false);
    expect(read!.updateKinds).toEqual(updateKinds());
    // A time it cannot read: filed now.
    expect(Math.abs(read!.postedAt.getTime() - Date.now())).toBeLessThan(5000);
  });
});
