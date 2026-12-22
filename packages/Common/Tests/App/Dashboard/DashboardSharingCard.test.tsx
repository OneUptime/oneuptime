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
  within,
} from "@testing-library/react";
import type { SpyInstance } from "jest-mock";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { getJestSpyOn } from "../../Spy";

/*
 * "Who can view this dashboard", the card on a dashboard's Sharing page:
 * only people in this project, anyone with the link, anyone with the link
 * and a password, or only people who sign in (#10250) - one choice, where
 * there were two switches behind two Edit buttons, a "Set Master Password"
 * button and a separate card for the public link. Under Only people who
 * sign in, while it is the choice: the ways to the dashboard's Private
 * Users and Single Sign-On.
 *
 * - The checked choice is what the server enforces now: a public dashboard
 *   with the password switch on is the password choice, set or not - and
 *   without a password it says nobody can open the link, with Set Password.
 * - Picking another asks first; confirming writes only the columns that
 *   change (the public switch needs Growth to turn on, and a write carrying
 *   it on is refused below Growth, changed or not; turning it off - making
 *   the dashboard private again - works on every plan, and the dialog says
 *   that sharing it again needs Growth). A move to the password
 *   asks for one in the same dialog when none is set, so the page never
 *   locks the link by itself.
 * - Under the public choice in force: where visitors open it - its custom
 *   domains first, then the public link - each live one opening in a new
 *   tab, with a button that copies it (the list is PublicAddresses, held
 *   state by state in PublicAddresses.test.tsx). Under the password, while
 *   it is the choice: Change Password, which writes the password alone.
 * - A choice the plan does not include shows the plan and cannot be picked;
 *   someone who may not change it sees every choice locked, with why - and
 *   can still copy the link.
 *
 * Only the network, the clipboard, the permission gate and the plan are
 * stubbed; the card, the choices, the dialogs and the form are the real
 * ones.
 */

const getItemMock: MockFunction = getJestMockFunction();
const updateByIdMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const copyMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>): unknown => {
        return getItemMock(...args);
      },
      updateById: (...args: Array<unknown>): unknown => {
        return updateByIdMock(...args);
      },
      // The dashboard's custom domains, under the public choice.
      getList: (...args: Array<unknown>): unknown => {
        return getListMock(...args);
      },
      getCommonHeaders: (): Record<string, string> => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/Clipboard", () => {
  return {
    __esModule: true,
    default: {
      copyToClipboard: (...args: Array<unknown>): unknown => {
        return copyMock(...args);
      },
    },
  };
});

