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
import getJestMockFunction, { MockFunction } from "../../MockType";
import germanLocale from "../../../../App/FeatureSet/Dashboard/src/Locales/de.json";

/*
 * The setup checklist, rendered for real.
 *
 * The pure model has its own suite; everything here is a property that is
 * invisible to it, because it is about what reaches the DOM and what reaches
 * the network:
 *
 *   - the three step states have to LOOK different, not merely carry different
 *     enum members, because the entire promise of this page is that somebody
 *     can see what is left without reading every row;
 *   - a step nobody can act on must not be clickable, and an actionable one
 *     must go to the page that fixes it - a checklist whose links land on the
 *     wrong settings page is worse than no links;
 *   - a slow load keeps the card's shape, because a card that blanks reads as
 *     broken and this one waits on several requests;
 *   - a failed readiness read shows the server's own message and NO list. The
 *     all-clear is the one claim this page must never make on partial evidence,
 *     and a green "you are all set" drawn from a failed request is exactly that
 *     claim;
 *   - one refused probe must not take the page down with it;
 *   - and no raw email address or phone number ever reaches the DOM. The server
 *     masks; this asserts the browser layer never un-masks, so a change that
 *     starts rendering a raw field the API happens to include fails here even
 *     with the server-side masking tests green. The fixture plants the raw
 *     values next to the masked ones precisely so that assertion means
 *     something.
 */

/*
 * Mounting the real page costs real module work per test. The default 5s budget
 * is a machine-speed check, not an assertion about this code.
 */
jest.setTimeout(120000);

const apiGetMock: MockFunction = getJestMockFunction();
const getCommonHeadersMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();
const countMock: MockFunction = getJestMockFunction();
const navigateMock: MockFunction = getJestMockFunction();

/*
 * The arrow wrappers are load bearing: jest.mock is hoisted above the compiled
 * requires, so the consts above are still in their temporal dead zone when the
 * factory body runs. Dereferencing them lazily, at call time, is what works.
 */
jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<any>) => {
        return apiGetMock(...args);
      },
      /*
       * Reads the error's own text, so an assertion about the message on screen
       * is an assertion that the SERVER's message was surfaced rather than a
       * generic one this test also wrote.
       */
      getFriendlyMessage: (error: unknown) => {
        return error instanceof Error
          ? error.message
          : "Could not load your setup";
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: (...args: Array<any>) => {
        return getCommonHeadersMock(...args);
      },
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
      getItem: (...args: Array<any>) => {
        return getItemMock(...args);
      },
      count: (...args: Array<any>) => {
        return countMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      navigate: (...args: Array<any>) => {
        return navigateMock(...args);
      },
    },
  };
});

/*
 * The translations the page is drawn with: none by default, so every string
 * reads as its English key; a test may hand it a real locale file, and the
 * language it is (its plurals, its list separator). Every text the page
 * looks up is kept, so a test can say each one is a key (#11523).
 */
let mockTranslations: Record<string, string> = {};
let mockLanguage: string = "en";
const mockLookups: Array<string> = [];

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          mockLookups.push(key);

          return mockTranslations[key] ?? options?.defaultValue ?? key;
        },
        i18n: { language: mockLanguage, resolvedLanguage: mockLanguage },
      };
    },
  };
});

