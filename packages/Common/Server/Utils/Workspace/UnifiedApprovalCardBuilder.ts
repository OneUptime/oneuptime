import crypto from "crypto";
import {
  UnifiedApprovalDecisionAction,
  UnifiedApprovalEngine,
  UnifiedApprovalItem,
  UnifiedApprovalRiskLevel,
  UnifiedApprovalStatus,
  UNIFIED_APPROVAL_ENGINE_LABELS,
  UNIFIED_APPROVAL_RISK_LABELS,
  isUnifiedApprovalActionableStatus,
  isUnifiedApprovalDecisionAction,
  isUnifiedApprovalEngine,
} from "../../../Types/Approval/UnifiedApproval";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../Utils/Markdown/FeedMarkdown";
import TokenSigningKey from "../TokenSigningKey";
import SlackUtil from "./Slack/Slack";
import MatrixMarkdown from "./Matrix/MatrixMarkdown";

/*
 * UNIFIED APPROVAL CARD BUILDER (Issue #13219).
 *
 * Renders canonical interactive approval cards with cross-channel parity for:
 *   - Slack (Block Kit)
 *   - Microsoft Teams (Adaptive Card 1.4)
 *   - Mattermost (Message Attachment with interactive action buttons)
 *
 * Every interactive button embeds a signed, tamper-evident action payload
 * (`engine`, `projectId`, `sourceRecordId`, `action`, `planFingerprint`)
 * signed with a key derived from TokenSigningKey so tampered or forged
 * button presses are rejected before any engine is invoked.
 *
 * All untrusted user/AI text is sanitized against XSS, HTML/tag injection,
 * Slack mrkdwn/mention spoofing, and Markdown link/image injection.
 */

export const UNIFIED_APPROVAL_APPROVE_ACTION_ID: string =
  "unified_approval_approve";
export const UNIFIED_APPROVAL_DISMISS_ACTION_ID: string =
  "unified_approval_dismiss";

const TOKEN_PREFIX: string = "ua1";
const SIGNING_KEY_LABEL: string = "unified-approval-card-action";
const MAX_SIGNED_PAYLOAD_LENGTH: number = 1024;
const MAX_SOURCE_RECORD_ID_LENGTH: number = 200;
const MAX_FINGERPRINT_LENGTH: number = 128;

// Slack Block Kit header plain_text maximum length is 150 characters.
const SLACK_HEADER_MAX_LENGTH: number = 150;
const SUMMARY_MAX_LENGTH: number = 500;
const PREVIEW_MAX_LENGTH: number = 400;
const FALLBACK_MAX_LENGTH: number = 240;

const WORD_JOINER: string = "\u2060";

const DEFAULT_MATTERMOST_CALLBACK_URL: string = "/api/mattermost/interactive";

export interface UnifiedApprovalCardActionPayload {
  engine: UnifiedApprovalEngine;
  projectId: string;
  sourceRecordId: string;
  action: UnifiedApprovalDecisionAction;
  planFingerprint?: string | undefined;
}

export interface UnifiedApprovalCardOptions {
  // Base dashboard origin (e.g. "https://oneuptime.com") used to turn relative deepLinkPath into a full URL.
  dashboardBaseUrl?: string | undefined;
  // Mattermost interactive action callback URL.
  mattermostCallbackUrl?: string | undefined;
}

export interface SlackApprovalCard {
  text: string;
  blocks: Array<JSONObject>;
}

export interface TeamsAdaptiveCard {
  $schema: string;
  type: "AdaptiveCard";
  version: string;
  fallbackText: string;
  body: Array<JSONObject>;
  actions: Array<JSONObject>;
}

export interface MattermostApprovalAttachment {
  fallback: string;
  color: string;
  pretext: string;
  title: string;
  title_link?: string | undefined;
  text: string;
  fields: Array<{ short: boolean; title: string; value: string }>;
  actions?: Array<JSONObject> | undefined;
}

export interface MattermostApprovalCard {
  text: string;
  props: {
    attachments: Array<MattermostApprovalAttachment>;
  };
}

export interface MatrixApprovalCard {
  body: string;
  formattedBody: string;
}