import DashboardSharingCard from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Sharing/DashboardSharingCard";
import DashboardSharingCopy, {
  DASHBOARD_ACCESS_CHOICE_COPY,
  DASHBOARD_ACCESS_CONFIRMATION_COPY,
  DASHBOARD_PUBLIC_LINK_TEST_ID,
  DASHBOARD_SHARING_CARD_TEST_ID,
  DASHBOARD_SHARING_CHANGE_PASSWORD_TEST_ID,
  DASHBOARD_SHARING_COMPATIBILITY_WARNING_TEST_ID,
  DASHBOARD_SHARING_DIALOG_COMPATIBILITY_WARNING_TEST_ID,
  DASHBOARD_SHARING_LOCKED_TEST_ID,
  DASHBOARD_SHARING_PLAN_LEFTOVER_TEST_ID,
  DASHBOARD_SHARING_SET_PASSWORD_TEST_ID,
  DASHBOARD_SHARING_SIGN_IN_TEST_ID,
  getDashboardAccessChoiceTestId,
  REMOVE_PASSWORD_CONFIRMATION_COPY,
  SHARE_WITH_PASSWORD_CONFIRMATION_COPY,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Sharing/DashboardSharingCopy";
import { getPublicDashboardUrl } from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Sharing/PublicDashboardUrl";
import {
  PUBLIC_ADDRESS_TEST_IDS,
  PublicAddressKind,
} from "../../../../App/FeatureSet/Dashboard/src/Components/CustomDomain/PublicAddressCopy";
import Dashboard from "../../../Models/DatabaseModels/Dashboard";
import DashboardDomain from "../../../Models/DatabaseModels/DashboardDomain";
import SubscriptionPlan, {
  PlanType,
} from "../../../Types/Billing/SubscriptionPlan";
import {
  DASHBOARD_ACCESS_CHOICES,
  DashboardAccess,
} from "../../../Types/Dashboard/DashboardAccess";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardViewConfig from "../../../Types/Dashboard/DashboardViewConfig";
import HashedString from "../../../Types/HashedString";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { PUBLIC_DASHBOARD_URL } from "../../../UI/Config";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate, {
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";

const PROJECT_ID: string = "6a6a6a6a-0000-4000-8000-0000000000aa";
const DASHBOARD_ID: string = "6b6b6b6b-0000-4000-8000-0000000000bb";

interface StoredDashboard {
  isPublicDashboard: boolean;
  enableMasterPassword: boolean;
  hasMasterPassword: boolean;
  requireSignIn?: boolean;
  dashboardViewConfig?: DashboardViewConfig | undefined;
}

// Only people who sign in (#10250).
const SIGN_IN_DASHBOARD: StoredDashboard = {
  isPublicDashboard: true,
  enableMasterPassword: false,
  hasMasterPassword: false,
  requireSignIn: true,
};

const PRIVATE_DASHBOARD: StoredDashboard = {
  isPublicDashboard: false,
  enableMasterPassword: false,
  hasMasterPassword: false,
};

const PUBLIC_DASHBOARD: StoredDashboard = {
  isPublicDashboard: true,
  enableMasterPassword: false,
  hasMasterPassword: false,
};

const PASSWORD_DASHBOARD: StoredDashboard = {
  isPublicDashboard: true,
  enableMasterPassword: true,
  hasMasterPassword: true,
};

// The switch on and no password: the server lets nobody in.
const LOCKED_DASHBOARD: StoredDashboard = {
  isPublicDashboard: true,
  enableMasterPassword: true,
  hasMasterPassword: false,
};

let stored: StoredDashboard | null | Error = PRIVATE_DASHBOARD;
// The dashboard's custom domains, as the list reads them.
let customDomains: Array<DashboardDomain> = [];
let gate: PermissionGateResult = { isAllowed: true };
let plan: PlanType | null = null;
let refusal: Error | null = null;

const PLAN_ORDER: Array<PlanType> = [
  PlanType.Free,
  PlanType.Growth,
  PlanType.Scale,
  PlanType.Enterprise,
];

beforeEach(() => {
  stored = { ...PRIVATE_DASHBOARD };
  gate = { isAllowed: true };
  plan = null;
  refusal = null;

  getItemMock.mockReset();
  getItemMock.mockImplementation(async (): Promise<unknown> => {
    if (stored instanceof Error) {
      throw stored;
    }

    if (!stored) {
      return null;
    }

    const dashboard: Dashboard = new Dashboard();
    dashboard._id = DASHBOARD_ID;
    dashboard.isPublicDashboard = stored.isPublicDashboard;
    dashboard.enableMasterPassword = stored.enableMasterPassword;
    dashboard.requireSignIn = stored.requireSignIn === true;

    if (stored.hasMasterPassword) {
      dashboard.masterPassword = new HashedString("stored-hash", true);
    }

    if (stored.dashboardViewConfig) {
      dashboard.dashboardViewConfig = stored.dashboardViewConfig;
    }

    return dashboard;
  });

  updateByIdMock.mockReset();
  updateByIdMock.mockImplementation(async (): Promise<unknown> => {
    if (refusal) {
      throw refusal;
    }

    return {};
  });

  customDomains = [];
  getListMock.mockReset();
  getListMock.mockImplementation(async (): Promise<unknown> => {
    return {
      data: customDomains,
      count: customDomains.length,
      skip: 0,
      limit: customDomains.length,
    };
  });

  copyMock.mockReset();
  copyMock.mockImplementation(async (): Promise<boolean> => {
    return true;
  });

  getJestSpyOn(PermissionGate, "checkColumnUpdate").mockImplementation(
    (): PermissionGateResult => {
      return gate;
    },
  );

  getJestSpyOn(ProjectUtil, "getCurrentPlan").mockImplementation(
    (): PlanType | null => {
      return plan;
    },
  );

  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockImplementation(
    (): ObjectID => {
      return new ObjectID(PROJECT_ID);
    },
  );

  // The plans in order, as a billing install configures them.
  getJestSpyOn(
    SubscriptionPlan,
    "isFeatureAccessibleOnCurrentPlan",
  ).mockImplementation((needed: unknown, current: unknown): boolean => {
    return (
      PLAN_ORDER.indexOf(current as PlanType) >=
      PLAN_ORDER.indexOf(needed as PlanType)
    );
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

async function flush(): Promise<void> {
  await act(async () => {
    for (let i: number = 0; i < 8; i++) {
      await Promise.resolve();
    }
  });
}

async function renderCard(): Promise<void> {
  await act(async (): Promise<void> => {
    render(<DashboardSharingCard dashboardId={new ObjectID(DASHBOARD_ID)} />);
  });

  await flush();
}

function choice(access: DashboardAccess): HTMLInputElement {
  return screen.getByTestId(
    getDashboardAccessChoiceTestId(access),
  ) as HTMLInputElement;
}

function row(access: DashboardAccess): HTMLElement {
  return screen.getByTestId(`${getDashboardAccessChoiceTestId(access)}-row`);
}

function checkedChoices(): Array<string> {
  return DASHBOARD_ACCESS_CHOICES.filter((access: DashboardAccess): boolean => {
    return choice(access).checked;
  });
}

async function pick(access: DashboardAccess): Promise<void> {
  await act(async () => {
    fireEvent.click(choice(access));
  });
  await flush();
}

async function press(testId: string): Promise<void> {
  await act(async () => {
    fireEvent.click(screen.getByTestId(testId));
  });
  await flush();
}

async function submitDialog(): Promise<void> {
  await act(async () => {
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));
  });
  await flush();
}

async function cancelDialog(): Promise<void> {
  await act(async () => {
    fireEvent.click(screen.getByTestId("modal-footer-close-button"));
  });
  await flush();
}

function passwordInput(): HTMLInputElement {
  return within(screen.getByTestId("modal")).getByPlaceholderText(
    DashboardSharingCopy.passwordPlaceholder,
  ) as HTMLInputElement;
}

async function typePassword(value: string): Promise<void> {
  await act(async () => {
    fireEvent.change(passwordInput(), { target: { value } });
  });
  await flush();
}

function dialogTitle(): string {
  return screen.getByTestId("modal-title").textContent || "";
}

// What was sent, as plain JSON.
function sent(): Array<JSONObject> {
  return updateByIdMock.mock.calls.map((call: Array<unknown>): JSONObject => {
    const request: { id: ObjectID; data: JSONObject; modelType: unknown } =
      call[0] as { id: ObjectID; data: JSONObject; modelType: unknown };

    expect(request.id.toString()).toBe(DASHBOARD_ID);
    expect(request.modelType).toBe(Dashboard);

    return request.data;
  });
}

const PUBLIC_LINK: string = `${PUBLIC_DASHBOARD_URL.toString()}/${DASHBOARD_ID}`;

describe("what the card shows", () => {
  test("reads the dashboard's access columns and nothing more", async () => {
    await renderCard();

    expect(getItemMock).toHaveBeenCalledTimes(1);

    const request: { select: JSONObject; id: ObjectID; modelType: unknown } =
      getItemMock.mock.calls[0]![0] as {
        select: JSONObject;
        id: ObjectID;
        modelType: unknown;
      };

    expect(request.id.toString()).toBe(DASHBOARD_ID);
    expect(request.modelType).toBe(Dashboard);
    expect(request.select).toEqual({
      isPublicDashboard: true,
      enableMasterPassword: true,
      masterPassword: true,
      requireSignIn: true,
      dashboardViewConfig: true,
    });
  });

  test("the card's title and its four choices, in order, each described", async () => {
    await renderCard();

    expect(
      screen.getByText(DashboardSharingCopy.cardTitle),
    ).toBeInTheDocument();
    expect(
      screen.getByText(DashboardSharingCopy.cardDescription),
    ).toBeInTheDocument();

    const group: HTMLElement = screen.getByRole("radiogroup", {
      name: DashboardSharingCopy.cardTitle,
    });

    expect(
      within(group)
        .getAllByRole("radio")
        .map((radio: HTMLElement): string | null => {
          return radio.getAttribute("value");
        }),
    ).toEqual([
      DashboardAccess.ProjectOnly,
      DashboardAccess.AnyoneWithLink,
      DashboardAccess.AnyoneWithPassword,
      DashboardAccess.SignIn,
    ]);

    for (const access of DASHBOARD_ACCESS_CHOICES) {
      expect(
        screen.getByRole("radio", {
          name: DASHBOARD_ACCESS_CHOICE_COPY[access].title,
        }),
      ).toHaveAccessibleDescription(
        DASHBOARD_ACCESS_CHOICE_COPY[access].description,
      );
    }
  });

  test.each([
    [
      "a new, private dashboard",
      PRIVATE_DASHBOARD,
      DashboardAccess.ProjectOnly,
    ],
    [
      "a private dashboard whose password switch was left on (it never asked)",
      { ...PASSWORD_DASHBOARD, isPublicDashboard: false },
      DashboardAccess.ProjectOnly,
    ],
    ["a public dashboard", PUBLIC_DASHBOARD, DashboardAccess.AnyoneWithLink],
    [
      "a public dashboard with a password set but switched off",
      { ...PUBLIC_DASHBOARD, hasMasterPassword: true },
      DashboardAccess.AnyoneWithLink,
    ],
    [
      "a password-protected dashboard",
      PASSWORD_DASHBOARD,
      DashboardAccess.AnyoneWithPassword,
    ],
    [
      "a locked dashboard (the switch on, no password)",
      LOCKED_DASHBOARD,
      DashboardAccess.AnyoneWithPassword,
    ],
    [
      "a dashboard only people who sign in can view",
      SIGN_IN_DASHBOARD,
      DashboardAccess.SignIn,
    ],
    [
      "one that asks its visitors to sign in, its password switch left on (sign-in wins)",
      { ...PASSWORD_DASHBOARD, requireSignIn: true },
      DashboardAccess.SignIn,
    ],
    [
      "a private dashboard whose sign-in switch was left on (it never asked)",
      { ...SIGN_IN_DASHBOARD, isPublicDashboard: false },
      DashboardAccess.ProjectOnly,
    ],
  ])(
    "%s reads as the choice the server enforces",
    async (
      _label: string,
      dashboard: StoredDashboard,
      access: DashboardAccess,
    ) => {
      stored = dashboard;

      await renderCard();

      expect(checkedChoices()).toEqual([access]);
    },
  );

  test("a dashboard that is not there says so", async () => {
    stored = null;

    await renderCard();

    expect(screen.getByText(DashboardSharingCopy.notFound)).toBeInTheDocument();
    expect(screen.queryByRole("radiogroup")).not.toBeInTheDocument();
  });

  test("a failed read says why, and can be tried again", async () => {
    stored = new Error("The server is down");

    await renderCard();

    expect(screen.getByText("The server is down")).toBeInTheDocument();
    expect(screen.queryByRole("radiogroup")).not.toBeInTheDocument();

    stored = { ...PUBLIC_DASHBOARD };

    await act(async () => {
      fireEvent.click(
        screen.getByRole("button", { name: /Refresh|Try again/ }),
      );
    });
    await flush();

    expect(checkedChoices()).toEqual([DashboardAccess.AnyoneWithLink]);
  });

  test("the card body carries its test id", async () => {
    await renderCard();

    expect(
      screen.getByTestId(DASHBOARD_SHARING_CARD_TEST_ID),
    ).toBeInTheDocument();
  });
});

describe("where visitors open it", () => {
  // What the list shows of the public link: the address without its scheme.
  const PUBLIC_LINK_TEXT: string = PUBLIC_LINK.slice(
    PUBLIC_LINK.indexOf("://") + 3,
  );

  function addressRows(): Array<HTMLElement> {
    return screen.queryAllByTestId(PUBLIC_ADDRESS_TEST_IDS.row);
  }

  function liveDomain(fullDomain: string, id: string): DashboardDomain {
    const domain: DashboardDomain = new DashboardDomain();
    domain._id = id;
    domain.fullDomain = fullDomain;
    domain.isCnameVerified = true;
    // Its own certificate: live without asking about a free one.
    domain.isCustomCertificate = true;
    domain.isSslOrdered = false;
    domain.isSslProvisioned = false;
    return domain;
  }

  test("the public link is the public viewer's address for this dashboard", () => {
    expect(getPublicDashboardUrl(new ObjectID(DASHBOARD_ID)).toString()).toBe(
      PUBLIC_LINK,
    );
    expect(getPublicDashboardUrl(DASHBOARD_ID).toString()).toBe(PUBLIC_LINK);
    expect(PUBLIC_LINK).toMatch(/\/public-dashboard\/6b6b6b6b-/);
  });

  test("a private dashboard has none, and its custom domains are not read", async () => {
    await renderCard();

    expect(
      screen.queryByTestId(DASHBOARD_PUBLIC_LINK_TEST_ID),
    ).not.toBeInTheDocument();
    expect(addressRows()).toHaveLength(0);
    expect(screen.queryByText(PUBLIC_LINK_TEXT)).not.toBeInTheDocument();
    expect(getListMock).not.toHaveBeenCalled();
  });

  test.each([
    ["anyone with the link", PUBLIC_DASHBOARD, DashboardAccess.AnyoneWithLink],
    [
      "anyone with the link and a password",
      PASSWORD_DASHBOARD,
      DashboardAccess.AnyoneWithPassword,
    ],
    [
      "a locked dashboard, whose link asks for a password it does not have",
      LOCKED_DASHBOARD,
      DashboardAccess.AnyoneWithPassword,
    ],
    [
      "only people who sign in, who sign in on the link",
      SIGN_IN_DASHBOARD,
      DashboardAccess.SignIn,
    ],
  ])(
    "sit under the choice in force, %s: the public link, opening in a new tab",
    async (
      _label: string,
      dashboard: StoredDashboard,
      access: DashboardAccess,
    ) => {
      stored = dashboard;

      await renderCard();

      const section: HTMLElement = within(row(access)).getByTestId(
        DASHBOARD_PUBLIC_LINK_TEST_ID,
      );

      const rows: Array<HTMLElement> = within(section).getAllByTestId(
        PUBLIC_ADDRESS_TEST_IDS.row,
      );

      expect(rows).toHaveLength(1);
      expect(rows[0]).toHaveAttribute("data-kind", PublicAddressKind.OneUptime);
      expect(rows[0]).toHaveAttribute("data-address", PUBLIC_LINK_TEXT);
      expect(rows[0]).toHaveTextContent("OneUptime address");

      const anchor: HTMLElement = within(rows[0]!).getByRole("link");

      expect(anchor).toHaveAttribute("href", PUBLIC_LINK);
      expect(anchor).toHaveAttribute("target", "_blank");

      // Once: never under the other choices.
      expect(screen.getAllByTestId(DASHBOARD_PUBLIC_LINK_TEST_ID)).toHaveLength(
        1,
      );

      // The dashboard's own custom domains were asked for.
      const request: Record<string, unknown> = getListMock.mock
        .calls[0]![0] as Record<string, unknown>;

      expect(request["modelType"]).toBe(DashboardDomain);
      expect(
        String((request["query"] as Record<string, unknown>)["dashboardId"]),
      ).toBe(DASHBOARD_ID);
    },
  );

  test("its custom domains come first, each live one to open and copy, then the public link", async () => {
    stored = { ...PUBLIC_DASHBOARD };
    customDomains = [
      liveDomain("dashboard.acme.com", "6c6c6c6c-0000-4000-8000-0000000000c1"),
    ];

    await renderCard();

    expect(
      addressRows().map((element: HTMLElement): string | null => {
        return element.getAttribute("data-address");
      }),
    ).toEqual(["dashboard.acme.com", PUBLIC_LINK_TEXT]);

    const domainRow: HTMLElement = addressRows()[0]!;

    expect(domainRow).toHaveAttribute(
      "data-kind",
      PublicAddressKind.CustomDomain,
    );
    expect(within(domainRow).getByRole("link")).toHaveAttribute(
      "href",
      "https://dashboard.acme.com",
    );

    await act(async () => {
      fireEvent.click(
        within(domainRow).getByRole("button", {
          name: "Copy link to dashboard.acme.com",
        }),
      );
    });
    await flush();

    expect(copyMock).toHaveBeenCalledWith("https://dashboard.acme.com");
  });

  test("Copy link copies the public link, and says so", async () => {
    stored = { ...PUBLIC_DASHBOARD };

    await renderCard();

    const button: HTMLElement = within(
      screen.getByTestId(DASHBOARD_PUBLIC_LINK_TEST_ID),
    ).getByRole("button", { name: `Copy link to ${PUBLIC_LINK_TEXT}` });

    expect(button).toHaveTextContent("Copy link");

    await act(async () => {
      fireEvent.click(button);
    });
    await flush();

    expect(copyMock).toHaveBeenCalledWith(PUBLIC_LINK);
    expect(button).toHaveTextContent("Copied!");
  });

  test("appear once the dashboard is shared, and go once it is not", async () => {
    await renderCard();
    await pick(DashboardAccess.AnyoneWithLink);
    await submitDialog();

    expect(
      within(row(DashboardAccess.AnyoneWithLink)).getByTestId(
        DASHBOARD_PUBLIC_LINK_TEST_ID,
      ),
    ).toBeInTheDocument();
    expect(addressRows()).toHaveLength(1);

    await pick(DashboardAccess.ProjectOnly);
    await submitDialog();

    expect(
      screen.queryByTestId(DASHBOARD_PUBLIC_LINK_TEST_ID),
    ).not.toBeInTheDocument();
    expect(addressRows()).toHaveLength(0);
  });
});
describe("moving to another choice", () => {
  test("to anyone with the link, from a private dashboard: asks, then writes the public switch alone", async () => {
    await renderCard();

    await pick(DashboardAccess.AnyoneWithLink);

    const dialog: HTMLElement = screen.getByTestId("modal");
    const copy: {
      title: string;
      description: string;
      submitButtonText: string;
    } = DASHBOARD_ACCESS_CONFIRMATION_COPY[DashboardAccess.AnyoneWithLink];

    expect(dialogTitle()).toBe(copy.title);
    expect(dialog).toHaveTextContent(copy.description);
    // While it asks, the choice shows where it is going, locked.
    expect(checkedChoices()).toEqual([DashboardAccess.AnyoneWithLink]);
    expect(choice(DashboardAccess.ProjectOnly)).toBeDisabled();
    expect(updateByIdMock).not.toHaveBeenCalled();
    expect(screen.getByTestId("modal-footer-submit-button")).toHaveTextContent(
      copy.submitButtonText,
    );

    await submitDialog();

    expect(sent()).toEqual([{ isPublicDashboard: true }]);
    expect(screen.queryByTestId("modal")).not.toBeInTheDocument();
    expect(checkedChoices()).toEqual([DashboardAccess.AnyoneWithLink]);
    expect(choice(DashboardAccess.ProjectOnly)).toBeEnabled();
    expect(
      screen.getByTestId(
        `${getDashboardAccessChoiceTestId(DashboardAccess.AnyoneWithLink)}-status`,
      ),
    ).toHaveTextContent("Saved");
  });

  test("cancelling writes nothing and puts the choice back", async () => {
    await renderCard();

    await pick(DashboardAccess.AnyoneWithLink);
    await cancelDialog();

    expect(updateByIdMock).not.toHaveBeenCalled();
    expect(checkedChoices()).toEqual([DashboardAccess.ProjectOnly]);
    expect(choice(DashboardAccess.AnyoneWithLink)).toBeEnabled();
    expect(screen.queryByText("Saved")).not.toBeInTheDocument();
  });

  test("to anyone with the link, from a private dashboard whose password switch was left on: turns it off with the share", async () => {
    stored = { ...PASSWORD_DASHBOARD, isPublicDashboard: false };

    await renderCard();
    await pick(DashboardAccess.AnyoneWithLink);
    await submitDialog();

    expect(sent()).toEqual([
      { isPublicDashboard: true, enableMasterPassword: false },
    ]);
    expect(checkedChoices()).toEqual([DashboardAccess.AnyoneWithLink]);
  });

  test.each([
    ["anyone with the link", PUBLIC_DASHBOARD, { isPublicDashboard: false }],
    [
      "anyone with the link and a password",
      PASSWORD_DASHBOARD,
      { isPublicDashboard: false, enableMasterPassword: false },
    ],
    [
      "a locked dashboard",
      LOCKED_DASHBOARD,
      { isPublicDashboard: false, enableMasterPassword: false },
    ],
  ])(
    "back to only the project, from %s: asks to stop sharing",
    async (_label: string, dashboard: StoredDashboard, written: JSONObject) => {
      stored = dashboard;

      await renderCard();
      await pick(DashboardAccess.ProjectOnly);

      const copy: {
        title: string;
        description: string;
        submitButtonText: string;
      } = DASHBOARD_ACCESS_CONFIRMATION_COPY[DashboardAccess.ProjectOnly];

      expect(dialogTitle()).toBe(copy.title);
      expect(screen.getByTestId("modal")).toHaveTextContent(copy.description);
      expect(
        screen.getByTestId("modal-footer-submit-button"),
      ).toHaveTextContent(copy.submitButtonText);

      await submitDialog();

      expect(sent()).toEqual([written]);
      expect(checkedChoices()).toEqual([DashboardAccess.ProjectOnly]);
      expect(
        screen.queryByTestId(DASHBOARD_SHARING_CHANGE_PASSWORD_TEST_ID),
      ).not.toBeInTheDocument();
      expect(
        screen.queryByTestId(DASHBOARD_SHARING_LOCKED_TEST_ID),
      ).not.toBeInTheDocument();
    },
  );

  test("to anyone with the link, from the password: asks to stop asking for it, then turns the switch off alone", async () => {
    stored = { ...PASSWORD_DASHBOARD };

    await renderCard();
    await pick(DashboardAccess.AnyoneWithLink);

    expect(dialogTitle()).toBe(REMOVE_PASSWORD_CONFIRMATION_COPY.title);
    expect(screen.getByTestId("modal")).toHaveTextContent(
      REMOVE_PASSWORD_CONFIRMATION_COPY.description,
    );
    expect(screen.getByTestId("modal-footer-submit-button")).toHaveTextContent(
      REMOVE_PASSWORD_CONFIRMATION_COPY.submitButtonText,
    );

    await submitDialog();

    // Never the public switch: moving between public choices needs no plan.
    expect(sent()).toEqual([{ enableMasterPassword: false }]);
    expect(checkedChoices()).toEqual([DashboardAccess.AnyoneWithLink]);
    expect(
      screen.queryByTestId(DASHBOARD_SHARING_CHANGE_PASSWORD_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("to the password, from anyone with the link and none set: the password is asked for, and required", async () => {
    stored = { ...PUBLIC_DASHBOARD };

    await renderCard();
    await pick(DashboardAccess.AnyoneWithPassword);

    const dialog: HTMLElement = screen.getByTestId("modal");
    const copy: {
      title: string;
      description: string;
      submitButtonText: string;
    } = DASHBOARD_ACCESS_CONFIRMATION_COPY[DashboardAccess.AnyoneWithPassword];

    expect(dialogTitle()).toBe(copy.title);
    expect(dialog).toHaveTextContent(copy.description);
    expect(dialog).toHaveTextContent(DashboardSharingCopy.passwordFieldTitle);
    expect(dialog).not.toHaveTextContent(
      DashboardSharingCopy.keepPasswordDescription,
    );
    expect(passwordInput()).toHaveAttribute("type", "password");
    expect(screen.getByTestId("modal-footer-submit-button")).toHaveTextContent(
      copy.submitButtonText,
    );

    // Nothing typed: nothing is sent, and the link is never locked.
    await submitDialog();

    expect(updateByIdMock).not.toHaveBeenCalled();
    expect(screen.getByTestId("modal")).toBeInTheDocument();

    await typePassword("open sesame");
    await submitDialog();

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    });

    expect(sent()).toEqual([
      {
        enableMasterPassword: true,
        masterPassword: { _type: "HashedString", value: "open sesame" },
      },
    ]);
    expect(checkedChoices()).toEqual([DashboardAccess.AnyoneWithPassword]);
    expect(
      within(row(DashboardAccess.AnyoneWithPassword)).getByTestId(
        DASHBOARD_SHARING_CHANGE_PASSWORD_TEST_ID,
      ),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId(DASHBOARD_SHARING_LOCKED_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("to the password, from a private dashboard with none set: a first share, with the password required", async () => {
    await renderCard();
    await pick(DashboardAccess.AnyoneWithPassword);

    expect(dialogTitle()).toBe(SHARE_WITH_PASSWORD_CONFIRMATION_COPY.title);
    expect(screen.getByTestId("modal")).toHaveTextContent(
      SHARE_WITH_PASSWORD_CONFIRMATION_COPY.description,
    );
    expect(screen.getByTestId("modal-footer-submit-button")).toHaveTextContent(
      SHARE_WITH_PASSWORD_CONFIRMATION_COPY.submitButtonText,
    );

    await submitDialog();

    expect(updateByIdMock).not.toHaveBeenCalled();

    await typePassword("open sesame");
    await submitDialog();

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    });

    expect(sent()).toEqual([
      {
        isPublicDashboard: true,
        enableMasterPassword: true,
        masterPassword: { _type: "HashedString", value: "open sesame" },
      },
    ]);
    expect(checkedChoices()).toEqual([DashboardAccess.AnyoneWithPassword]);
  });

  test("to the password, with a password set before: it may be kept, and only the switch is written", async () => {
    stored = { ...PUBLIC_DASHBOARD, hasMasterPassword: true };

    await renderCard();
    await pick(DashboardAccess.AnyoneWithPassword);

    const dialog: HTMLElement = screen.getByTestId("modal");

    expect(dialog).toHaveTextContent(
      DashboardSharingCopy.newPasswordFieldTitle,
    );
    expect(dialog).toHaveTextContent(
      DashboardSharingCopy.keepPasswordDescription,
    );

    await submitDialog();

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    });

    expect(sent()).toEqual([{ enableMasterPassword: true }]);
    expect(checkedChoices()).toEqual([DashboardAccess.AnyoneWithPassword]);
  });

  test("to the password, with a password set before: a new one typed replaces it", async () => {
    stored = { ...PUBLIC_DASHBOARD, hasMasterPassword: true };

    await renderCard();
    await pick(DashboardAccess.AnyoneWithPassword);
    await typePassword("a new one");
    await submitDialog();

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    });

    expect(sent()).toEqual([
      {
        enableMasterPassword: true,
        masterPassword: { _type: "HashedString", value: "a new one" },
      },
    ]);
  });

  test("to the password, from a private dashboard whose switch was left on with no password: the public switch and the password", async () => {
    stored = { ...LOCKED_DASHBOARD, isPublicDashboard: false };

    await renderCard();

    expect(checkedChoices()).toEqual([DashboardAccess.ProjectOnly]);

    await pick(DashboardAccess.AnyoneWithPassword);
    await submitDialog();

    // Required: no password, no write.
    expect(updateByIdMock).not.toHaveBeenCalled();

    await typePassword("open sesame");
    await submitDialog();

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    });

    expect(sent()).toEqual([
      {
        isPublicDashboard: true,
        masterPassword: { _type: "HashedString", value: "open sesame" },
      },
    ]);
    expect(checkedChoices()).toEqual([DashboardAccess.AnyoneWithPassword]);
  });

  test("a refused save keeps the dialog open with the server's reason, and saves nothing", async () => {
    refusal = new Error(
      "This feature needs the Growth plan or above. Upgrade the project's plan in Project Settings > Billing and Invoices > Billing, then try again.",
    );

    await renderCard();
    await pick(DashboardAccess.AnyoneWithLink);
    await submitDialog();

    expect(updateByIdMock).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("modal")).toHaveTextContent(
      "This feature needs the Growth plan or above. Upgrade the project's plan in Project Settings > Billing and Invoices > Billing, then try again.",
    );
    expect(screen.queryByText("Saved")).not.toBeInTheDocument();

    await cancelDialog();

    expect(checkedChoices()).toEqual([DashboardAccess.ProjectOnly]);
    expect(
      screen.queryByTestId(DASHBOARD_PUBLIC_LINK_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("a refused password move keeps the dashboard as it was", async () => {
    refusal = new Error("You do not have permission to update this dashboard.");
    stored = { ...PUBLIC_DASHBOARD };

    await renderCard();
    await pick(DashboardAccess.AnyoneWithPassword);
    await typePassword("open sesame");
    await submitDialog();

    await waitFor(() => {
      expect(screen.getByTestId("modal")).toHaveTextContent(
        "You do not have permission to update this dashboard.",
      );
    });

    await cancelDialog();

    expect(checkedChoices()).toEqual([DashboardAccess.AnyoneWithLink]);
    expect(
      screen.queryByTestId(DASHBOARD_SHARING_CHANGE_PASSWORD_TEST_ID),
    ).not.toBeInTheDocument();
  });
});

describe("only people who sign in (#10250)", () => {
  test("to it, from anyone with the link: asks, then writes the sign-in switch alone", async () => {
    stored = { ...PUBLIC_DASHBOARD };

    await renderCard();
    await pick(DashboardAccess.SignIn);

    const copy: {
      title: string;
      description: string;
      submitButtonText: string;
    } = DASHBOARD_ACCESS_CONFIRMATION_COPY[DashboardAccess.SignIn];

    expect(dialogTitle()).toBe(copy.title);
    expect(screen.getByTestId("modal")).toHaveTextContent(copy.description);
    expect(screen.getByTestId("modal-footer-submit-button")).toHaveTextContent(
      copy.submitButtonText,
    );
    // No password is asked for: signing in is no password.
    expect(
      within(screen.getByTestId("modal")).queryByPlaceholderText(
        DashboardSharingCopy.passwordPlaceholder,
      ),
    ).not.toBeInTheDocument();
    expect(updateByIdMock).not.toHaveBeenCalled();

    await submitDialog();

    expect(sent()).toEqual([{ requireSignIn: true }]);
    expect(checkedChoices()).toEqual([DashboardAccess.SignIn]);
  });

  test("to it, from a private dashboard: shares it, asking its visitors to sign in", async () => {
    await renderCard();
    await pick(DashboardAccess.SignIn);
    await submitDialog();

    expect(sent()).toEqual([{ isPublicDashboard: true, requireSignIn: true }]);
  });

  test("to it, from the password: turns the password switch off with it, and keeps the password", async () => {
    stored = { ...PASSWORD_DASHBOARD };

    await renderCard();
    await pick(DashboardAccess.SignIn);
    await submitDialog();

    expect(sent()).toEqual([
      { enableMasterPassword: false, requireSignIn: true },
    ]);
    // The password itself is never written by the move.
    expect(sent()[0]).not.toHaveProperty("masterPassword");
  });

  test.each([
    [DashboardAccess.AnyoneWithLink, { requireSignIn: false }],
    [
      DashboardAccess.ProjectOnly,
      { isPublicDashboard: false, requireSignIn: false },
    ],
  ])(
    "from it, to %s: turns sign-in off",
    async (to: DashboardAccess, written: JSONObject) => {
      stored = { ...SIGN_IN_DASHBOARD };

      await renderCard();
      await pick(to);
      await submitDialog();

      expect(sent()).toEqual([written]);
      expect(checkedChoices()).toEqual([to]);
    },
  );

  test("while it is the choice, its Private Users and Single Sign-On are one click away", async () => {
    stored = { ...SIGN_IN_DASHBOARD };

    const navigate: SpyInstance<typeof Navigation.navigate> = jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((): void => {
        return undefined;
      });

    await renderCard();

    const details: HTMLElement = within(
      row(DashboardAccess.SignIn),
    ).getByTestId(DASHBOARD_SHARING_SIGN_IN_TEST_ID);

    expect(details).toHaveTextContent(DashboardSharingCopy.signInManage);

    await press(`${DASHBOARD_SHARING_SIGN_IN_TEST_ID}-private-users`);

    expect(String(navigate.mock.calls[0]![0])).toContain(
      `/dashboards/${DASHBOARD_ID}/private-users`,
    );

    await press(`${DASHBOARD_SHARING_SIGN_IN_TEST_ID}-single-sign-on`);

    expect(String(navigate.mock.calls[1]![0])).toContain(
      `/dashboards/${DASHBOARD_ID}/single-sign-on`,
    );
  });

  test("the ways to who signs in are not offered under any other choice", async () => {
    for (const dashboard of [
      PRIVATE_DASHBOARD,
      PUBLIC_DASHBOARD,
      PASSWORD_DASHBOARD,
    ]) {
      stored = { ...dashboard };

      await renderCard();

      expect(
        screen.queryByTestId(DASHBOARD_SHARING_SIGN_IN_TEST_ID),
      ).not.toBeInTheDocument();

      cleanup();
    }
  });

  test("Change Password is not offered while visitors sign in instead, a kept password or not", async () => {
    stored = { ...SIGN_IN_DASHBOARD, hasMasterPassword: true };

    await renderCard();

    expect(
      screen.queryByTestId(DASHBOARD_SHARING_CHANGE_PASSWORD_TEST_ID),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId(DASHBOARD_SHARING_SET_PASSWORD_TEST_ID),
    ).not.toBeInTheDocument();
  });
});

describe("a dashboard that asks for a password it does not have", () => {
  test("says nobody can open the link yet, and offers Set Password instead of Change Password", async () => {
    stored = { ...LOCKED_DASHBOARD };

    await renderCard();

    const locked: HTMLElement = within(
      row(DashboardAccess.AnyoneWithPassword),
    ).getByTestId(DASHBOARD_SHARING_LOCKED_TEST_ID);

    expect(locked).toHaveTextContent(
      DashboardSharingCopy.lockedWithoutPassword,
    );
    expect(
      within(row(DashboardAccess.AnyoneWithPassword)).getByTestId(
        DASHBOARD_SHARING_SET_PASSWORD_TEST_ID,
      ),
    ).toHaveTextContent(DashboardSharingCopy.setPassword);
    expect(
      screen.queryByTestId(DASHBOARD_SHARING_CHANGE_PASSWORD_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test("Set Password asks for one, requires it, and writes the password alone", async () => {
    stored = { ...LOCKED_DASHBOARD };

    await renderCard();
    await press(DASHBOARD_SHARING_SET_PASSWORD_TEST_ID);

    const dialog: HTMLElement = screen.getByTestId("modal");

    expect(dialogTitle()).toBe(DashboardSharingCopy.setPassword);
    expect(dialog).toHaveTextContent(
      DashboardSharingCopy.setPasswordDescription,
    );
    expect(dialog).toHaveTextContent(DashboardSharingCopy.passwordFieldTitle);
    // While it asks, nothing else can be picked.
    expect(choice(DashboardAccess.ProjectOnly)).toBeDisabled();

    await submitDialog();

    expect(updateByIdMock).not.toHaveBeenCalled();

    await typePassword("open sesame");
    await submitDialog();

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    });

    expect(sent()).toEqual([
      { masterPassword: { _type: "HashedString", value: "open sesame" } },
    ]);
    expect(screen.queryByTestId("modal")).not.toBeInTheDocument();
    expect(checkedChoices()).toEqual([DashboardAccess.AnyoneWithPassword]);
    expect(
      screen.queryByTestId(DASHBOARD_SHARING_LOCKED_TEST_ID),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId(DASHBOARD_SHARING_CHANGE_PASSWORD_TEST_ID),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId(
        `${getDashboardAccessChoiceTestId(DashboardAccess.AnyoneWithPassword)}-status`,
      ),
    ).toHaveTextContent("Saved");
  });

  test("cancelling Set Password leaves it locked, and writes nothing", async () => {
    stored = { ...LOCKED_DASHBOARD };

    await renderCard();
    await press(DASHBOARD_SHARING_SET_PASSWORD_TEST_ID);
    await cancelDialog();

    expect(updateByIdMock).not.toHaveBeenCalled();
    expect(
      screen.getByTestId(DASHBOARD_SHARING_LOCKED_TEST_ID),
    ).toBeInTheDocument();
    expect(choice(DashboardAccess.ProjectOnly)).toBeEnabled();
  });
});

describe("Change Password", () => {
  test("is offered only while the password is the choice, and set", async () => {
    for (const dashboard of [
      PRIVATE_DASHBOARD,
      PUBLIC_DASHBOARD,
      LOCKED_DASHBOARD,
    ]) {
      stored = { ...dashboard };
      await renderCard();

      expect(
        screen.queryByTestId(DASHBOARD_SHARING_CHANGE_PASSWORD_TEST_ID),
      ).not.toBeInTheDocument();

      cleanup();
    }

    stored = { ...PASSWORD_DASHBOARD };
    await renderCard();

    expect(
      within(row(DashboardAccess.AnyoneWithPassword)).getByTestId(
        DASHBOARD_SHARING_CHANGE_PASSWORD_TEST_ID,
      ),
    ).toHaveTextContent(DashboardSharingCopy.changePassword);
  });

  test("asks for the new password, then writes it alone", async () => {
    stored = { ...PASSWORD_DASHBOARD };

    await renderCard();
    await press(DASHBOARD_SHARING_CHANGE_PASSWORD_TEST_ID);

    const dialog: HTMLElement = screen.getByTestId("modal");

    expect(dialogTitle()).toBe(DashboardSharingCopy.changePassword);
    expect(dialog).toHaveTextContent(
      DashboardSharingCopy.changePasswordDescription,
    );
    expect(dialog).toHaveTextContent(
      DashboardSharingCopy.newPasswordFieldTitle,
    );

    // Required.
    await submitDialog();
    expect(updateByIdMock).not.toHaveBeenCalled();

    await typePassword("a better one");
    await submitDialog();

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    });

    expect(sent()).toEqual([
      { masterPassword: { _type: "HashedString", value: "a better one" } },
    ]);
    expect(screen.queryByTestId("modal")).not.toBeInTheDocument();
    expect(checkedChoices()).toEqual([DashboardAccess.AnyoneWithPassword]);
    expect(
      screen.getByTestId(
        `${getDashboardAccessChoiceTestId(DashboardAccess.AnyoneWithPassword)}-status`,
      ),
    ).toHaveTextContent("Saved");
  });

  test("a refused change keeps the dialog open with why", async () => {
    stored = { ...PASSWORD_DASHBOARD };
    refusal = new Error("The password could not be saved.");

    await renderCard();
    await press(DASHBOARD_SHARING_CHANGE_PASSWORD_TEST_ID);
    await typePassword("a better one");
    await submitDialog();

    await waitFor(() => {
      expect(screen.getByTestId("modal")).toHaveTextContent(
        "The password could not be saved.",
      );
    });
    expect(screen.queryByText("Saved")).not.toBeInTheDocument();
  });
});

describe("plans (OneUptime Cloud)", () => {
  test("on Free, a private dashboard's public choices need Growth, and cannot be picked", async () => {
    plan = PlanType.Free;

    await renderCard();

    for (const access of [
      DashboardAccess.AnyoneWithLink,
      DashboardAccess.AnyoneWithPassword,
      DashboardAccess.SignIn,
    ]) {
      expect(within(row(access)).getByText("Growth Plan")).toBeInTheDocument();
      expect(choice(access)).toBeDisabled();
      // The plan is read with the choice.
      expect(choice(access)).toHaveAccessibleDescription(
        `${DASHBOARD_ACCESS_CHOICE_COPY[access].description} Growth Plan`,
      );
    }

    expect(
      within(row(DashboardAccess.ProjectOnly)).queryByText("Growth Plan"),
    ).not.toBeInTheDocument();

    await pick(DashboardAccess.AnyoneWithLink);

    expect(screen.queryByTestId("modal")).not.toBeInTheDocument();
    expect(updateByIdMock).not.toHaveBeenCalled();
  });

  test("on Free, a dashboard a trial left public can always stop being shared: no plan for that, and the dialog says sharing it again needs Growth", async () => {
    plan = PlanType.Free;
    stored = { ...PUBLIC_DASHBOARD, hasMasterPassword: true };

    await renderCard();

    // A paid feature can always be switched off: stopping needs no plan.
    expect(
      within(row(DashboardAccess.ProjectOnly)).queryByText("Growth Plan"),
    ).not.toBeInTheDocument();
    expect(choice(DashboardAccess.ProjectOnly)).toBeEnabled();

    await pick(DashboardAccess.ProjectOnly);

    expect(dialogTitle()).toBe(
      DASHBOARD_ACCESS_CONFIRMATION_COPY[DashboardAccess.ProjectOnly].title,
    );
    expect(
      screen.getByTestId(DASHBOARD_SHARING_PLAN_LEFTOVER_TEST_ID),
    ).toHaveTextContent(
      "Your plan does not include “Anyone with the link”, so picking it again later needs the Growth plan.",
    );

    await submitDialog();

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    });

    // The public switch back to its default, alone.
    expect(sent()).toEqual([{ isPublicDashboard: false }]);
    expect(checkedChoices()).toEqual([DashboardAccess.ProjectOnly]);

    // Private now: sharing it again needs Growth, and cannot be picked.
    for (const access of [
      DashboardAccess.AnyoneWithLink,
      DashboardAccess.AnyoneWithPassword,
    ]) {
      expect(within(row(access)).getByText("Growth Plan")).toBeInTheDocument();
      expect(choice(access)).toBeDisabled();
    }
  });

  test("on Free, a password-protected dashboard stops being shared with its password switch, and the dialog names the password choice", async () => {
    plan = PlanType.Free;
    stored = { ...PASSWORD_DASHBOARD };

    await renderCard();

    expect(choice(DashboardAccess.ProjectOnly)).toBeEnabled();

    await pick(DashboardAccess.ProjectOnly);

    expect(
      screen.getByTestId(DASHBOARD_SHARING_PLAN_LEFTOVER_TEST_ID),
    ).toHaveTextContent(
      "Your plan does not include “Anyone with the link and a password”, so picking it again later needs the Growth plan.",
    );

    await submitDialog();

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    });

    expect(sent()).toEqual([
      { isPublicDashboard: false, enableMasterPassword: false },
    ]);
  });

  test("on Free, a public dashboard moves between the public choices with no plan, and its dialog says nothing about plans", async () => {
    plan = PlanType.Free;
    stored = { ...PUBLIC_DASHBOARD, hasMasterPassword: true };

    await renderCard();

    expect(
      within(row(DashboardAccess.AnyoneWithPassword)).queryByText(
        "Growth Plan",
      ),
    ).not.toBeInTheDocument();
    expect(choice(DashboardAccess.AnyoneWithPassword)).toBeEnabled();

    await pick(DashboardAccess.AnyoneWithPassword);

    expect(
      screen.queryByTestId(DASHBOARD_SHARING_PLAN_LEFTOVER_TEST_ID),
    ).not.toBeInTheDocument();

    await submitDialog();

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    });

    // No public switch in the write, so Free may make it.
    expect(sent()).toEqual([{ enableMasterPassword: true }]);
  });

  test("on Free, asking a public dashboard's visitors to sign in needs Growth, as private users do, and cannot be picked", async () => {
    plan = PlanType.Free;
    stored = { ...PUBLIC_DASHBOARD };

    await renderCard();

    expect(
      within(row(DashboardAccess.SignIn)).getByText("Growth Plan"),
    ).toBeInTheDocument();
    expect(choice(DashboardAccess.SignIn)).toBeDisabled();

    await pick(DashboardAccess.SignIn);

    expect(screen.queryByTestId("modal")).not.toBeInTheDocument();
    expect(updateByIdMock).not.toHaveBeenCalled();
  });

  test("on Free, a dashboard a trial left asking for sign-in can always stop, and the dialog says asking again needs Growth", async () => {
    plan = PlanType.Free;
    stored = { ...SIGN_IN_DASHBOARD };

    await renderCard();

    expect(choice(DashboardAccess.AnyoneWithLink)).toBeEnabled();

    await pick(DashboardAccess.AnyoneWithLink);

    expect(
      screen.getByTestId(DASHBOARD_SHARING_PLAN_LEFTOVER_TEST_ID),
    ).toHaveTextContent(
      "Your plan does not include “Only people who sign in”, so picking it again later needs the Growth plan.",
    );

    await submitDialog();

    await waitFor(() => {
      expect(updateByIdMock).toHaveBeenCalledTimes(1);
    });

    expect(sent()).toEqual([{ requireSignIn: false }]);
  });

  test.each([PlanType.Growth, PlanType.Scale, PlanType.Enterprise])(
    "on %s, stopping the share says nothing about plans: sharing again is included",
    async (current: PlanType) => {
      plan = current;
      stored = { ...PUBLIC_DASHBOARD };

      await renderCard();

      await pick(DashboardAccess.ProjectOnly);

      expect(dialogTitle()).toBe(
        DASHBOARD_ACCESS_CONFIRMATION_COPY[DashboardAccess.ProjectOnly].title,
      );
      expect(
        screen.queryByTestId(DASHBOARD_SHARING_PLAN_LEFTOVER_TEST_ID),
      ).not.toBeInTheDocument();
    },
  );

  test("with billing off (no plan), stopping the share says nothing about plans", async () => {
    plan = null;
    stored = { ...PUBLIC_DASHBOARD };

    await renderCard();

    await pick(DashboardAccess.ProjectOnly);

    expect(
      screen.queryByTestId(DASHBOARD_SHARING_PLAN_LEFTOVER_TEST_ID),
    ).not.toBeInTheDocument();
  });

  test.each([PlanType.Growth, PlanType.Scale, PlanType.Enterprise])(
    "on %s, nothing needs a plan",
    async (current: PlanType) => {
      plan = current;

      await renderCard();

      expect(screen.queryByText(/ Plan$/)).not.toBeInTheDocument();

      for (const access of [
        DashboardAccess.AnyoneWithLink,
        DashboardAccess.AnyoneWithPassword,
      ]) {
        expect(choice(access)).toBeEnabled();
      }
    },
  );

  test("with billing off (no plan), nothing needs a plan", async () => {
    plan = null;

    await renderCard();

    expect(screen.queryByText(/ Plan$/)).not.toBeInTheDocument();
  });
});