/* Imports of the code under test come AFTER every jest.mock call. */
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import NotificationRuleType from "../../../Types/NotificationRule/NotificationRuleType";
import NotificationSettingEventType from "../../../Types/NotificationSetting/NotificationSettingEventType";
import ObjectID from "../../../Types/ObjectID";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncomingCallPolicy from "../../../Models/DatabaseModels/IncomingCallPolicy";
import Project from "../../../Models/DatabaseModels/Project";
import ProjectUserProfile from "../../../Models/DatabaseModels/ProjectUserProfile";
import TeamMemberCustomField from "../../../Models/DatabaseModels/TeamMemberCustomField";
import UserCall from "../../../Models/DatabaseModels/UserCall";
import UserEmail from "../../../Models/DatabaseModels/UserEmail";
import UserIncomingCallNumber from "../../../Models/DatabaseModels/UserIncomingCallNumber";
import UserNotificationSetting from "../../../Models/DatabaseModels/UserNotificationSetting";
import UserSMS from "../../../Models/DatabaseModels/UserSMS";
import WorkspaceProjectAuthToken from "../../../Models/DatabaseModels/WorkspaceProjectAuthToken";
import WorkspaceUserAuthToken from "../../../Models/DatabaseModels/WorkspaceUserAuthToken";
import Permission from "../../../Types/Permission";
import PermissionUtil from "../../../UI/Utils/Permission";
import ProjectUtil from "../../../UI/Utils/Project";
import UserUtil from "../../../UI/Utils/User";
import SetupChecklist from "../../../../App/FeatureSet/Dashboard/src/Components/UserSettings/SetupChecklist/SetupChecklist";
import ProjectNotificationChannelsStore from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/ProjectNotificationChannels";
import { ProjectNotificationChannel } from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/ProjectNotificationChannelsCopy";
import RouteMap, {
  RouteUtil,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import PageMap from "../../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";

const PROJECT_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const USER_ID: ObjectID = new ObjectID("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");

const SEVERITY_ONE: string = "11111111-1111-4111-8111-111111111111";
const SEVERITY_TWO: string = "22222222-2222-4222-8222-222222222222";
const ALERT_SEVERITY: string = "33333333-3333-4333-8333-333333333333";

/*
 * The raw values that must never be rendered. They are planted INSIDE the
 * readiness payload next to their masked forms, which is the whole point: the
 * assertion "no email address appears in the DOM" only means something if an
 * email address was available to leak.
 */
const RAW_EMAIL: string = "ada.lovelace@analytical-engine.example.com";
const RAW_PHONE: string = "+441632960123";

const EMAIL_PATTERN: RegExp = /[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/;
const PHONE_PATTERN: RegExp = /\+?\d[\d\s().-]{6,}\d/;

type CoverageFunction = (params?: {
  incidentSev2HasRule?: boolean | undefined;
  includeAlerts?: boolean | undefined;
}) => JSONArray;

const coverageJson: CoverageFunction = (params?: {
  incidentSev2HasRule?: boolean | undefined;
  includeAlerts?: boolean | undefined;
}): JSONArray => {
  const cells: JSONArray = [
    {
      ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
      severityId: SEVERITY_ONE,
      severityName: "Sev1",
      hasRule: true,
      isOptOut: false,
    },
    {
      ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
      severityId: SEVERITY_TWO,
      severityName: "Sev2",
      hasRule: params?.incidentSev2HasRule ?? true,
      isOptOut: false,
    },
    {
      ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT_EPISODE,
      severityId: SEVERITY_ONE,
      severityName: "Sev1",
      hasRule: true,
      isOptOut: false,
    },
    {
      ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT_EPISODE,
      severityId: SEVERITY_TWO,
      severityName: "Sev2",
      hasRule: true,
      isOptOut: false,
    },
  ];

  if (params?.includeAlerts ?? true) {
    cells.push({
      ruleType: NotificationRuleType.ON_CALL_EXECUTED_ALERT,
      severityId: ALERT_SEVERITY,
      severityName: "Warning",
      hasRule: true,
      isOptOut: false,
    });
    cells.push({
      ruleType: NotificationRuleType.ON_CALL_EXECUTED_ALERT_EPISODE,
      severityId: ALERT_SEVERITY,
      severityName: "Warning",
      hasRule: true,
      isOptOut: false,
    });
  }

  return cells;
};

type ReadinessJsonFunction = (overrides?: JSONObject | undefined) => JSONObject;

const readinessJson: ReadinessJsonFunction = (
  overrides?: JSONObject | undefined,
): JSONObject => {
  return {
    userId: USER_ID.toString(),
    userName: "Ada Lovelace",
    /*
     * The login email is deliberately a REAL address here. The server sends it
     * unmasked (it is admin-readable everywhere a user is listed), so it is one
     * of the values this page has to decline to render.
     */
    userEmail: RAW_EMAIL,
    status: "Ready",
    methods: [
      {
        methodId: "method-email",
        methodType: "Email",
        maskedIdentifier: "a•••@•••.com",
        isVerified: true,
        // Not on the real wire; planted so the leak assertion has something to catch.
        email: RAW_EMAIL,
      },
      {
        methodId: "method-sms",
        methodType: "SMS",
        maskedIdentifier: "+44 ••• ••• 0123",
        isVerified: true,
        phone: RAW_PHONE,
      },
    ],
    coverage: coverageJson(),
    reasons: [],
    reachedVia: ["Team"],
    ...overrides,
  } as JSONObject;
};

type RespondWithFunction = (json: JSONObject) => void;

const respondWithReadiness: RespondWithFunction = (json: JSONObject): void => {
  apiGetMock.mockImplementation(((): Promise<HTTPResponse<JSONObject>> => {
    return Promise.resolve(new HTTPResponse<JSONObject>(200, json, {}));
  }) as never);
};

/*
 * The probe fixtures. Everything defaults to "nothing configured, nothing to
 * do" so that each test opts in to exactly the state it is about, and a probe
 * a test never mentions cannot quietly produce a row it did not expect.
 */
interface ProbeState {
  notificationSettings: Array<UserNotificationSetting>;
  customFields: Array<TeamMemberCustomField>;
  userProfiles: Array<ProjectUserProfile>;
  incomingCallPolicyCount: number;
  incomingCallNumberCount: number;
  slackProjectCount: number;
  slackUserCount: number;
  teamsProjectCount: number;
  teamsUserCount: number;
  failingListModels: Array<{ new (): BaseModel }>;
}

let probes: ProbeState;

interface SettingChannels {
  eventType: NotificationSettingEventType;
  alertByEmail?: boolean | undefined;
  alertBySMS?: boolean | undefined;
  alertByCall?: boolean | undefined;
  alertByPush?: boolean | undefined;
  alertByWhatsApp?: boolean | undefined;
  alertByTelegram?: boolean | undefined;
  alertByWebhook?: boolean | undefined;
}

type MakeSettingFunction = (params: SettingChannels) => UserNotificationSetting;

const makeSetting: MakeSettingFunction = (
  params: SettingChannels,
): UserNotificationSetting => {
  const setting: UserNotificationSetting = new UserNotificationSetting();
  setting.eventType = params.eventType;
  setting.alertByEmail = params.alertByEmail ?? false;
  setting.alertBySMS = params.alertBySMS ?? false;
  setting.alertByCall = params.alertByCall ?? false;
  setting.alertByPush = params.alertByPush ?? false;
  setting.alertByWhatsApp = params.alertByWhatsApp ?? false;
  setting.alertByTelegram = params.alertByTelegram ?? false;
  setting.alertByWebhook = params.alertByWebhook ?? false;

  return setting;
};

type WireProbesFunction = () => void;

const wireProbes: WireProbesFunction = (): void => {
  getListMock.mockImplementation((async (data: {
    modelType: { new (): BaseModel };
  }): Promise<unknown> => {
    if (
      probes.failingListModels.some((model: { new (): BaseModel }): boolean => {
        return model === data.modelType;
      })
    ) {
      throw new Error("Refused");
    }

    if (data.modelType === UserNotificationSetting) {
      return Promise.resolve({ data: probes.notificationSettings });
    }

    if (data.modelType === TeamMemberCustomField) {
      return Promise.resolve({ data: probes.customFields });
    }

    if (data.modelType === ProjectUserProfile) {
      return Promise.resolve({ data: probes.userProfiles });
    }

    return Promise.resolve({ data: [] });
  }) as never);

  countMock.mockImplementation(((data: {
    modelType: { new (): BaseModel };
    query: JSONObject;
  }): Promise<number> => {
    if (data.modelType === IncomingCallPolicy) {
      return Promise.resolve(probes.incomingCallPolicyCount);
    }

    if (data.modelType === UserIncomingCallNumber) {
      return Promise.resolve(probes.incomingCallNumberCount);
    }

    if (data.modelType === WorkspaceProjectAuthToken) {
      return Promise.resolve(
        data.query["workspaceType"] === WorkspaceType.Slack
          ? probes.slackProjectCount
          : probes.teamsProjectCount,
      );
    }

    if (data.modelType === WorkspaceUserAuthToken) {
      return Promise.resolve(
        data.query["workspaceType"] === WorkspaceType.Slack
          ? probes.slackUserCount
          : probes.teamsUserCount,
      );
    }

    return Promise.resolve(0);
  }) as never);
};

type RenderChecklistFunction = () => void;

const renderChecklist: RenderChecklistFunction = (): void => {
  render(<SetupChecklist userId={USER_ID} projectId={PROJECT_ID} />);
};

/*
 * Waits until the checklist has actually RENDERED, not merely until its
 * requests were made. Every negative assertion below has to run after this, or
 * it is an assertion about an empty page and would pass against a component
 * that renders nothing at all.
 */
/*
 * The project row, whose five switches decide both halves of the copy: the
 * fallback flag picks which consequence sentence is true, and the four channel
 * flags decide which of the reader's verified methods can carry anything. All
 * four channel flags default to FALSE on a real Project, which is why they are
 * spelled out per test rather than assumed.
 */
type RespondWithProjectFunction = (params: {
  disableFallback?: boolean | undefined;
  enableAllChannels?: boolean | undefined;
  enableSms?: boolean | undefined;
}) => void;

const respondWithProject: RespondWithProjectFunction = (params: {
  disableFallback?: boolean | undefined;
  enableAllChannels?: boolean | undefined;
  enableSms?: boolean | undefined;
}): void => {
  const project: Project = new Project();
  project.disableOnCallNotificationFallback = params.disableFallback ?? false;
  project.enableSmsNotifications =
    params.enableSms ?? params.enableAllChannels ?? false;
  project.enableCallNotifications = params.enableAllChannels ?? false;
  project.enableWhatsAppNotifications = params.enableAllChannels ?? false;
  project.enableTelegramNotifications = params.enableAllChannels ?? false;

  getItemMock.mockImplementation((async (): Promise<Project> => {
    return project;
  }) as never);
};

type SettleFunction = () => Promise<void>;

const settle: SettleFunction = async (): Promise<void> => {
  await waitFor((): void => {
    expect(screen.getByTestId("setup-checklist")).toBeInTheDocument();
  });

  await act(async (): Promise<void> => {
    await new Promise((resolve: (value: unknown) => void): void => {
      setTimeout(resolve, 50);
    });
  });
};

beforeEach((): void => {
  probes = {
    notificationSettings: [
      makeSetting({
        eventType:
          NotificationSettingEventType.SEND_WHEN_USER_IS_ON_CALL_ROSTER,
        alertByEmail: true,
      }),
    ],
    customFields: [],
    userProfiles: [],
    incomingCallPolicyCount: 0,
    incomingCallNumberCount: 0,
    slackProjectCount: 0,
    slackUserCount: 0,
    teamsProjectCount: 0,
    teamsUserCount: 0,
    failingListModels: [],
  };

  apiGetMock.mockReset();
  getCommonHeadersMock.mockReset();
  getListMock.mockReset();
  getItemMock.mockReset();
  countMock.mockReset();
  navigateMock.mockReset();

  getCommonHeadersMock.mockReturnValue({} as never);
  respondWithReadiness(readinessJson());

  respondWithProject({});

  wireProbes();

  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest.spyOn(UserUtil, "getUserId").mockReturnValue(USER_ID);
});

afterEach((): void => {
  cleanup();
  jest.restoreAllMocks();
});

describe("setup checklist page - the happy render", () => {
  test("renders the checklist with its sections", async (): Promise<void> => {
    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-section-reachability"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("setup-checklist-section-paging"),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId("setup-checklist-section-awareness"),
    ).toBeInTheDocument();
  });

  test("asks the readiness endpoint for the signed-in user, with tenant headers", async (): Promise<void> => {
    renderChecklist();
    await settle();

    const url: string = String(
      (apiGetMock.mock.calls[0]![0] as { url: unknown }).url,
    );

    expect(url).toContain(`/on-call-readiness/user/${USER_ID.toString()}`);
    expect(getCommonHeadersMock).toHaveBeenCalled();
  });

  test("shows the green headline and no warning sentence when everything is done", async (): Promise<void> => {
    renderChecklist();
    await settle();

    expect(screen.getByTestId("setup-checklist-headline")).toHaveAttribute(
      "data-headline-status",
      "Ready",
    );
    expect(screen.getByText("You are all set")).toBeInTheDocument();
    expect(
      screen.queryByTestId("setup-checklist-consequence"),
    ).not.toBeInTheDocument();
  });

  /*
   * The states have to be distinguishable on screen. Asserting the attribute
   * rather than a class keeps the test about the SEMANTIC state while leaving
   * the styling free to change.
   */
  test("draws complete, outstanding and not-applicable steps as different states", async (): Promise<void> => {
    respondWithReadiness(
      readinessJson({
        status: "PartiallyReady",
        coverage: coverageJson({
          incidentSev2HasRule: false,
          includeAlerts: false,
        }),
      }),
    );

    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-step-add-method"),
    ).toHaveAttribute("data-status", "Complete");
    expect(
      screen.getByTestId("setup-checklist-step-incident-rules"),
    ).toHaveAttribute("data-status", "Incomplete");
    expect(
      screen.getByTestId("setup-checklist-step-alert-rules"),
    ).toHaveAttribute("data-status", "NotApplicable");
  });

  test("names the severity that has no rule", async (): Promise<void> => {
    respondWithReadiness(
      readinessJson({
        status: "PartiallyReady",
        coverage: coverageJson({ incidentSev2HasRule: false }),
      }),
    );

    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-detail-incident-rules"),
    ).toHaveTextContent("Sev2 has no rule.");
  });

  test("warns, in the second person, that gaps still reach you through the fallback", async (): Promise<void> => {
    respondWithReadiness(
      readinessJson({
        status: "PartiallyReady",
        coverage: coverageJson({ incidentSev2HasRule: false }),
      }),
    );

    renderChecklist();
    await settle();

    expect(screen.getByTestId("setup-checklist-consequence")).toHaveTextContent(
      "reach you through the fallback",
    );
  });

  test("says pages are dropped when the project has the fallback switched off", async (): Promise<void> => {
    respondWithProject({ disableFallback: true });

    respondWithReadiness(
      readinessJson({
        status: "PartiallyReady",
        coverage: coverageJson({ incidentSev2HasRule: false }),
      }),
    );

    renderChecklist();
    await settle();

    expect(screen.getByTestId("setup-checklist-consequence")).toHaveTextContent(
      "dropped",
    );
  });

  /*
   * The reassuring sentence and the alarming one are both plausible, and only
   * one is true. With the project read refused, the page says neither - but it
   * still names the gap.
   */
  test("says nothing about consequences when the project could not be read", async (): Promise<void> => {
    getItemMock.mockImplementation((async (): Promise<never> => {
      throw new Error("Refused");
    }) as never);

    respondWithReadiness(
      readinessJson({
        status: "PartiallyReady",
        coverage: coverageJson({ incidentSev2HasRule: false }),
      }),
    );

    renderChecklist();
    await settle();

    expect(
      screen.queryByTestId("setup-checklist-consequence"),
    ).not.toBeInTheDocument();
    expect(
      screen.getByTestId("setup-checklist-detail-incident-rules"),
    ).toHaveTextContent("Sev2 has no rule.");
  });
});

