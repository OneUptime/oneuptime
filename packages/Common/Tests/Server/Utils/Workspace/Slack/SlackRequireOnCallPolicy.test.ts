import { afterEach, describe, expect, jest, test } from "@jest/globals";
import IncidentSeverity from "../../../../../Models/DatabaseModels/IncidentSeverity";
import OnCallDutyPolicy from "../../../../../Models/DatabaseModels/OnCallDutyPolicy";
import Project from "../../../../../Models/DatabaseModels/Project";
import AIService from "../../../../../Server/Services/AIService";
import IncidentSeverityService from "../../../../../Server/Services/IncidentSeverityService";
import LabelService from "../../../../../Server/Services/LabelService";
import MonitorService from "../../../../../Server/Services/MonitorService";
import MonitorStatusService from "../../../../../Server/Services/MonitorStatusService";
import OnCallDutyPolicyService from "../../../../../Server/Services/OnCallDutyPolicyService";
import ProjectService from "../../../../../Server/Services/ProjectService";
import Response from "../../../../../Server/Utils/Response";
import SlackIncidentActions from "../../../../../Server/Utils/Workspace/Slack/Actions/Incident";
import SlackActionAuthorization from "../../../../../Server/Utils/Workspace/Slack/Actions/Authorization";
import SlackActionAnswer from "../../../../../Server/Utils/Workspace/Slack/Actions/Answer";
import SlackActionType from "../../../../../Server/Utils/Workspace/Slack/Actions/ActionTypes";
import { SlackRequest } from "../../../../../Server/Utils/Workspace/Slack/Actions/Auth";
import WorkspaceActionAuthorization from "../../../../../Server/Utils/Workspace/WorkspaceActionAuthorization";
import WorkspaceAffectedResources from "../../../../../Server/Utils/Workspace/WorkspaceAffectedResources";
import WorkspaceIncidentDeclaredByHand, {
  WORKSPACE_DECLARED_BY_HAND_TEXT,
} from "../../../../../Server/Utils/Workspace/WorkspaceIncidentDeclaredByHand";
import WorkspaceIncidentFromAlert from "../../../../../Server/Utils/Workspace/WorkspaceIncidentFromAlert";
import WorkspaceIncidentSubscriberNotification from "../../../../../Server/Utils/Workspace/WorkspaceIncidentSubscriberNotification";
import ObjectID from "../../../../../Types/ObjectID";
import {
  WorkspaceDropdownBlock,
  WorkspaceModalBlock,
} from "../../../../../Types/Workspace/WorkspaceMessagePayload";

const PROJECT_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const USER_ID: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");

function makeSlackRequest(): SlackRequest {
  return {
    projectId: PROJECT_ID,
    slackUserId: "U123",
    slackChannelId: "C123",
    botUserId: "B123",
    projectAuthToken: "xoxb-test",
    userId: USER_ID,
    triggerId: "trigger-1",
    actions: [{ actionType: SlackActionType.NewIncident, actionValue: "" }],
    viewValues: {},
  } as unknown as SlackRequest;
}