export type UnifiedApprovalChannelCard =
  | { workspaceType: WorkspaceType.Slack; card: SlackApprovalCard }
  | { workspaceType: WorkspaceType.MicrosoftTeams; card: TeamsAdaptiveCard }
  | { workspaceType: WorkspaceType.Mattermost; card: MattermostApprovalCard }
  | { workspaceType: WorkspaceType.Matrix; card: MatrixApprovalCard };

const RISK_HEX_COLORS: Readonly<Record<UnifiedApprovalRiskLevel, string>> = {
  [UnifiedApprovalRiskLevel.Critical]: "#dc2626",
  [UnifiedApprovalRiskLevel.High]: "#ea580c",
  [UnifiedApprovalRiskLevel.Medium]: "#ca8a04",
  [UnifiedApprovalRiskLevel.Low]: "#2563eb",
};

const TEAMS_RISK_COLORS: Readonly<Record<UnifiedApprovalRiskLevel, string>> = {
  [UnifiedApprovalRiskLevel.Critical]: "attention",
  [UnifiedApprovalRiskLevel.High]: "warning",
  [UnifiedApprovalRiskLevel.Medium]: "accent",
  [UnifiedApprovalRiskLevel.Low]: "good",
};

// Strips ASCII control characters (except tab/LF) and normalizes CRLF.
function stripControlChars(input: string): string {
  let out: string = "";
  const normalized: string = input
    .split("\r\n")
    .join("\n")
    .split("\r")
    .join("\n");

  for (let index: number = 0; index < normalized.length; index++) {
    const code: number = normalized.charCodeAt(index);

    if (code === 0x09 || code === 0x0a || (code >= 0x20 && code !== 0x7f)) {
      out += normalized[index]!;
    }
  }

  return out;
}

function truncateClean(text: string, maxLength: number): string {
  const trimmed: string = text.trim();

  if (trimmed.length <= maxLength) {
    return trimmed;
  }

  return `${trimmed.slice(0, Math.max(0, maxLength - 1)).trimEnd()}…`;
}

export function sanitizeApprovalPlainText(
  text: string | null | undefined,
  maxLength: number = SUMMARY_MAX_LENGTH,
): string {
  if (!text) {
    return "";
  }

  const cleaned: string = stripControlChars(text);
  const withoutMentions: string = FeedMarkdown.withoutChatSequences(cleaned);
  // Break any HTML/tag opener without altering visible glyphs in plain_text sinks.
  const withoutTags: string = withoutMentions
    .split("<")
    .join(`<${WORD_JOINER}`)
    .split(">")
    .join(`${WORD_JOINER}>`);

  return truncateClean(withoutTags, maxLength);
}

export function escapeApprovalSlackMrkdwn(
  text: string | null | undefined,
  maxLength: number = SUMMARY_MAX_LENGTH,
): string {
  if (!text) {
    return "";
  }

  const cleaned: string = truncateClean(stripControlChars(text), maxLength);
  const withoutMentions: string = FeedMarkdown.withoutChatSequences(cleaned);
  // Slack requires &amp;, &lt;, &gt; so <!channel>, <@U1>, <url|spoof>, and <script> never interpret.
  const escapedAngles: string = SlackUtil.escapeSlackText(withoutMentions);

  // Neutralize Slack mrkdwn emphasis/code delimiters, @-mentions, and Markdown link patterns.
  const backtickChar: string = String.fromCharCode(0x60);

  return escapedAngles
    .split("*")
    .join(`*${WORD_JOINER}`)
    .split("_")
    .join(`_${WORD_JOINER}`)
    .split("~")
    .join(`~${WORD_JOINER}`)
    .split(backtickChar)
    .join([backtickChar, WORD_JOINER].join(""))
    .split("](")
    .join(`]${WORD_JOINER}(`)
    .split("@")
    .join(`@${WORD_JOINER}`);
}