describe("setup checklist page - acting on a step", () => {
  test("an outstanding step navigates to the page that fixes it", async (): Promise<void> => {
    respondWithReadiness(
      readinessJson({
        status: "PartiallyReady",
        coverage: coverageJson({ incidentSev2HasRule: false }),
      }),
    );

    renderChecklist();
    await settle();

    fireEvent.click(screen.getByTestId("setup-checklist-step-incident-rules"));

    const expected: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.USER_SETTINGS_ON_CALL_RULES] as Route,
    );

    // The first tab, Incidents, is the page's bare address.
    expect(navigateMock).toHaveBeenCalledTimes(1);
    expect(String(navigateMock.mock.calls[0]![0])).toBe(String(expected));
  });

  test("the alert rules step opens the alerts tab, not the incidents tab", async (): Promise<void> => {
    const withUncoveredAlert: JSONArray = [
      ...coverageJson({ includeAlerts: false }),
      {
        ruleType: NotificationRuleType.ON_CALL_EXECUTED_ALERT,
        severityId: ALERT_SEVERITY,
        severityName: "Warning",
        hasRule: false,
        isOptOut: false,
      },
    ];

    respondWithReadiness(
      readinessJson({
        status: "PartiallyReady",
        coverage: withUncoveredAlert,
      }),
    );

    renderChecklist();
    await settle();

    fireEvent.click(screen.getByTestId("setup-checklist-step-alert-rules"));

    const expected: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.USER_SETTINGS_ON_CALL_RULES] as Route,
    );

    expect(String(navigateMock.mock.calls[0]![0])).toBe(
      `${String(expected)}?type=alerts`,
    );
  });

  test("a completed step is inert", async (): Promise<void> => {
    renderChecklist();
    await settle();

    const step: HTMLElement = screen.getByTestId(
      "setup-checklist-step-add-method",
    );

    expect(step).not.toHaveAttribute("role", "button");

    fireEvent.click(step);

    expect(navigateMock).not.toHaveBeenCalled();
  });

  /*
   * The blocked row's fix is on an admin screen this reader would be refused
   * from. A link that 403s is worse than a sentence naming who to ask.
   */
  test("a blocked step is not clickable and carries no link", async (): Promise<void> => {
    respondWithReadiness(
      readinessJson({
        status: "NotReachable",
        methods: [
          {
            methodId: "method-sms",
            methodType: "SMS",
            maskedIdentifier: "+44 ••• ••• 0123",
            isVerified: true,
          },
        ],
      }),
    );

    renderChecklist();
    await settle();

    const step: HTMLElement = screen.getByTestId(
      "setup-checklist-step-channels-enabled",
    );

    expect(step).toHaveAttribute("data-status", "Blocked");
    expect(step).not.toHaveAttribute("role", "button");

    fireEvent.click(step);

    expect(navigateMock).not.toHaveBeenCalled();
    /*
     * Labelled by who is needed without naming a role the row's own detail
     * could contradict; the detail says exactly who.
     */
    expect(screen.getByText("Needs someone else")).toBeInTheDocument();
    expect(screen.queryByText("Needs an admin")).not.toBeInTheDocument();
    expect(
      screen.getByTestId("setup-checklist-detail-channels-enabled"),
    ).toHaveTextContent(
      "A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings → Notifications → Notification Channels",
    );
  });

  test("an outstanding step is reachable by keyboard", async (): Promise<void> => {
    respondWithReadiness(
      readinessJson({
        status: "PartiallyReady",
        coverage: coverageJson({ incidentSev2HasRule: false }),
      }),
    );

    renderChecklist();
    await settle();

    const step: HTMLElement = screen.getByTestId(
      "setup-checklist-step-incident-rules",
    );

    expect(step).toHaveAttribute("role", "button");
    expect(step).toHaveAttribute("tabindex", "0");

    fireEvent.keyDown(step, { key: "Enter" });

    expect(navigateMock).toHaveBeenCalledTimes(1);
  });
});

