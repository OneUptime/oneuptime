import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * EVERY CHANGE A CHANNEL'S TOPIC SAYS REACHES IT (#13788).
 *
 * A record's channel topic says its severity, state, Incident Commander and
 * title (WorkspaceChannelTopic). Each of them changes in its own place, and
 * each place asks for the topic to be refreshed, once the change has
 * settled:
 *
 *   - the state: where each kind of record's state timeline refreshes its
 *     announcement card, and the bulk state changes of incidents and alerts;
 *   - the title and severity: each kind of record's own update;
 *   - the Incident Commander: an incident's and an episode's role members,
 *     given, handed on and taken off.
 *
 * And a new channel is given its topic before anybody is invited to it, in
 * both places a record's channels are created. A place that stops asking
 * fails here.
 */

const SERVER: string = path.resolve(__dirname, "../../../../Server");

function source(relativePath: string): string {
  return fs.readFileSync(path.join(SERVER, relativePath), "utf8");
}

const WHITESPACE_RUN: RegExp = /\s+/g;

// Code as it reads, whatever lines its formatter breaks it across.
function oneLine(code: string): string {
  return code.replace(WHITESPACE_RUN, " ");
}

// The body of a method of a source file: from its name to the next method.
function methodBody(text: string, signature: string): string {
  const start: number = text.indexOf(signature);

  expect({ signature, found: start >= 0 }).toEqual({ signature, found: true });

  const next: number = text.indexOf("\n  @CaptureSpan()", start + 1);
  const nextPlain: number = text.indexOf("\n  protected ", start + 1);
  const nextPublic: number = text.indexOf("\n  public ", start + 1);
  const nextPrivate: number = text.indexOf("\n  private ", start + 1);
  const ends: Array<number> = [next, nextPlain, nextPublic, nextPrivate].filter(
    (index: number): boolean => {
      return index > start;
    },
  );

  return text.slice(start, ends.length > 0 ? Math.min(...ends) : undefined);
}

describe("a record's state change refreshes its channels' topic", () => {
  test.each([
    [
      "Services/IncidentStateTimelineService.ts",
      "Incident",
      "createdItem.incidentId",
    ],
    ["Services/AlertStateTimelineService.ts", "Alert", "createdItem.alertId"],
    [
      "Services/IncidentEpisodeStateTimelineService.ts",
      "IncidentEpisode",
      "createdItem.incidentEpisodeId",
    ],
    [
      "Services/AlertEpisodeStateTimelineService.ts",
      "AlertEpisode",
      "createdItem.alertEpisodeId",
    ],
    [
      "Services/ScheduledMaintenanceStateTimelineService.ts",
      "ScheduledMaintenance",
      "createdItem.scheduledMaintenanceId",
    ],
  ])("%s, beside its card", (file: string, recordType: string, id: string) => {
    const text: string = source(file);
    const card: number = text.indexOf(
      "WorkspaceRecordAnnouncementCard.refreshInBackground({",
    );
    const topic: number = text.indexOf(
      "WorkspaceChannelTopic.refreshInBackground({",
    );

    expect(card).toBeGreaterThan(-1);
    expect(topic).toBeGreaterThan(card);
    // In the same block: nothing but the card's call between them.
    expect(text.slice(card, topic).split("});").length).toBe(2);
    expect(oneLine(text.slice(topic, topic + 250))).toContain(
      `recordType: WorkspaceLiveMessageAnnouncementRecordType.${recordType},`,
    );
    expect(oneLine(text.slice(topic, topic + 250))).toContain(
      `recordId: ${id},`,
    );
  });

  test.each([
    ["Utils/Incident/IncidentStatesChange.ts", "Incident", "incidentIds"],
    ["Utils/Alert/AlertStatesChange.ts", "Alert", "alertIds"],
  ])(
    "%s, for each record a bulk change moved",
    (file: string, recordType: string, ids: string) => {
      const text: string = source(file);
      const loop: number = text.indexOf(
        `Id of ${ids}) {\n      WorkspaceChannelTopic.refreshInBackground({`,
      );

      expect(loop).toBeGreaterThan(-1);
      expect(oneLine(text.slice(loop, loop + 250))).toContain(
        `recordType: WorkspaceLiveMessageAnnouncementRecordType.${recordType},`,
      );
    },
  );
});

