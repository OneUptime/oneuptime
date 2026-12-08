import { describe, expect, test } from "@jest/globals";
import { FastestRun, fastestRun } from "../../../Helpers/FastestRun";
import IncidentReminderMessage, {
  BuiltIncidentReminderMessage,
} from "../../../../Server/Utils/Incident/IncidentReminderMessage";
import SlackActionType from "../../../../Server/Utils/Workspace/Slack/Actions/ActionTypes";
import { WORKSPACE_INCIDENT_BUTTONS } from "../../../../Server/Utils/Workspace/WorkspaceIncidentActions";
import ObjectID from "../../../../Types/ObjectID";
import ReminderTarget, {
  getEffectiveReminderTarget,
  reminderNotifiesOwners,
  reminderNotifiesWorkspaceChannels,
} from "../../../../Types/Reminder/ReminderTarget";
import VideoCallProvider from "../../../../Types/VideoCall/VideoCallProvider";
import {
  WorkspaceMessagePayloadButton,
  WorkspacePayloadButtons,
} from "../../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";

const INCIDENT_ID: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000042",
);
const NOW: Date = new Date("2026-12-08T10:30:00.000Z");

describe("ReminderTarget helpers", () => {
  test("defaults missing or unknown values to OwnersAndWorkspaceChannels", () => {
    expect(getEffectiveReminderTarget(undefined)).toBe(
      ReminderTarget.OwnersAndWorkspaceChannels,
    );
    expect(getEffectiveReminderTarget(null)).toBe(
      ReminderTarget.OwnersAndWorkspaceChannels,
    );
    expect(getEffectiveReminderTarget("not-a-target")).toBe(
      ReminderTarget.OwnersAndWorkspaceChannels,
    );
  });

  test("resolves owner and workspace channel delivery flags accurately", () => {
    expect(
      reminderNotifiesOwners(ReminderTarget.OwnersAndWorkspaceChannels),
    ).toBe(true);
    expect(
      reminderNotifiesWorkspaceChannels(
        ReminderTarget.OwnersAndWorkspaceChannels,
      ),
    ).toBe(true);

    expect(reminderNotifiesOwners(ReminderTarget.WorkspaceChannelsOnly)).toBe(
      false,
    );
    expect(
      reminderNotifiesWorkspaceChannels(ReminderTarget.WorkspaceChannelsOnly),
    ).toBe(true);

    expect(reminderNotifiesOwners(ReminderTarget.OwnersOnly)).toBe(true);
    expect(reminderNotifiesWorkspaceChannels(ReminderTarget.OwnersOnly)).toBe(
      false,
    );
  });
});