describe("setup checklist page - loading and failure", () => {
  test("keeps the card's shape while loading rather than blanking", async (): Promise<void> => {
    apiGetMock.mockImplementation(((): Promise<never> => {
      return new Promise((): void => {
        // never resolves: this test is about the state before the answer.
      });
    }) as never);

    renderChecklist();

    await waitFor((): void => {
      expect(screen.getByTestId("setup-checklist-loading")).toBeInTheDocument();
    });

    expect(screen.queryByTestId("setup-checklist")).not.toBeInTheDocument();
  });

  test("surfaces the server's own message when readiness cannot be read", async (): Promise<void> => {
    apiGetMock.mockImplementation((async (): Promise<never> => {
      throw new Error("Readiness is having a bad day");
    }) as never);

    renderChecklist();

    await waitFor((): void => {
      expect(
        screen.getByText("Readiness is having a bad day"),
      ).toBeInTheDocument();
    });
  });

  /*
   * The claim this page must never make on partial evidence. A failed read has
   * to look like a failed read, not like a clean bill of health.
   */
  test("never renders an all-clear when readiness failed", async (): Promise<void> => {
    apiGetMock.mockImplementation((async (): Promise<never> => {
      throw new Error("Nope");
    }) as never);

    renderChecklist();

    await waitFor((): void => {
      expect(screen.getByText("Nope")).toBeInTheDocument();
    });

    expect(screen.queryByTestId("setup-checklist")).not.toBeInTheDocument();
    expect(screen.queryByText("You are all set")).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("setup-checklist-step-add-method"),
    ).not.toBeInTheDocument();
  });

  /*
   * Anchored on the error MESSAGE appearing, not on the checklist being absent.
   * The checklist is absent for the first few frames of every render, so a bare
   * absence assertion here passes while the card is still a skeleton and would
   * go on passing if the guard were deleted.
   */
  test("an HTTP error response is treated as a failure, not as an empty answer", async (): Promise<void> => {
    apiGetMock.mockImplementation((async (): Promise<HTTPErrorResponse> => {
      return new HTTPErrorResponse(500, {}, {});
    }) as never);

    renderChecklist();

    await waitFor((): void => {
      expect(screen.getByText("Could not load your setup")).toBeInTheDocument();
    });

    expect(screen.queryByTestId("setup-checklist")).not.toBeInTheDocument();
    expect(screen.queryByText("You are all set")).not.toBeInTheDocument();
  });

  /*
   * A 200 whose body is not a readiness payload. Without the userId guard this
   * parses into an empty UserReadiness - no methods, no coverage - which the
   * model would render as a tidy list of green rows: the all-clear, drawn from
   * a response that said nothing at all.
   */
  test("treats a 200 that carries no readiness as a failure", async (): Promise<void> => {
    apiGetMock.mockImplementation((async (): Promise<
      HTTPResponse<JSONObject>
    > => {
      return new HTTPResponse<JSONObject>(200, {} as JSONObject, {});
    }) as never);

    renderChecklist();

    await waitFor((): void => {
      expect(
        screen.getByText("Could not read your notification setup."),
      ).toBeInTheDocument();
    });

    expect(screen.queryByTestId("setup-checklist")).not.toBeInTheDocument();
    expect(screen.queryByText("You are all set")).not.toBeInTheDocument();
  });

  /*
   * Readiness is cached server-side for 60 seconds. The whole reason somebody
   * presses Recheck is that they have just fixed something, so a Recheck that
   * re-reads a cache computed before the fix reports the stale answer and reads
   * as broken. The automatic load must NOT bypass the cache - there the cache is
   * doing its job.
   */
  test("Recheck bypasses the server cache, and the first load does not", async (): Promise<void> => {
    renderChecklist();
    await settle();

    const firstUrl: string = String(
      (apiGetMock.mock.calls[0]![0] as { url: unknown }).url,
    );

    expect(firstUrl).not.toContain("refresh");

    const callsBefore: number = apiGetMock.mock.calls.length;

    fireEvent.click(screen.getByTestId("setup-checklist-recheck"));

    await waitFor((): void => {
      expect(apiGetMock.mock.calls.length).toBeGreaterThan(callsBefore);
    });

    const recheckUrl: string = String(
      (
        apiGetMock.mock.calls[apiGetMock.mock.calls.length - 1]![0] as {
          url: unknown;
        }
      ).url,
    );

    expect(recheckUrl).toContain("refresh=true");
  });

  /*
   * A Recheck must not replace the list with grey blocks and take the button
   * that was just pressed off screen.
   */
  test("Recheck keeps the list on screen instead of collapsing to skeletons", async (): Promise<void> => {
    renderChecklist();
    await settle();

    fireEvent.click(screen.getByTestId("setup-checklist-recheck"));

    expect(screen.getByTestId("setup-checklist")).toBeInTheDocument();
    expect(
      screen.queryByTestId("setup-checklist-loading"),
    ).not.toBeInTheDocument();
  });
});

describe("setup checklist page - one probe failing", () => {
  /*
   * Each probe answers exactly one optional row. Losing the whole page over a
   * row the reader may not even need is a worse outcome than omitting it - and
   * omitting it is not the same as claiming they have not done it.
   */
  test("a refused notification-settings read drops its rows and keeps the page", async (): Promise<void> => {
    probes.failingListModels = [UserNotificationSetting];

    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-section-reachability"),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("setup-checklist-step-on-call-shift-alerts"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("setup-checklist-step-deliverable-settings"),
    ).not.toBeInTheDocument();
  });

  test("a refused count drops only the row it answered", async (): Promise<void> => {
    countMock.mockImplementation((async (): Promise<number> => {
      throw new Error("Refused");
    }) as never);

    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-step-add-method"),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("setup-checklist-step-slack"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("setup-checklist-step-incoming-call-number"),
    ).not.toBeInTheDocument();
  });
});

describe("setup checklist page - optional rows appear only when they apply", () => {
  test("shows Slack once the project has connected it", async (): Promise<void> => {
    probes.slackProjectCount = 1;
    probes.slackUserCount = 0;

    renderChecklist();
    await settle();

    const step: HTMLElement = screen.getByTestId("setup-checklist-step-slack");

    expect(step).toHaveAttribute("data-status", "Incomplete");

    fireEvent.click(step);

    const expected: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.USER_SETTINGS_SLACK_INTEGRATION] as Route,
    );

    expect(String(navigateMock.mock.calls[0]![0])).toBe(String(expected));
  });

  test("hides Slack when the project never connected it", async (): Promise<void> => {
    renderChecklist();
    await settle();

    expect(
      screen.queryByTestId("setup-checklist-step-slack"),
    ).not.toBeInTheDocument();
  });

  test("shows the incoming call row only where inbound calls are routed", async (): Promise<void> => {
    probes.incomingCallPolicyCount = 2;
    probes.incomingCallNumberCount = 0;

    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-step-incoming-call-number"),
    ).toHaveAttribute("data-status", "Incomplete");
  });

  test("counts custom fields by value, not by the profile row existing", async (): Promise<void> => {
    const field: TeamMemberCustomField = new TeamMemberCustomField();
    field.name = "Desk phone";

    const other: TeamMemberCustomField = new TeamMemberCustomField();
    other.name = "Timezone";

    const profile: ProjectUserProfile = new ProjectUserProfile();
    // an empty string is not an answer.
    profile.customFields = { "Desk phone": "  ", Timezone: "Europe/London" };

    probes.customFields = [field, other];
    probes.userProfiles = [profile];

    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-detail-custom-fields"),
    ).toHaveTextContent("1 field is still empty.");
  });
});