function stubModalDeps(options: {
  isOnCallPolicyRequired: boolean;
  isDeclaredByHandAcknowledged?: boolean;
  policies: Array<OnCallDutyPolicy>;
}): {
  showModalSpy: ReturnType<typeof jest.spyOn>;
  sendRefusalSpy: ReturnType<typeof jest.spyOn>;
} {
  jest.spyOn(Response, "sendTextResponse").mockImplementation(() => {});
  jest.spyOn(SlackActionAuthorization, "authorize").mockResolvedValue({
    tenantId: PROJECT_ID,
    userId: USER_ID,
  });

  const severity: IncidentSeverity = new IncidentSeverity();
  severity._id = ObjectID.generate().toString();
  severity.name = "Critical";

  jest
    .spyOn(WorkspaceActionAuthorization, "findReadable")
    .mockImplementation((async (args: { service: unknown }) => {
      if (args.service === IncidentSeverityService) {
        return [severity];
      }
      if (args.service === OnCallDutyPolicyService) {
        return options.policies;
      }
      if (
        args.service === MonitorService ||
        args.service === MonitorStatusService ||
        args.service === LabelService
      ) {
        return [];
      }
      return [];
    }) as never);

  jest
    .spyOn(WorkspaceIncidentFromAlert, "readChannelAlert")
    .mockResolvedValue(null);
  jest.spyOn(WorkspaceAffectedResources, "isOffered").mockResolvedValue(false);
  jest.spyOn(AIService, "isProjectAIEnabled").mockResolvedValue(false);
  jest
    .spyOn(WorkspaceIncidentSubscriberNotification, "readTickedByDefault")
    .mockResolvedValue(true);

  const project: Project = new Project();
  project._id = PROJECT_ID.toString();
  project.requireOnCallPolicyWhenDeclaringIncident =
    options.isOnCallPolicyRequired;
  project.startIncidentsDeclaredByHandAcknowledged = Boolean(
    options.isDeclaredByHandAcknowledged,
  );
  jest.spyOn(ProjectService, "findOneById").mockResolvedValue(project);

  const showModalSpy: ReturnType<typeof jest.spyOn> = jest
    .spyOn(SlackActionAnswer, "showModal")
    .mockResolvedValue(undefined as never);
  const sendRefusalSpy: ReturnType<typeof jest.spyOn> = jest
    .spyOn(SlackActionAuthorization, "sendRefusal")
    .mockResolvedValue(undefined as never);

  return { showModalSpy, sendRefusalSpy };
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Slack New Incident modal with requireOnCallPolicyWhenDeclaringIncident", () => {
  test("marks Execute On-Call Policies required and hides the acknowledged-start hint when enabled", async () => {
    const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
    policy._id = ObjectID.generate().toString();
    policy.name = "Primary On-Call";

    const { showModalSpy, sendRefusalSpy } = stubModalDeps({
      isOnCallPolicyRequired: true,
      isDeclaredByHandAcknowledged: true,
      policies: [policy],
    });

    await SlackIncidentActions.viewNewIncidentModal({
      slackRequest: makeSlackRequest(),
      action: { actionType: SlackActionType.NewIncident, actionValue: "" },
      req: {} as never,
      res: {} as never,
    });

    expect(sendRefusalSpy).not.toHaveBeenCalled();
    expect(showModalSpy).toHaveBeenCalledTimes(1);

    const modal: WorkspaceModalBlock = (
      showModalSpy.mock.calls[0]![0] as { modalBlock: WorkspaceModalBlock }
    ).modalBlock;
    const dropdown: WorkspaceDropdownBlock | undefined = modal.blocks.find(
      (block: unknown): block is WorkspaceDropdownBlock => {
        return (block as { blockId?: string }).blockId === "onCallDutyPolicies";
      },
    );

    expect(dropdown).toBeDefined();
    expect(dropdown?.optional).toBe(false);
    expect(dropdown?.description).toBeUndefined();
  });

  test("refuses opening the modal upfront when required and the user can read zero active policies", async () => {
    const { showModalSpy, sendRefusalSpy } = stubModalDeps({
      isOnCallPolicyRequired: true,
      policies: [],
    });

    await SlackIncidentActions.viewNewIncidentModal({
      slackRequest: makeSlackRequest(),
      action: { actionType: SlackActionType.NewIncident, actionValue: "" },
      req: {} as never,
      res: {} as never,
    });

    expect(showModalSpy).not.toHaveBeenCalled();
    expect(sendRefusalSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        message: WORKSPACE_DECLARED_BY_HAND_TEXT.noAccessibleOnCallPolicies,
      }),
    );
  });

  test("keeps Execute On-Call Policies optional when the project switch is off", async () => {
    const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
    policy._id = ObjectID.generate().toString();
    policy.name = "Primary On-Call";

    const { showModalSpy } = stubModalDeps({
      isOnCallPolicyRequired: false,
      isDeclaredByHandAcknowledged: true,
      policies: [policy],
    });

    await SlackIncidentActions.viewNewIncidentModal({
      slackRequest: makeSlackRequest(),
      action: { actionType: SlackActionType.NewIncident, actionValue: "" },
      req: {} as never,
      res: {} as never,
    });

    const modal: WorkspaceModalBlock = (
      showModalSpy.mock.calls[0]![0] as { modalBlock: WorkspaceModalBlock }
    ).modalBlock;
    const dropdown: WorkspaceDropdownBlock | undefined = modal.blocks.find(
      (block: unknown): block is WorkspaceDropdownBlock => {
        return (block as { blockId?: string }).blockId === "onCallDutyPolicies";
      },
    );

    expect(dropdown?.optional).toBe(true);
    expect(dropdown?.description).toBe(
      WORKSPACE_DECLARED_BY_HAND_TEXT.onCallPoliciesHint,
    );
  });

  test("WorkspaceIncidentDeclaredByHand.getOnCallPoliciesHint suppresses the hint when required", () => {
    expect(
      WorkspaceIncidentDeclaredByHand.getOnCallPoliciesHint(true, true),
    ).toBeUndefined();
    expect(
      WorkspaceIncidentDeclaredByHand.getOnCallPoliciesHint(true, false),
    ).toBe(WORKSPACE_DECLARED_BY_HAND_TEXT.onCallPoliciesHint);
  });
});
