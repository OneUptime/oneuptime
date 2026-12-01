import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import IncidentOnCallPolicyRequirementCard from "../../../../App/FeatureSet/Dashboard/src/Components/Incident/IncidentOnCallPolicyRequirementCard";
import {
  INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY,
  NO_ACTIVE_ON_CALL_POLICY_NOTICE_TEST_ID,
  OVERRIDES_START_ACKNOWLEDGED_NOTICE_TEST_ID,
  REQUIRE_ON_CALL_POLICY_SWITCH_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Incident/IncidentOnCallPolicyRequirementCopy";
import {
  getPageSearchAreas,
  PageSearchArea,
  PageSearchPage,
  PageSearchSection,
} from "../../../../App/FeatureSet/Dashboard/src/Components/CommandPalette/PageSearchIndex";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import Project from "../../../Models/DatabaseModels/Project";
import { REQUIRE_ON_CALL_POLICY_WHEN_DECLARING_INCIDENT_COLUMN } from "../../../Types/Incident/IncidentOnCallPolicyRequirement";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionUtil from "../../../UI/Utils/Permission";
import User from "../../../UI/Utils/User";
import { PROJECT_ID, goTo } from "./SideMenuHarness";

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (value: string): string => {
          return value;
        },
      };
    },
  };
});

const WAIT_TIMEOUT: number = 20000;
const PATH: string = `/dashboard/${PROJECT_ID}/incidents/settings/on-call-policy`;
const COLUMN: string = REQUIRE_ON_CALL_POLICY_WHEN_DECLARING_INCIDENT_COLUMN;

const BASE_PERMISSIONS: Array<Permission> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
];

let project: Project;
let activePolicyCount: number = 1;
let getItemSpy: ReturnType<typeof jest.spyOn>;
let countSpy: ReturnType<typeof jest.spyOn>;
let updateByIdSpy: ReturnType<typeof jest.spyOn>;

function grant(permissions: Array<Permission>): void {
  jest.spyOn(User, "isMasterAdmin").mockReturnValue(false);
  jest.spyOn(PermissionUtil, "getAllPermissions").mockReturnValue(permissions);
  jest.spyOn(PermissionUtil, "getGlobalPermissions").mockReturnValue(null);
  jest.spyOn(PermissionUtil, "getProjectPermissions").mockReturnValue({
    projectId: new ObjectID(PROJECT_ID),
    userId: ObjectID.generate(),
    permissions: permissions.map((permission: Permission) => {
      return {
        permission: permission,
        labelIds: [],
        _type: "UserPermission",
      };
    }),
    _type: "UserTenantAccessPermission",
  } as unknown as ReturnType<typeof PermissionUtil.getProjectPermissions>);
}

function openCard(): void {
  goTo(PATH);

  render(
    <MemoryRouter initialEntries={[PATH]}>
      <IncidentOnCallPolicyRequirementCard />
    </MemoryRouter>,
  );
}

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 10; i++) {
      await Promise.resolve();
    }
  });
}

async function theSwitch(): Promise<HTMLElement> {
  return await screen.findByTestId(
    REQUIRE_ON_CALL_POLICY_SWITCH_TEST_ID,
    {},
    { timeout: WAIT_TIMEOUT },
  );
}

function theRow(): HTMLElement {
  return screen.getByTestId(`${REQUIRE_ON_CALL_POLICY_SWITCH_TEST_ID}-row`);
}