export function escapeApprovalMarkdownText(
  text: string | null | undefined,
  maxLength: number = SUMMARY_MAX_LENGTH,
): string {
  if (!text) {
    return "";
  }

  const cleaned: string = truncateClean(stripControlChars(text), maxLength);
  const escaped: string = FeedMarkdown.multilineText(cleaned).toString();

  // Break any remaining `<`, `](`, or `@` opener so HTML tags, Teams `<at>`, Markdown links, and mentions cannot interpret.
  return escaped
    .split("<")
    .join(`<${WORD_JOINER}`)
    .split("](")
    .join(`]${WORD_JOINER}(`)
    .split("@")
    .join(`@${WORD_JOINER}`);
}

const WHITESPACE_PATTERN: RegExp = /\s/;

function hasWhitespaceOrControlChar(value: string): boolean {
  for (let index: number = 0; index < value.length; index++) {
    const code: number = value.charCodeAt(index);

    if (code <= 0x20 || code === 0x7f) {
      return true;
    }
  }

  return WHITESPACE_PATTERN.test(value);
}

export function resolveSafeDeepLinkUrl(data: {
  deepLinkPath?: string | undefined;
  dashboardBaseUrl?: string | undefined;
}): string | undefined {
  const pathOrUrl: string = (data.deepLinkPath || "").trim();

  if (!pathOrUrl) {
    return undefined;
  }

  // Reject whitespace or control characters in URLs.
  if (hasWhitespaceOrControlChar(pathOrUrl)) {
    return undefined;
  }

  let candidate: string = pathOrUrl;

  if (pathOrUrl.startsWith("/")) {
    const base: string = (data.dashboardBaseUrl || "")
      .trim()
      .replace(/\/+$/, "");

    if (!base) {
      return undefined;
    }

    candidate = `${base}${pathOrUrl}`;
  }

  try {
    const parsed: globalThis.URL = new globalThis.URL(candidate);

    if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
      return undefined;
    }

    return parsed.toString();
  } catch {
    return undefined;
  }
}

export function formatApprovalProgress(
  item: Pick<
    UnifiedApprovalItem,
    "receivedApprovals" | "requiredApprovals" | "status"
  >,
): string {
  const required: number = Math.max(1, item.requiredApprovals || 1);
  const received: number = Math.max(0, item.receivedApprovals || 0);
  const ratio: string = `${received}/${required} approvals`;

  if (item.status === UnifiedApprovalStatus.AwaitingSecondApproval) {
    return `${ratio} (awaiting 2nd approver)`;
  }

  return ratio;
}

export function formatRiskBadge(riskLevel: UnifiedApprovalRiskLevel): string {
  return `[${UNIFIED_APPROVAL_RISK_LABELS[riskLevel].toUpperCase()}]`;
}

export function formatStatusLabel(status: UnifiedApprovalStatus): string {
  switch (status) {
    case UnifiedApprovalStatus.Pending:
      return "Pending";
    case UnifiedApprovalStatus.AwaitingSecondApproval:
      return "Awaiting second approval";
    case UnifiedApprovalStatus.Approved:
      return "Approved";
    case UnifiedApprovalStatus.Dismissed:
      return "Dismissed";
    case UnifiedApprovalStatus.Expired:
      return "Expired";
  }
}

function getApproveButtonLabel(item: UnifiedApprovalItem): string {
  if (item.status === UnifiedApprovalStatus.AwaitingSecondApproval) {
    return `Approve (${Math.min(item.receivedApprovals + 1, item.requiredApprovals)}/${item.requiredApprovals})`;
  }

  if (item.requiredApprovals > 1) {
    return `Approve (1/${item.requiredApprovals})`;
  }

  return "Approve";
}

function getDismissButtonLabel(item: UnifiedApprovalItem): string {
  if (
    item.engine === UnifiedApprovalEngine.PublicNote ||
    item.engine === UnifiedApprovalEngine.SecurityPlaybook
  ) {
    return "Reject";
  }

  return "Dismiss";
}

export default class UnifiedApprovalCardBuilder {
  private static sign(encodedPayload: string): string {
    return crypto
      .createHmac("sha256", TokenSigningKey.deriveKey(SIGNING_KEY_LABEL))
      .update(encodedPayload, "utf8")
      .digest("base64url");
  }