describe("setup checklist page - deliverable notification settings", () => {
  /*
   * The pairing between a Notification Settings column and the readiness method
   * type that makes it deliverable, driven end to end.
   *
   * Every channel is switched ON and only three have a verified method, so a
   * single mis-paired row shows up as the wrong name in the sentence. The model
   * suite cannot catch this: it is handed the finished list of channel names,
   * so the mapping itself is only exercised here. Webhook is deliberately among
   * the verified ones - if Telegram were paired to "Webhook" by mistake it would
   * silently become deliverable, and no fixture without a verified webhook would
   * notice.
   *
   * Push is switched on too, and not named: email carries that update
   * (CHANNELS_NAMED_ONLY_WHEN_ALONE).
   */
  test("names exactly the switched-on channels with no verified method behind them", async (): Promise<void> => {
    respondWithProject({ enableAllChannels: true });

    respondWithReadiness(
      readinessJson({
        methods: [
          {
            methodId: "m-email",
            methodType: "Email",
            maskedIdentifier: "a•••@•••.com",
            isVerified: true,
          },
          {
            methodId: "m-webhook",
            methodType: "Webhook",
            maskedIdentifier: "•••",
            isVerified: true,
          },
          {
            methodId: "m-whatsapp",
            methodType: "WhatsApp",
            maskedIdentifier: "+44 ••• ••• 0123",
            isVerified: true,
          },
        ],
      }),
    );

    probes.notificationSettings = [
      makeSetting({
        eventType:
          NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
        alertByEmail: true,
        alertBySMS: true,
        alertByCall: true,
        alertByPush: true,
        alertByWhatsApp: true,
        alertByTelegram: true,
        alertByWebhook: true,
      }),
    ];

    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-detail-deliverable-settings"),
    ).toHaveTextContent(
      "You switched on SMS, Call and Telegram, but have no verified method there, so those updates are not sent.",
    );
  });

  /*
   * What every new member starts with (UserNotificationSettingService's
   * defaults): email on for the updates about what they own, and push on as
   * well for the five a phone is for. With their sign-in email verified and
   * no push device, nothing is missing: those five reach them by email. The
   * checklist used to say "You switched on Push, but have no verified method
   * there" about switches they never touched, and could never be finished.
   */
  test("a new member's own defaults leave nothing to fix", async (): Promise<void> => {
    respondWithProject({});

    respondWithReadiness(
      readinessJson({
        methods: [
          {
            methodId: "m-email",
            methodType: "Email",
            maskedIdentifier: "n•••@•••.com",
            isVerified: true,
          },
        ],
      }),
    );

    probes.notificationSettings = [
      makeSetting({
        eventType:
          NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
        alertByEmail: true,
      }),
      ...[
        NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS,
        NotificationSettingEventType.SEND_WHEN_USER_ON_CALL_SHIFT_IS_REASSIGNED,
        NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION,
        NotificationSettingEventType.SEND_SECURITY_CASE_ASSIGNED_NOTIFICATION,
        NotificationSettingEventType.SEND_SECURITY_PLAYBOOK_APPROVAL_NOTIFICATION,
      ].map(
        (eventType: NotificationSettingEventType): UserNotificationSetting => {
          return makeSetting({
            eventType: eventType,
            alertByEmail: true,
            alertByPush: true,
          });
        },
      ),
    ];

    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-step-deliverable-settings"),
    ).toHaveAttribute("data-status", "Complete");
    expect(
      screen.queryByTestId("setup-checklist-detail-deliverable-settings"),
    ).toBeNull();
    expect(screen.queryByText(/You switched on Push/)).toBeNull();
  });

  test("push beside email is not held against the reader, while SMS beside it still is", async (): Promise<void> => {
    respondWithProject({ enableAllChannels: true });

    respondWithReadiness(
      readinessJson({
        methods: [
          {
            methodId: "m-email",
            methodType: "Email",
            maskedIdentifier: "n•••@•••.com",
            isVerified: true,
          },
        ],
      }),
    );

    probes.notificationSettings = [
      makeSetting({
        eventType:
          NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS,
        alertByEmail: true,
        alertByPush: true,
        alertBySMS: true,
      }),
    ];

    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-detail-deliverable-settings"),
    ).toHaveTextContent(
      "You switched on SMS, but have no verified method there, so those updates are not sent.",
    );
  });

  /*
   * An update switched on for push and nothing that works beside it reaches
   * nobody without a phone or a browser registered for push, so it is named,
   * as the step names every other channel.
   */
  test("names push for an update nothing else of the reader's carries", async (): Promise<void> => {
    respondWithProject({ enableAllChannels: true });

    respondWithReadiness(
      readinessJson({
        methods: [
          {
            methodId: "m-email",
            methodType: "Email",
            maskedIdentifier: "n•••@•••.com",
            isVerified: true,
          },
        ],
      }),
    );

    probes.notificationSettings = [
      makeSetting({
        eventType:
          NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS,
        alertByEmail: true,
        alertByPush: true,
      }),
      makeSetting({
        eventType:
          NotificationSettingEventType.SEND_WHEN_USER_ON_CALL_SHIFT_IS_REASSIGNED,
        alertByPush: true,
        alertBySMS: true,
      }),
    ];

    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-step-deliverable-settings"),
    ).toHaveAttribute("data-status", "Incomplete");
    expect(
      screen.getByTestId("setup-checklist-detail-deliverable-settings"),
    ).toHaveTextContent(
      "You switched on SMS and Push, but have no verified method there, so those updates are not sent.",
    );
  });

  /*
   * A verified method on a channel the PROJECT has switched off delivers
   * nothing. Readiness still reports it `isVerified: true` - the verification
   * really did happen - so scoring deliverability on verified alone would print
   * a clean bill of health to the one person whose SMS updates are going
   * nowhere.
   */
  test("does not count a verified method on a channel the project switched off", async (): Promise<void> => {
    respondWithProject({ enableAllChannels: false });

    respondWithReadiness(
      readinessJson({
        methods: [
          {
            methodId: "m-email",
            methodType: "Email",
            maskedIdentifier: "a•••@•••.com",
            isVerified: true,
          },
          {
            methodId: "m-sms",
            methodType: "SMS",
            maskedIdentifier: "+44 ••• ••• 0123",
            isVerified: true,
          },
        ],
      }),
    );

    probes.notificationSettings = [
      makeSetting({
        eventType:
          NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
        alertByEmail: true,
        alertBySMS: true,
      }),
    ];

    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-detail-deliverable-settings"),
    ).toHaveTextContent("You switched on SMS");
  });

  test("counts the same method once the project switches its channel on", async (): Promise<void> => {
    respondWithProject({ enableSms: true });

    respondWithReadiness(
      readinessJson({
        methods: [
          {
            methodId: "m-sms",
            methodType: "SMS",
            maskedIdentifier: "+44 ••• ••• 0123",
            isVerified: true,
          },
        ],
      }),
    );

    probes.notificationSettings = [
      makeSetting({
        eventType:
          NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
        alertBySMS: true,
      }),
    ];

    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-step-deliverable-settings"),
    ).toHaveAttribute("data-status", "Complete");
  });

  /*
   * The checklist reads the four switches through the definition the method
   * lists use, in its one project read, and hands what it read to their
   * shared store: the Notification Methods page it links to opens on the
   * same answer, so the two never disagree about which channel is off.
   */
  test("reads the switches through the lists' shared definition, and shares what it read", async (): Promise<void> => {
    ProjectNotificationChannelsStore.reset();
    respondWithProject({ enableSms: true });

    renderChecklist();
    await settle();

    const projectReads: Array<any> = getItemMock.mock.calls
      .map((call: Array<any>): any => {
        return call[0];
      })
      .filter((data: any): boolean => {
        return data.modelType === Project;
      });

    expect(projectReads).toHaveLength(1);
    expect(projectReads[0].select).toEqual({
      disableOnCallNotificationFallback: true,
      enableSmsNotifications: true,
      enableCallNotifications: true,
      enableWhatsAppNotifications: true,
      enableTelegramNotifications: true,
    });

    expect(
      ProjectNotificationChannelsStore.getChannels(PROJECT_ID).enabled,
    ).toEqual({
      [ProjectNotificationChannel.SMS]: true,
      [ProjectNotificationChannel.Call]: false,
      [ProjectNotificationChannel.WhatsApp]: false,
      [ProjectNotificationChannel.Telegram]: false,
    });
  });

  /*
   * An unverified address is the case this row exists for: the switch is green
   * and nothing arrives.
   */
  test("does not count an unverified method as deliverable", async (): Promise<void> => {
    respondWithProject({ enableAllChannels: true });

    respondWithReadiness(
      readinessJson({
        methods: [
          {
            methodId: "m-email",
            methodType: "Email",
            maskedIdentifier: "a•••@•••.com",
            isVerified: false,
          },
        ],
      }),
    );

    probes.notificationSettings = [
      makeSetting({
        eventType:
          NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
        alertByEmail: true,
      }),
    ];

    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-detail-deliverable-settings"),
    ).toHaveTextContent("You switched on Email");
  });
});

