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
import React, { FunctionComponent, ReactElement } from "react";
import {
  MemoryRouter,
  Route as RouterRoute,
  Routes as RouterRoutes,
} from "react-router-dom";
import {
  UserOnCallContextProvider,
  UserOnCallContextValue,
  UserOnCallData,
  useUserOnCallContext,
  useUserOnCallData,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Users/View/OnCall/Context";
import UserViewNotificationMethods from "../../../../App/FeatureSet/Dashboard/src/Pages/Users/View/OnCall/NotificationMethods";
import UserViewOnCallReadiness from "../../../../App/FeatureSet/Dashboard/src/Pages/Users/View/OnCall/Readiness";
import {
  READINESS_STATUS_READY,
  UserReadinessWire,
} from "../../../../App/FeatureSet/Dashboard/src/Components/OnCallPolicy/Readiness/ReadinessTypes";
import { toResponderReach } from "../../../../App/FeatureSet/Dashboard/src/Components/GuidedSetup/OnCall/OnCallSetupApi";
import ProjectNotificationChannelsStore from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/ProjectNotificationChannels";
import { ResponderReach } from "../../../../App/FeatureSet/Dashboard/src/Components/GuidedSetup/OnCall/OnCallSetup";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import Project from "../../../Models/DatabaseModels/Project";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import Email from "../../../Types/Email";
import { JSONObject } from "../../../Types/JSON";
import Name from "../../../Types/Name";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import PermissionUtil from "../../../UI/Utils/Permission";
import ProjectUtil from "../../../UI/Utils/Project";
import UserUtil from "../../../UI/Utils/User";
import { standInForGlobalConfig } from "../../Helpers/GlobalConfigStandIn";

const PROJECT_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000013456",
);
const ADMIN_USER_ID: ObjectID = new ObjectID(
  "20000000-0000-4000-8000-000000013456",
);
const TARGET_USER_ID: ObjectID = new ObjectID(
  "30000000-0000-4000-8000-000000013456",
);
const EMAIL_METHOD_ID: string = "60000000-0000-4000-8000-000000013456";
const SMS_METHOD_ID: string = "60000000-0000-4000-8000-000000013457";

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
}

function createDeferred<T>(): Deferred<T> {
  let resolveFn: (value: T) => void = () => {};
  const promise: Promise<T> = new Promise<T>(
    (resolve: (value: T | PromiseLike<T>) => void): void => {
      resolveFn = (value: T): void => {
        resolve(value);
      };
    },
  );

  return { promise, resolve: resolveFn };
}

function makeReadinessResponse(
  methods: Array<JSONObject>,
): HTTPResponse<JSONObject> {
  return new HTTPResponse<JSONObject>(
    200,
    {
      userId: TARGET_USER_ID.toString(),
      userName: "Jane Ops",
      userEmail: "jane@example.com",
      status: READINESS_STATUS_READY,
      methods,
      coverage: [],
      reasons: [],
      reachedVia: ["Policy"],
    },
    {},
  );
}

const VERIFIED_EMAIL_WIRE: JSONObject = {
  methodId: EMAIL_METHOD_ID,
  methodType: "Email",
  maskedIdentifier: "j•••@example.com",
  isVerified: true,
};

const ACTIVE_UNVERIFIED_SMS_WIRE: JSONObject = {
  methodId: SMS_METHOD_ID,
  methodType: "SMS",
  maskedIdentifier: "+1 ••• ••• 4821",
  isVerified: false,
  isAddedByAdmin: true,
  isUsableUnverified: true,
};

const PAGE_PROPS: PageComponentProps = {
  pageRoute: new Route("/dashboard/project/users/view/on-call/methods"),
  currentProject: null,
  hasPaymentMethod: true,
};