describe("permissions", () => {
  test("someone who may not change it sees every choice locked, with why - and can still copy the link", async () => {
    stored = { ...PASSWORD_DASHBOARD };
    gate = {
      isAllowed: false,
      disabledReason: "You need the Edit Dashboard permission.",
    };

    await renderCard();

    for (const access of DASHBOARD_ACCESS_CHOICES) {
      expect(choice(access)).toBeDisabled();
    }

    expect(checkedChoices()).toEqual([DashboardAccess.AnyoneWithPassword]);
    expect(
      screen.getByTestId(
        `${DASHBOARD_SHARING_CARD_TEST_ID}-choices-locked-reason`,
      ),
    ).toHaveTextContent("You need the Edit Dashboard permission.");
    expect(
      screen.getByTestId(DASHBOARD_SHARING_CHANGE_PASSWORD_TEST_ID),
    ).toBeDisabled();

    await pick(DashboardAccess.ProjectOnly);

    expect(screen.queryByTestId("modal")).not.toBeInTheDocument();

    await act(async () => {
      fireEvent.click(
        within(screen.getByTestId(DASHBOARD_PUBLIC_LINK_TEST_ID)).getByRole(
          "button",
          { name: /^Copy link to / },
        ),
      );
    });
    await flush();

    expect(copyMock).toHaveBeenCalledWith(PUBLIC_LINK);
  });

  test("Set Password is locked too, for someone who may not change it", async () => {
    stored = { ...LOCKED_DASHBOARD };
    gate = {
      isAllowed: false,
      disabledReason: "You need the Edit Dashboard permission.",
    };

    await renderCard();

    expect(
      screen.getByTestId(DASHBOARD_SHARING_SET_PASSWORD_TEST_ID),
    ).toBeDisabled();
  });

  test("the gate is asked about every column a choice writes", async () => {
    await renderCard();

    const columns: Array<string> = (
      PermissionGate.checkColumnUpdate as unknown as jest.Mock
    ).mock.calls.map((call: Array<unknown>): string => {
      return call[1] as string;
    });

    expect(new Set(columns)).toEqual(
      new Set([
        "isPublicDashboard",
        "enableMasterPassword",
        "masterPassword",
        "requireSignIn",
      ]),
    );
  });
});