describe("setup checklist page - workspace rows", () => {
  /*
   * Slack and Microsoft Teams are two rows answered by the same two queries
   * discriminated only by workspaceType. Swapping that argument would light up
   * the wrong row, and only a fixture where the two ANSWERS differ can tell.
   */
  test("keeps Slack and Microsoft Teams apart", async (): Promise<void> => {
    probes.slackProjectCount = 1;
    probes.slackUserCount = 1;
    probes.teamsProjectCount = 1;
    probes.teamsUserCount = 0;

    renderChecklist();
    await settle();

    expect(screen.getByTestId("setup-checklist-step-slack")).toHaveAttribute(
      "data-status",
      "Complete",
    );
    expect(
      screen.getByTestId("setup-checklist-step-microsoft-teams"),
    ).toHaveAttribute("data-status", "Incomplete");
  });

  test("Microsoft Teams links to the Teams page, not the Slack one", async (): Promise<void> => {
    probes.teamsProjectCount = 1;
    probes.teamsUserCount = 0;

    renderChecklist();
    await settle();

    fireEvent.click(screen.getByTestId("setup-checklist-step-microsoft-teams"));

    const expected: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.USER_SETTINGS_MICROSOFT_TEAMS_INTEGRATION] as Route,
    );

    expect(String(navigateMock.mock.calls[0]![0])).toBe(String(expected));
  });
});

describe("setup checklist page - blocked steps are reconciled with the bar", () => {
  /*
   * Without this note somebody whose only verified method is on a switched-off
   * channel reads "N of N essential steps done" directly under "Nothing can
   * reach you yet", with nothing on screen explaining which to believe.
   */
  test("explains the steps the progress bar is not counting", async (): Promise<void> => {
    respondWithReadiness(
      readinessJson({
        status: "NotReachable",
        methods: [
          {
            methodId: "m-sms",
            methodType: "SMS",
            maskedIdentifier: "+44 ••• ••• 0123",
            isVerified: true,
          },
        ],
      }),
    );

    renderChecklist();
    await settle();

    expect(screen.getByTestId("setup-checklist-blocked-note").textContent).toBe(
      "1 more step needs a Project Owner, a Billing Admin or someone with Manage Billing, so it is not counted here.",
    );
  });

  test("says nothing about blocked steps when there are none", async (): Promise<void> => {
    renderChecklist();
    await settle();

    expect(
      screen.queryByTestId("setup-checklist-blocked-note"),
    ).not.toBeInTheDocument();
  });
});

describe("setup checklist page - who can turn a channel on", () => {
  /*
   * Only a project owner, a Billing Admin or someone with Manage Billing
   * may switch a project's SMS, call, WhatsApp or Telegram channel on - the step used to
   * say "Ask a Project Admin", who may not. So someone who may is sent
   * straight to the switches, and everyone else is told exactly who can.
   */
  const ONLY_SMS_VERIFIED: JSONObject = readinessJson({
    status: "NotReachable",
    methods: [
      {
        methodId: "method-sms",
        methodType: "SMS",
        maskedIdentifier: "+44 ••• ••• 0123",
        isVerified: true,
      },
    ],
  });

  type SignInFunction = (
    permissions: Array<Permission>,
    isMasterAdmin?: boolean,
  ) => void;

  const signInWith: SignInFunction = (
    permissions: Array<Permission>,
    isMasterAdmin: boolean = false,
  ): void => {
    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([
        Permission.Public,
        Permission.User,
        Permission.CurrentUser,
        ...permissions,
      ]);
    jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(isMasterAdmin);
  };

  test.each([
    ["a Project Owner", [Permission.ProjectOwner], false],
    ["someone with Manage Billing", [Permission.ManageProjectBilling], false],
    ["a Billing Admin", [Permission.BillingAdmin], false],
    ["a master admin", [], true],
  ] as Array<[string, Array<Permission>, boolean]>)(
    "%s gets the step as their own, opening Project Settings → Notifications → Notification Channels",
    async (
      _who: string,
      permissions: Array<Permission>,
      isMasterAdmin: boolean,
    ): Promise<void> => {
      signInWith(permissions, isMasterAdmin);
      respondWithReadiness(ONLY_SMS_VERIFIED);

      renderChecklist();
      await settle();

      const step: HTMLElement = screen.getByTestId(
        "setup-checklist-step-channels-enabled",
      );

      expect(step).toHaveAttribute("data-status", "Incomplete");
      expect(step).toHaveAttribute("role", "button");
      expect(step).toHaveTextContent(
        "Go to Project Settings → Notifications → Notification Channels →",
      );
      expect(
        screen.getByTestId("setup-checklist-detail-channels-enabled")
          .textContent,
      ).toBe(
        "Every method you have verified is on a channel this project has switched off. Turn it on in Project Settings → Notifications → Notification Channels, or add an email or push device instead.",
      );

      // Nothing is somebody else's to do, so nothing is said about it.
      expect(
        screen.queryByTestId("setup-checklist-blocked-note"),
      ).not.toBeInTheDocument();
      expect(screen.queryByText("Needs someone else")).not.toBeInTheDocument();

      fireEvent.click(step);

      expect(String(navigateMock.mock.calls[0]![0])).toBe(
        String(
          RouteUtil.populateRouteParams(
            RouteMap[PageMap.SETTINGS_NOTIFICATION_SETTINGS] as Route,
          ),
        ),
      );
    },
  );

  test.each([
    ["a Project Admin", [Permission.ProjectAdmin]],
    ["someone who may edit the project", [Permission.EditProject]],
    ["a project member", [Permission.ProjectMember]],
  ] as Array<[string, Array<Permission>]>)(
    "%s is told exactly who can turn it on, with no link",
    async (_who: string, permissions: Array<Permission>): Promise<void> => {
      signInWith(permissions);
      respondWithReadiness(ONLY_SMS_VERIFIED);

      renderChecklist();
      await settle();

      const step: HTMLElement = screen.getByTestId(
        "setup-checklist-step-channels-enabled",
      );

      expect(step).toHaveAttribute("data-status", "Blocked");
      expect(step).not.toHaveAttribute("role", "button");

      const detail: string =
        screen.getByTestId("setup-checklist-detail-channels-enabled")
          .textContent || "";

      expect(detail).toBe(
        "Every method you have verified is on a channel this project has switched off. A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings → Notifications → Notification Channels, or you can add an email or push device instead.",
      );
      expect(detail.toLowerCase()).not.toContain("Project Admin");
      expect(within(step).getByText("Needs someone else")).toBeInTheDocument();
      expect(
        screen.getByTestId("setup-checklist-blocked-note").textContent,
      ).toBe(
        "1 more step needs a Project Owner, a Billing Admin or someone with Manage Billing, so it is not counted here.",
      );

      fireEvent.click(step);

      expect(navigateMock).not.toHaveBeenCalled();
    },
  );

  /*
   * The permission snapshot rides on response headers, so it can still be
   * empty when the page mounts - just after signing in, or after switching
   * project. The checklist reads it once every one of its own requests has
   * answered, and those answers are what bring it: an owner whose
   * permissions arrive with them is still sent to the switches, not told to
   * ask somebody else.
   */
  test("goes by the permissions its own answers bring: an owner whose arrive with them is sent to the switches", async (): Promise<void> => {
    let hasArrived: boolean = false;

    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockImplementation((): Array<Permission> => {
        return hasArrived
          ? [
              Permission.Public,
              Permission.User,
              Permission.CurrentUser,
              Permission.ProjectOwner,
            ]
          : [];
      });
    jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(false);

    let permissionsWhenAsked: Array<Permission> | null = null;

    // The readiness answer is what carries the snapshot here.
    apiGetMock.mockImplementation(((): Promise<HTTPResponse<JSONObject>> => {
      if (permissionsWhenAsked === null) {
        permissionsWhenAsked = [...PermissionUtil.getAllPermissions()];
      }

      hasArrived = true;

      return Promise.resolve(
        new HTTPResponse<JSONObject>(200, ONLY_SMS_VERIFIED, {}),
      );
    }) as never);

    renderChecklist();
    await settle();

    // When the checklist asked, nothing was known yet.
    expect(permissionsWhenAsked).toEqual([]);

    const step: HTMLElement = screen.getByTestId(
      "setup-checklist-step-channels-enabled",
    );

    expect(step).toHaveAttribute("data-status", "Incomplete");
    expect(step).toHaveTextContent(
      "Go to Project Settings → Notifications → Notification Channels →",
    );
    expect(screen.queryByText("Needs someone else")).not.toBeInTheDocument();
  });

  test("a usable channel is done, whoever reads it", async (): Promise<void> => {
    signInWith([Permission.ProjectAdmin]);
    respondWithProject({ enableSms: true });

    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-step-channels-enabled"),
    ).toHaveAttribute("data-status", "Complete");
    expect(
      screen.queryByTestId("setup-checklist-detail-channels-enabled"),
    ).not.toBeInTheDocument();
  });
});