  private static signaturesMatch(expected: string, actual: string): boolean {
    const expectedBuf: Buffer = Buffer.from(expected, "utf8");
    const actualBuf: Buffer = Buffer.from(actual, "utf8");

    if (expectedBuf.length !== actualBuf.length) {
      return false;
    }

    return crypto.timingSafeEqual(expectedBuf, actualBuf);
  }

  public static signActionPayload(
    payload: UnifiedApprovalCardActionPayload,
  ): string {
    const encoded: string = Buffer.from(
      JSON.stringify([
        payload.engine,
        payload.projectId,
        payload.sourceRecordId,
        payload.action,
        payload.planFingerprint || "",
      ]),
      "utf8",
    ).toString("base64url");

    return `${TOKEN_PREFIX}.${encoded}.${UnifiedApprovalCardBuilder.sign(encoded)}`;
  }

  public static verifyActionPayload(
    token: unknown,
  ): UnifiedApprovalCardActionPayload | null {
    if (
      typeof token !== "string" ||
      !token ||
      token.length > MAX_SIGNED_PAYLOAD_LENGTH
    ) {
      return null;
    }

    const parts: Array<string> = token.split(".");

    if (parts.length !== 3 || parts[0] !== TOKEN_PREFIX) {
      return null;
    }

    const encoded: string = parts[1] || "";
    const signature: string = parts[2] || "";

    if (
      !encoded ||
      !signature ||
      !UnifiedApprovalCardBuilder.signaturesMatch(
        UnifiedApprovalCardBuilder.sign(encoded),
        signature,
      )
    ) {
      return null;
    }

    let decoded: unknown;

    try {
      decoded = JSON.parse(Buffer.from(encoded, "base64url").toString("utf8"));
    } catch {
      return null;
    }

    if (!Array.isArray(decoded) || decoded.length !== 5) {
      return null;
    }

    const [engine, projectId, sourceRecordId, action, planFingerprint] =
      decoded;

    if (!isUnifiedApprovalEngine(engine)) {
      return null;
    }

    if (typeof projectId !== "string" || !ObjectID.isValidUUID(projectId)) {
      return null;
    }

    if (
      typeof sourceRecordId !== "string" ||
      !sourceRecordId.trim() ||
      sourceRecordId.length > MAX_SOURCE_RECORD_ID_LENGTH
    ) {
      return null;
    }

    if (!isUnifiedApprovalDecisionAction(action)) {
      return null;
    }

    if (
      typeof planFingerprint !== "string" ||
      planFingerprint.length > MAX_FINGERPRINT_LENGTH
    ) {
      return null;
    }

    return {
      engine,
      projectId,
      sourceRecordId,
      action,
      ...(planFingerprint ? { planFingerprint } : {}),
    };
  }

  private static buildSignedButtons(item: UnifiedApprovalItem): {
    approveToken: string;
    dismissToken: string;
  } {
    return {
      approveToken: UnifiedApprovalCardBuilder.signActionPayload({
        engine: item.engine,
        projectId: item.projectId,
        sourceRecordId: item.sourceRecordId,
        action: UnifiedApprovalDecisionAction.Approve,
        planFingerprint: item.planFingerprint,
      }),
      dismissToken: UnifiedApprovalCardBuilder.signActionPayload({
        engine: item.engine,
        projectId: item.projectId,
        sourceRecordId: item.sourceRecordId,
        action: UnifiedApprovalDecisionAction.Dismiss,
        planFingerprint: item.planFingerprint,
      }),
    };
  }

  private static buildFallbackText(item: UnifiedApprovalItem): string {
    const badge: string = formatRiskBadge(item.riskLevel);
    const engineLabel: string = UNIFIED_APPROVAL_ENGINE_LABELS[item.engine];
    const progress: string = formatApprovalProgress(item);
    const safeTitle: string = sanitizeApprovalPlainText(
      item.title,
      SLACK_HEADER_MAX_LENGTH,
    );

    return truncateClean(
      `${badge} ${engineLabel} approval (${progress}): ${safeTitle}`,
      FALLBACK_MAX_LENGTH,
    );
  }