beforeEach(() => {
  window.localStorage.clear();
  window.sessionStorage.clear();
  grant([...BASE_PERMISSIONS, Permission.ProjectOwner]);

  project = Object.assign(new Project(), { _id: PROJECT_ID });
  activePolicyCount = 1;

  getItemSpy = jest
    .spyOn(ModelAPI, "getItem")
    .mockImplementation(async (): Promise<Project> => {
      return project;
    });
  countSpy = jest
    .spyOn(ModelAPI, "count")
    .mockImplementation(
      async (args: { modelType: unknown }): Promise<number> => {
        if (args.modelType === OnCallDutyPolicy) {
          return activePolicyCount;
        }
        return 0;
      },
    );
  updateByIdSpy = jest
    .spyOn(ModelAPI, "updateById")
    .mockImplementation(async (): Promise<never> => {
      return {} as never;
    });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("Incidents -> Settings -> Fields & Workflow -> On-Call Policy card", () => {
  test("renders off by default with its off-description and saves immediately when flipped by an owner", async () => {
    openCard();

    expect(
      await screen.findByText(
        INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.cardTitle,
        {},
        { timeout: WAIT_TIMEOUT },
      ),
    ).toBeInTheDocument();

    const control: HTMLElement = await theSwitch();
    expect(control).toHaveAttribute("aria-checked", "false");
    expect(theRow()).toHaveTextContent(
      INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.switchOffDescription,
    );
    expect(
      screen.queryByTestId(NO_ACTIVE_ON_CALL_POLICY_NOTICE_TEST_ID),
    ).not.toBeInTheDocument();

    fireEvent.click(control);
    await flush();

    expect(control).toHaveAttribute("aria-checked", "true");
    expect(theRow()).toHaveTextContent(
      INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.switchOnDescription,
    );
    expect(updateByIdSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        modelType: Project,
        data: { [COLUMN]: true },
      }),
    );
    expect(getItemSpy).toHaveBeenCalled();
    expect(countSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        modelType: OnCallDutyPolicy,
        query: expect.objectContaining({ isArchived: false }),
      }),
    );
  });

  test("locks the switch for members who are neither Project Owner nor Project Admin", async () => {
    grant([...BASE_PERMISSIONS, Permission.ProjectMember]);
    openCard();

    const control: HTMLElement = await theSwitch();
    expect(control).toHaveAttribute("aria-disabled", "true");
    expect(control).toHaveAttribute("aria-checked", "false");
    fireEvent.click(control);
    expect(updateByIdSpy).not.toHaveBeenCalled();
  });

  test("shows a helpful notice with a link to On-Call Policies when no active policies exist", async () => {
    activePolicyCount = 0;
    openCard();

    const notice: HTMLElement = await screen.findByTestId(
      NO_ACTIVE_ON_CALL_POLICY_NOTICE_TEST_ID,
      {},
      { timeout: WAIT_TIMEOUT },
    );

    expect(notice).toHaveTextContent(
      INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.noActivePolicyNotice,
    );
    expect(notice).toHaveTextContent(
      INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.openOnCallPoliciesLink,
    );
  });

  test("shows a notice linking to Incident State settings when both switches are on", async () => {
    project.requireOnCallPolicyWhenDeclaringIncident = true;
    project.startIncidentsDeclaredByHandAcknowledged = true;
    openCard();

    await waitFor(
      () => {
        expect(
          screen.getByTestId(OVERRIDES_START_ACKNOWLEDGED_NOTICE_TEST_ID),
        ).toBeInTheDocument();
      },
      { timeout: WAIT_TIMEOUT },
    );

    const notice: HTMLElement = screen.getByTestId(
      OVERRIDES_START_ACKNOWLEDGED_NOTICE_TEST_ID,
    );
    expect(notice).toHaveTextContent(
      INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.overridesStartAcknowledgedNotice,
    );
    expect(notice).toHaveTextContent(
      INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.openIncidentStateLink,
    );
  });

  test("is indexed in Cmd+K search under Incidents -> Settings", () => {
    const incidentsArea: PageSearchArea | undefined = getPageSearchAreas().find(
      (area: PageSearchArea): boolean => {
        return area.title === "Incidents";
      },
    );
    const settingsSection: PageSearchSection | undefined =
      incidentsArea?.sections.find((section: PageSearchSection): boolean => {
        return section.title === "Settings";
      });
    const page: PageSearchPage | undefined = settingsSection?.pages.find(
      (entry: PageSearchPage): boolean => {
        return entry.page === PageMap.INCIDENTS_SETTINGS_ON_CALL_POLICY;
      },
    );

    expect(page).toBeDefined();
    expect(page?.title).toBe("Incident On-Call Policy");
    expect(page?.settings).toContain(
      INCIDENT_ON_CALL_POLICY_REQUIREMENT_SETTING_COPY.cardTitle,
    );
  });
});
