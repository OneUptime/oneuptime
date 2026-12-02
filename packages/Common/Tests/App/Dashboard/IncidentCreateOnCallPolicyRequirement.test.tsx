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
  configure,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { UserEvent } from "@testing-library/user-event/dist/types/setup/setup";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

configure({ asyncUtilTimeout: 15000 });

const PROJECT_ID: string = "11488000-1111-4111-8111-111111111111";
const CRITICAL_ID: string = "11488000-2222-4222-8222-000000000001";
const TEMPLATE_ID: string = "11488000-3333-4333-8333-000000000001";
const POLICY_ID: string = "11488000-4444-4444-8444-000000000001";
const CREATED_STATE_ID: string = "11488000-5555-4555-8555-000000000001";
const ACKNOWLEDGED_STATE_ID: string = "11488000-5555-4555-8555-000000000002";
const RESOLVED_STATE_ID: string = "11488000-5555-4555-8555-000000000003";
const CREATED_ID: string = "11488000-6666-4666-8666-000000000001";

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();
const createOrUpdateMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();

let queryParams: Record<string, string> = {};
let isRequireOnCallOn: boolean = true;
let isStartAcknowledgedOn: boolean = false;
let isMasterAdminUser: boolean = true;
let template: unknown = null;

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
        i18n: { language: "en" },
      };
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
      count: async (): Promise<number> => {
        return 0;
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
      createOrUpdate: (...args: Array<unknown>): unknown => {
        return createOrUpdateMock(...args);
      },
      create: (...args: Array<unknown>): unknown => {
        return createMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: async (): Promise<never> => {
        return new Promise<never>(() => {});
      },
      get: async (): Promise<never> => {
        return new Promise<never>(() => {});
      },
      getFriendlyMessage: (): string => {
        return "Something went wrong";
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: (): boolean => {
        return isMasterAdminUser;
      },
      getUserId: (): null => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: (): unknown => {
        const ObjectIDClass: { new (id: string): unknown } = (
          jest.requireActual("../../../Types/ObjectID") as {
            default: { new (id: string): unknown };
          }
        ).default;
        return new ObjectIDClass(PROJECT_ID);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Translation", () => {
  return {
    __esModule: true,
    default: () => {
      return {
        translateString: (value: string | undefined): string | undefined => {
          return value;
        },
        translateValue: (value: unknown): unknown => {
          return value;
        },
      };
    },
  };
});

import IncidentCreate from "../../../../App/FeatureSet/Dashboard/src/Pages/Incidents/Create";
import {
  INITIAL_STATE_DESCRIPTION,
  NO_POLICY_STARTS_ACKNOWLEDGED_NOTE_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Incident/IncidentDeclaredByHandStartCopy";
import {
  NO_ON_CALL_POLICY_READ_ACCESS_NOTE,
  NO_ON_CALL_POLICY_READ_ACCESS_NOTE_TEST_ID,
  OPTIONAL_FOR_NON_OPEN_STATE_NOTE,
  OPTIONAL_FOR_NON_OPEN_STATE_NOTE_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Incident/IncidentOnCallPolicyRequirementCopy";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import IncidentTemplate from "../../../Models/DatabaseModels/IncidentTemplate";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import Project from "../../../Models/DatabaseModels/Project";
import Route from "../../../Types/API/Route";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionUtil from "../../../UI/Utils/Permission";

interface ItemRequest {
  modelType: { new (): BaseModel };
  id: ObjectID;
}

interface ListRequest {
  modelType: { new (): BaseModel };
}

function makeState(data: {
  id: string;
  name: string;
  order: number;
  isCreatedState?: boolean;
  isAcknowledgedState?: boolean;
  isResolvedState?: boolean;
}): IncidentState {
  const s: IncidentState = new IncidentState();
  s._id = data.id;
  s.name = data.name;
  s.order = data.order;
  s.isCreatedState = Boolean(data.isCreatedState);
  s.isAcknowledgedState = Boolean(data.isAcknowledgedState);
  s.isResolvedState = Boolean(data.isResolvedState);
  return s;
}

function named<T extends BaseModel>(
  modelType: { new (): T },
  id: string,
  name: string,
  order: number,
): T {
  const model: T = new modelType();
  model._id = id;
  (model as unknown as Record<string, unknown>)["name"] = name;
  (model as unknown as Record<string, unknown>)["order"] = order;
  return model;
}

function listOf(data: Array<BaseModel>): unknown {
  return { data: data, count: data.length, skip: 0, limit: data.length };
}

const STATES: Array<IncidentState> = [
  makeState({
    id: CREATED_STATE_ID,
    name: "Identified",
    order: 1,
    isCreatedState: true,
  }),
  makeState({
    id: ACKNOWLEDGED_STATE_ID,
    name: "Acknowledged",
    order: 2,
    isAcknowledgedState: true,
  }),
  makeState({
    id: RESOLVED_STATE_ID,
    name: "Resolved",
    order: 3,
    isResolvedState: true,
  }),
];

async function answerList(request: ListRequest): Promise<unknown> {
  if (request.modelType === IncidentSeverity) {
    return listOf([named(IncidentSeverity, CRITICAL_ID, "Critical", 1)]);
  }

  if (request.modelType === OnCallDutyPolicy) {
    return listOf([named(OnCallDutyPolicy, POLICY_ID, "Primary on-call", 1)]);
  }

  if (request.modelType === IncidentState) {
    return listOf(STATES);
  }

  return listOf([]);
}

async function answerItem(request: ItemRequest): Promise<unknown> {
  if (request.modelType === Project) {
    const project: Project = new Project();
    project._id = PROJECT_ID;
    project.requireOnCallPolicyWhenDeclaringIncident = isRequireOnCallOn;
    project.startIncidentsDeclaredByHandAcknowledged = isStartAcknowledgedOn;
    return project;
  }

  if (request.modelType === IncidentTemplate) {
    return template;
  }

  return null;
}

function openPage(): UserEvent {
  render(
    <MemoryRouter>
      <IncidentCreate
        pageRoute={new Route("/incidents/create")}
        currentProject={null}
        hasPaymentMethod={false}
      />
    </MemoryRouter>,
  );
  return userEvent.setup({ delay: null });
}

async function pickOption(
  user: UserEvent,
  combobox: HTMLElement,
  optionText: string,
): Promise<void> {
  await user.click(combobox);
  const options: Array<HTMLElement> = await screen.findAllByText(optionText, {
    exact: true,
  });
  await user.click(options[options.length - 1]!);
}

async function fillStep1(
  user: UserEvent,
  options?: { pickInitialState?: string | undefined },
): Promise<void> {
  const titleBox: HTMLElement = await screen.findByRole("textbox", {
    name: /^Title/,
  });
  await user.type(titleBox, "API outage");

  await pickOption(
    user,
    await screen.findByRole("combobox", { name: /^Incident Severity/ }),
    "Critical",
  );

  if (options?.pickInitialState) {
    await user.click(screen.getByRole("button", { name: "More fields" }));
    await pickOption(
      user,
      await screen.findByRole("combobox", { name: /^Initial State/ }),
      options.pickInitialState,
    );
  }
}

async function goNext(user: UserEvent): Promise<void> {
  await user.click(screen.getByRole("button", { name: "Next" }));
}

beforeEach(() => {
  queryParams = {};
  isRequireOnCallOn = true;
  isStartAcknowledgedOn = false;
  isMasterAdminUser = true;
  template = null;

  getListMock.mockReset();
  getItemMock.mockReset();
  createOrUpdateMock.mockReset();
  createMock.mockReset();

  getListMock.mockImplementation(answerList as never);
  getItemMock.mockImplementation(answerItem as never);
  createOrUpdateMock.mockResolvedValue({
    data: Object.assign(new Incident(), { _id: CREATED_ID }),
  } as never);
  createMock.mockResolvedValue({} as never);

  jest
    .spyOn(Navigation, "getQueryStringByName")
    .mockImplementation((name: string): string | null => {
      return queryParams[name] ?? null;
    });
  jest.spyOn(Navigation, "navigate").mockImplementation((): void => {});
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("Declare Incident wizard with requireOnCallPolicyWhenDeclaringIncident", () => {
  test("requires picking an on-call policy on open incidents, blocks Next when empty, and allows declaring once picked", async () => {
    const user: UserEvent = openPage();

    await fillStep1(user);
    await goNext(user); // -> Resources Affected
    await goNext(user); // -> On-Call & Roles

    // Attempting to continue without picking a policy fails validation.
    await goNext(user);
    expect(
      await screen.findByText(/On-Call Policy is required/i),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Declare Incident" }),
    ).not.toBeInTheDocument();

    // Pick a policy and proceed to Review & Declare.
    await pickOption(
      user,
      await screen.findByRole("combobox", { name: /^On-Call Policy/ }),
      "Primary on-call",
    );

    await goNext(user); // -> Review
    const declareBtn: HTMLElement = await screen.findByRole("button", {
      name: "Declare Incident",
    });
    await user.click(declareBtn);

    await waitFor(() => {
      expect(createOrUpdateMock).toHaveBeenCalledTimes(1);
    });
  });

  test("leaves On-Call Policy optional and explains why when Initial State is Resolved", async () => {
    const user: UserEvent = openPage();

    await fillStep1(user, { pickInitialState: "Resolved" });
    await goNext(user); // -> Resources Affected
    await goNext(user); // -> On-Call & Roles

    expect(
      await screen.findByTestId(OPTIONAL_FOR_NON_OPEN_STATE_NOTE_TEST_ID),
    ).toHaveTextContent(OPTIONAL_FOR_NON_OPEN_STATE_NOTE);

    // Advances cleanly without selecting any on-call policy.
    await goNext(user); // -> Review
    expect(
      await screen.findByRole("button", { name: "Declare Incident" }),
    ).toBeInTheDocument();
  });

  test("leaves On-Call Policy optional when declaring from a template whose initial state is Resolved", async () => {
    const resolvedTemplate: IncidentTemplate = new IncidentTemplate();
    resolvedTemplate._id = TEMPLATE_ID;
    resolvedTemplate.title = "Past outage";
    resolvedTemplate.incidentSeverityId = new ObjectID(CRITICAL_ID);
    resolvedTemplate.initialIncidentStateId = new ObjectID(RESOLVED_STATE_ID);
    template = resolvedTemplate;
    queryParams = { incidentTemplateId: TEMPLATE_ID };

    const user: UserEvent = openPage();
    await screen.findByDisplayValue("Past outage");

    await goNext(user); // -> Resources Affected
    await goNext(user); // -> On-Call & Roles

    expect(
      await screen.findByTestId(OPTIONAL_FOR_NON_OPEN_STATE_NOTE_TEST_ID),
    ).toHaveTextContent(OPTIONAL_FOR_NON_OPEN_STATE_NOTE);

    await goNext(user); // -> Review
    expect(
      await screen.findByRole("button", { name: "Declare Incident" }),
    ).toBeInTheDocument();
  });

  test("suppresses start-acknowledged copy when both switches are on", async () => {
    isStartAcknowledgedOn = true;
    const user: UserEvent = openPage();

    await fillStep1(user);
    await user.click(screen.getByRole("button", { name: /More fields/i }));
    expect(
      await screen.findByText(INITIAL_STATE_DESCRIPTION),
    ).toBeInTheDocument();

    await goNext(user); // -> Resources Affected
    await goNext(user); // -> On-Call & Roles

    expect(
      screen.queryByTestId(NO_POLICY_STARTS_ACKNOWLEDGED_NOTE_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("warns when required and the declarer lacks permission to read on-call policies", async () => {
    isMasterAdminUser = false;
    const perms: Array<Permission> = [
      Permission.Public,
      Permission.User,
      Permission.CurrentUser,
      Permission.ProjectUser,
      Permission.IncidentMember,
    ];
    jest.spyOn(PermissionUtil, "getAllPermissions").mockReturnValue(perms);
    jest.spyOn(PermissionUtil, "getGlobalPermissions").mockReturnValue(null);
    jest.spyOn(PermissionUtil, "getProjectPermissions").mockReturnValue({
      projectId: new ObjectID(PROJECT_ID),
      userId: ObjectID.generate(),
      permissions: perms.map((permission: Permission) => {
        return {
          permission: permission,
          labelIds: [],
          _type: "UserPermission",
        };
      }),
      _type: "UserTenantAccessPermission",
    } as unknown as ReturnType<typeof PermissionUtil.getProjectPermissions>);

    const user: UserEvent = openPage();

    await fillStep1(user);
    await goNext(user); // -> Resources Affected
    await goNext(user); // -> On-Call & Roles

    expect(
      await screen.findByTestId(NO_ON_CALL_POLICY_READ_ACCESS_NOTE_TEST_ID),
    ).toHaveTextContent(NO_ON_CALL_POLICY_READ_ACCESS_NOTE);
  });
});
