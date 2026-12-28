import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import React from "react";
import EventNoteComposer from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNoteComposer";
import { EventNoteKind } from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/EventNoteKind";
import NoteApprovalPanel from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/PublicNoteApproval/NoteApprovalPanel";
import * as PublicNoteApprovalUtil from "../../../../App/FeatureSet/Dashboard/src/Components/EventNotes/PublicNoteApproval/PublicNoteApprovalUtil";
import PublicNoteApprovalSettings, {
  PUBLIC_NOTE_APPROVAL_NO_ACTIVE_APPROVERS_TEST_ID,
  PUBLIC_NOTE_APPROVAL_STEP_NO_ACTIVE_APPROVERS_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/PublicNoteApproval/PublicNoteApprovalSettings";
import { PUBLIC_NOTE_APPROVAL_READINESS_COPY } from "../../../../App/FeatureSet/Dashboard/src/Components/PublicNoteApproval/PublicNoteApprovalSettingsCopy";
import UsersElement from "../../../../App/FeatureSet/Dashboard/src/Components/User/Users";
import ProjectMembershipLoaderInstance, {
  ProjectMembershipStatus,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/ProjectMembershipLoader";
import IncidentPublicNote from "../../../Models/DatabaseModels/IncidentPublicNote";
import Project from "../../../Models/DatabaseModels/Project";
import PublicNoteApprovalStep from "../../../Models/DatabaseModels/PublicNoteApprovalStep";
import Team from "../../../Models/DatabaseModels/Team";
import User from "../../../Models/DatabaseModels/User";
import Route from "../../../Types/API/Route";
import Email from "../../../Types/Email";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import {
  PublicNoteApprovalEventType,
  PublicNoteApprovalState,
} from "../../../Types/StatusPage/PublicNoteApproval";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionUtil from "../../../UI/Utils/Permission";
import ProjectUtil from "../../../UI/Utils/Project";
import UserUtil from "../../../UI/Utils/User";

/*
 * PUBLIC NOTE APPROVAL READINESS UI (#11944).
 *
 * Verifies:
 *  - NoteApprovalPanel warns clearly when a waiting note's step has no active
 *    project members (empty team / pending invitees) or no eligible approvers
 *    left (sole fallback approver sent the note), and stays quiet when counts
 *    are positive or unknown.
 *  - PublicNoteApprovalSettings shows the switch warning (only while approval
 *    is on) and the Warning Pill on any step with 0 active approvers, and
 *    refreshes when steps change.
 *  - UsersElement with showProjectMembershipStatus marks pending invitees and
 *    former project members via ProjectUserElement.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11944000-0000-4000-8000-000000000010",
);
const STEP_EMPTY_ID: string = "11944000-0000-4000-8000-000000000021";
const STEP_ACTIVE_ID: string = "11944000-0000-4000-8000-000000000022";
const TEAM_EMPTY_ID: string = "11944000-0000-4000-8000-000000000031";
const USER_INVITED_ID: string = "11944000-0000-4000-8000-000000000041";
const USER_FORMER_ID: string = "11944000-0000-4000-8000-000000000042";

function noop(): Promise<void> {
  return Promise.resolve();
}

function makeStepModel(data: {
  id: string;
  name?: string;
  teamName?: string;
}): PublicNoteApprovalStep {
  const step: PublicNoteApprovalStep = new PublicNoteApprovalStep();
  step._id = data.id;
  step.eventType = PublicNoteApprovalEventType.Incident;
  step.order = 1;
  if (data.name) {
    step.name = data.name;
  }
  if (data.teamName) {
    const team: Team = new Team();
    team._id = TEAM_EMPTY_ID;
    team.name = data.teamName;
    step.approverTeams = [team];
  } else {
    step.approverTeams = [];
  }
  step.approverUsers = [];
  return step;
}

beforeEach(() => {
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest
    .spyOn(Navigation, "getCurrentRoute")
    .mockReturnValue(
      new Route(
        `/dashboard/${PROJECT_ID.toString()}/incidents/settings/public-note-approval`,
      ),
    );
  jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(false);
  jest
    .spyOn(PermissionUtil, "getAllPermissions")
    .mockReturnValue([Permission.ProjectOwner]);
  jest.spyOn(PermissionUtil, "getProjectPermissions").mockReturnValue({
    permissions: [
      {
        permission: Permission.ProjectOwner,
        labelIds: [],
        isBlockPermission: false,
        _type: "UserPermission",
      },
    ],
    _type: "UserTenantAccessPermission",
  } as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("NoteApprovalPanel readiness notices", () => {
  test("warns when a waiting note targets an empty team (activeApproverCount=0) and hides redundant refusal", () => {
    render(
      <NoteApprovalPanel
        state={PublicNoteApprovalState.WaitingForApproval}
        summary={{
          noteId: "n1",
          state: PublicNoteApprovalState.WaitingForApproval,
          isEdit: false,
          approvals: [],
          canApprove: false,
          canReject: false,
          decisionRefusal:
            "You are not an approver of the approval step, which this public note is waiting for.",
          step: {
            number: 1,
            count: 1,
            isFinal: true,
            isAskedAgain: false,
            people: [],
            teams: ["Public Note Approvers"],
            activeApproverCount: 0,
            eligibleApproverCount: 0,
          },
        }}
        isRequired={true}
        canEdit={true}
        onApprove={noop}
        onReject={noop}
        onResubmit={noop}
        onWithdrawEdit={noop}
      />,
    );

    expect(screen.getByTestId("note-approval-approvers")).toHaveTextContent(
      "Waiting for Public Note Approvers",
    );
    expect(
      screen.getByTestId("note-approval-no-active-approvers"),
    ).toHaveTextContent(
      PublicNoteApprovalUtil.PublicNoteApprovalCopy.stepNoActiveApprovers,
    );
    expect(screen.queryByTestId("note-approval-refusal")).toBeNull();
  });

  test("warns when a waiting note has active approvers but none eligible (sole fallback approver sent it)", () => {
    render(
      <NoteApprovalPanel
        state={PublicNoteApprovalState.WaitingForApproval}
        summary={{
          noteId: "n1",
          state: PublicNoteApprovalState.WaitingForApproval,
          isEdit: false,
          approvals: [],
          canApprove: false,
          canReject: false,
          decisionRefusal:
            "You sent this public note for approval, so someone else has to approve or reject it.",
          step: {
            number: 1,
            count: 1,
            isFinal: true,
            isAskedAgain: false,
            people: ["Alice"],
            teams: [],
            activeApproverCount: 1,
            eligibleApproverCount: 0,
          },
        }}
        isRequired={true}
        canEdit={true}
        onApprove={noop}
        onReject={noop}
        onResubmit={noop}
        onWithdrawEdit={noop}
      />,
    );

    expect(
      screen.getByTestId("note-approval-no-eligible-approvers"),
    ).toHaveTextContent(
      PublicNoteApprovalUtil.PublicNoteApprovalCopy.stepNoEligibleApprovers,
    );
    expect(
      screen.queryByTestId("note-approval-no-active-approvers"),
    ).toBeNull();
    expect(screen.queryByTestId("note-approval-refusal")).toBeNull();
  });

  test("shows neither readiness warning when active and eligible approvers exist, or when counts are unknown", () => {
    const { rerender } = render(
      <NoteApprovalPanel
        state={PublicNoteApprovalState.WaitingForApproval}
        summary={{
          noteId: "n1",
          state: PublicNoteApprovalState.WaitingForApproval,
          isEdit: false,
          approvals: [],
          canApprove: false,
          canReject: false,
          decisionRefusal:
            "You are not an approver of the approval step, which this public note is waiting for.",
          step: {
            number: 1,
            count: 1,
            isFinal: true,
            isAskedAgain: false,
            people: ["Bob"],
            teams: [],
            activeApproverCount: 2,
            eligibleApproverCount: 1,
          },
        }}
        isRequired={true}
        canEdit={true}
        onApprove={noop}
        onReject={noop}
        onResubmit={noop}
        onWithdrawEdit={noop}
      />,
    );

    expect(
      screen.queryByTestId("note-approval-no-active-approvers"),
    ).toBeNull();
    expect(
      screen.queryByTestId("note-approval-no-eligible-approvers"),
    ).toBeNull();
    expect(screen.getByTestId("note-approval-refusal")).toBeInTheDocument();

    // Unknown counts (e.g. older server or failed membership lookup): never warn on a guess.
    rerender(
      <NoteApprovalPanel
        state={PublicNoteApprovalState.WaitingForApproval}
        summary={{
          noteId: "n1",
          state: PublicNoteApprovalState.WaitingForApproval,
          isEdit: false,
          approvals: [],
          canApprove: false,
          canReject: false,
          step: {
            number: 1,
            count: 1,
            isFinal: true,
            isAskedAgain: false,
            people: [],
            teams: ["Public Note Approvers"],
          },
        }}
        isRequired={true}
        canEdit={true}
        onApprove={noop}
        onReject={noop}
        onResubmit={noop}
        onWithdrawEdit={noop}
      />,
    );

    expect(
      screen.queryByTestId("note-approval-no-active-approvers"),
    ).toBeNull();
    expect(
      screen.queryByTestId("note-approval-no-eligible-approvers"),
    ).toBeNull();
  });
});

describe("PublicNoteApprovalSettings readiness warnings", () => {
  function mockSettingsReads(data: {
    isOn: boolean;
    steps: Array<PublicNoteApprovalStep>;
    policy: PublicNoteApprovalUtil.PublicNoteApprovalPolicySummary;
  }): void {
    const project: Project = new Project();
    project._id = PROJECT_ID.toString();
    project.requireApprovalForIncidentPublicNotes = data.isOn;

    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(project as never);
    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: data.steps,
      count: data.steps.length,
      skip: 0,
      limit: 10,
    } as never);
    jest
      .spyOn(PublicNoteApprovalUtil, "fetchApprovalPolicy")
      .mockResolvedValue(data.policy);
  }

  test("shows switch warning while ON and a Warning pill only on steps with 0 active approvers", async () => {
    mockSettingsReads({
      isOn: true,
      steps: [
        makeStepModel({
          id: STEP_EMPTY_ID,
          name: "Comms",
          teamName: "Public Note Approvers",
        }),
        makeStepModel({
          id: STEP_ACTIVE_ID,
          name: "Support",
          teamName: "Support Team",
        }),
      ],
      policy: {
        isRequired: true,
        steps: [
          {
            id: STEP_EMPTY_ID,
            number: 1,
            name: "Comms",
            people: [],
            teams: ["Public Note Approvers"],
            activeApproverCount: 0,
          },
          {
            id: STEP_ACTIVE_ID,
            number: 2,
            name: "Support",
            people: ["Bob"],
            teams: ["Support Team"],
            activeApproverCount: 2,
          },
        ],
      },
    });

    render(
      <PublicNoteApprovalSettings
        eventType={PublicNoteApprovalEventType.Incident}
      />,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId(PUBLIC_NOTE_APPROVAL_NO_ACTIVE_APPROVERS_TEST_ID),
      ).toHaveTextContent(
        PUBLIC_NOTE_APPROVAL_READINESS_COPY.oneStepNoActiveApprovers,
      );
    });

    const stepBadges: Array<HTMLElement> = await screen.findAllByTestId(
      PUBLIC_NOTE_APPROVAL_STEP_NO_ACTIVE_APPROVERS_TEST_ID,
    );
    expect(stepBadges).toHaveLength(1);
    expect(stepBadges[0]!).toHaveTextContent(
      PUBLIC_NOTE_APPROVAL_READINESS_COPY.stepNoActiveApproversBadge,
    );
  });

  test("shows plural switch warning when multiple steps have 0 active approvers", async () => {
    mockSettingsReads({
      isOn: true,
      steps: [
        makeStepModel({ id: STEP_EMPTY_ID, name: "Comms" }),
        makeStepModel({ id: STEP_ACTIVE_ID, name: "Legal" }),
      ],
      policy: {
        isRequired: true,
        steps: [
          {
            id: STEP_EMPTY_ID,
            number: 1,
            name: "Comms",
            people: [],
            teams: ["Comms"],
            activeApproverCount: 0,
          },
          {
            id: STEP_ACTIVE_ID,
            number: 2,
            name: "Legal",
            people: [],
            teams: ["Legal"],
            activeApproverCount: 0,
          },
        ],
      },
    });

    render(
      <PublicNoteApprovalSettings
        eventType={PublicNoteApprovalEventType.Incident}
      />,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId(PUBLIC_NOTE_APPROVAL_NO_ACTIVE_APPROVERS_TEST_ID),
      ).toHaveTextContent("2 approval steps have no active approvers yet");
    });
  });

  test("hides switch warning while approval is OFF, while still marking an empty step row", async () => {
    mockSettingsReads({
      isOn: false,
      steps: [
        makeStepModel({
          id: STEP_EMPTY_ID,
          teamName: "Public Note Approvers",
        }),
      ],
      policy: {
        isRequired: false,
        steps: [
          {
            id: STEP_EMPTY_ID,
            number: 1,
            people: [],
            teams: ["Public Note Approvers"],
            activeApproverCount: 0,
          },
        ],
      },
    });

    render(
      <PublicNoteApprovalSettings
        eventType={PublicNoteApprovalEventType.Incident}
      />,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId(
          PUBLIC_NOTE_APPROVAL_STEP_NO_ACTIVE_APPROVERS_TEST_ID,
        ),
      ).toHaveTextContent(
        PUBLIC_NOTE_APPROVAL_READINESS_COPY.stepNoActiveApproversBadge,
      );
    });

    expect(
      screen.queryByTestId(PUBLIC_NOTE_APPROVAL_NO_ACTIVE_APPROVERS_TEST_ID),
    ).toBeNull();
  });

  test("shows no warnings at all when every step has active approvers", async () => {
    mockSettingsReads({
      isOn: true,
      steps: [makeStepModel({ id: STEP_ACTIVE_ID, name: "Support" })],
      policy: {
        isRequired: true,
        steps: [
          {
            id: STEP_ACTIVE_ID,
            number: 1,
            name: "Support",
            people: ["Bob"],
            teams: [],
            activeApproverCount: 1,
          },
        ],
      },
    });

    render(
      <PublicNoteApprovalSettings
        eventType={PublicNoteApprovalEventType.Incident}
      />,
    );

    await waitFor(() => {
      expect(screen.getByText("Support")).toBeInTheDocument();
    });

    expect(
      screen.queryByTestId(PUBLIC_NOTE_APPROVAL_NO_ACTIVE_APPROVERS_TEST_ID),
    ).toBeNull();
    expect(
      screen.queryByTestId(
        PUBLIC_NOTE_APPROVAL_STEP_NO_ACTIVE_APPROVERS_TEST_ID,
      ),
    ).toBeNull();
  });
});

describe("UsersElement with showProjectMembershipStatus", () => {
  test("marks pending invitees and former members when enabled", async () => {
    jest
      .spyOn(ProjectMembershipLoaderInstance, "getMembership")
      .mockImplementation(
        async (ask: {
          projectId: ObjectID | string | null | undefined;
          userId: ObjectID | string | null | undefined;
        }) => {
          const userId: string = ask.userId?.toString().toLowerCase() || "";

          if (userId === USER_INVITED_ID.toLowerCase()) {
            return ProjectMembershipStatus.Invited;
          }

          if (userId === USER_FORMER_ID.toLowerCase()) {
            return ProjectMembershipStatus.NotMember;
          }

          return ProjectMembershipStatus.Member;
        },
      );

    const invited: User = new User(new ObjectID(USER_INVITED_ID));
    invited.name = new Name("Pending Approver");
    invited.email = new Email("pending@acme.com");

    const former: User = new User(new ObjectID(USER_FORMER_ID));
    former.name = new Name("Former Approver");
    former.email = new Email("former@acme.com");

    render(
      <UsersElement
        users={[invited, former]}
        showProjectMembershipStatus={true}
      />,
    );

    await waitFor(() => {
      expect(
        screen.getByText("Invitation not accepted yet"),
      ).toBeInTheDocument();
      expect(screen.getByText("No longer a member")).toBeInTheDocument();
    });
  });
});

describe("EventNoteComposer readiness notice", () => {
  const incidentPublicKind: EventNoteKind<IncidentPublicNote> = {
    modelType: IncidentPublicNote,
    visibility: "public",
    eventNoun: "incident",
    parentIdField: "incidentId",
    parentId: new ObjectID("11944000-0000-4000-8000-000000000099"),
    attachmentApiPath: "/incident-public-note/attachment",
    approval: {
      apiPath: "/incident-public-note",
    },
  };

  test("warns when approval is required and the first step has 0 active approvers", async () => {
    jest
      .spyOn(PublicNoteApprovalUtil, "fetchApprovalPolicy")
      .mockResolvedValue({
        isRequired: true,
        steps: [
          {
            id: STEP_EMPTY_ID,
            number: 1,
            people: [],
            teams: ["Public Note Approvers"],
            activeApproverCount: 0,
          },
        ],
      });

    render(
      <EventNoteComposer
        kind={incidentPublicKind}
        projectId={PROJECT_ID}
        presentation={{
          type: "inline",
          isOpen: true,
          onOpenChange: (): void => {
            return undefined;
          },
        }}
        onPosted={noop}
      />,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId("note-composer-no-active-approvers"),
      ).toHaveTextContent(
        PublicNoteApprovalUtil.PublicNoteApprovalCopy.composerNoActiveApprovers,
      );
    });
  });

  test("shows no readiness warning in the composer when the first step has active approvers", async () => {
    jest
      .spyOn(PublicNoteApprovalUtil, "fetchApprovalPolicy")
      .mockResolvedValue({
        isRequired: true,
        steps: [
          {
            id: STEP_ACTIVE_ID,
            number: 1,
            people: ["Bob"],
            teams: [],
            activeApproverCount: 1,
          },
        ],
      });

    render(
      <EventNoteComposer
        kind={incidentPublicKind}
        projectId={PROJECT_ID}
        presentation={{
          type: "inline",
          isOpen: true,
          onOpenChange: (): void => {
            return undefined;
          },
        }}
        onPosted={noop}
      />,
    );

    await waitFor(() => {
      expect(
        screen.getByTestId("note-composer-approval-notice"),
      ).toHaveTextContent("Approvers: Bob");
    });

    expect(
      screen.queryByTestId("note-composer-no-active-approvers"),
    ).toBeNull();
  });
});
