import { describe, expect, test } from "@jest/globals";
import {
  UnifiedApprovalDecisionAction,
  UnifiedApprovalEngine,
  UnifiedApprovalItem,
  UnifiedApprovalRiskLevel,
  UnifiedApprovalStatus,
  UnifiedApprovalSubjectType,
  buildUnifiedApprovalId,
} from "../../../../Types/Approval/UnifiedApproval";
import { JSONObject } from "../../../../Types/JSON";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import UnifiedApprovalCardBuilder, {
  MattermostApprovalCard,
  SlackApprovalCard,
  TeamsAdaptiveCard,
  UNIFIED_APPROVAL_APPROVE_ACTION_ID,
  UNIFIED_APPROVAL_DISMISS_ACTION_ID,
  UnifiedApprovalCardActionPayload,
  UnifiedApprovalChannelCard,
  escapeApprovalMarkdownText,
  escapeApprovalSlackMrkdwn,
  formatApprovalProgress,
  resolveSafeDeepLinkUrl,
  sanitizeApprovalPlainText,
} from "../../../../Server/Utils/Workspace/UnifiedApprovalCardBuilder";

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const RECORD_ID: string = "33333333-3333-4333-8333-333333333333";
const PLAN_FP: string = "0123456789abcdef";

function buildItem(
  overrides: Partial<UnifiedApprovalItem> = {},
): UnifiedApprovalItem {
  const engine: UnifiedApprovalEngine =
    overrides.engine || UnifiedApprovalEngine.AutoRemediation;
  const sourceRecordId: string = overrides.sourceRecordId || RECORD_ID;

  return {
    id: overrides.id || buildUnifiedApprovalId(engine, sourceRecordId),
    engine,
    sourceRecordId,
    projectId: overrides.projectId || PROJECT_ID,
    title: overrides.title || "Restart checkout pods in prod",
    summary:
      overrides.summary ||
      "Pods are OOMKilled; rolling restart restores healthy replicas.",
    riskLevel: overrides.riskLevel || UnifiedApprovalRiskLevel.High,
    status: overrides.status || UnifiedApprovalStatus.AwaitingSecondApproval,
    requiredApprovals: overrides.requiredApprovals ?? 2,
    receivedApprovals: overrides.receivedApprovals ?? 1,
    approverUserIds: overrides.approverUserIds || [
      "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
    ],
    requestedByUserId: overrides.requestedByUserId,
    planFingerprint: overrides.planFingerprint ?? PLAN_FP,
    createdAt: overrides.createdAt || "2026-06-01T12:00:00.000Z",
    expiresAt: overrides.expiresAt,
    subjectType: overrides.subjectType || UnifiedApprovalSubjectType.Incident,
    subjectId: "44444444-4444-4444-8444-444444444444",
    subjectName: overrides.subjectName || "INC-42 Checkout Latency",
    actionPreview:
      overrides.actionPreview ??
      "kubectl rollout restart deployment/checkout -n prod",
    deepLinkPath:
      overrides.deepLinkPath ??
      `/dashboard/${PROJECT_ID}/incidents/44444444-4444-4444-8444-444444444444`,
    canCurrentUserApprove: overrides.canCurrentUserApprove ?? true,
    enforceSeparationOfDuties: overrides.enforceSeparationOfDuties ?? false,
  };
}