  public static buildSlackCard(
    item: UnifiedApprovalItem,
    options?: UnifiedApprovalCardOptions | undefined,
  ): SlackApprovalCard {
    const engineLabel: string = UNIFIED_APPROVAL_ENGINE_LABELS[item.engine];
    const riskBadge: string = formatRiskBadge(item.riskLevel);
    const progress: string = formatApprovalProgress(item);
    const statusLabel: string = formatStatusLabel(item.status);
    const safeHeaderText: string = sanitizeApprovalPlainText(
      `${riskBadge} ${item.title}`,
      SLACK_HEADER_MAX_LENGTH,
    );
    const safeSummaryMrkdwn: string = escapeApprovalSlackMrkdwn(
      item.summary,
      SUMMARY_MAX_LENGTH,
    );
    const safeUrl: string | undefined = resolveSafeDeepLinkUrl({
      deepLinkPath: item.deepLinkPath,
      dashboardBaseUrl: options?.dashboardBaseUrl,
    });

    const fields: Array<JSONObject> = [
      {
        type: "mrkdwn",
        text: `*Engine*\n${escapeApprovalSlackMrkdwn(engineLabel, 64)}`,
      },
      {
        type: "mrkdwn",
        text: `*Risk*\n${escapeApprovalSlackMrkdwn(riskBadge, 32)}`,
      },
      {
        type: "mrkdwn",
        text: `*Approvals*\n${escapeApprovalSlackMrkdwn(progress, 64)}`,
      },
      {
        type: "mrkdwn",
        text: `*Status*\n${escapeApprovalSlackMrkdwn(statusLabel, 64)}`,
      },
    ];

    if (item.subjectName || item.subjectType) {
      const subjectLabel: string = item.subjectName
        ? item.subjectType
          ? `${item.subjectType}: ${item.subjectName}`
          : item.subjectName
        : String(item.subjectType);
      fields.push({
        type: "mrkdwn",
        text: `*Subject*\n${escapeApprovalSlackMrkdwn(subjectLabel, 120)}`,
      });
    }

    if (item.expiresAt) {
      fields.push({
        type: "mrkdwn",
        text: `*Expires*\n${escapeApprovalSlackMrkdwn(item.expiresAt, 64)}`,
      });
    }

    const blocks: Array<JSONObject> = [
      {
        type: "header",
        text: {
          type: "plain_text",
          text: safeHeaderText,
          emoji: true,
        },
      },
      {
        type: "section",
        text: {
          type: "mrkdwn",
          text: safeSummaryMrkdwn || "Approval requested.",
        },
        fields,
      },
    ];

    if (item.actionPreview) {
      blocks.push({
        type: "section",
        text: {
          type: "mrkdwn",
          text: `*Proposed action*\n${escapeApprovalSlackMrkdwn(item.actionPreview, PREVIEW_MAX_LENGTH)}`,
        },
      });
    }

    const contextElements: Array<JSONObject> = [];

    if (item.planFingerprint) {
      contextElements.push({
        type: "mrkdwn",
        text: `Plan fingerprint: ${escapeApprovalSlackMrkdwn(item.planFingerprint, MAX_FINGERPRINT_LENGTH)}`,
      });
    }

    if (item.enforceSeparationOfDuties) {
      contextElements.push({
        type: "mrkdwn",
        text: "Separation of duties enforced: requester cannot self-approve.",
      });
    }

    if (contextElements.length > 0) {
      blocks.push({
        type: "context",
        elements: contextElements,
      });
    }

    if (isUnifiedApprovalActionableStatus(item.status)) {
      const { approveToken, dismissToken } =
        UnifiedApprovalCardBuilder.buildSignedButtons(item);
      const elements: Array<JSONObject> = [
        {
          type: "button",
          text: {
            type: "plain_text",
            text: getApproveButtonLabel(item),
            emoji: true,
          },
          style: "primary",
          action_id: UNIFIED_APPROVAL_APPROVE_ACTION_ID,
          value: approveToken,
        },
        {
          type: "button",
          text: {
            type: "plain_text",
            text: getDismissButtonLabel(item),
            emoji: true,
          },
          style: "danger",
          action_id: UNIFIED_APPROVAL_DISMISS_ACTION_ID,
          value: dismissToken,
        },
      ];

      if (safeUrl) {
        elements.push({
          type: "button",
          text: {
            type: "plain_text",
            text: "Open in OneUptime",
            emoji: true,
          },
          url: safeUrl,
        });
      }

      blocks.push({
        type: "actions",
        elements,
      });
    }

    return {
      text: UnifiedApprovalCardBuilder.buildFallbackText(item),
      blocks,
    };
  }

