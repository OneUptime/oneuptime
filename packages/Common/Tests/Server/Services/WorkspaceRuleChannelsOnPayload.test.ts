import WorkspaceNotificationRuleService from "../../../Server/Services/WorkspaceNotificationRuleService";
import WorkspaceNotificationRule from "../../../Models/DatabaseModels/WorkspaceNotificationRule";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import ObjectID from "../../../Types/ObjectID";
import BaseNotificationRule from "../../../Types/Workspace/NotificationRules/BaseNotificationRule";
import NotificationRuleEventType from "../../../Types/Workspace/NotificationRules/EventType";
import NotificationRuleWorkspaceChannel from "../../../Types/Workspace/NotificationRules/NotificationRuleWorkspaceChannel";
import WorkspaceMessagePayload from "../../../Types/Workspace/WorkspaceMessagePayload";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

/*
 * EACH EXISTING CHANNEL'S PAYLOAD SAYS WHICH RULES NAME IT (#12939).
 *
 * How a post in a channel a rule names went is written on that rule: an
 * archived channel marks the rules whose channel it is, and the next post
 * that goes out there clears them. So each payload to an existing channel
 * carries the rules that name it - once each, a channel two rules name
 * carrying both - and whether each was marked already. A record's own
 * channel, which no rule names, carries none.
 *
 * The real getMessageDestinations, on stand-in rules and record channels.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12939000-0000-4000-8000-000000000001",
);
const INCIDENT_ID: ObjectID = new ObjectID(
  "12939000-0000-4000-8000-000000000002",
);

function rule(data: {
  id: string;
  channels: string;
  brokenSince?: Date | undefined;
}): WorkspaceNotificationRule {
  const workspaceRule: WorkspaceNotificationRule =
    new WorkspaceNotificationRule();
  workspaceRule.id = new ObjectID(data.id);
  workspaceRule.projectId = PROJECT_ID;
  workspaceRule.workspaceType = WorkspaceType.Slack;
  workspaceRule.eventType = NotificationRuleEventType.Incident;
  workspaceRule.name = `Incidents to ${data.channels}`;

  if (data.brokenSince) {
    workspaceRule.brokenSince = data.brokenSince;
  }

  workspaceRule.notificationRule = {
    _type: "IncidentNotificationRule",
    filterCondition: FilterCondition.All,
    filters: [],
    shouldPostToExistingChannel: true,
    existingChannelNames: data.channels,
  } as BaseNotificationRule;
  return workspaceRule;
}

const INCIDENTS_RULE: string = "12939000-0000-4000-8000-0000000000e1";
const EVERYTHING_RULE: string = "12939000-0000-4000-8000-0000000000e2";

let rules: Array<WorkspaceNotificationRule>;
let recordChannels: Array<NotificationRuleWorkspaceChannel>;

beforeEach(() => {
  rules = [];
  recordChannels = [];

  jest
    .spyOn(WorkspaceNotificationRuleService, "getMatchingNotificationRules")
    .mockImplementation((async () => {
      return rules;
    }) as never);

  jest
    .spyOn(
      // Private: jest.spyOn names public methods, so through a view typed as it is.
      WorkspaceNotificationRuleService as unknown as {
        getWorkspaceChannelsByNotificationFor: (typeof WorkspaceNotificationRuleService)["getWorkspaceChannelsByNotificationFor"];
      },
      "getWorkspaceChannelsByNotificationFor",
    )
    .mockImplementation(
      async (): Promise<Array<NotificationRuleWorkspaceChannel>> => {
        return recordChannels;
      },
    );
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function destinations(): Promise<Array<WorkspaceMessagePayload>> {
  return await WorkspaceNotificationRuleService.getMessageDestinations({
    projectId: PROJECT_ID,
    notificationFor: { incidentId: INCIDENT_ID },
    workspaceType: WorkspaceType.Slack,
  });
}

// "<channel>: <rule id>(broken)?, ..." for each payload.
function rulesByChannel(
  payloads: Array<WorkspaceMessagePayload>,
): Array<string> {
  return payloads.map((payload: WorkspaceMessagePayload): string => {
    const channel: string =
      payload.channelNames[0] || payload.channelIds[0] || "";

    return `${channel}: ${(payload.notificationRules || [])
      .map((payloadRule: { id: string; isBroken: boolean }): string => {
        return `${payloadRule.id.slice(-2)}${payloadRule.isBroken ? " (broken)" : ""}`;
      })
      .join(", ")}`;
  });
}

describe("getMessageDestinations", () => {
  test("each existing channel's payload carries the rules that name it, once each", async () => {
    rules = [
      rule({ id: INCIDENTS_RULE, channels: "incidents" }),
      rule({ id: EVERYTHING_RULE, channels: "incidents,ops,ops" }),
    ];

    expect(rulesByChannel(await destinations())).toEqual([
      "incidents: e1, e2",
      "ops: e2",
    ]);
  });

  test("and whether each rule's channel refused it already", async () => {
    rules = [
      rule({
        id: INCIDENTS_RULE,
        channels: "incidents",
        brokenSince: new Date("2026-12-01T09:00:00.000Z"),
      }),
      rule({ id: EVERYTHING_RULE, channels: "incidents" }),
    ];

    expect(rulesByChannel(await destinations())).toEqual([
      "incidents: e1 (broken), e2",
    ]);
  });

  test("a record's own channel, which no rule names, carries none", async () => {
    recordChannels = [
      {
        id: "C0INCIDENT42",
        name: "incident-42",
        workspaceType: WorkspaceType.Slack,
      } as NotificationRuleWorkspaceChannel,
    ];

    const payloads: Array<WorkspaceMessagePayload> = await destinations();

    expect(payloads).toHaveLength(1);
    expect(payloads[0]!.channelIds).toEqual(["C0INCIDENT42"]);
    expect(payloads[0]!).not.toHaveProperty("notificationRules");
  });
});
