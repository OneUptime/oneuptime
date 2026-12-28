import {
  SETUP_HEALTH_CHECK_ORDER,
  SETUP_HEALTH_WORDS,
  SetupHealthCheck,
  SetupHealthFacts,
  SetupHealthFinding,
  SetupHealthFix,
  SetupHealthLevel,
  SetupHealthReadable,
  SetupHealthRecordKind,
  SetupHealthWorkspaceFact,
  SetupHealthWorkspaceRuleFact,
  getSetupHealthFindings,
  getWorkspaceBrokenFindings,
  getWorkspaceFindings,
  redactSetupHealthFindings,
} from "../../../Types/SetupHealth/SetupHealth";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import { describe, expect, test } from "@jest/globals";

/*
 * A SLACK OR MICROSOFT TEAMS CONNECTION, OR A RULE'S CHANNEL, THAT REFUSES
 * ONEUPTIME'S POSTS, IN SETUP HEALTH (#12939).
 *
 * A connection that refuses every post - the app uninstalled, its token
 * revoked - is a finding that pages will not arrive; a notification rule
 * whose channel refuses its posts - archived, deleted, the app removed
 * from it - is worth fixing. Each says since when, and what Slack or
 * Microsoft Teams said under Details, in its own words.
 */

const PROJECT: string = "12939000-0000-4000-8000-0000000000a1";
const NOW: string = "2026-12-04T10:00:00.000Z";
const BROKEN_SINCE: string = "2026-12-04T09:12:00.000Z";
const SLACK_CONNECTION: string = "12939000-0000-4000-8000-0000000000c1";
const TEAMS_CONNECTION: string = "12939000-0000-4000-8000-0000000000c2";
const INCIDENTS_RULE: string = "12939000-0000-4000-8000-0000000000e1";

function facts(overrides: Partial<SetupHealthFacts> = {}): SetupHealthFacts {
  return {
    projectId: PROJECT,
    now: NOW,
    chains: [],
    channels: null,
    policies: [],
    policyIdsRunByRules: [],
    responders: [],
    schedules: [],
    balance: null,
    serverCanSendEmail: null,
    monitors: [],
    statusPages: [],
    statusPageDomains: [],
    owners: null,
    workspaces: [],
    telemetry: null,
    ingestionKeys: [],
    ...overrides,
  };
}

function slack(
  overrides: Partial<SetupHealthWorkspaceFact> = {},
): SetupHealthWorkspaceFact {
  return {
    workspaceType: WorkspaceType.Slack,
    workspaceName: "Slack",
    ruleCount: 2,
    connectionId: SLACK_CONNECTION,
    brokenSince: null,
    brokenReason: null,
    ...overrides,
  };
}

const archivedRule: SetupHealthWorkspaceRuleFact = {
  id: INCIDENTS_RULE,
  name: "Incidents to #incidents",
  workspaceType: WorkspaceType.Slack,
  brokenSince: BROKEN_SINCE,
  brokenReason: "#incidents: is_archived",
};

function readable(
  overrides: Partial<SetupHealthReadable> = {},
): SetupHealthReadable {
  return {
    monitorIds: new Set<string>(),
    policyIds: new Set<string>(),
    scheduleIds: new Set<string>(),
    statusPageIds: new Set<string>(),
    ingestionKeyIds: new Set<string>(),
    canReadResponders: false,
    ...overrides,
  };
}

describe("a Slack or Microsoft Teams connection that refuses OneUptime's posts", () => {
  test("is a finding that pages will not arrive, with since when, and Slack's words under Details", () => {
    const findings: Array<SetupHealthFinding> = getWorkspaceBrokenFindings(
      facts({
        workspaces: [
          slack({ brokenSince: BROKEN_SINCE, brokenReason: "token_revoked" }),
        ],
      }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.WorkspaceConnectionBroken,
      level: SetupHealthLevel.PagesWillNotArrive,
      record: {
        kind: SetupHealthRecordKind.WorkspaceProjectAuthToken,
        id: SLACK_CONNECTION,
        name: "Slack",
      },
      subject: WorkspaceType.Slack,
      fix: SetupHealthFix.WorkspaceConnection,
      words: SETUP_HEALTH_WORDS.workspaceConnectionBroken,
      startsAt: BROKEN_SINCE,
      details: "token_revoked",
    });
    expect(findings[0]!.sentence).toBe(
      "Slack has refused OneUptime's posts since 2026-12-04 09:12 UTC, so the messages your notification rules post there don't arrive.",
    );
  });

  test("Microsoft Teams' says so in its name", () => {
    const findings: Array<SetupHealthFinding> = getWorkspaceBrokenFindings(
      facts({
        workspaces: [
          {
            workspaceType: WorkspaceType.MicrosoftTeams,
            workspaceName: "Microsoft Teams",
            ruleCount: 1,
            connectionId: TEAMS_CONNECTION,
            brokenSince: BROKEN_SINCE,
            brokenReason: "403 BotDisabledByAdmin",
          },
        ],
      }),
    );

    expect(findings[0]).toMatchObject({
      subject: WorkspaceType.MicrosoftTeams,
      record: { id: TEAMS_CONNECTION, name: "Microsoft Teams" },
      details: "403 BotDisabledByAdmin",
    });
    expect(findings[0]!.sentence).toContain("Microsoft Teams has refused");
  });

  test("a connection that works, or one with no reason kept, is said as it is", () => {
    expect(
      getWorkspaceBrokenFindings(facts({ workspaces: [slack()] })),
    ).toEqual([]);

    const findings: Array<SetupHealthFinding> = getWorkspaceBrokenFindings(
      facts({ workspaces: [slack({ brokenSince: BROKEN_SINCE })] }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]!.details).toBeUndefined();
  });

  test("says it instead of 'connected, but no rule posts to it'", () => {
    const broken: SetupHealthFacts = facts({
      workspaces: [
        slack({
          ruleCount: 0,
          brokenSince: BROKEN_SINCE,
          brokenReason: "app_uninstalled",
        }),
      ],
    });

    expect(getWorkspaceFindings(broken)).toEqual([]);
    expect(
      getWorkspaceFindings(facts({ workspaces: [slack({ ruleCount: 0 })] })),
    ).toHaveLength(1);
    expect(
      getSetupHealthFindings(broken).map((finding: SetupHealthFinding) => {
        return finding.check;
      }),
    ).toEqual([SetupHealthCheck.WorkspaceConnectionBroken]);
  });
});