  public static buildTeamsCard(
    item: UnifiedApprovalItem,
    options?: UnifiedApprovalCardOptions | undefined,
  ): TeamsAdaptiveCard {
    const engineLabel: string = UNIFIED_APPROVAL_ENGINE_LABELS[item.engine];
    const riskBadge: string = formatRiskBadge(item.riskLevel);
    const progress: string = formatApprovalProgress(item);
    const statusLabel: string = formatStatusLabel(item.status);
    const safeTitle: string = escapeApprovalMarkdownText(
      item.title,
      SLACK_HEADER_MAX_LENGTH,
    );
    const safeSummary: string = escapeApprovalMarkdownText(
      item.summary,
      SUMMARY_MAX_LENGTH,
    );
    const safeUrl: string | undefined = resolveSafeDeepLinkUrl({
      deepLinkPath: item.deepLinkPath,
      dashboardBaseUrl: options?.dashboardBaseUrl,
    });

    const facts: Array<{ title: string; value: string }> = [
      { title: "Engine", value: engineLabel },
      { title: "Risk", value: riskBadge },
      { title: "Approvals", value: progress },
      { title: "Status", value: statusLabel },
    ];

    if (item.subjectName || item.subjectType) {
      const subjectLabel: string = item.subjectName
        ? item.subjectType
          ? `${item.subjectType}: ${item.subjectName}`
          : item.subjectName
        : String(item.subjectType);
      facts.push({
        title: "Subject",
        value: escapeApprovalMarkdownText(subjectLabel, 120),
      });
    }

    if (item.planFingerprint) {
      facts.push({
        title: "Plan Fingerprint",
        value: sanitizeApprovalPlainText(
          item.planFingerprint,
          MAX_FINGERPRINT_LENGTH,
        ),
      });
    }

    if (item.expiresAt) {
      facts.push({
        title: "Expires",
        value: sanitizeApprovalPlainText(item.expiresAt, 64),
      });
    }

    const body: Array<JSONObject> = [
      {
        type: "ColumnSet",
        columns: [
          {
            type: "Column",
            width: "stretch",
            items: [
              {
                type: "TextBlock",
                text: safeTitle || "Approval requested",
                weight: "Bolder",
                size: "Medium",
                wrap: true,
              },
            ],
          },
          {
            type: "Column",
            width: "auto",
            items: [
              {
                type: "TextBlock",
                text: riskBadge,
                weight: "Bolder",
                color: TEAMS_RISK_COLORS[item.riskLevel],
                horizontalAlignment: "Right",
              },
            ],
          },
        ],
      },
      {
        type: "TextBlock",
        text: safeSummary || "Approval requested.",
        wrap: true,
        spacing: "Small",
      },
      {
        type: "FactSet",
        facts,
      },
    ];

    if (item.actionPreview) {
      body.push({
        type: "Container",
        style: "emphasis",
        items: [
          {
            type: "TextBlock",
            text: "Proposed action",
            weight: "Bolder",
            size: "Small",
          },
          {
            type: "TextBlock",
            text: escapeApprovalMarkdownText(
              item.actionPreview,
              PREVIEW_MAX_LENGTH,
            ),
            wrap: true,
            fontType: "Monospace",
            size: "Small",
          },
        ],
      });
    }

    if (item.enforceSeparationOfDuties) {
      body.push({
        type: "TextBlock",
        text: "Separation of duties enforced: requester cannot self-approve.",
        isSubtle: true,
        size: "Small",
        wrap: true,
      });
    }

    const actions: Array<JSONObject> = [];

    if (isUnifiedApprovalActionableStatus(item.status)) {
      const { approveToken, dismissToken } =
        UnifiedApprovalCardBuilder.buildSignedButtons(item);

      actions.push(
        {
          type: "Action.Submit",
          title: getApproveButtonLabel(item),
          style: "positive",
          data: {
            actionId: UNIFIED_APPROVAL_APPROVE_ACTION_ID,
            payload: approveToken,
            engine: item.engine,
            sourceRecordId: item.sourceRecordId,
            decision: UnifiedApprovalDecisionAction.Approve,
            ...(item.planFingerprint
              ? { planFingerprint: item.planFingerprint }
              : {}),
          },
        },
        {
          type: "Action.Submit",
          title: getDismissButtonLabel(item),
          style: "destructive",
          data: {
            actionId: UNIFIED_APPROVAL_DISMISS_ACTION_ID,
            payload: dismissToken,
            engine: item.engine,
            sourceRecordId: item.sourceRecordId,
            decision: UnifiedApprovalDecisionAction.Dismiss,
            ...(item.planFingerprint
              ? { planFingerprint: item.planFingerprint }
              : {}),
          },
        },
      );
    }

    if (safeUrl) {
      actions.push({
        type: "Action.OpenUrl",
        title: "Open in OneUptime",
        url: safeUrl,
      });
    }

    return {
      $schema: "http://adaptivecards.io/schemas/adaptive-card.json",
      type: "AdaptiveCard",
      version: "1.4",
      fallbackText: UnifiedApprovalCardBuilder.buildFallbackText(item),
      body,
      actions,
    };
  }