describe("an edit of a record's title or severity refreshes its channels' topic", () => {
  test.each([
    [
      "Services/IncidentService.ts",
      "Incident",
      '["incidentSeverityId", "incidentSeverity"]',
    ],
    [
      "Services/AlertService.ts",
      "Alert",
      '["alertSeverityId", "alertSeverity"]',
    ],
    [
      "Services/IncidentEpisodeService.ts",
      "IncidentEpisode",
      '["incidentSeverityId", "incidentSeverity"]',
    ],
    [
      "Services/AlertEpisodeService.ts",
      "AlertEpisode",
      '["alertSeverityId", "alertSeverity"]',
    ],
    ["Services/ScheduledMaintenanceService.ts", "ScheduledMaintenance", "[]"],
  ])("%s", (file: string, recordType: string, severityKeys: string) => {
    const body: string = methodBody(
      source(file),
      "protected override async onUpdateSuccess(",
    );
    const call: number = body.indexOf(
      "WorkspaceChannelTopic.refreshAfterUpdate({",
    );

    expect(call).toBeGreaterThan(-1);

    const args: string = oneLine(body.slice(call, call + 400));

    expect(args).toContain(
      `recordType: WorkspaceLiveMessageAnnouncementRecordType.${recordType},`,
    );
    expect(args).toContain("recordIds: updatedItemIds,");
    expect(args).toContain("written: onUpdate.updateBy.data");
    expect(args).toContain(`severityKeys: ${severityKeys},`);
  });
});

describe("a change of who holds an incident role refreshes the channels' topic", () => {
  test.each([
    ["Services/IncidentMemberService.ts", "Incident"],
    ["Services/IncidentEpisodeRoleMemberService.ts", "IncidentEpisode"],
  ])(
    "%s: given, handed on and taken off",
    (file: string, recordType: string) => {
      const text: string = source(file);

      for (const hook of [
        "public override async onCreateSuccess(",
        "protected override async onDeleteSuccess(",
        "protected override async onUpdateSuccess(",
      ]) {
        expect({
          hook,
          refreshes: methodBody(text, hook).includes(
            "this.refreshChannelTopic(",
          ),
        }).toEqual({ hook, refreshes: true });
      }

      const helper: string = methodBody(text, "private refreshChannelTopic(");

      expect(oneLine(helper)).toContain(
        "WorkspaceChannelTopic.refreshInBackground({",
      );
      expect(oneLine(helper)).toContain(
        `recordType: WorkspaceLiveMessageAnnouncementRecordType.${recordType},`,
      );
    },
  );
});

describe("a new channel is given its topic before anybody is invited", () => {
  test("when the record's channels are created, and when a rule matches later", () => {
    const text: string = source("Services/WorkspaceNotificationRuleService.ts");

    for (const signature of [
      "public async createChannelsAndInviteUsersToChannelsBasedOnRules(",
      "private async openLaterChannelsInWorkspace(",
    ]) {
      const body: string = methodBody(text, signature);
      const topic: number = body.indexOf(
        "await WorkspaceChannelTopic.setOnNewChannels({",
      );
      const invite: number = body.indexOf(
        "this.inviteUsersAndTeamsToChannelsBasedOnRules(",
      );

      expect({ signature, topic: topic > -1 }).toEqual({
        signature,
        topic: true,
      });
      expect({ signature, beforeInvites: topic < invite }).toEqual({
        signature,
        beforeInvites: true,
      });
    }
  });
});