describe("setup checklist page - in the reader's language", () => {
  /*
   * The step rows are drawn through the translator; so are the headline
   * above them and the section headings between them, so a German reader
   * does not get German rows under English headings. From the real
   * locale files.
   */
  const DE: Record<string, string> = germanLocale as unknown as Record<
    string,
    string
  >;

  afterEach((): void => {
    mockTranslations = {};
  });

  test("the headline, section titles and descriptions, and step rows read German", async (): Promise<void> => {
    mockTranslations = DE;

    respondWithReadiness(
      readinessJson({
        status: "NotReachable",
        methods: [],
      }),
    );

    renderChecklist();
    await settle();

    const headline: HTMLElement = screen.getByTestId(
      "setup-checklist-headline",
    );

    expect(DE["Nothing can reach you yet"]).toBeTruthy();
    expect(headline).toHaveTextContent(DE["Nothing can reach you yet"]!);
    expect(headline).not.toHaveTextContent("Nothing can reach you yet");

    const section: HTMLElement = screen.getByTestId(
      "setup-checklist-section-reachability",
    );
    const sectionTitle: string = "So we can reach you";
    const sectionDescription: string =
      "Where OneUptime sends things. Everything else on this page depends on getting this right first.";

    expect(DE[sectionTitle]).toBeTruthy();
    expect(DE[sectionDescription]).toBeTruthy();
    expect(section).toHaveTextContent(DE[sectionTitle]!);
    expect(section).toHaveTextContent(DE[sectionDescription]!);
    expect(section).not.toHaveTextContent(sectionTitle);

    // The rows under it, as before.
    const rowTitle: string = "Add a way for us to reach you";

    expect(DE[rowTitle]).toBeTruthy();
    expect(section).toHaveTextContent(DE[rowTitle]!);
  });

  test("every headline the checklist can show has a German translation", () => {
    for (const headline of [
      "Nothing can reach you yet",
      "A few things still need setting up",
      "You are set up, and not on call right now",
      "You are all set",
    ]) {
      expect([headline, Boolean(DE[headline])]).toEqual([headline, true]);
      expect(DE[headline]).not.toBe(headline);
    }
  });
});

describe("setup checklist page - what it never does", () => {
  /*
   * The second barrier. The server masks; this asserts the browser never
   * un-masks, so a future change that starts rendering a raw field the API
   * happens to include fails here even with the server-side masking tests
   * green.
   */
  test("renders no raw email address and no raw phone number", async (): Promise<void> => {
    respondWithReadiness(
      readinessJson({
        status: "PartiallyReady",
        coverage: coverageJson({ incidentSev2HasRule: false }),
      }),
    );

    renderChecklist();
    await settle();

    const markup: string = document.body.innerHTML;

    expect(markup).not.toContain(RAW_EMAIL);
    expect(markup).not.toContain(RAW_PHONE);

    const text: string = document.body.textContent || "";

    expect(text).not.toMatch(EMAIL_PATTERN);
    expect(text).not.toMatch(PHONE_PATTERN);
  });

  /*
   * Asserted on the REQUEST rather than the response: the readiness payload is
   * the sanctioned masked source for method information, and a checklist that
   * started reading UserEmail or UserSMS rows to enrich a tile would be reading
   * raw identifiers it has no need for.
   */
  test("never asks for a notification-method model", async (): Promise<void> => {
    renderChecklist();
    await settle();

    const requestedModels: Array<unknown> = [
      ...getListMock.mock.calls,
      ...countMock.mock.calls,
    ].map((call: Array<unknown>): unknown => {
      return (call[0] as { modelType: unknown }).modelType;
    });

    expect(requestedModels).not.toContain(UserEmail);
    expect(requestedModels).not.toContain(UserSMS);
    expect(requestedModels).not.toContain(UserCall);
  });

  test("does not ask to verify methods when there are none to verify", async (): Promise<void> => {
    respondWithReadiness(
      readinessJson({
        status: "NotReachable",
        methods: [],
      }),
    );

    renderChecklist();
    await settle();

    expect(
      screen.getByTestId("setup-checklist-step-add-method"),
    ).toHaveAttribute("data-status", "Incomplete");
    expect(
      screen.queryByTestId("setup-checklist-step-verify-methods"),
    ).not.toBeInTheDocument();
  });

  test("tells somebody with nothing configured that nothing can reach them", async (): Promise<void> => {
    respondWithReadiness(
      readinessJson({
        status: "NotReachable",
        methods: [],
      }),
    );

    renderChecklist();
    await settle();

    expect(screen.getByTestId("setup-checklist-headline")).toHaveAttribute(
      "data-headline-status",
      "NotReachable",
    );
    expect(screen.getByText("Nothing can reach you yet")).toBeInTheDocument();
  });
});