  public static buildMattermostCard(
    item: UnifiedApprovalItem,
    options?: UnifiedApprovalCardOptions | undefined,
  ): MattermostApprovalCard {
    const engineLabel: string = UNIFIED_APPROVAL_ENGINE_LABELS[item.engine];
    const riskBadge: string = formatRiskBadge(item.riskLevel);
    const progress: string = formatApprovalProgress(item);
    const statusLabel: string = formatStatusLabel(item.status);
    const fallback: string = UnifiedApprovalCardBuilder.buildFallbackText(item);
    const safeTitle: string = sanitizeApprovalPlainText(
      item.title,
      SLACK_HEADER_MAX_LENGTH,
    );
    const safeSummary: string = escapeApprovalMarkdownText(
      item.summary,
      SUMMARY_MAX_LENGTH,
    );
    const safeUrl: string | undefined = resolveSafeDeepLinkUrl({
      deepLinkPath: item.deepLinkPath,
      dashboardBaseUrl: options?.dashboardBaseUrl,
    });
    const callbackUrl: string =
      (options?.mattermostCallbackUrl || "").trim() ||
      DEFAULT_MATTERMOST_CALLBACK_URL;

    const textParts: Array<string> = [safeSummary || "Approval requested."];

    if (item.actionPreview) {
      const previewHeading: string = mdText`**Proposed action:**`.toString();
      textParts.push(
        `${previewHeading}\n${escapeApprovalMarkdownText(item.actionPreview, PREVIEW_MAX_LENGTH)}`,
      );
    }

    if (item.enforceSeparationOfDuties) {
      textParts.push(
        "Separation of duties enforced: requester cannot self-approve.",
      );
    }

    const fields: Array<{ short: boolean; title: string; value: string }> = [
      { short: true, title: "Engine", value: engineLabel },
      { short: true, title: "Risk", value: riskBadge },
      { short: true, title: "Approvals", value: progress },
      { short: true, title: "Status", value: statusLabel },
    ];

    if (item.subjectName || item.subjectType) {
      const subjectLabel: string = item.subjectName
        ? item.subjectType
          ? `${item.subjectType}: ${item.subjectName}`
          : item.subjectName
        : String(item.subjectType);
      fields.push({
        short: true,
        title: "Subject",
        value: escapeApprovalMarkdownText(subjectLabel, 120),
      });
    }

    if (item.planFingerprint) {
      fields.push({
        short: true,
        title: "Plan Fingerprint",
        value: sanitizeApprovalPlainText(
          item.planFingerprint,
          MAX_FINGERPRINT_LENGTH,
        ),
      });
    }

    if (item.expiresAt) {
      fields.push({
        short: true,
        title: "Expires",
        value: sanitizeApprovalPlainText(item.expiresAt, 64),
      });
    }

    const attachment: MattermostApprovalAttachment = {
      fallback,
      color: RISK_HEX_COLORS[item.riskLevel],
      pretext: mdText`${riskBadge} **${engineLabel} Approval**`.toString(),
      title: safeTitle || "Approval requested",
      ...(safeUrl ? { title_link: safeUrl } : {}),
      text: textParts.join("\n\n"),
      fields,
    };

    if (isUnifiedApprovalActionableStatus(item.status)) {
      const { approveToken, dismissToken } =
        UnifiedApprovalCardBuilder.buildSignedButtons(item);

      attachment.actions = [
        {
          id: "unifiedapprovalapprove",
          name: getApproveButtonLabel(item),
          type: "button",
          style: "primary",
          integration: {
            url: callbackUrl,
            context: {
              action_id: UNIFIED_APPROVAL_APPROVE_ACTION_ID,
              payload: approveToken,
              engine: item.engine,
              sourceRecordId: item.sourceRecordId,
              decision: UnifiedApprovalDecisionAction.Approve,
              ...(item.planFingerprint
                ? { planFingerprint: item.planFingerprint }
                : {}),
            },
          },
        },
        {
          id: "unifiedapprovaldismiss",
          name: getDismissButtonLabel(item),
          type: "button",
          style: "danger",
          integration: {
            url: callbackUrl,
            context: {
              action_id: UNIFIED_APPROVAL_DISMISS_ACTION_ID,
              payload: dismissToken,
              engine: item.engine,
              sourceRecordId: item.sourceRecordId,
              decision: UnifiedApprovalDecisionAction.Dismiss,
              ...(item.planFingerprint
                ? { planFingerprint: item.planFingerprint }
                : {}),
            },
          },
        },
      ];
    }

    return {
      text: fallback,
      props: {
        attachments: [attachment],
      },
    };
  }