describe("IncidentReminderMessage", () => {
  test("builds an enriched status check-in with severity, state, duration, resources, latest public note, active Teams bridge, custom message, and interactive buttons", () => {
    const built: BuiltIncidentReminderMessage = IncidentReminderMessage.build({
      incidentId: INCIDENT_ID,
      incidentNumberDisplay: "#42",
      incidentTitle: "Checkout API returning 503",
      incidentViewLink: "https://oneuptime.com/dashboard/p1/incidents/inc-42",
      currentStateName: "Investigating",
      severityName: "Critical",
      openDuration: "30 minutes",
      resourcesAffected: "Checkout API, Payment Gateway",
      latestNote: {
        note: "Rolling back release v4.12 in us-east-1.",
        postedAt: new Date(NOW.getTime() - 12 * 60 * 1000),
        isPublic: true,
      },
      now: NOW,
      videoCalls: [
        {
          provider: VideoCallProvider.MicrosoftTeams,
          joinUrl:
            "https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc/0",
        },
      ],
      reminderMessage:
        "Please join the bridge and share your next 30-minute ETA.",
      notifiedOwners: true,
    });

    expect(built.feedInfoInMarkdown).toContain(
      "Reminder sent to owners of [Incident #42](https://oneuptime.com/dashboard/p1/incidents/inc-42)",
    );
    expect(built.feedInfoInMarkdown).toContain("Checkout API returning 503");
    expect(built.feedInfoInMarkdown).toContain("**Investigating**");
    expect(built.feedInfoInMarkdown).toContain("**Critical**");
    expect(built.feedInfoInMarkdown).toContain("**30 minutes**");
    expect(built.feedInfoInMarkdown).toContain("Checkout API, Payment Gateway");
    expect(built.feedInfoInMarkdown).toContain("Public note, 12 minutes ago");
    expect(built.feedInfoInMarkdown).toContain(
      "Rolling back release v4.12 in us-east-1.",
    );
    expect(built.feedInfoInMarkdown).toContain(
      "📞 **Incident Bridge** (Microsoft Teams meeting): **[Join the call](https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc/0)**",
    );
    expect(built.feedInfoInMarkdown).toContain(
      "Please join the bridge and share your next 30-minute ETA.",
    );

    // Interactive action blocks are emitted for both Slack and Microsoft Teams.
    expect(built.appendMessageBlocks).toHaveLength(2);
    expect(
      built.appendMessageBlocks.map(
        (entry: { workspaceType: WorkspaceType }) => {
          return entry.workspaceType;
        },
      ),
    ).toEqual([WorkspaceType.Slack, WorkspaceType.MicrosoftTeams]);

    for (const blockSet of built.appendMessageBlocks) {
      expect(blockSet.messageBlocks).toHaveLength(1);
      const buttonsBlock: WorkspacePayloadButtons = blockSet
        .messageBlocks[0] as WorkspacePayloadButtons;
      expect(buttonsBlock._type).toBe("WorkspacePayloadButtons");
      expect(buttonsBlock.buttons).toHaveLength(3);

      // Primary button is the active incident bridge join button.
      expect(buttonsBlock.buttons[0]!.actionId).toBe(
        SlackActionType.JoinVideoCall,
      );
      expect(buttonsBlock.buttons[0]!.isPrimary).toBe(true);
      expect(buttonsBlock.buttons[0]!.url?.toString()).toBe(
        "https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc/0",
      );

      // Followed by Add Note and View Incident.
      expect(buttonsBlock.buttons[1]!.title).toBe(
        WORKSPACE_INCIDENT_BUTTONS.addNote,
      );
      expect(buttonsBlock.buttons[1]!.actionId).toBe(
        SlackActionType.ViewAddIncidentNote,
      );
      expect(buttonsBlock.buttons[1]!.value).toBe(INCIDENT_ID.toString());

      expect(buttonsBlock.buttons[2]!.title).toBe(
        WORKSPACE_INCIDENT_BUTTONS.view,
      );
      expect(buttonsBlock.buttons[2]!.actionId).toBe(
        SlackActionType.ViewIncident,
      );
      expect(buttonsBlock.buttons[2]!.url?.toString()).toBe(
        "https://oneuptime.com/dashboard/p1/incidents/inc-42",
      );
    }
  });

  test("uses status check-in headline when owners are not notified and nudges when no note exists", () => {
    const built: BuiltIncidentReminderMessage = IncidentReminderMessage.build({
      incidentId: INCIDENT_ID,
      incidentNumberDisplay: "INC-99",
      incidentTitle: "Database latency spike",
      incidentViewLink: "https://oneuptime.com/dashboard/p1/incidents/inc-99",
      currentStateName: "Identified",
      openDuration: "1 hour",
      latestNote: null,
      now: NOW,
      videoCalls: [],
      notifiedOwners: false,
    });

    expect(built.feedInfoInMarkdown).toContain(
      "Incident status check-in for [Incident INC-99](https://oneuptime.com/dashboard/p1/incidents/inc-99)",
    );
    expect(built.feedInfoInMarkdown).not.toContain("Reminder sent to owners");
    expect(built.feedInfoInMarkdown).toContain(
      "No updates posted yet — please share the latest status.",
    );
    expect(built.feedInfoInMarkdown).not.toContain("Incident Bridge");

    // Without active bridge calls, only Add Note and View Incident buttons are emitted.
    const buttonsBlock: WorkspacePayloadButtons = built.appendMessageBlocks[0]!
      .messageBlocks[0] as WorkspacePayloadButtons;
    expect(buttonsBlock.buttons).toHaveLength(2);
    expect(buttonsBlock.buttons[0]!.actionId).toBe(
      SlackActionType.ViewAddIncidentNote,
    );
    expect(buttonsBlock.buttons[1]!.actionId).toBe(
      SlackActionType.ViewIncident,
    );
  });

  test("deduplicates video calls by URL, labels Slack huddles and custom links, caps join buttons at 3, and skips invalid URLs", () => {
    const built: BuiltIncidentReminderMessage = IncidentReminderMessage.build({
      incidentId: INCIDENT_ID,
      incidentNumberDisplay: "#7",
      incidentTitle: "Bridge test",
      incidentViewLink: "https://oneuptime.com/dashboard/p1/incidents/inc-7",
      currentStateName: "Investigating",
      openDuration: "45 minutes",
      now: NOW,
      notifiedOwners: true,
      videoCalls: [
        {
          provider: VideoCallProvider.SlackHuddle,
          joinUrl: "https://app.slack.com/huddle/T1/C1",
        },
        {
          provider: VideoCallProvider.SlackHuddle,
          joinUrl: "https://app.slack.com/huddle/T1/C1",
        },
        {
          provider: VideoCallProvider.CustomLink,
          joinUrl: "https://meet.corp.example/war-room",
          title: "Corp War Room",
        },
        {
          provider: VideoCallProvider.Zoom,
          joinUrl: "https://zoom.us/j/123456",
        },
        {
          provider: VideoCallProvider.GoogleMeet,
          joinUrl: "https://meet.google.com/aaa-bbbb-ccc",
        },
        {
          provider: VideoCallProvider.Zoom,
          joinUrl: "   ",
        },
        {
          provider: VideoCallProvider.Zoom,
          joinUrl: "not-a-valid-url",
        },
      ],
    });

    // Duplicate Slack huddle URL only appears once.
    const huddleMatches: RegExpMatchArray | null =
      built.feedInfoInMarkdown.match(/app\.slack\.com\/huddle\/T1\/C1/g);
    expect(huddleMatches).toHaveLength(1);
    expect(built.feedInfoInMarkdown).toContain("Join the huddle");
    expect(built.feedInfoInMarkdown).toContain("(Corp War Room)");

    // Only the first 3 valid join URLs become buttons (plus Add Note and View Incident = 5).
    const buttonsBlock: WorkspacePayloadButtons = built.appendMessageBlocks[0]!
      .messageBlocks[0] as WorkspacePayloadButtons;
    const joinButtons: Array<WorkspaceMessagePayloadButton> =
      buttonsBlock.buttons.filter((button: WorkspaceMessagePayloadButton) => {
        return button.actionId === SlackActionType.JoinVideoCall;
      });
    expect(joinButtons).toHaveLength(3);
    expect(joinButtons[0]!.isPrimary).toBe(true);
    expect(joinButtons[1]!.isPrimary).toBeUndefined();
    expect(joinButtons[2]!.isPrimary).toBeUndefined();
  });

  test("formats relative note ages accurately across seconds, minutes, hours, and days", () => {
    const cases: Array<{ offsetMs: number; expected: string }> = [
      { offsetMs: 15 * 1000, expected: "just now" },
      { offsetMs: 60 * 1000, expected: "1 minute ago" },
      { offsetMs: 25 * 60 * 1000, expected: "25 minutes ago" },
      { offsetMs: 60 * 60 * 1000, expected: "1 hour ago" },
      { offsetMs: 125 * 60 * 1000, expected: "2 hours 5 minutes ago" },
      { offsetMs: 26 * 60 * 60 * 1000, expected: "1 day ago" },
      { offsetMs: 50 * 60 * 60 * 1000, expected: "2 days ago" },
    ];

    for (const item of cases) {
      const built: BuiltIncidentReminderMessage = IncidentReminderMessage.build(
        {
          incidentId: INCIDENT_ID,
          incidentNumberDisplay: "#1",
          incidentTitle: "Age check",
          incidentViewLink: "https://oneuptime.com/dashboard/p1/incidents/1",
          currentStateName: "Investigating",
          openDuration: "1 hour",
          latestNote: {
            note: "Status update",
            postedAt: new Date(NOW.getTime() - item.offsetMs),
            isPublic: false,
          },
          now: NOW,
          notifiedOwners: true,
        },
      );

      expect(built.feedInfoInMarkdown).toContain(
        `Internal note, ${item.expected}`,
      );
    }
  });

  test("escapes user-controlled title/severity/resources and bounds megabyte-long notes in linear time", () => {
    const hugeNote: string = "a".repeat(2 * 1024 * 1024);
    const hugeCustomMessage: string = "b".repeat(2 * 1024 * 1024);
    const hugeResources: string = "svc-".repeat(1000);

    const timed: FastestRun<BuiltIncidentReminderMessage> = fastestRun({
      run: (): BuiltIncidentReminderMessage => {
        return IncidentReminderMessage.build({
          incidentId: INCIDENT_ID,
          incidentNumberDisplay: "#55",
          incidentTitle: "[CRITICAL](https://evil.example) *injected*",
          incidentViewLink: "https://oneuptime.com/dashboard/p1/incidents/55",
          currentStateName: "Investigating",
          severityName: "Sev1 *urgent*",
          openDuration: "2 hours",
          resourcesAffected: hugeResources,
          latestNote: {
            note: hugeNote,
            postedAt: new Date(NOW.getTime() - 5 * 60 * 1000),
            isPublic: true,
          },
          now: NOW,
          reminderMessage: hugeCustomMessage,
          notifiedOwners: true,
        });
      },
      limitInMs: 500,
    });
    const built: BuiltIncidentReminderMessage = timed.result;

    expect(timed.inMs).toBeLessThan(500);
    // Bound note snippet, custom message, and resources so total output stays compact.
    expect(built.feedInfoInMarkdown.length).toBeLessThan(3000);
    expect(built.feedInfoInMarkdown).toContain("…");
    // Title is escaped by mdText so Markdown links cannot be injected.
    expect(built.feedInfoInMarkdown).not.toContain(
      "[CRITICAL](https://evil.example)",
    );
  });
});