describe("a notification rule whose channel refuses its posts", () => {
  test("is worth fixing, naming the rule, with the channel and Slack's words under Details", () => {
    const findings: Array<SetupHealthFinding> = getWorkspaceBrokenFindings(
      facts({ workspaces: [slack()], brokenWorkspaceRules: [archivedRule] }),
    );

    expect(findings).toHaveLength(1);
    expect(findings[0]).toMatchObject({
      check: SetupHealthCheck.WorkspaceRuleChannelBroken,
      level: SetupHealthLevel.WorthFixing,
      record: {
        kind: SetupHealthRecordKind.WorkspaceNotificationRule,
        id: INCIDENTS_RULE,
        name: "Incidents to #incidents",
      },
      subject: WorkspaceType.Slack,
      fix: SetupHealthFix.ProjectWorkspaceNotificationRules,
      startsAt: BROKEN_SINCE,
      details: "#incidents: is_archived",
    });
    expect(findings[0]!.sentence).toBe(
      "Notification rule Incidents to #incidents hasn't been able to post to a Slack channel since 2026-12-04 09:12 UTC, so its messages don't arrive there.",
    );
  });

  test("is not said while its workspace's connection refuses every post: that is the one to fix", () => {
    const findings: Array<SetupHealthFinding> = getWorkspaceBrokenFindings(
      facts({
        workspaces: [
          slack({ brokenSince: BROKEN_SINCE, brokenReason: "token_revoked" }),
        ],
        brokenWorkspaceRules: [archivedRule],
      }),
    );

    expect(
      findings.map((finding: SetupHealthFinding) => {
        return finding.check;
      }),
    ).toEqual([SetupHealthCheck.WorkspaceConnectionBroken]);
  });

  test("is not said for a workspace the project no longer connects", () => {
    expect(
      getWorkspaceBrokenFindings(
        facts({ workspaces: [], brokenWorkspaceRules: [archivedRule] }),
      ),
    ).toEqual([]);
  });
});

describe("who reads them", () => {
  const findings: Array<SetupHealthFinding> = getSetupHealthFindings(
    facts({
      workspaces: [
        slack({ brokenSince: BROKEN_SINCE, brokenReason: "token_revoked" }),
        {
          workspaceType: WorkspaceType.MicrosoftTeams,
          workspaceName: "Microsoft Teams",
          ruleCount: 1,
          connectionId: TEAMS_CONNECTION,
          brokenSince: null,
          brokenReason: null,
        },
      ],
      brokenWorkspaceRules: [
        { ...archivedRule, workspaceType: WorkspaceType.MicrosoftTeams },
      ],
    }),
  );

  test("a reader who may read neither the connection nor the rule sees neither", () => {
    expect(redactSetupHealthFindings(findings, readable())).toEqual([]);
  });

  test("a reader who may read them sees them, and Slack's words only where they may read why it broke", () => {
    const shown: Array<SetupHealthFinding> = redactSetupHealthFindings(
      findings,
      readable({
        workspaceConnectionIds: new Set<string>([SLACK_CONNECTION]),
        workspaceNotificationRuleIds: new Set<string>([INCIDENTS_RULE]),
        detailIds: new Set<string>([SLACK_CONNECTION]),
      }),
    );

    expect(
      shown.map((finding: SetupHealthFinding) => {
        return [finding.check, finding.details];
      }),
    ).toEqual([
      [SetupHealthCheck.WorkspaceConnectionBroken, "token_revoked"],
      [SetupHealthCheck.WorkspaceRuleChannelBroken, undefined],
    ]);
  });
});

test("both have a place in the page's order, beside the project's other channels that fail", () => {
  const order: Array<SetupHealthCheck> = [...SETUP_HEALTH_CHECK_ORDER];

  expect(order.indexOf(SetupHealthCheck.WorkspaceConnectionBroken)).toBe(
    order.indexOf(SetupHealthCheck.ProjectSmtpConfigFailing) + 1,
  );
  expect(order.indexOf(SetupHealthCheck.WorkspaceRuleChannelBroken)).toBe(
    order.indexOf(SetupHealthCheck.WorkspaceConnectionBroken) + 1,
  );
});