describe("UnifiedApprovalCardBuilder signed payloads", () => {
  test("signs and verifies action payloads across engines and rejects tampered tokens", () => {
    const payload: UnifiedApprovalCardActionPayload = {
      engine: UnifiedApprovalEngine.RunbookStep,
      projectId: PROJECT_ID,
      sourceRecordId: `${RECORD_ID}:step-promote`,
      action: UnifiedApprovalDecisionAction.Approve,
      planFingerprint: PLAN_FP,
    };

    const signed: string =
      UnifiedApprovalCardBuilder.signActionPayload(payload);
    expect(signed.startsWith("ua1.")).toBe(true);
    expect(UnifiedApprovalCardBuilder.verifyActionPayload(signed)).toEqual(
      payload,
    );

    // Tampering with 1 character of the signature fails verification.
    const parts: Array<string> = signed.split(".");
    const badSigChar: string = parts[2]![0] === "A" ? "B" : "A";
    const tamperedSig: string = `${parts[0]}.${parts[1]}.${badSigChar}${parts[2]!.slice(1)}`;
    expect(
      UnifiedApprovalCardBuilder.verifyActionPayload(tamperedSig),
    ).toBeNull();

    // Tampering with the payload fails verification.
    const tamperedPayload: string = `${parts[0]}.${Buffer.from(
      JSON.stringify([
        UnifiedApprovalEngine.AutoRemediation,
        PROJECT_ID,
        RECORD_ID,
        UnifiedApprovalDecisionAction.Approve,
        PLAN_FP,
      ]),
      "utf8",
    ).toString("base64url")}.${parts[2]}`;
    expect(
      UnifiedApprovalCardBuilder.verifyActionPayload(tamperedPayload),
    ).toBeNull();

    // Invalid types, empty strings, wrong prefix, and oversized tokens fail closed.
    expect(UnifiedApprovalCardBuilder.verifyActionPayload(null)).toBeNull();
    expect(UnifiedApprovalCardBuilder.verifyActionPayload("")).toBeNull();
    expect(
      UnifiedApprovalCardBuilder.verifyActionPayload("v0.abc.def"),
    ).toBeNull();
    expect(
      UnifiedApprovalCardBuilder.verifyActionPayload("a".repeat(2048)),
    ).toBeNull();
  });
});