describe("Admin-added unverified phone readiness sync (#13456)", () => {
  beforeEach(() => {
    standInForGlobalConfig();
    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
    jest.spyOn(UserUtil, "getUserId").mockReturnValue(ADMIN_USER_ID);
    jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(false);
    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([Permission.ProjectAdmin]);

    const member: TeamMember = new TeamMember();
    const user: User = new User();
    user.name = new Name("Jane Ops");
    user.email = new Email("jane@example.com");
    member.user = user;

    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [member],
      count: 1,
      skip: 0,
      limit: 1,
    } as never);

    const project: Project = new Project();
    project.disableOnCallNotificationFallback = false;
    project.enableSmsNotifications = true;
    project.enableCallNotifications = true;
    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(project as never);
    ProjectNotificationChannelsStore.reset();
    jest.spyOn(ModelAPI, "getCommonHeaders").mockReturnValue({});
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("adding a phone number awaits reloadReadiness(true) so How to Reach Me immediately receives the active unverified phone choice", async () => {
    const refreshReadinessDeferred: Deferred<HTTPResponse<JSONObject>> =
      createDeferred<HTTPResponse<JSONObject>>();

    let methodsCallCount: number = 0;

    jest.spyOn(API, "get").mockImplementation(((data: {
      url: { toString: () => string };
    }) => {
      const url: string = data.url.toString();

      if (url.includes("/user-notification-method-admin/")) {
        methodsCallCount++;
        const methods: Array<JSONObject> =
          methodsCallCount === 1
            ? [
                {
                  ...VERIFIED_EMAIL_WIRE,
                  isAdminAddable: true,
                },
              ]
            : [
                {
                  ...VERIFIED_EMAIL_WIRE,
                  isAdminAddable: true,
                },
                {
                  ...ACTIVE_UNVERIFIED_SMS_WIRE,
                  isAdminAddable: true,
                },
              ];

        return Promise.resolve(
          new HTTPResponse<JSONObject>(
            200,
            {
              methods,
              allowUnverifiedAdminPhoneNotifications: true,
            },
            {},
          ),
        );
      }

      if (url.includes("refresh=true")) {
        return refreshReadinessDeferred.promise;
      }

      return Promise.resolve(makeReadinessResponse([VERIFIED_EMAIL_WIRE]));
    }) as never);

    jest
      .spyOn(API, "post")
      .mockResolvedValue(
        new HTTPResponse<JSONObject>(200, { id: SMS_METHOD_ID }, {}) as never,
      );

    let capturedContext: UserOnCallContextValue | undefined;

    const Harness: FunctionComponent = (): ReactElement => {
      const data: UserOnCallData = useUserOnCallData(TARGET_USER_ID);
      capturedContext = data.value;

      return (
        <UserOnCallContextProvider value={data.value}>
          <UserViewNotificationMethods {...PAGE_PROPS} />
        </UserOnCallContextProvider>
      );
    };

    render(
      <MemoryRouter>
        <RoutesWrapper element={<Harness />} />
      </MemoryRouter>,
    );

    await waitFor(() => {
      expect(capturedContext?.methodChoices).toHaveLength(1);
    });

    const addButton: HTMLElement = await screen.findByRole("button", {
      name: /Add notification method/i,
    });
    fireEvent.click(addButton);

    const combobox: HTMLElement | null =
      document.querySelector<HTMLElement>("[role=combobox]");
    expect(combobox).not.toBeNull();
    fireEvent.keyDown(combobox!, { key: "ArrowDown", code: 40, keyCode: 40 });
    fireEvent.click(screen.getByRole("option", { name: "SMS" }));

    const phoneInput: HTMLElement = await screen.findByPlaceholderText(
      "you@company.com or +15551234567",
    );
    fireEvent.change(phoneInput, { target: { value: "+15551234821" } });

    const submitButton: HTMLElement = screen.getByRole("button", {
      name: /^Add$/i,
    });
    fireEvent.click(submitButton);

    // loadMethods finished, but readiness refresh is still pending — saving must remain in progress.
    await waitFor(() => {
      expect(methodsCallCount).toBe(2);
    });

    // Now resolve the readiness refresh and verify context.methodChoices includes the active unverified SMS.
    await act(async () => {
      refreshReadinessDeferred.resolve(
        makeReadinessResponse([
          VERIFIED_EMAIL_WIRE,
          ACTIVE_UNVERIFIED_SMS_WIRE,
        ]),
      );
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(capturedContext?.methodChoices).toEqual([
        {
          methodType: "Email",
          methodId: EMAIL_METHOD_ID,
          maskedIdentifier: "j•••@example.com",
          isVerified: true,
        },
        {
          methodType: "SMS",
          methodId: SMS_METHOD_ID,
          maskedIdentifier: "+1 ••• ••• 4821",
          isVerified: false,
          isUsableUnverified: true,
        },
      ]);
    });
  });

  test("a slow earlier loadReadiness(false) response never overwrites a newer reloadReadiness(true) response", async () => {
    const initialReadinessDeferred: Deferred<HTTPResponse<JSONObject>> =
      createDeferred<HTTPResponse<JSONObject>>();
    const refreshReadinessDeferred: Deferred<HTTPResponse<JSONObject>> =
      createDeferred<HTTPResponse<JSONObject>>();

    jest.spyOn(API, "get").mockImplementation(((data: {
      url: { toString: () => string };
    }) => {
      const url: string = data.url.toString();

      if (url.includes("refresh=true")) {
        return refreshReadinessDeferred.promise;
      }

      return initialReadinessDeferred.promise;
    }) as never);

    let capturedContext: UserOnCallContextValue | undefined;

    const Reader: FunctionComponent = (): ReactElement => {
      capturedContext = useUserOnCallContext();
      return (
        <div data-testid="count">{capturedContext.methodChoices.length}</div>
      );
    };

    const Harness: FunctionComponent = (): ReactElement => {
      const data: UserOnCallData = useUserOnCallData(TARGET_USER_ID);
      return (
        <UserOnCallContextProvider value={data.value}>
          <Reader />
        </UserOnCallContextProvider>
      );
    };

    render(<Harness />);

    await waitFor(() => {
      expect(capturedContext).toBeDefined();
    });

    // Kick off a newer refresh before the initial load resolves.
    let refreshPromise: Promise<void> | undefined;
    act(() => {
      refreshPromise = capturedContext!.reloadReadiness(true);
    });

    // Resolve the newer refresh first with both Email + active unverified SMS.
    await act(async () => {
      refreshReadinessDeferred.resolve(
        makeReadinessResponse([
          VERIFIED_EMAIL_WIRE,
          ACTIVE_UNVERIFIED_SMS_WIRE,
        ]),
      );
      await refreshPromise;
    });

    expect(screen.getByTestId("count")).toHaveTextContent("2");

    // Now the stale initial response arrives with ONLY Email — it must be ignored.
    await act(async () => {
      initialReadinessDeferred.resolve(
        makeReadinessResponse([VERIFIED_EMAIL_WIRE]),
      );
      await Promise.resolve();
    });

    expect(screen.getByTestId("count")).toHaveTextContent("2");
    expect(capturedContext!.methodChoices).toHaveLength(2);
    expect(capturedContext!.methodChoices[1]?.isUsableUnverified).toBe(true);
  });

  test("toResponderReach lists active unverified admin-added phone channels alongside verified ones", () => {
    const readiness: UserReadinessWire = {
      userId: TARGET_USER_ID.toString(),
      userName: "Jane Ops",
      userEmail: "jane@example.com",
      status: READINESS_STATUS_READY,
      methods: [
        {
          methodId: SMS_METHOD_ID,
          methodType: "SMS",
          maskedIdentifier: "+1 ••• ••• 4821",
          isVerified: false,
          isAddedByAdmin: true,
          isUsableUnverified: true,
        },
      ],
      coverage: [],
      reasons: [],
      reachedVia: ["Direct"],
      teams: [],
    };

    const reach: ResponderReach = toResponderReach(readiness);

    expect(reach.isReachable).toBe(true);
    expect(reach.channels).toEqual(["SMS"]);
  });

  test("Readiness page does not paint the Verified methods tile red when the responder has an active unverified admin-added phone", () => {
    const readiness: UserReadinessWire = {
      userId: TARGET_USER_ID.toString(),
      userName: "Jane Ops",
      userEmail: "jane@example.com",
      status: READINESS_STATUS_READY,
      methods: [
        {
          methodId: SMS_METHOD_ID,
          methodType: "SMS",
          maskedIdentifier: "+1 ••• ••• 4821",
          isVerified: false,
          isAddedByAdmin: true,
          isUsableUnverified: true,
        },
      ],
      coverage: [],
      reasons: [],
      reachedVia: ["Direct"],
      teams: [],
    };

    const contextValue: UserOnCallContextValue = {
      userId: TARGET_USER_ID,
      targetUser: null,
      displayName: "Jane Ops",
      firstName: "Jane",
      isSelf: false,
      canRead: true,
      canEdit: true,
      canManageMethods: true,
      readinessSummary: {
        projectId: PROJECT_ID.toString(),
        isFallbackEnabled: true,
        isTruncated: false,
        readyCount: 1,
        partiallyReadyCount: 0,
        notReachableCount: 0,
        users: [readiness],
      },
      readiness,
      isLoadingReadiness: false,
      readinessError: "",
      reloadReadiness: async (): Promise<void> => {},
      delivery: { isFallbackEnabled: true },
      fallbackState: "on",
      methodChoices: [
        {
          methodType: "SMS",
          methodId: SMS_METHOD_ID,
          maskedIdentifier: "+1 ••• ••• 4821",
          isVerified: false,
          isUsableUnverified: true,
        },
      ],
      getReminderHref: (): string => {
        return "";
      },
    };

    const { container } = render(
      <MemoryRouter>
        <UserOnCallContextProvider value={contextValue}>
          <UserViewOnCallReadiness {...PAGE_PROPS} />
        </UserOnCallContextProvider>
      </MemoryRouter>,
    );

    expect(
      screen.getByText(/Verified methods \(1 unverified\)/i),
    ).toBeInTheDocument();
    // Critical tone uses text-red-700 / border-red-200 on StatTile; neutral must not.
    expect(container.querySelector(".border-red-200")).toBeNull();
  });
});

function RoutesWrapper(props: { element: ReactElement }): ReactElement {
  return (
    <RouterRoutes>
      <RouterRoute path="*" element={props.element} />
    </RouterRoutes>
  );
}
