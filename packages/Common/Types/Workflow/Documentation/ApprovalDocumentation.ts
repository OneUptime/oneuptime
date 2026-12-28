/*
 * Help for Request Approval: human-in-the-loop workflow gate backed by the
 * Unified Approval Inbox.
 */

import ComponentDocumentation, {
  ComponentDocumentationNoteType,
} from "./ComponentDocumentation";
import {
  ComponentDocumentationContext,
  ownReference,
} from "./DocumentationContext";
import { WorkflowDocsPaths, docsLink } from "./DocumentationLinks";

export type ApprovalDocumentationFunction = (
  context: ComponentDocumentationContext,
) => ComponentDocumentation;

export const getRequestApprovalDocumentation: ApprovalDocumentationFunction = (
  context: ComponentDocumentationContext,
): ComponentDocumentation => {
  return {
    summary:
      "Pauses the workflow until project members approve or reject the action in the Approval Inbox, or until it times out.",
    steps: [
      "Give the request a clear **Title** and **Summary** so reviewers know what will happen next.",
      "Choose a **Risk Level** and set **Timeout (Minutes)** for how long the workflow should wait.",
      "Connect **Approved**, **Rejected**, and **Timed Out** to handle each outcome.",
    ],
    examples: [
      {
        title: "Gate a production rollout",
        fields: [
          { name: "Title", value: "Promote checkout-api v1.5.0" },
          {
            name: "Summary",
            value: "Shift 100% of production traffic after canary checks pass.",
          },
          { name: "Timeout (Minutes)", value: "30" },
        ],
        description: `Use \`${ownReference(context, "approved-by-user-id")}\` or \`${ownReference(context, "decision-reason")}\` in later steps.`,
      },
    ],
    notes: [
      {
        type: ComponentDocumentationNoteType.Tip,
        text: "The run suspends cleanly without holding a worker, and resumes immediately once a decision is recorded.",
      },
      {
        type: ComponentDocumentationNoteType.Warning,
        text: "Set **Required Approvals** to 2 or more for two-person review; separation of duties blocks self-approval unless **Allow Self-Approval** is enabled.",
      },
    ],
    learnMore: [
      {
        title: "Cross-channel approval cards",
        paragraphs: [
          "Set **Notify Channels** to deliver interactive approval cards to connected Slack, Microsoft Teams, Mattermost, or email targets.",
          "Every approval carries a **Plan Fingerprint** so a modified request cannot be approved by mistake.",
        ],
      },
    ],
    links: [
      docsLink("Workflow runs and logs", WorkflowDocsPaths.runsAndLogs),
      docsLink("Sleep and suspended runs", WorkflowDocsPaths.sleep),
    ],
  };
};