describe("UnifiedApprovalCardBuilder cross-channel rendering", () => {
  test("renders Slack Block Kit card with risk badge, 2-person progress, signed buttons, and deep link", () => {
    const item: UnifiedApprovalItem = buildItem({
      enforceSeparationOfDuties: true,
    });
    const card: SlackApprovalCard = UnifiedApprovalCardBuilder.buildSlackCard(
      item,
      {
        dashboardBaseUrl: "https://oneuptime.example.com",
      },
    );

    expect(card.text).toContain("[HIGH]");
    expect(card.text).toContain("1/2 approvals (awaiting 2nd approver)");

    const header: JSONObject = card.blocks[0]!;
    expect(header["type"]).toBe("header");
    expect((header["text"] as JSONObject)["text"]).toContain("[HIGH]");

    const actionsBlock: JSONObject | undefined = card.blocks.find(
      (block: JSONObject): boolean => {
        return block["type"] === "actions";
      },
    );
    expect(actionsBlock).toBeDefined();

    const elements: Array<JSONObject> = actionsBlock![
      "elements"
    ] as Array<JSONObject>;
    expect(elements).toHaveLength(3);
    expect(elements[0]!["action_id"]).toBe(UNIFIED_APPROVAL_APPROVE_ACTION_ID);
    expect((elements[0]!["text"] as JSONObject)["text"]).toBe("Approve (2/2)");
    expect(elements[1]!["action_id"]).toBe(UNIFIED_APPROVAL_DISMISS_ACTION_ID);
    expect(elements[2]!["url"]).toBe(
      `https://oneuptime.example.com/dashboard/${PROJECT_ID}/incidents/44444444-4444-4444-8444-444444444444`,
    );

    // Embedded button values verify back to the exact engine, sourceRecordId, and planFingerprint.
    const verifiedApprove: UnifiedApprovalCardActionPayload | null =
      UnifiedApprovalCardBuilder.verifyActionPayload(elements[0]!["value"]);
    expect(verifiedApprove).toEqual({
      engine: UnifiedApprovalEngine.AutoRemediation,
      projectId: PROJECT_ID,
      sourceRecordId: RECORD_ID,
      action: UnifiedApprovalDecisionAction.Approve,
      planFingerprint: PLAN_FP,
    });

    const verifiedDismiss: UnifiedApprovalCardActionPayload | null =
      UnifiedApprovalCardBuilder.verifyActionPayload(elements[1]!["value"]);
    expect(verifiedDismiss?.action).toBe(UnifiedApprovalDecisionAction.Dismiss);

    // Context mentions plan fingerprint and separation of duties.
    const serialized: string = JSON.stringify(card);
    expect(serialized).toContain(PLAN_FP);
    expect(serialized).toContain("Separation of duties enforced");
  });

  test("renders Microsoft Teams Adaptive Card 1.4 with FactSet, 2-person progress, and signed Action.Submit buttons", () => {
    const item: UnifiedApprovalItem = buildItem({
      engine: UnifiedApprovalEngine.SecurityPlaybook,
      riskLevel: UnifiedApprovalRiskLevel.Critical,
      requiredApprovals: 2,
      receivedApprovals: 1,
      status: UnifiedApprovalStatus.AwaitingSecondApproval,
    });
    const card: TeamsAdaptiveCard = UnifiedApprovalCardBuilder.buildTeamsCard(
      item,
      { dashboardBaseUrl: "https://oneuptime.example.com" },
    );

    expect(card.type).toBe("AdaptiveCard");
    expect(card.version).toBe("1.4");
    expect(card.$schema).toContain("adaptive-card.json");
    expect(card.fallbackText).toContain("[CRITICAL]");
    expect(card.fallbackText).toContain("1/2 approvals");

    const factSet: JSONObject | undefined = card.body.find(
      (block: JSONObject): boolean => {
        return block["type"] === "FactSet";
      },
    );
    expect(factSet).toBeDefined();
    const facts: Array<{ title: string; value: string }> = factSet![
      "facts"
    ] as Array<{ title: string; value: string }>;
    expect(facts).toEqual(
      expect.arrayContaining([
        { title: "Engine", value: "Security Playbook" },
        { title: "Risk", value: "[CRITICAL]" },
        {
          title: "Approvals",
          value: "1/2 approvals (awaiting 2nd approver)",
        },
        { title: "Plan Fingerprint", value: PLAN_FP },
      ]),
    );

    expect(card.actions).toHaveLength(3);
    const approveSubmit: JSONObject = card.actions[0]!;
    expect(approveSubmit["type"]).toBe("Action.Submit");
    expect(approveSubmit["title"]).toBe("Approve (2/2)");

    const approveData: JSONObject = approveSubmit["data"] as JSONObject;
    expect(approveData["engine"]).toBe(UnifiedApprovalEngine.SecurityPlaybook);
    expect(approveData["sourceRecordId"]).toBe(RECORD_ID);
    expect(approveData["planFingerprint"]).toBe(PLAN_FP);
    expect(
      UnifiedApprovalCardBuilder.verifyActionPayload(approveData["payload"]),
    ).toEqual({
      engine: UnifiedApprovalEngine.SecurityPlaybook,
      projectId: PROJECT_ID,
      sourceRecordId: RECORD_ID,
      action: UnifiedApprovalDecisionAction.Approve,
      planFingerprint: PLAN_FP,
    });

    // SecurityPlaybook dismiss button uses "Reject".
    expect(card.actions[1]!["title"]).toBe("Reject");
    expect(card.actions[2]!["type"]).toBe("Action.OpenUrl");
  });

  test("renders Mattermost Message Attachment with interactive buttons and signed integration context", () => {
    const item: UnifiedApprovalItem = buildItem({
      engine: UnifiedApprovalEngine.PublicNote,
      sourceRecordId: `Incident:${RECORD_ID}`,
      riskLevel: UnifiedApprovalRiskLevel.High,
      requiredApprovals: 2,
      receivedApprovals: 1,
      status: UnifiedApprovalStatus.AwaitingSecondApproval,
    });

    const card: MattermostApprovalCard =
      UnifiedApprovalCardBuilder.buildMattermostCard(item, {
        dashboardBaseUrl: "https://oneuptime.example.com",
        mattermostCallbackUrl:
          "https://oneuptime.example.com/api/mattermost/interactive",
      });

    expect(card.props.attachments).toHaveLength(1);
    const attachment: MattermostApprovalCard["props"]["attachments"][0] =
      card.props.attachments[0]!;
    expect(attachment.color).toBe("#ea580c");
    expect(attachment.title_link).toBe(
      `https://oneuptime.example.com/dashboard/${PROJECT_ID}/incidents/44444444-4444-4444-8444-444444444444`,
    );
    expect(attachment.fields).toEqual(
      expect.arrayContaining([
        { short: true, title: "Engine", value: "Public Note" },
        {
          short: true,
          title: "Approvals",
          value: "1/2 approvals (awaiting 2nd approver)",
        },
        { short: true, title: "Plan Fingerprint", value: PLAN_FP },
      ]),
    );
    expect(attachment.actions).toHaveLength(2);

    const approveAction: JSONObject = attachment.actions![0]!;
    const integration: JSONObject = approveAction["integration"] as JSONObject;
    expect(integration["url"]).toBe(
      "https://oneuptime.example.com/api/mattermost/interactive",
    );
    const context: JSONObject = integration["context"] as JSONObject;
    expect(context["action_id"]).toBe(UNIFIED_APPROVAL_APPROVE_ACTION_ID);
    expect(context["engine"]).toBe(UnifiedApprovalEngine.PublicNote);
    expect(context["sourceRecordId"]).toBe(`Incident:${RECORD_ID}`);
    expect(
      UnifiedApprovalCardBuilder.verifyActionPayload(context["payload"]),
    ).toEqual({
      engine: UnifiedApprovalEngine.PublicNote,
      projectId: PROJECT_ID,
      sourceRecordId: `Incident:${RECORD_ID}`,
      action: UnifiedApprovalDecisionAction.Approve,
      planFingerprint: PLAN_FP,
    });
  });

  test("buildCard dispatches across Slack, Teams, and Mattermost, and omits action buttons for non-actionable statuses", () => {
    const resolvedItem: UnifiedApprovalItem = buildItem({
      status: UnifiedApprovalStatus.Approved,
      receivedApprovals: 2,
      requiredApprovals: 2,
    });

    const slack: UnifiedApprovalChannelCard =
      UnifiedApprovalCardBuilder.buildCard(WorkspaceType.Slack, resolvedItem);
    expect(slack.workspaceType).toBe(WorkspaceType.Slack);
    if (slack.workspaceType === WorkspaceType.Slack) {
      expect(
        slack.card.blocks.find((block: JSONObject): boolean => {
          return block["type"] === "actions";
        }),
      ).toBeUndefined();
    }

    const teams: UnifiedApprovalChannelCard =
      UnifiedApprovalCardBuilder.buildCard(
        WorkspaceType.MicrosoftTeams,
        resolvedItem,
      );
    expect(teams.workspaceType).toBe(WorkspaceType.MicrosoftTeams);
    if (teams.workspaceType === WorkspaceType.MicrosoftTeams) {
      expect(
        teams.card.actions.filter((action: JSONObject): boolean => {
          return action["type"] === "Action.Submit";
        }),
      ).toHaveLength(0);
    }

    const mattermost: UnifiedApprovalChannelCard =
      UnifiedApprovalCardBuilder.buildCard(
        WorkspaceType.Mattermost,
        resolvedItem,
      );
    expect(mattermost.workspaceType).toBe(WorkspaceType.Mattermost);
    if (mattermost.workspaceType === WorkspaceType.Mattermost) {
      expect(mattermost.card.props.attachments[0]!.actions).toBeUndefined();
    }
  });
});