describe("public share pre-flight compatibility check", () => {
  test("warns before sharing when the dashboard has widgets unsupported on public links", async () => {
    stored = {
      ...PRIVATE_DASHBOARD,
      dashboardViewConfig: {
        _type: ObjectType.DashboardViewConfig,
        heightInDashboardUnits: 12,
        components: [
          {
            _type: ObjectType.DashboardComponent,
            componentId: ObjectID.generate(),
            componentType: DashboardComponentType.LogChart,
            topInDashboardUnits: 0,
            leftInDashboardUnits: 0,
            widthInDashboardUnits: 6,
            heightInDashboardUnits: 4,
            minWidthInDashboardUnits: 6,
            minHeightInDashboardUnits: 3,
            arguments: { title: "Error Logs" },
          },
          {
            _type: ObjectType.DashboardComponent,
            componentId: ObjectID.generate(),
            componentType: DashboardComponentType.DataSourceChart,
            topInDashboardUnits: 4,
            leftInDashboardUnits: 0,
            widthInDashboardUnits: 6,
            heightInDashboardUnits: 4,
            minWidthInDashboardUnits: 3,
            minHeightInDashboardUnits: 2,
            arguments: {
              chartTitle: "External Prometheus",
              queries: [
                {
                  id: "q1",
                  dataSourceId: "11111111-1111-4111-8111-111111111111",
                  query: "up",
                },
              ],
            },
          },
        ],
      },
    };

    await renderCard();

    const banner: HTMLElement = screen.getByTestId(
      DASHBOARD_SHARING_COMPATIBILITY_WARNING_TEST_ID,
    );
    expect(banner).toHaveTextContent(
      DashboardSharingCopy.compatibilityWarningTitle,
    );
    expect(banner).toHaveTextContent("Error Logs");
    expect(banner).toHaveTextContent("External Prometheus");

    // Clicking Anyone with the link also surfaces the warning in the confirmation dialog before sharing.
    await pick(DashboardAccess.AnyoneWithLink);
    const dialogWarning: HTMLElement = screen.getByTestId(
      DASHBOARD_SHARING_DIALOG_COMPATIBILITY_WARNING_TEST_ID,
    );
    expect(dialogWarning).toHaveTextContent("Error Logs");
    expect(dialogWarning).toHaveTextContent("External Prometheus");
  });

  test("shows no warning when all widgets are compatible with public dashboards", async () => {
    stored = {
      ...PRIVATE_DASHBOARD,
      dashboardViewConfig: {
        _type: ObjectType.DashboardViewConfig,
        heightInDashboardUnits: 12,
        components: [
          {
            _type: ObjectType.DashboardComponent,
            componentId: ObjectID.generate(),
            componentType: DashboardComponentType.Text,
            topInDashboardUnits: 0,
            leftInDashboardUnits: 0,
            widthInDashboardUnits: 6,
            heightInDashboardUnits: 2,
            minWidthInDashboardUnits: 3,
            minHeightInDashboardUnits: 1,
            arguments: { text: "Status Overview" },
          },
        ],
      },
    };

    await renderCard();

    expect(
      screen.queryByTestId(DASHBOARD_SHARING_COMPATIBILITY_WARNING_TEST_ID),
    ).not.toBeInTheDocument();
  });
});