  public static buildCard(
    workspaceType: WorkspaceType,
    item: UnifiedApprovalItem,
    options?: UnifiedApprovalCardOptions | undefined,
  ): UnifiedApprovalChannelCard {
    switch (workspaceType) {
      case WorkspaceType.Slack:
        return {
          workspaceType: WorkspaceType.Slack,
          card: UnifiedApprovalCardBuilder.buildSlackCard(item, options),
        };
      case WorkspaceType.MicrosoftTeams:
        return {
          workspaceType: WorkspaceType.MicrosoftTeams,
          card: UnifiedApprovalCardBuilder.buildTeamsCard(item, options),
        };
      case WorkspaceType.Mattermost:
        return {
          workspaceType: WorkspaceType.Mattermost,
          card: UnifiedApprovalCardBuilder.buildMattermostCard(item, options),
        };
      case WorkspaceType.Matrix: {
        const mattermostCard: MattermostApprovalCard =
          UnifiedApprovalCardBuilder.buildMattermostCard(item, options);
        const attachment: MattermostApprovalAttachment | undefined =
          mattermostCard.props.attachments[0];
        const parts: Array<MarkdownText> = [];

        if (attachment?.title) {
          parts.push(mdText`**${attachment.title}**`);
        } else if (mattermostCard.text) {
          parts.push(mdText`${mattermostCard.text}`);
        }

        if (attachment?.text) {
          parts.push(mdText`${attachment.text}`);
        }

        for (const field of attachment?.fields || []) {
          parts.push(mdText`**${field.title}:** ${field.value}`);
        }

        if (attachment?.title_link) {
          parts.push(
            FeedMarkdown.link("View in OneUptime", attachment.title_link),
          );
        }

        const rendered: { body: string; formattedBody: string } =
          MatrixMarkdown.renderPieces(
            [
              {
                kind: "markdown",
                text: FeedMarkdown.join(parts, "\n\n").toString(),
              },
            ],
            mattermostCard.text,
          );

        return {
          workspaceType: WorkspaceType.Matrix,
          card: {
            body: rendered.body,
            formattedBody: rendered.formattedBody,
          },
        };
      }
    }
  }
}
