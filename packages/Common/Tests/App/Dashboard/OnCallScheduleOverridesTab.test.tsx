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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<string> => {
        return ["ProjectOwner"];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): { globalPermissions: Array<string> } => {
        return { globalPermissions: ["ProjectOwner"] };
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return false;
      },
      isLoggedIn: (): boolean => {
        return true;
      },
      getUserId: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "11675100-0000-4000-8000-0000000000aa";
          },
        };
      },
      getProfilePictureRoute: (): string => {
        return "/picture";
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): { toString: () => string } => {
        return {
          toString: (): string => {
            return "11675100-0000-4000-8000-000000000001";
          },
        };
      },
      getCurrentProject: (): null => {
        return null;
      },
      getCurrentPlan: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
      getItem: (...args: Array<any>) => {
        return getItemMock(...args);
      },
      deleteItem: async (): Promise<void> => {
        return undefined;
      },
    },
  };
});

import ScheduleOverridesTable from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/UserOverrides/ScheduleOverridesTable";
import ScheduleSideMenu from "../../../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedule/SideMenu";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRuleSchedule from "../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicySchedule from "../../../Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayerUser from "../../../Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import OnCallDutyPolicyUserOverride from "../../../Models/DatabaseModels/OnCallDutyPolicyUserOverride";
import User from "../../../Models/DatabaseModels/User";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import Timezone from "../../../Types/Timezone";

const PROJECT_ID: ObjectID = new ObjectID(
  "11675100-0000-4000-8000-000000000001",
);
const SCHEDULE_ID: ObjectID = new ObjectID(
  "11675100-0000-4000-8000-000000000002",
);
const POLICY_ID: ObjectID = new ObjectID(
  "11675100-0000-4000-8000-000000000003",
);
const ALICE_ID: ObjectID = new ObjectID("11675100-0000-4000-8000-0000000000aa");
const BOB_ID: ObjectID = new ObjectID("11675100-0000-4000-8000-0000000000bb");

function makeUser(id: ObjectID, name: string): User {
  const u: User = new User();
  u._id = id.toString();
  u.id = id;
  u.name = name as never;
  return u;
}

describe("Schedule Overrides tab & SideMenu (issue #11675)", () => {
  beforeEach(() => {
    const schedule: OnCallDutyPolicySchedule = new OnCallDutyPolicySchedule();
    schedule._id = SCHEDULE_ID.toString();
    schedule.timezone = Timezone.AmericaNew_York;

    const policy: OnCallDutyPolicy = new OnCallDutyPolicy();
    policy._id = POLICY_ID.toString();
    policy.id = POLICY_ID;
    policy.name = "Primary API" as never;

    const join: OnCallDutyPolicyEscalationRuleSchedule =
      new OnCallDutyPolicyEscalationRuleSchedule();
    join.onCallDutyPolicyId = POLICY_ID;
    join.onCallDutyPolicy = policy;

    const layerUser: OnCallDutyPolicyScheduleLayerUser =
      new OnCallDutyPolicyScheduleLayerUser();
    layerUser.userId = ALICE_ID;

    const now: Date = OneUptimeDate.getCurrentDate();

    const globalOverride: OnCallDutyPolicyUserOverride =
      new OnCallDutyPolicyUserOverride();
    globalOverride._id = "11675100-0000-4000-8000-000000000101";
    globalOverride.overrideUserId = ALICE_ID;
    globalOverride.overrideUser = makeUser(ALICE_ID, "Alice");
    globalOverride.routeAlertsToUserId = BOB_ID;
    globalOverride.routeAlertsToUser = makeUser(BOB_ID, "Bob");
    globalOverride.startsAt = OneUptimeDate.addRemoveDays(now, 1);
    globalOverride.endsAt = OneUptimeDate.addRemoveDays(now, 2);

    const policyOverride: OnCallDutyPolicyUserOverride =
      new OnCallDutyPolicyUserOverride();
    policyOverride._id = "11675100-0000-4000-8000-000000000102";
    policyOverride.onCallDutyPolicyId = POLICY_ID;
    policyOverride.onCallDutyPolicy = policy;
    policyOverride.overrideUserId = BOB_ID;
    policyOverride.overrideUser = makeUser(BOB_ID, "Bob");
    policyOverride.routeAlertsToUserId = ALICE_ID;
    policyOverride.routeAlertsToUser = makeUser(ALICE_ID, "Alice");
    policyOverride.startsAt = OneUptimeDate.addRemoveDays(now, 3);
    policyOverride.endsAt = OneUptimeDate.addRemoveDays(now, 4);

    getItemMock.mockResolvedValue(schedule);
    getListMock.mockImplementation(async (params: any) => {
      if (params.modelType === OnCallDutyPolicyEscalationRuleSchedule) {
        return { data: [join], count: 1, skip: 0, limit: 50 };
      }
      if (params.modelType === OnCallDutyPolicyScheduleLayerUser) {
        return { data: [layerUser], count: 1, skip: 0, limit: 50 };
      }
      if (params.modelType === OnCallDutyPolicyUserOverride) {
        if (params.query?.onCallDutyPolicyId instanceof IsNull) {
          return { data: [globalOverride], count: 1, skip: 0, limit: 50 };
        }
        return { data: [policyOverride], count: 1, skip: 0, limit: 50 };
      }
      return { data: [], count: 0, skip: 0, limit: 50 };
    });
  });

  afterEach(() => {
    cleanup();
    jest.clearAllMocks();
  });

  test("OnCallDutySchedule SideMenu shows Overrides right after Layers", () => {
    render(
      <MemoryRouter>
        <ScheduleSideMenu modelId={SCHEDULE_ID} />
      </MemoryRouter>,
    );

    const links: Array<HTMLElement> = screen.getAllByRole("link");
    const titles: Array<string> = links.map((el: HTMLElement) => {
      return el.textContent?.trim() || "";
    });

    const layersIdx: number = titles.indexOf("Layers");
    const overridesIdx: number = titles.indexOf("Overrides");

    expect(layersIdx).toBeGreaterThanOrEqual(0);
    expect(overridesIdx).toBe(layersIdx + 1);
  });

  test("ScheduleOverridesTable shows both All policies and This policy badges and filters cleanly", async () => {
    render(
      <MemoryRouter>
        <ScheduleOverridesTable
          onCallDutyPolicyScheduleId={SCHEDULE_ID}
          projectId={PROJECT_ID}
        />
      </MemoryRouter>,
    );

    expect(
      await screen.findByTestId("schedule-override-scope-all"),
    ).toHaveTextContent("All policies");
    expect(
      screen.getByTestId("schedule-override-scope-policy"),
    ).toHaveTextContent("This policy");

    // Filter to All policies only.
    fireEvent.click(screen.getByTestId("schedule-overrides-filter-global"));
    await waitFor(() => {
      expect(
        screen.queryByTestId("schedule-override-scope-policy"),
      ).not.toBeInTheDocument();
    });
    expect(
      screen.getByTestId("schedule-override-scope-all"),
    ).toBeInTheDocument();

    // Filter to This policy only.
    fireEvent.click(
      screen.getByTestId(
        `schedule-overrides-filter-policy-${POLICY_ID.toString()}`,
      ),
    );
    await waitFor(() => {
      expect(
        screen.queryByTestId("schedule-override-scope-all"),
      ).not.toBeInTheDocument();
    });
    expect(
      screen.getByTestId("schedule-override-scope-policy"),
    ).toBeInTheDocument();
  });
});