describe("setup checklist page - what is left to do, in the reader's language", () => {
  /*
   * #11523: the tile drew each step's detail by looking it up, and the
   * details that name a count, a severity or a channel were English
   * sentences glued from their values, which no locale has a key for - nor
   * had the fixed ones. So every language read them in English. Each is a
   * sentence of the locales now, drawn whole in the reader's language, its
   * values in their words too: a column of Notification Settings as that
   * page draws it, a severity OneUptime named in their language.
   */
  const ISOLATES: RegExp = /[⁦-⁩]/g;

  // What no detail may say in another language: the English's own words.
  const ENGLISH_PHRASES: ReadonlyArray<string> = [
    "still waiting to be verified",
    "has no rule",
    "have no rule",
    "This project has no",
    "You switched on",
    "No channel is switched on",
    "You have no",
    "is not linked yet",
  ];

  // Forms of a language's other plural categories, looked up and not kept.
  const OTHER_PLURAL_FORM: RegExp = /_(?:zero|two|few|many)$/;

  type ShowEveryDetailFunction = (unverified: number) => void;

  /*
   * Unverified methods, a severity of the project's own with no rule (Sev2),
   * OneUptime's two default alert severities with none (High, Low), no
   * episode severities at all, SMS and Call switched on with nothing behind
   * them, no channel for the roster's notification, inbound calls with no
   * number of the reader's, and Slack with their account not linked.
   */
  const showEveryDetail: ShowEveryDetailFunction = (
    unverified: number,
  ): void => {
    const methods: JSONArray = [
      {
        methodId: "m-email",
        methodType: "Email",
        maskedIdentifier: "a•••@•••.com",
        isVerified: true,
      },
    ];

    for (let index: number = 0; index < unverified; index++) {
      methods.push({
        methodId: `m-sms-${index}`,
        methodType: "SMS",
        maskedIdentifier: "+44 ••• ••• 0123",
        isVerified: false,
      });
    }

    respondWithProject({ enableAllChannels: true });
    respondWithReadiness(
      readinessJson({
        status: "PartiallyReady",
        methods: methods,
        coverage: [
          {
            ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
            severityId: SEVERITY_ONE,
            severityName: "Sev1",
            hasRule: true,
            isOptOut: false,
          },
          {
            ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
            severityId: SEVERITY_TWO,
            severityName: "Sev2",
            hasRule: false,
            isOptOut: false,
          },
          {
            ruleType: NotificationRuleType.ON_CALL_EXECUTED_ALERT,
            severityId: ALERT_SEVERITY,
            severityName: "High",
            hasRule: false,
            isOptOut: false,
          },
          {
            ruleType: NotificationRuleType.ON_CALL_EXECUTED_ALERT,
            severityId: SEVERITY_ONE,
            severityName: "Low",
            hasRule: false,
            isOptOut: false,
          },
        ],
        reachedVia: ["Schedule"],
      }),
    );

    probes.notificationSettings = [
      makeSetting({
        eventType:
          NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
        alertBySMS: true,
        alertByCall: true,
      }),
    ];
    probes.incomingCallPolicyCount = 1;
    probes.incomingCallNumberCount = 0;
    probes.slackProjectCount = 1;
    probes.slackUserCount = 0;
  };

  type InLanguageFunction = (language: string) => Record<string, string>;

  const inLanguage: InLanguageFunction = (
    language: string,
  ): Record<string, string> => {
    const words: Record<string, string> = readDashboardLocale(language);

    mockTranslations = language === "en" ? {} : words;
    mockLanguage = language;

    return words;
  };

  type DetailTextFunction = (key: string) => string;

  const detailText: DetailTextFunction = (key: string): string => {
    return (
      screen.getByTestId(`setup-checklist-detail-${key}`).textContent || ""
    ).replace(ISOLATES, "");
  };

  afterEach((): void => {
    mockTranslations = {};
    mockLanguage = "en";
    mockLookups.length = 0;
  });

  test.each(["de", "zh-CN", "ru", "ar"])(
    "in %s: every detail the page draws reads the language, with no English left in it",
    async (language: string): Promise<void> => {
      const words: Record<string, string> = inLanguage(language);

      showEveryDetail(2);
      renderChecklist();
      await settle();

      const details: Array<HTMLElement> = screen.getAllByTestId(
        /^setup-checklist-detail-/,
      );

      // Methods, the rule types, the roster, the switches, inbound calls, Slack.
      expect(details.length).toBeGreaterThanOrEqual(9);

      for (const detail of details) {
        const text: string = (detail.textContent || "").replace(ISOLATES, "");

        for (const phrase of ENGLISH_PHRASES) {
          expect({
            language,
            text,
            phrase,
            says: text.includes(phrase),
          }).toEqual({ language, text, phrase, says: false });
        }
      }

      // The two columns as Notification Settings draws them, never "Call".
      expect(detailText("deliverable-settings")).toContain(
        words["Call (phone call)"]!,
      );
      // OneUptime's own severities in the language; the project's as written.
      expect(detailText("alert-rules")).toContain(words["High"]!);
      expect(detailText("alert-rules")).toContain(words["Low"]!);
      expect(detailText("incident-rules")).toContain("Sev2");
      expect(detailText("alert-episode-rules")).toBe(
        words["This project has no alert episode severities yet."],
      );
    },
  );

  test("in German: each sentence whole, in its form for the count", async (): Promise<void> => {
    inLanguage("de");
    showEveryDetail(2);
    renderChecklist();
    await settle();

    expect(detailText("verify-methods")).toBe(
      "2 Methoden warten noch auf die Verifizierung.",
    );
    expect(detailText("incident-rules")).toBe("Sev2 hat keine Regel.");
    expect(detailText("alert-rules")).toBe(
      "Hoch und Niedrig haben keine Regel.",
    );
    expect(detailText("deliverable-settings")).toBe(
      "Sie haben SMS und Anruf eingeschaltet, haben dort aber keine verifizierte Methode, daher werden diese Benachrichtigungen nicht gesendet.",
    );

    cleanup();
    showEveryDetail(1);
    renderChecklist();
    await settle();

    expect(detailText("verify-methods")).toBe(
      "1 Methode wartet noch auf die Verifizierung.",
    );
  });

  test.each([
    [1, "1 метод ещё ожидает подтверждения."],
    [2, "Методов, ожидающих подтверждения: 2."],
    [5, "Методов, ожидающих подтверждения: 5."],
    [21, "21 метод ещё ожидает подтверждения."],
  ])(
    "in Russian, %i unverified: %s",
    async (count: number, expected: string): Promise<void> => {
      inLanguage("ru");
      showEveryDetail(count);
      renderChecklist();
      await settle();

      expect(detailText("verify-methods")).toBe(expected);
    },
  );

  test("in English: word for word as before", async (): Promise<void> => {
    showEveryDetail(2);
    renderChecklist();
    await settle();

    expect(detailText("verify-methods")).toBe(
      "2 methods are still waiting to be verified.",
    );
    expect(detailText("alert-rules")).toBe("High and Low have no rule.");
    expect(detailText("deliverable-settings")).toBe(
      "You switched on SMS and Call, but have no verified method there, so those updates are not sent.",
    );
  });

  /*
   * The guard: a sentence glued in code before it is looked up is no key,
   * and reads English in every language. Every text this page hands its
   * translator is a key of the English locale (or a plural category's form
   * a language has none of).
   */
  test.each(["en", "de"])(
    "in %s: every text the page looks up is a key of the English locale",
    async (language: string): Promise<void> => {
      const english: Record<string, string> = readDashboardLocale("en");

      inLanguage(language);
      mockLookups.length = 0;
      showEveryDetail(2);
      renderChecklist();
      await settle();

      const looked: Array<string> = Array.from(new Set(mockLookups));
      const noKeys: Array<string> = looked.filter((text: string): boolean => {
        return (
          !Object.prototype.hasOwnProperty.call(english, text) &&
          !OTHER_PLURAL_FORM.test(text) &&
          !text.endsWith("_sameAsEnglish")
        );
      });

      expect(looked.length).toBeGreaterThan(20);
      expect(noKeys).toEqual([]);
    },
  );
});
