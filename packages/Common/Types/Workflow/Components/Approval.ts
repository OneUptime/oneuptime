import { UnifiedApprovalRiskLevel } from "../../Approval/UnifiedApproval";
import IconProp from "../../Icon/IconProp";
import { translationKey } from "../../Translator";
import ComponentMetadata, {
  ComponentInputType,
  ComponentType,
} from "../Component";
import ComponentID from "../ComponentID";

export const DEFAULT_WORKFLOW_APPROVAL_TIMEOUT_MINUTES: number = 60;
export const MIN_WORKFLOW_APPROVAL_TIMEOUT_MINUTES: number = 1;
export const MAX_WORKFLOW_APPROVAL_TIMEOUT_MINUTES: number = 43_200; // 30 days
export const DEFAULT_WORKFLOW_APPROVAL_REQUIRED_APPROVALS: number = 1;
export const MIN_WORKFLOW_APPROVAL_REQUIRED_APPROVALS: number = 1;
export const MAX_WORKFLOW_APPROVAL_REQUIRED_APPROVALS: number = 5;
export const MAX_WORKFLOW_APPROVAL_NOTIFY_CHANNELS: number = 10;

const components: Array<ComponentMetadata> = [
  {
    id: ComponentID.RequestApproval,
    title: translationKey("Request Approval"),
    category: translationKey("Utils"),
    description: translationKey(
      "Pause the workflow until one or more project members approve or reject the action in the Approval Inbox, or until the timeout expires.",
    ),
    iconProp: IconProp.CheckCircle,
    componentType: ComponentType.Component,
    arguments: [
      {
        type: ComponentInputType.Text,
        name: translationKey("Title"),
        description: translationKey(
          "Short title shown in the Approval Inbox and notification cards.",
        ),
        required: true,
        id: "title",
        placeholder: "Approve production rollout",
      },
      {
        type: ComponentInputType.LongText,
        name: translationKey("Summary"),
        description: translationKey(
          "Explain what the workflow will do if approved so reviewers have full context.",
        ),
        required: true,
        id: "summary",
        placeholder:
          "Promote release 1.5.0 to 100% of production traffic for checkout-api.",
      },
      {
        type: ComponentInputType.Choice,
        name: translationKey("Risk Level"),
        description: translationKey(
          "Risk classification shown on the approval request and used to prioritize the inbox.",
        ),
        required: false,
        id: "risk-level",
        choices: [
          {
            value: UnifiedApprovalRiskLevel.Medium,
            label: translationKey("Medium"),
            description: translationKey(
              "Standard operational change with moderate impact.",
            ),
          },
          {
            value: UnifiedApprovalRiskLevel.Low,
            label: translationKey("Low"),
            description: translationKey(
              "Low-impact change that is easy to reverse.",
            ),
          },
          {
            value: UnifiedApprovalRiskLevel.High,
            label: translationKey("High"),
            description: translationKey(
              "High-impact production change requiring careful review.",
            ),
          },
          {
            value: UnifiedApprovalRiskLevel.Critical,
            label: translationKey("Critical"),
            description: translationKey(
              "Critical production change with wide blast radius.",
            ),
          },
        ],
      },
      {
        type: ComponentInputType.Number,
        name: translationKey("Timeout (Minutes)"),
        description: translationKey(
          "Minutes to wait for a decision before routing to Timed Out, from 1 to 43200. Defaults to 60.",
        ),
        required: false,
        id: "timeout-minutes",
        placeholder: "60",
      },
      {
        type: ComponentInputType.Number,
        name: translationKey("Required Approvals"),
        description: translationKey(
          "Number of distinct approvers required before taking Approved, from 1 to 5. Defaults to 1.",
        ),
        required: false,
        id: "required-approvals",
        placeholder: "1",
        isAdvanced: true,
      },
      {
        type: ComponentInputType.Text,
        name: translationKey("Notify Channels"),
        description: translationKey(
          "Optional comma-separated targets to send interactive approval cards to (for example slack:#ops, teams:<channel-id>, mattermost:#ops, or email:oncall@example.com).",
        ),
        required: false,
        id: "notify-channels",
        placeholder: "slack:#ops, email:oncall@example.com",
        isAdvanced: true,
      },
      {
        type: ComponentInputType.LongText,
        name: translationKey("Action Preview"),
        description: translationKey(
          "Optional command, payload, or diff preview included in the approval fingerprint and cards.",
        ),
        required: false,
        id: "action-preview",
        placeholder: "kubectl rollout resume deployment/checkout-api",
        isAdvanced: true,
      },
      {
        type: ComponentInputType.Text,
        name: translationKey("Requested By User ID"),
        description: translationKey(
          "Optional user ID of the person who initiated this request, used to enforce separation of duties.",
        ),
        required: false,
        id: "requested-by-user-id",
        placeholder: "{{local.components.manual-1.returnValues.userId}}",
        isAdvanced: true,
      },
      {
        type: ComponentInputType.Boolean,
        name: translationKey("Allow Self-Approval"),
        description: translationKey(
          "Allow the requester to approve their own request. Off by default so separation of duties is enforced.",
        ),
        required: false,
        id: "allow-self-approval",
        isAdvanced: true,
      },
    ],
    returnValues: [
      {
        type: ComponentInputType.Text,
        name: translationKey("Approval ID"),
        description: translationKey(
          "Identifier of this workflow approval request.",
        ),
        required: false,
        id: "approval-id",
      },
      {
        type: ComponentInputType.Text,
        name: translationKey("Status"),
        description: translationKey(
          "Final or current approval status (Approved, Rejected, TimedOut, Pending, or AwaitingSecondApproval).",
        ),
        required: false,
        id: "status",
      },
      {
        type: ComponentInputType.Text,
        name: translationKey("Approver User ID"),
        description: translationKey(
          "User ID of the project member who made the final approval or rejection decision.",
        ),
        required: false,
        id: "approved-by-user-id",
      },
      {
        type: ComponentInputType.JSONArray,
        name: translationKey("Approver User IDs"),
        description: translationKey(
          "List of distinct user IDs who approved this request.",
        ),
        required: false,
        id: "approver-user-ids",
      },
      {
        type: ComponentInputType.LongText,
        name: translationKey("Decision Reason"),
        description: translationKey(
          "Reason or note provided with the approval, rejection, or timeout.",
        ),
        required: false,
        id: "decision-reason",
      },
      {
        type: ComponentInputType.DateTime,
        name: translationKey("Decided At"),
        description: translationKey(
          "ISO timestamp when the approval request reached its final decision.",
        ),
        required: false,
        id: "decided-at",
      },
      {
        type: ComponentInputType.Text,
        name: translationKey("Plan Fingerprint"),
        description: translationKey(
          "Tamper-evident hash of the approval request parameters.",
        ),
        required: false,
        id: "plan-fingerprint",
      },
      {
        type: ComponentInputType.JSONArray,
        name: translationKey("Notified Channels"),
        description: translationKey(
          "List of notification targets that received the approval card.",
        ),
        required: false,
        id: "notified-channels",
      },
    ],
    inPorts: [
      {
        title: translationKey("In"),
        description: translationKey(
          "Connect the step that should run before requesting approval.",
        ),
        id: "in",
      },
    ],
    outPorts: [
      {
        title: translationKey("Approved"),
        description: translationKey(
          "Runs when the required number of distinct approvers approve this request.",
        ),
        id: "approved",
      },
      {
        title: translationKey("Rejected"),
        description: translationKey(
          "Runs when an approver rejects or dismisses this request, or when validation fails.",
        ),
        id: "rejected",
      },
      {
        title: translationKey("Timed Out"),
        description: translationKey(
          "Runs when the timeout expires before enough approvals are received.",
        ),
        id: "timed-out",
      },
    ],
  },
];

export default components;
