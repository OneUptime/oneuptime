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
import React from "react";
import { MemoryRouter } from "react-router-dom";
import SecurityCaseUnvouchedForwarding, {
  describeUnvouchedForwarding,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityCase/Response/SecurityCaseUnvouchedForwarding";
import { SECURITY_CASE_RESPONSE_TEST_IDS } from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityCase/Response/SecurityCaseResponseCopy";
import { TRUSTED_PROXIES_CARD_KEY } from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/SecurityTrustedProxiesCard";
import {
  TRUSTED_AUTOMATICALLY_TITLE,
  TRUSTED_PROXIES_TITLE,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/SecurityTrustedProxiesCopy";
import { TRUSTED_AUTOMATICALLY_CARD_KEY } from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/TrustedProxies/SecurityTrustedAutomaticallyCard";
import {
  TRUSTED_PROXIES_EDITORS,
  TrustedProxiesAccess,
  getTrustedProxiesAccess,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/TrustedProxies/TrustedProxiesPlaces";
import {
  UNVOUCHED_PROXY_ASK_TO_LIST_IT,
  UNVOUCHED_PROXY_LIST_IT,
  UNVOUCHED_PROXY_NEVER_TRUSTED,
  UNVOUCHED_PROXY_NOT_TRUSTED,
  UNVOUCHED_PROXY_PASSES_ON,
  UNVOUCHED_PROXY_TARGET,
  UNVOUCHED_PROXY_TARGET_UNKNOWN,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/UnvouchedProxyCopy";
import SecurityPrivateAddressesNotice, {
  PRIVATE_ADDRESSES_NOTICE_COLUMNS,
  isPrivateAddressesNoticeShown,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityOverview/SecurityPrivateAddressesNotice";
import {
  PRIVATE_ADDRESSES_NOTICE_DISMISS,
  PRIVATE_ADDRESSES_NOTICE_REVIEW,
  PRIVATE_ADDRESSES_NOTICE_TEST_IDS,
  PRIVATE_ADDRESSES_NOTICE_TEXT,
  PRIVATE_ADDRESSES_NOTICE_TITLE,
} from "../../../../App/FeatureSet/Dashboard/src/Components/SecurityOverview/SecurityPrivateAddressesNoticeCopy";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import RouteMap, {
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Project from "../../../Models/DatabaseModels/Project";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { ResponseUnvouchedForwarding } from "../../../Utils/SecurityCase/ResponsePlan/ResponsePlanTypes";
import { UnvouchedProxyReason } from "../../../Utils/SecurityEvent/ClientAddressTrust";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionUtil from "../../../UI/Utils/Permission";
import PermissionGate from "../../../UI/Utils/PermissionGate";
import ProjectUtil from "../../../UI/Utils/Project";
import { Translator } from "../../../UI/Utils/TranslateTemplate";
import User from "../../../UI/Utils/User";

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

/*
 * #11498 AND #11499: WHERE A READER IS TOLD ABOUT A PROXY THE PROJECT DOES
 * NOT VOUCH FOR, AND ABOUT TRUSTING EVERY PRIVATE ADDRESS AS ONE.
 *
 *   - A case's Response Plan, beside the block of an address that came
 *     through a proxy nothing vouches for: which proxy, why it is not
 *     trusted, and how to trust it - worded by what the reader may do with
 *     Trusted Proxies, with a link to the card only for one who may see it.
 *   - Security Events' Overview, for a project from before #11389 that still
 *     trusts every private address: what that risks and one click to the
 *     switch, told once to whoever may change it, until it is off or someone
 *     dismisses it.
 *
 * Rendered for real, with the permission snapshot, the project's read and
 * its save stubbed.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11499000-0000-4000-8000-000000000001",
);
const PROXY: string = "10.0.1.57";

const BASE_PERMISSIONS: Array<Permission> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
  Permission.ProjectUser,
];

function grant(permissions: Array<Permission>): void {
  PermissionGate.clearPermissionPropsCache();
  jest.spyOn(User, "isMasterAdmin").mockReturnValue(false);
  jest.spyOn(PermissionUtil, "getAllPermissions").mockReturnValue(permissions);
  jest.spyOn(PermissionUtil, "getGlobalPermissions").mockReturnValue(null);
  jest.spyOn(PermissionUtil, "getProjectPermissions").mockReturnValue({
    projectId: PROJECT_ID,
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

// Where a link to a card under Connections' More settings goes: the page, then the card's place.
function connectionsAt(cardKey: string): string {
  return `${RouteUtil.populateRouteParams(
    RouteMap[PageMap.SECURITY_EVENTS_CONNECTIONS] as Route,
  ).toString()}#${cardKey}`;
}

// The page's sentences, read as the English Dashboard draws them.
const english: Translator = {
  translateText: (text: string): string => {
    return text;
  },
  translateTemplate: (template: string, values: JSONObject): string => {
    return template.replace(/\{\{(\w+)\}\}/g, (_: string, key: string) => {
      return String(values[key] ?? "");
    });
  },
} as unknown as Translator;

function filled(template: string, values: Record<string, string>): string {
  return english.translateTemplate(template, values as JSONObject);
}

beforeEach(() => {
  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  grant([...BASE_PERMISSIONS, Permission.ProjectOwner]);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("a Response Plan's block of an address a proxy nothing vouches for forwarded (#11498)", () => {
  function renderLine(
    forwarding: ResponseUnvouchedForwarding,
    access: TrustedProxiesAccess = getTrustedProxiesAccess(),
  ): HTMLElement {
    render(
      <MemoryRouter>
        <SecurityCaseUnvouchedForwarding
          forwarding={forwarding}
          access={access}
        />
      </MemoryRouter>,
    );

    return screen.getByTestId(SECURITY_CASE_RESPONSE_TEST_IDS.unvouched);
  }

  function howTo(): HTMLElement {
    return screen.getByTestId(SECURITY_CASE_RESPONSE_TEST_IDS.unvouchedHowTo);
  }

  function link(): HTMLElement | null {
    return screen.queryByTestId(SECURITY_CASE_RESPONSE_TEST_IDS.unvouchedLink);
  }

  test("a private address nobody lists: through which, that the client may have written the address, and - for whoever may change it - list it, one click to the list", () => {
    const line: HTMLElement = renderLine({
      proxy: PROXY,
      reason: UnvouchedProxyReason.PrivateUnlisted,
    });

    expect(line).toHaveAttribute(
      "data-reason",
      UnvouchedProxyReason.PrivateUnlisted,
    );
    expect(line).toHaveTextContent(
      filled(UNVOUCHED_PROXY_TARGET, { proxy: PROXY }),
    );
    expect(howTo()).toHaveTextContent(
      filled(UNVOUCHED_PROXY_LIST_IT, {
        trustedProxies: TRUSTED_PROXIES_TITLE,
      }),
    );
    expect(link()).toHaveTextContent(TRUSTED_PROXIES_TITLE);
    expect(link()!.closest("a")).toHaveAttribute(
      "href",
      connectionsAt(TRUSTED_PROXIES_CARD_KEY),
    );
  });

  test("a reader who may see the list but not change it is told who can, with the same link to look", () => {
    grant([...BASE_PERMISSIONS, Permission.ProjectMember]);

    const access: TrustedProxiesAccess = getTrustedProxiesAccess();

    expect(access).toEqual({ mayRead: true, mayUpdate: false });

    renderLine(
      { proxy: PROXY, reason: UnvouchedProxyReason.PrivateUnlisted },
      access,
    );

    expect(howTo()).toHaveTextContent(
      filled(UNVOUCHED_PROXY_ASK_TO_LIST_IT, {
        trustedProxies: TRUSTED_PROXIES_TITLE,
      }),
    );
    expect(link()!.closest("a")).toHaveAttribute(
      "href",
      connectionsAt(TRUSTED_PROXIES_CARD_KEY),
    );
  });

  test("a Security Admin may change it, as a Project Owner or Admin may", () => {
    for (const permission of [
      Permission.SecurityAdmin,
      Permission.ProjectAdmin,
      Permission.ProjectOwner,
    ]) {
      grant([...BASE_PERMISSIONS, permission]);

      expect({ permission, access: getTrustedProxiesAccess() }).toEqual({
        permission,
        access: { mayRead: true, mayUpdate: true },
      });
    }
  });

  test("a reader who may not see the list gets the same words, with no link to a card they cannot open", () => {
    grant([Permission.Public, Permission.User, Permission.CurrentUser]);

    const access: TrustedProxiesAccess = getTrustedProxiesAccess();

    expect(access).toEqual({ mayRead: false, mayUpdate: false });

    renderLine(
      { proxy: PROXY, reason: UnvouchedProxyReason.PrivateUnlisted },
      access,
    );

    expect(howTo()).toHaveTextContent(
      filled(UNVOUCHED_PROXY_ASK_TO_LIST_IT, {
        trustedProxies: TRUSTED_PROXIES_TITLE,
      }),
    );
    expect(link()).toBeNull();
    expect(howTo().querySelector("a")).toBeNull();
  });

  test("where a load balancer that passes on what a client wrote connects from: never trusted, even listed, and Trusted Automatically says why", () => {
    const line: HTMLElement = renderLine({
      proxy: PROXY,
      reason: UnvouchedProxyReason.PassesOn,
    });

    expect(line).toHaveTextContent(
      filled(UNVOUCHED_PROXY_PASSES_ON, { proxy: PROXY }),
    );
    expect(howTo()).toHaveTextContent(
      filled(UNVOUCHED_PROXY_NEVER_TRUSTED, {
        trustedAutomatically: TRUSTED_AUTOMATICALLY_TITLE,
      }),
    );
    // Never told to list it: listed, it would still not be trusted.
    expect(howTo()).not.toHaveTextContent(TRUSTED_PROXIES_TITLE);
    expect(link()!.closest("a")).toHaveAttribute(
      "href",
      connectionsAt(TRUSTED_AUTOMATICALLY_CARD_KEY),
    );
  });

  test("a public address that is none of the project's trusted proxies now: through which, and how to list it", () => {
    const line: HTMLElement = renderLine({
      proxy: "52.1.2.3",
      reason: UnvouchedProxyReason.NotTrusted,
    });

    expect(line).toHaveTextContent(
      filled(UNVOUCHED_PROXY_NOT_TRUSTED, { proxy: "52.1.2.3" }),
    );
    expect(howTo()).toHaveTextContent(
      filled(UNVOUCHED_PROXY_LIST_IT, {
        trustedProxies: TRUSTED_PROXIES_TITLE,
      }),
    );
  });

  test("proxies the events cannot all name: said, with no way to trust a proxy nobody can name", () => {
    const line: HTMLElement = renderLine({
      proxy: "",
      reason: UnvouchedProxyReason.Unnamed,
    });

    expect(line).toHaveTextContent(UNVOUCHED_PROXY_TARGET_UNKNOWN);
    expect(
      screen.queryByTestId(SECURITY_CASE_RESPONSE_TEST_IDS.unvouchedHowTo),
    ).toBeNull();
    expect(link()).toBeNull();
  });

  test("each reason has its own first line, which names the proxy whenever there is one", () => {
    const lines: Array<string> = [
      UnvouchedProxyReason.PrivateUnlisted,
      UnvouchedProxyReason.PassesOn,
      UnvouchedProxyReason.NotTrusted,
      UnvouchedProxyReason.Unnamed,
    ].map((reason: UnvouchedProxyReason): string => {
      return describeUnvouchedForwarding(
        {
          proxy: reason === UnvouchedProxyReason.Unnamed ? "" : PROXY,
          reason,
        },
        english,
      );
    });

    expect(new Set(lines).size).toBe(4);

    for (const line of lines.slice(0, 3)) {
      expect(line).toContain(PROXY);
    }
  });

  test("the roles the sentence asks are the ones that may change Trusted Proxies", () => {
    expect([...TRUSTED_PROXIES_EDITORS].sort()).toEqual(
      [
        ...(new Project().getColumnAccessControlFor("securityTrustedProxies")
          ?.update || []),
      ].sort(),
    );
  });
});

describe("Security Events' Overview: a project that still trusts every private address (#11499)", () => {
  let project: Project | null = null;
  let saves: Array<{ id: string; data: JSONObject }> = [];
  let saveFailure: Error | null = null;
  let reads: number = 0;
  let navigatedTo: Array<string> = [];

  function projectWith(data: {
    trustsPrivateAddresses: boolean;
    dismissedAt?: Date | undefined;
  }): Project {
    const read: Project = new Project();

    read._id = PROJECT_ID.toString();
    read.securityTrustPrivateAddresses = data.trustsPrivateAddresses;

    if (data.dismissedAt) {
      read.securityPrivateAddressesNoticeDismissedAt = data.dismissedAt;
    }

    return read;
  }

  beforeEach(() => {
    project = projectWith({ trustsPrivateAddresses: true });
    saves = [];
    saveFailure = null;
    reads = 0;
    navigatedTo = [];

    jest
      .spyOn(ModelAPI, "getItem")
      .mockImplementation(async (): Promise<BaseModel | null> => {
        reads += 1;
        return project;
      });
    jest.spyOn(ModelAPI, "updateById").mockImplementation((async (args: {
      id: ObjectID;
      data: JSONObject;
    }): Promise<never> => {
      if (saveFailure) {
        throw saveFailure;
      }

      saves.push({ id: args.id.toString(), data: args.data });

      return {} as never;
    }) as never);
    jest
      .spyOn(Navigation, "navigate")
      .mockImplementation((route: Route | unknown): void => {
        navigatedTo.push(String(route));
      });
  });

  async function renderNotice(): Promise<void> {
    await act(async () => {
      render(
        <MemoryRouter>
          <SecurityPrivateAddressesNotice />
        </MemoryRouter>,
      );
    });
  }

  function notice(): HTMLElement | null {
    return screen.queryByTestId(PRIVATE_ADDRESSES_NOTICE_TEST_IDS.notice);
  }

  test("its owner is told what it risks, with one click to the switch", async () => {
    await renderNotice();

    expect(notice()).not.toBeNull();
    expect(
      within(notice()!).getByRole("heading", {
        name: PRIVATE_ADDRESSES_NOTICE_TITLE,
      }),
    ).toBeInTheDocument();
    expect(notice()).toHaveTextContent(PRIVATE_ADDRESSES_NOTICE_TEXT);
    expect(notice()).toHaveAttribute(
      "aria-labelledby",
      `${PRIVATE_ADDRESSES_NOTICE_TEST_IDS.notice}-title`,
    );

    const review: HTMLElement = screen.getByTestId(
      PRIVATE_ADDRESSES_NOTICE_TEST_IDS.review,
    );

    expect(review).toHaveTextContent(PRIVATE_ADDRESSES_NOTICE_REVIEW);

    fireEvent.click(review);

    // Connections, its More settings fold open at Trusted Automatically, where the switch is.
    expect(navigatedTo).toEqual([
      connectionsAt(TRUSTED_AUTOMATICALLY_CARD_KEY),
    ]);
  });

  test("Dismiss puts it away for the whole project: saved on the project, gone at once, and not said again", async () => {
    await renderNotice();

    const dismiss: HTMLElement = screen.getByTestId(
      PRIVATE_ADDRESSES_NOTICE_TEST_IDS.dismiss,
    );

    expect(dismiss).toHaveTextContent(PRIVATE_ADDRESSES_NOTICE_DISMISS);

    await act(async () => {
      fireEvent.click(dismiss);
    });

    await waitFor(() => {
      expect(notice()).toBeNull();
    });
    expect(saves).toHaveLength(1);
    expect(saves[0]!.id).toBe(PROJECT_ID.toString());
    expect(Object.keys(saves[0]!.data)).toEqual([
      "securityPrivateAddressesNoticeDismissedAt",
    ]);
    expect(
      saves[0]!.data["securityPrivateAddressesNoticeDismissedAt"],
    ).toBeInstanceOf(Date);

    // The next visit reads the project as saved.
    cleanup();
    project = projectWith({
      trustsPrivateAddresses: true,
      dismissedAt: saves[0]!.data[
        "securityPrivateAddressesNoticeDismissedAt"
      ] as unknown as Date,
    });

    await renderNotice();

    expect(notice()).toBeNull();
  });

  test("a dismissal the server does not keep says so, and the notice stays to be dismissed again", async () => {
    saveFailure = new Error("The project could not be saved.");

    await renderNotice();

    await act(async () => {
      fireEvent.click(
        screen.getByTestId(PRIVATE_ADDRESSES_NOTICE_TEST_IDS.dismiss),
      );
    });

    expect(
      await screen.findByTestId(PRIVATE_ADDRESSES_NOTICE_TEST_IDS.error),
    ).toBeInTheDocument();
    expect(notice()).not.toBeNull();
    expect(
      screen.getByTestId(PRIVATE_ADDRESSES_NOTICE_TEST_IDS.dismiss),
    ).not.toBeDisabled();
  });

  test("nothing once Private Addresses is off, nor once someone has dismissed it", async () => {
    project = projectWith({ trustsPrivateAddresses: false });
    await renderNotice();
    expect(notice()).toBeNull();

    cleanup();
    project = projectWith({
      trustsPrivateAddresses: true,
      dismissedAt: new Date("2026-11-20T08:00:00.000Z"),
    });
    await renderNotice();
    expect(notice()).toBeNull();
  });

  test("a Security Admin is told, as a Project Owner or Admin is", async () => {
    for (const permission of [
      Permission.SecurityAdmin,
      Permission.ProjectAdmin,
    ]) {
      cleanup();
      grant([...BASE_PERMISSIONS, permission]);
      await renderNotice();

      expect({ permission, isShown: Boolean(notice()) }).toEqual({
        permission,
        isShown: true,
      });
    }
  });

  test("a reader who may see the switch but not change it is not told, and the project is not read for it", async () => {
    for (const permission of [
      Permission.ProjectMember,
      Permission.SecurityMember,
      Permission.SecurityViewer,
      Permission.Viewer,
    ]) {
      cleanup();
      grant([...BASE_PERMISSIONS, permission]);
      reads = 0;
      await renderNotice();

      expect({ permission, isShown: Boolean(notice()), reads }).toEqual({
        permission,
        isShown: false,
        reads: 0,
      });
    }
  });

  test("a project that cannot be read shows nothing: the notice is never a guess", async () => {
    jest.spyOn(ModelAPI, "getItem").mockRejectedValue(new Error("Offline"));

    await renderNotice();

    expect(notice()).toBeNull();
  });

  test("said only while it is on, undismissed, to whoever may change it", () => {
    expect(PRIVATE_ADDRESSES_NOTICE_COLUMNS).toEqual([
      "securityTrustPrivateAddresses",
      "securityPrivateAddressesNoticeDismissedAt",
    ]);

    for (const [data, isShown] of [
      [
        { trustsPrivateAddresses: true, dismissedAt: null, mayChange: true },
        true,
      ],
      [
        { trustsPrivateAddresses: true, dismissedAt: null, mayChange: false },
        false,
      ],
      [
        { trustsPrivateAddresses: false, dismissedAt: null, mayChange: true },
        false,
      ],
      [
        {
          trustsPrivateAddresses: undefined,
          dismissedAt: null,
          mayChange: true,
        },
        false,
      ],
      [
        {
          trustsPrivateAddresses: true,
          dismissedAt: "2026-11-20T08:00:00.000Z",
          mayChange: true,
        },
        false,
      ],
    ] as Array<
      [Parameters<typeof isPrivateAddressesNoticeShown>[0], boolean]
    >) {
      expect({ data, isShown: isPrivateAddressesNoticeShown(data) }).toEqual({
        data,
        isShown,
      });
    }
  });
});