describe("UnifiedApprovalCardBuilder XSS, mrkdwn, mention, and URL escaping", () => {
  test("neutralizes XSS tags, Slack mentions/links, mrkdwn emphasis, Markdown injections, control chars, and unsafe URLs", () => {
    const maliciousItem: UnifiedApprovalItem = buildItem({
      title: `<script>alert("xss")</script> <!channel> ${"A".repeat(200)}`,
      summary:
        "<img src=x onerror=alert(1)> <https://evil.example|Click> *fake* _italics_ ```break``` [phish](javascript:alert(1)) @channel @here <at>Admin</at>\u0000\u0007",
      actionPreview: "<script>steal()</script>\n<!everyone>\n`rm -rf /`",
      subjectName: "<svg onload=alert(1)> & @all",
      deepLinkPath: "javascript:alert(1)",
    });

    const slack: SlackApprovalCard = UnifiedApprovalCardBuilder.buildSlackCard(
      maliciousItem,
      { dashboardBaseUrl: "https://oneuptime.example.com" },
    );
    const teams: TeamsAdaptiveCard = UnifiedApprovalCardBuilder.buildTeamsCard(
      maliciousItem,
      { dashboardBaseUrl: "https://oneuptime.example.com" },
    );
    const mattermost: MattermostApprovalCard =
      UnifiedApprovalCardBuilder.buildMattermostCard(maliciousItem, {
        dashboardBaseUrl: "https://oneuptime.example.com",
      });

    // Slack header stays within Slack's 150-char hard limit.
    const slackHeaderText: string = (slack.blocks[0]!["text"] as JSONObject)[
      "text"
    ] as string;
    expect(slackHeaderText.length).toBeLessThanOrEqual(150);

    for (const rendered of [
      JSON.stringify(slack),
      JSON.stringify(teams),
      JSON.stringify(mattermost),
    ]) {
      expect(rendered).not.toContain("<script>");
      expect(rendered).not.toContain("<img ");
      expect(rendered).not.toContain("<svg ");
      expect(rendered).not.toContain("<at>");
      expect(rendered).not.toContain("<!channel>");
      expect(rendered).not.toContain("<!everyone>");
      expect(rendered).not.toContain("<https://evil.example|Click>");
      expect(rendered).not.toContain("](javascript:");
      expect(rendered).not.toContain('"url":"javascript:');
      expect(rendered).not.toContain('"title_link":"javascript:');
      expect(rendered).not.toContain("\\u0000");
      expect(rendered).not.toContain("\\u0007");
    }

    // Slack specifically escapes < and > into &lt; / &gt; in mrkdwn sections.
    const slackJson: string = JSON.stringify(slack);
    expect(slackJson).toContain("&lt;img src=x onerror=alert(1)&gt;");
    expect(slackJson).toContain("&lt;https://evil.example|Click&gt;");

    // Pure escaper sanity checks.
    const escapedSlackHere: string =
      escapeApprovalSlackMrkdwn("<!here> & *bold*");
    expect(escapedSlackHere).not.toContain("<!here>");
    expect(escapedSlackHere).not.toContain("*bold*");
    expect(escapedSlackHere).toContain("&lt;");
    expect(escapedSlackHere).toContain("&gt;");
    expect(escapedSlackHere).toContain("&amp;");
    expect(
      escapeApprovalMarkdownText("[x](https://evil.example)"),
    ).not.toContain("[x](https://evil.example)");
    expect(sanitizeApprovalPlainText("hello\u0000world")).toBe("helloworld");
    expect(
      resolveSafeDeepLinkUrl({
        deepLinkPath: "javascript:alert(1)",
        dashboardBaseUrl: "https://oneuptime.example.com",
      }),
    ).toBeUndefined();
    expect(
      resolveSafeDeepLinkUrl({
        deepLinkPath: "data:text/html,<script>alert(1)</script>",
      }),
    ).toBeUndefined();
    expect(
      resolveSafeDeepLinkUrl({
        deepLinkPath: "/dashboard/123/incidents/456",
        dashboardBaseUrl: "https://oneuptime.example.com/",
      }),
    ).toBe("https://oneuptime.example.com/dashboard/123/incidents/456");
    expect(
      formatApprovalProgress({
        receivedApprovals: 1,
        requiredApprovals: 2,
        status: UnifiedApprovalStatus.AwaitingSecondApproval,
      }),
    ).toBe("1/2 approvals (awaiting 2nd approver)");
  });
});
