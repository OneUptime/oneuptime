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
import {
  MemoryRouter,
  Route as RouterRoute,
  Routes as RouterRoutes,
} from "react-router-dom";
import React, { FunctionComponent, ReactElement } from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * Users > View > On-Call Rules, and the page it shares with a member's own User
 * Settings: one On-Call Rules page with a tab per kind (incidents, incident
 * episodes, alerts, alert episodes), each tab the same rules table.
 *
 * Phase 3 is the first time one person's paging configuration is editable by
 * another person, so the failures worth writing down here are not "the page
 * crashed" - they are the quiet ones:
 *
 *   - THE WRONG SEVERITY AXIS. A rule is tied to its band by
 *     `incidentSeverityId` or `alertSeverityId`, and the severity MODEL does not
 *     follow from the rule type the way the names suggest: an alert episode is
 *     banded by AlertSeverity, an incident episode by IncidentSeverity. Get
 *     either axis wrong and nothing throws. The table simply lists rules for
 *     EVERY severity, so a Sev 4 pages exactly like a Sev 1, and rules created
 *     from it are stamped with a column nobody filters on. The two severity
 *     models in this file therefore return DISJOINT id sets, which is the only
 *     fixture shape in which "right column, wrong model" is visible at all.
 *
 *   - A SELF-SERVE REGRESSION. Four ~370-line copies became one component with
 *     props, and the four pages became four tabs of one. Everything a
 *     copy-paste page got wrong loudly, a props object gets wrong silently, and
 *     these tabs are the ones every existing user already relies on, so their
 *     query, their created row and their stored preferences key are pinned
 *     against the pre-extraction source, and their card copy against the page's
 *     own.
 *
 *   - AN ADMIN TYPING IN SOMEBODY ELSE'S PHONE NUMBER. Rules are fully editable
 *     on this page; notification METHODS are read-only and masked, deliberately.
 *     Letting an admin add a device or address to another account would point
 *     that person's pages at hardware the admin controls, and would not even
 *     solve the case it appears to solve - a responder with no methods needs a
 *     device THEY hold and can verify. The admin's lever is a reminder, not a
 *     keyboard, and the assertions below are structural (no form controls, no
 *     table over a method model) rather than copy-deep, because the next person
 *     to be tempted will add a button, not a sentence.
 *
 *   - AN ADMIN READING SOMEBODY ELSE'S PHONE NUMBER, which is the same defect
 *     one step earlier and is what this page originally did. The nine method
 *     models are scoped to the person who owns the device - the columns behind
 *     them are the raw number, the webhook bearer url, the push device token,
 *     the telegram chat id and the verification code - and that scope was
 *     briefly widened so this page could build its rule form's method dropdown.
 *     It is back, and this page now reads NO method model at all: everything it
 *     knows about methods, the card and the dropdown alike, comes from the
 *     readiness payload, masked server-side. The assertion is about the request,
 *     not the render, because a component that asks is already wrong even if it
 *     is refused.
 *
 *   - A LEAKED IDENTIFIER. Every method fixture carries its raw value alongside
 *     the masked one under three plausible field names, so a component that
 *     starts reading `identifier`, or a parse that starts copying unknown keys
 *     through, fails here. This is a second barrier on purpose: the server-side
 *     masking tests prove the service masks, these prove the browser never
 *     un-masks.
 *
 * The page is never the gate. POST and PATCH on /api/user-notification-rule stay
 * reachable with any member session, so nothing here is a security boundary -
 * it is the surface declining to draw controls the server would refuse, and the
 * assertions are written in those terms.
 */

const PROJECT_ID_STRING: string = "10000000-0000-4000-8000-000000000001";
const SIGNED_IN_USER_ID_STRING: string = "20000000-0000-4000-8000-000000000002";
const TARGET_USER_ID_STRING: string = "30000000-0000-4000-8000-000000000003";

/*
 * Two disjoint sets. Incident severities and alert severities are two different
 * tables, and a fixture that reused an id between them could not tell a table
 * that enumerated the wrong model from one that enumerated the right one.
 */
const INCIDENT_SEVERITY_ONE_ID: string = "41111111-1111-4111-8111-111111111111";
const INCIDENT_SEVERITY_TWO_ID: string = "42222222-2222-4222-8222-222222222222";
const ALERT_SEVERITY_ONE_ID: string = "51111111-1111-4111-8111-111111111111";
const ALERT_SEVERITY_TWO_ID: string = "52222222-2222-4222-8222-222222222222";

const INCIDENT_SEVERITY_ONE_NAME: string = "Sev One";
const INCIDENT_SEVERITY_TWO_NAME: string = "Sev Two";
const ALERT_SEVERITY_ONE_NAME: string = "Alert One";
const ALERT_SEVERITY_TWO_NAME: string = "Alert Two";

const TARGET_USER_NAME: string = "Jane Ops";
const TARGET_USER_FIRST_NAME: string = "Jane";
const TARGET_LOGIN_EMAIL: string = "jane.ops@example.com";

/*
 * The values that must never survive the trip to the DOM. They are planted
 * INSIDE the readiness payload, on the same objects that carry the masked ones,
 * so none of this is a tautology.
 */
const RAW_EMAIL: string = "jane.ops.personal@example.com";
const RAW_PHONE: string = "+15551234821";
const RAW_TELEGRAM: string = "@janeops_oncall";
const RAW_WEBHOOK_URL: string = "https://hooks.example.com/T0P-53CR3T-T0K3N";

/*
 * The id of each method ROW - UserEmail._id, UserSMS._id - which is exactly what
 * UserNotificationRule.userEmailId / userSmsId reference. It is the one field on
 * the readiness payload that is not for display: it is what lets this page point
 * a rule AT a method without reading that method's row.
 *
 * A foreign key is not a secret. It is stored in plain sight on every rule its
 * owner already has, and it addresses nothing on its own - nobody is paged by a
 * uuid. Carrying it beside the mask is the whole of how the dropdown works.
 */
const EMAIL_METHOD_ID: string = "60000000-0000-4000-8000-000000000001";
const SMS_METHOD_ID: string = "60000000-0000-4000-8000-000000000002";
const TELEGRAM_METHOD_ID: string = "60000000-0000-4000-8000-000000000003";

// Exactly the shapes OnCallReadinessService.maskIdentifier emits.
const MASKED_EMAIL: string = "j•••@example.com";
const MASKED_PHONE: string = "+1 ••• ••• 4821";
const MASKED_TELEGRAM: string = "@ja•••";

const ALL_RAW_IDENTIFIERS: Array<string> = [
  RAW_EMAIL,
  RAW_PHONE,
  RAW_TELEGRAM,
  RAW_WEBHOOK_URL,
];

/*
 * Anything shaped like a whole address or a whole phone number. The masked forms
 * deliberately match neither: a bullet is not a local-part character, and four
 * trailing digits are too few to be a number. Un-mask any one identifier and
 * both patterns start hitting.
 */
const UNMASKED_EMAIL_PATTERN: RegExp =
  /[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/;
const UNMASKED_PHONE_PATTERN: RegExp = /\+?\d[\d\s().-]{6,}\d/;

type ReadErrorMessageFunction = (error: unknown) => string;

const readErrorMessage: ReadErrorMessageFunction = (error: unknown): string => {
  const message: unknown = (error as { message?: unknown } | null)?.message;

  return typeof message === "string" && message ? message : "Could not load";
};

const getListMock: MockFunction = getJestMockFunction();
const getItemMock: MockFunction = getJestMockFunction();
const getCommonHeadersMock: MockFunction = getJestMockFunction();
const apiGetMock: MockFunction = getJestMockFunction();

/*
 * How many mocked reads are still in flight.
 *
 * This page issues its fetches from three places that do not know about each
 * other - the identity read, the readiness read, and one severity read per rule
 * table - and nothing orders them. Waiting on any single one of them, which is
 * what this file used to do, leaves the others free to land after the assertions
 * run: see `waitForSettledPage` for what that cost.
 *
 * A counter over the mocks themselves is the one signal that covers all three
 * without the test having to know which fetch each surface makes.
 */
let pendingRequestCount: number = 0;

type TrackRequestFunction = (result: unknown) => unknown;

const trackRequest: TrackRequestFunction = (result: unknown): unknown => {
  if (!(result instanceof Promise)) {
    return result;
  }

  pendingRequestCount++;

  return result.finally((): void => {
    pendingRequestCount--;
  });
};

/*
 * The arrow wrappers are load bearing: jest.mock is hoisted above the compiled
 * requires, so the consts above are still in their temporal dead zone when the
 * factory body runs. Dereferencing them lazily, at call time, is what works.
 */
/*
 * How to Reach Me's own reads - the ladder above the tabs (#6820) - are not
 * the tables': stood in for, so what is counted here is what the tables read.
 */
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationRule/PagingLadder/PagingLadderApi",
  () => {
    return {
      __esModule: true,
      loadPagingLadderData: () => {
        return Promise.resolve({ cells: [], rules: [], severityColors: {} });
      },
      loadOwnPagingMethods: () => {
        return Promise.resolve([]);
      },
      savePagingLadder: () => {
        return Promise.resolve({
          createdCount: 0,
          updatedCount: 0,
          deletedCount: 0,
          unchangedCount: 0,
        });
      },
    };
  },
);

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<any>) => {
        return trackRequest(getListMock(...args));
      },
      getItem: (...args: Array<any>) => {
        return trackRequest(getItemMock(...args));
      },
      getCommonHeaders: (...args: Array<any>) => {
        return getCommonHeadersMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      get: (...args: Array<any>) => {
        return trackRequest(apiGetMock(...args));
      },
      /*
       * Both spellings are used by the page and they are handed different
       * things - the identity read routes an Exception through
       * getFriendlyErrorMessage, the readiness read routes an HTTPErrorResponse
       * through getFriendlyMessage. Reading `.message` off either covers both,
       * because HTTPErrorResponse exposes the server's message under exactly
       * that name, and surfacing the real text rather than a fixed string is
       * what makes an error-state assertion mean anything.
       */
      getFriendlyMessage: (error: unknown) => {
        return readErrorMessage(error);
      },
      getFriendlyErrorMessage: (error: unknown) => {
        return readErrorMessage(error);
      },
    },
  };
});

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: { defaultValue?: string }): string => {
          return options?.defaultValue ?? key;
        },
      };
    },
  };
});

/*
 * A stand-in ModelTable that records the props it was handed. Rendering the real
 * one would drag in the pager, the facet bar and the URL state, none of which
 * this file is about - what matters is which MODEL each table is mounted over,
 * the query it filters on, the row it builds on create, the affordances it is
 * given and the key it stores preferences under.
 */
interface CapturedFormField {
  field?: Record<string, true> | undefined;
  overrideField?: Record<string, true> | undefined;
  overrideFieldKey?: string | undefined;
  title?: string | undefined;
  description?: string | undefined;
  dropdownOptions?: Array<{ label: string; value: string }> | undefined;
  doNotShowWhenEditing?: boolean | undefined;
  doNotShowWhenCreating?: boolean | undefined;
}

interface CapturedColumn {
  title: string;
  /*
   * Captured because a column is a REQUEST as well as a renderer: ModelTable
   * unions every column's `field` with `selectMoreFields` to build the
   * projection it sends. A guard applied to only one of the two still puts the
   * other on the wire.
   */
  field: Record<string, unknown>;
  getElement?: ((item: UserNotificationRule) => ReactElement) | undefined;
}

interface CapturedTableProps {
  modelType: unknown;
  userPreferencesKey: string;
  query: Record<string, ObjectID | NotificationRuleType | undefined>;
  onBeforeCreate: (
    model: UserNotificationRule,
    miscDataProps: Record<string, unknown>,
  ) => Promise<UserNotificationRule>;
  isCreateable: boolean;
  isDeleteable: boolean;
  isEditable: boolean;
  createVerb: string;
  sortBy: string;
  sortOrder: SortOrder;
  id: string;
  name: string;
  noItemsMessage: string;
  singularName?: string | undefined;
  selectMoreFields: Record<string, unknown>;
  formFields: Array<CapturedFormField>;
  columns: Array<CapturedColumn>;
  // The title is the severity itself, drawn: its colour and its name.
  cardProps: { title: ReactElement; description: string };
}

/*
 * One entry per MOUNTED table, holding the props it was last rendered with.
 *
 * This was an append-only log of every render, and that is what made this file
 * flaky. The page draws its tables as soon as it knows who it is about and draws
 * them again when readiness lands, so the LENGTH of a render log is a transient:
 * it passes through 8 on the way to 16, and which of the two a test observes
 * depends on whether the readiness read or the severity reads win a race nothing
 * in the page orders. `waitFor(() => expect(capturedTables).toHaveLength(8))`
 * then asserted equality against a counter that is only briefly 8 - so whenever
 * the second render landed first, 8 never came back, and the wait burned its
 * full timeout before failing. A different handful of tests lost that race on
 * every run, each costing a second of wall clock on the way out.
 *
 * Keyed by the table's own identity, the count settles at 8 and stays there, and
 * every test reads the props the table actually ended up with.
 */
let capturedTables: Array<CapturedTableProps> = [];

type TableIdentityFunction = (props: CapturedTableProps) => string;

/*
 * What makes a table THAT table: the rule type and the severity band it is
 * mounted for. Deliberately not `userPreferencesKey`, even though that is
 * shorter and unique - that key is itself under test below, where eight tables
 * on one route must not share one, and keying the capture on the thing being
 * asserted would quietly turn that assertion into a tautology.
 */
const tableIdentity: TableIdentityFunction = (
  props: CapturedTableProps,
): string => {
  const severityId: ObjectID | NotificationRuleType | undefined =
    props.query["incidentSeverityId"] ?? props.query["alertSeverityId"];

  return `${String(props.query["ruleType"])}::${
    severityId ? severityId.toString() : "no-severity"
  }`;
};

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: CapturedTableProps) => {
      const identity: string = tableIdentity(props);

      const existingIndex: number = capturedTables.findIndex(
        (candidate: CapturedTableProps): boolean => {
          return tableIdentity(candidate) === identity;
        },
      );

      if (existingIndex === -1) {
        capturedTables.push(props);
      } else {
        capturedTables[existingIndex] = props;
      }

      return null;
    },
  };
});

import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import UserViewOnCallLayout from "../../../../App/FeatureSet/Dashboard/src/Pages/Users/View/OnCall/Layout";
import UserViewOnCallReadiness from "../../../../App/FeatureSet/Dashboard/src/Pages/Users/View/OnCall/Readiness";
import UserViewOnCallRules from "../../../../App/FeatureSet/Dashboard/src/Pages/Users/View/OnCall/Rules";
import UserSettingsOnCallRules from "../../../../App/FeatureSet/Dashboard/src/Pages/UserSettings/OnCallRules";
import OnCallRuleKind from "../../../Types/NotificationRule/OnCallRuleKind";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import Project from "../../../Models/DatabaseModels/Project";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import User from "../../../Models/DatabaseModels/User";
import UserCall from "../../../Models/DatabaseModels/UserCall";
import UserEmail from "../../../Models/DatabaseModels/UserEmail";
import UserMattermost from "../../../Models/DatabaseModels/UserMattermost";
import UserMicrosoftTeams from "../../../Models/DatabaseModels/UserMicrosoftTeams";
import UserNotificationRule from "../../../Models/DatabaseModels/UserNotificationRule";
import UserPush from "../../../Models/DatabaseModels/UserPush";
import UserSlack from "../../../Models/DatabaseModels/UserSlack";
import UserSMS from "../../../Models/DatabaseModels/UserSMS";
import UserTelegram from "../../../Models/DatabaseModels/UserTelegram";
import UserWebhook from "../../../Models/DatabaseModels/UserWebhook";
import UserWhatsApp from "../../../Models/DatabaseModels/UserWhatsApp";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import Email from "../../../Types/Email";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import Name from "../../../Types/Name";
import NotificationRuleType from "../../../Types/NotificationRule/NotificationRuleType";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import NotificationMethodUtil from "../../../UI/Utils/NotificationMethodUtil";
import PermissionUtil from "../../../UI/Utils/Permission";
import ProjectUtil from "../../../UI/Utils/Project";
import UserUtil from "../../../UI/Utils/User";
import { standInForGlobalConfig } from "../../Helpers/GlobalConfigStandIn";

// The server's global config, answered here rather than over the network.
beforeEach((): void => {
  standInForGlobalConfig();
});

const PROJECT_ID: ObjectID = new ObjectID(PROJECT_ID_STRING);
const SIGNED_IN_USER_ID: ObjectID = new ObjectID(SIGNED_IN_USER_ID_STRING);

/*
 * The ten models only their owner may read. They are asserted as a SET because
 * which one an admin surface reaches for hardly matters - every one of them
 * carries a raw identifier and most carry a credential.
 */
const NOTIFICATION_METHOD_MODELS: Array<unknown> = [
  UserEmail,
  UserSMS,
  UserCall,
  UserPush,
  UserWhatsApp,
  UserTelegram,
  UserSlack,
  UserMicrosoftTeams,
  UserMattermost,
  UserWebhook,
];

/*
 * The RELATION spelling of those same ten, as they appear in a nested select
 * on UserNotificationRule. Selecting any of them pulls a column out of the
 * method model itself - the address, the number, the handle - through a table
 * an administrator may read and which is not row-scoped for them. It is the
 * second door into the room NOTIFICATION_METHOD_MODELS guards, and it does not
 * look like a request at all.
 */
const METHOD_RELATION_KEYS: Array<string> = [
  "userEmail",
  "userSms",
  "userCall",
  "userPush",
  "userWhatsApp",
  "userTelegram",
  "userSlack",
  "userMicrosoftTeams",
  "userMattermost",
  "userWebhook",
];

/* Every foreign key a rule can point a method at. */
const METHOD_FOREIGN_KEYS: Array<keyof UserNotificationRule> = [
  "userEmailId",
  "userSmsId",
  "userCallId",
  "userPushId",
  "userWhatsAppId",
  "userTelegramId",
  "userSlackId",
  "userMicrosoftTeamsId",
  "userMattermostId",
  "userWebhookId",
];

type SeverityModelType = { new (): IncidentSeverity | AlertSeverity };
type SeverityForeignKeyColumn = "incidentSeverityId" | "alertSeverityId";

interface SeveritySpec {
  id: string;
  name: string;
}

const INCIDENT_SEVERITY_SPECS: Array<SeveritySpec> = [
  { id: INCIDENT_SEVERITY_ONE_ID, name: INCIDENT_SEVERITY_ONE_NAME },
  { id: INCIDENT_SEVERITY_TWO_ID, name: INCIDENT_SEVERITY_TWO_NAME },
];

const ALERT_SEVERITY_SPECS: Array<SeveritySpec> = [
  { id: ALERT_SEVERITY_ONE_ID, name: ALERT_SEVERITY_ONE_NAME },
  { id: ALERT_SEVERITY_TWO_ID, name: ALERT_SEVERITY_TWO_NAME },
];

type BuildSeverities = (
  modelType: SeverityModelType,
  specs: Array<SeveritySpec>,
) => Array<IncidentSeverity | AlertSeverity>;

const buildSeverities: BuildSeverities = (
  modelType: SeverityModelType,
  specs: Array<SeveritySpec>,
): Array<IncidentSeverity | AlertSeverity> => {
  return specs.map((spec: SeveritySpec) => {
    const severity: IncidentSeverity | AlertSeverity = new modelType();
    severity._id = spec.id;
    severity.name = spec.name;
    return severity;
  });
};

/*
 * ------------------------------------------------------------------ *
 * The readiness payload
 * ------------------------------------------------------------------
 */

interface MethodSpec {
  methodId: string;
  methodType: string;
  maskedIdentifier: string;
  isVerified: boolean;
  // The value a leaky server - or a leaky future refactor - would hand over.
  leakedRawValue: string;
}

type MethodJsonFunction = (spec: MethodSpec) => JSONObject;

const methodJson: MethodJsonFunction = (spec: MethodSpec): JSONObject => {
  return {
    methodId: spec.methodId,
    methodType: spec.methodType,
    maskedIdentifier: spec.maskedIdentifier,
    isVerified: spec.isVerified,
    /*
     * Three plausible spellings of the same mistake, planted at once. None is
     * part of the frozen contract, so the parse drops all three and nothing
     * downstream has an unmasked value available to render by accident.
     */
    identifier: spec.leakedRawValue,
    rawIdentifier: spec.leakedRawValue,
    webhookUrl: RAW_WEBHOOK_URL,
  };
};

const VERIFIED_EMAIL_METHOD: JSONObject = methodJson({
  methodId: EMAIL_METHOD_ID,
  methodType: "Email",
  maskedIdentifier: MASKED_EMAIL,
  isVerified: true,
  leakedRawValue: RAW_EMAIL,
});

const VERIFIED_SMS_METHOD: JSONObject = methodJson({
  methodId: SMS_METHOD_ID,
  methodType: "SMS",
  maskedIdentifier: MASKED_PHONE,
  isVerified: true,
  leakedRawValue: RAW_PHONE,
});

const UNVERIFIED_TELEGRAM_METHOD: JSONObject = methodJson({
  methodId: TELEGRAM_METHOD_ID,
  methodType: "Telegram",
  maskedIdentifier: MASKED_TELEGRAM,
  isVerified: false,
  leakedRawValue: RAW_TELEGRAM,
});

/*
 * A coverage list with a hole in it, banded by the same disjoint severity ids
 * the tables use, so the grid on screen and the tables underneath are talking
 * about the same project.
 */
const COVERAGE: JSONArray = [
  {
    ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
    severityId: INCIDENT_SEVERITY_ONE_ID,
    severityName: INCIDENT_SEVERITY_ONE_NAME,
    hasRule: true,
    isOptOut: null,
  },
  {
    ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
    severityId: INCIDENT_SEVERITY_TWO_ID,
    severityName: INCIDENT_SEVERITY_TWO_NAME,
    hasRule: false,
    isOptOut: null,
  },
  {
    ruleType: NotificationRuleType.ON_CALL_EXECUTED_ALERT,
    severityId: ALERT_SEVERITY_ONE_ID,
    severityName: ALERT_SEVERITY_ONE_NAME,
    hasRule: true,
    isOptOut: null,
  },
  {
    ruleType: NotificationRuleType.WHEN_USER_GOES_ON_CALL,
    hasRule: true,
    isOptOut: null,
  },
];

interface ReadinessOptions {
  status?: string | undefined;
  methods?: JSONArray | undefined;
  reasons?: Array<string> | undefined;
}

type ReadinessJsonFunction = (options?: ReadinessOptions) => JSONObject;

/*
 * The per-user endpoint returns ONE user, not a summary - the page wraps it as
 * the one-element `users` list the shared parser expects, which is the whole
 * reason this fixture is a bare user object rather than a summary.
 */
const readinessJson: ReadinessJsonFunction = (
  options: ReadinessOptions = {},
): JSONObject => {
  return {
    userId: TARGET_USER_ID_STRING,
    userName: TARGET_USER_NAME,
    userEmail: TARGET_LOGIN_EMAIL,
    status: options.status ?? "PartiallyReady",
    methods: options.methods ?? [
      VERIFIED_EMAIL_METHOD,
      VERIFIED_SMS_METHOD,
      UNVERIFIED_TELEGRAM_METHOD,
    ],
    coverage: COVERAGE,
    reasons: options.reasons ?? [
      `No notification rule for incidents at ${INCIDENT_SEVERITY_TWO_NAME}.`,
    ],
    reachedVia: ["Team"],
  };
};

const NO_METHODS_READINESS: JSONObject = readinessJson({
  status: "NotReachable",
  methods: [],
  reasons: ["No verified notification method on this account."],
});

/*
 * ------------------------------------------------------------------ *
 * Wiring
 * ------------------------------------------------------------------
 */

type RespondWithReadinessFunction = (payload: JSONObject) => void;

const respondWithReadiness: RespondWithReadinessFunction = (
  payload: JSONObject,
): void => {
  apiGetMock.mockResolvedValue(
    new HTTPResponse<JSONObject>(200, payload, {}) as never,
  );
};

type SetUpListsFunction = (teamMembers: Array<TeamMember>) => void;

const setUpLists: SetUpListsFunction = (
  teamMembers: Array<TeamMember>,
): void => {
  getListMock.mockImplementation((data: any) => {
    if (data.modelType === IncidentSeverity) {
      return Promise.resolve({
        data: buildSeverities(IncidentSeverity, INCIDENT_SEVERITY_SPECS),
        count: INCIDENT_SEVERITY_SPECS.length,
        skip: 0,
        limit: INCIDENT_SEVERITY_SPECS.length,
      });
    }

    if (data.modelType === AlertSeverity) {
      return Promise.resolve({
        data: buildSeverities(AlertSeverity, ALERT_SEVERITY_SPECS),
        count: ALERT_SEVERITY_SPECS.length,
        skip: 0,
        limit: ALERT_SEVERITY_SPECS.length,
      });
    }

    if (data.modelType === TeamMember) {
      return Promise.resolve({
        data: teamMembers,
        count: teamMembers.length,
        skip: 0,
        limit: 1,
      });
    }

    /*
     * Anything else, INCLUDING the nine notification-method models - which this
     * page must never ask for. A non-empty answer here would make a leak look
     * like a feature working, so the fallback stays empty and the assertion that
     * matters is about the request rather than the response: see "never reads a
     * notification method model" below.
     */
    return Promise.resolve({ data: [], count: 0, skip: 0, limit: 0 });
  });
};

type BuildTeamMemberFunction = () => TeamMember;

const buildTeamMember: BuildTeamMemberFunction = (): TeamMember => {
  const user: User = new User();
  user._id = TARGET_USER_ID_STRING;
  user.name = new Name(TARGET_USER_NAME);
  user.email = new Email(TARGET_LOGIN_EMAIL);

  const member: TeamMember = new TeamMember();
  member.user = user;

  return member;
};

const pageProps: PageComponentProps = {
  pageRoute: new Route("/users/notification-rules"),
  currentProject: null,
  hasPaymentMethod: false,
};

// Every tab's tables, once each tab has been open: four kinds, two bands each.
const ADMIN_TABLE_COUNT: number = 8;
// One tab of your own page: two severity bands.
const SELF_SERVE_TABLE_COUNT: number = 2;

type WaitForSettledPageFunction = (expectedTableCount: number) => Promise<void>;

/*
 * Wait until the page has stopped moving, rather than until one thing about it
 * has happened.
 *
 * Two conditions, and neither is sufficient alone. `pendingRequestCount` reaches
 * zero at the start, before anything has been asked for, and it dips to zero
 * between the identity read finishing and the severity reads it unblocks being
 * issued. The table count only reaches its total once every rule table has its
 * severity list. Together they describe exactly one moment: every read this page
 * makes has landed and every table it draws has been drawn with the result.
 *
 * The old wait was `expect(apiGetMock).toHaveBeenCalled()` - satisfied the
 * instant the readiness request was ISSUED, with its response still in flight -
 * followed by an exact-length check on a growing render log. Assertions
 * therefore ran against whatever the page happened to look like mid-load, which
 * is why several of them had to reach for the most recent render by hand, and
 * why the ones that did not were the ones that failed on a busy machine.
 *
 * Both conditions are stable once true: nothing here issues a fetch after the
 * tables are up, and the capture is keyed by table identity, so the count stops
 * at its total instead of climbing past it.
 *
 * But both can be true a moment too early. The counter drops when a read's
 * promise settles, and React draws what the page does with the answer in a
 * scheduler task after that. A check that runs in between - waitFor polls
 * every 50ms, so a response landing on a poll is enough - sees nothing in
 * flight and every table drawn, drawn before the answer: a table without the
 * methods readiness brings (CI, 2026-10-22; "lands after the rule tables"
 * below forces it). So once both hold, React gets a task inside act() to draw
 * what it has been handed, and the page is settled only if that drew nothing:
 * the same tables, each holding the same props, and nothing in flight.
 */
const MAX_SETTLE_PASSES: number = 20;

const waitForEveryTableDrawn: WaitForSettledPageFunction = async (
  expectedTableCount: number,
): Promise<void> => {
  await waitFor(
    (): void => {
      expect(pendingRequestCount).toBe(0);
      expect(capturedTables).toHaveLength(expectedTableCount);
    },
    /*
     * Everything here resolves from a mock, so a healthy page settles in
     * milliseconds and this budget is never spent. It is above the one-second
     * default because the runner this has to be green on is a shared CI box
     * running the whole Common suite in band, and a page that settles slowly
     * because the machine is busy is not a page that is broken. It stays below
     * Jest's own five-second test timeout so a page that really is stuck still
     * fails here, naming the count it reached, rather than as a bare timeout.
     */
    { timeout: 4000 },
  );
};

type DrawsNothingMoreFunction = () => Promise<boolean>;

// Whether a task for React, inside act(), leaves the page as it was.
const drawsNothingMore: DrawsNothingMoreFunction =
  async (): Promise<boolean> => {
    const drawn: Array<CapturedTableProps> = [...capturedTables];

    await act(async (): Promise<void> => {
      await new Promise((resolve: (value: unknown) => void): void => {
        setTimeout(resolve, 0);
      });
    });

    return (
      pendingRequestCount === 0 &&
      capturedTables.length === drawn.length &&
      capturedTables.every(
        (table: CapturedTableProps, index: number): boolean => {
          return table === drawn[index];
        },
      )
    );
  };

const waitForSettledPage: WaitForSettledPageFunction = async (
  expectedTableCount: number,
): Promise<void> => {
  for (let pass: number = 1; pass <= MAX_SETTLE_PASSES; pass++) {
    await waitForEveryTableDrawn(expectedTableCount);

    if (await drawsNothingMore()) {
      return;
    }
  }

  throw new Error(
    `The page was still drawing after ${MAX_SETTLE_PASSES} passes: ${capturedTables.length} tables, ${pendingRequestCount} reads in flight.`,
  );
};

type RenderAdminPageFunction = (
  targetUserId?: string | undefined,
) => Promise<HTMLElement>;

/*
 * Render the admin page and return once it has finished loading.
 *
 * There is deliberately no shorter variant that returns earlier. This used to be
 * two helpers - one that waited for the readiness request to be issued and one
 * that waited for the tables on top of it - and every test that reached for the
 * first was reading a page still mid-load. There is nothing here worth asserting
 * before the page has settled, so the wait is not optional.
 *
 * The user id is read off the URL at offset 1 - this is a sub-page, so the last
 * segment is "notification-rules" and the id is the one before it. Driving that
 * through a real jsdom URL rather than a stub is deliberate: reading the wrong
 * offset yields an ObjectID of the literal string "notification-rules", which
 * every assertion about whose rules these are would then fail on.
 */

/*
 * The two pages the On-Call section holds that have a rule table or a
 * readiness surface on them, mounted at once under ONE section layout.
 *
 * The section used to be a single route; it is three pages now, the rules on
 * one of them with a tab per kind. These assertions are about the shared
 * machinery underneath rather than about which URL a card ends up on: the
 * severity axes, the masked dropdown, the on-behalf-of context, the coverage
 * grid. Mounting the readiness page beside the rules page keeps both pointed at
 * a single load of identity and readiness - which is exactly what the layout
 * does in the product - so what is asserted here is what the section actually
 * composes to.
 *
 * That each ROUTE renders only its own page, and the rules page only its open
 * tab, are different claims, asserted where they belong:
 * AdminUserOnCallPages.test.tsx walks the real route table.
 */
const AdminOnCallSection: FunctionComponent = (): ReactElement => {
  return (
    <>
      <UserViewOnCallReadiness {...pageProps} />
      <UserViewOnCallRules {...pageProps} />
    </>
  );
};

/*
 * The rules page's tabs after the first, in the order a visitor reaches them.
 * The page opens on Incidents.
 */
const LATER_TAB_NAMES: Array<string> = [
  "Incident Episodes",
  "Alerts",
  "Alert Episodes",
];

const TABLES_PER_TAB: number = 2;

type RenderSectionFunction = (
  targetUserId: string,
  children: ReactElement,
) => HTMLElement;

/*
 * The real nesting, through a real router.
 *
 * The section layout reads the target user from `useParams`, not by counting
 * segments off window.location, so a stubbed location would tell it nothing.
 * Driving it through MemoryRouter with the same `:id` parent the app uses is
 * what makes "whose configuration is this?" answered here the same way it is
 * answered in the product - and reading the wrong param would leave every
 * assertion about the target user failing on an id of "on-call-readiness".
 */
const renderSection: RenderSectionFunction = (
  targetUserId: string,
  children: ReactElement,
): HTMLElement => {
  const address: string = `/dashboard/${PROJECT_ID_STRING}/users/${targetUserId}/on-call-readiness`;

  /*
   * The rules page reads its open tab from the browser's address, and an
   * earlier test may have left a tab there: start from the first tab's, so
   * the page opens on Incidents. A bare address opens How to Reach Me's
   * ladder, with these tabs a click behind it (#6820).
   */
  window.history.replaceState({}, "", `${address}?type=incidents`);

  const { container } = render(
    <MemoryRouter initialEntries={[address]}>
      <RouterRoutes>
        <RouterRoute path="/dashboard/:projectId/users/:id">
          <RouterRoute element={<UserViewOnCallLayout />}>
            <RouterRoute path="on-call-readiness" element={children} />
          </RouterRoute>
        </RouterRoute>
      </RouterRoutes>
    </MemoryRouter>,
  );

  return container;
};

/*
 * The page as a visitor who opens every tab sees it.
 *
 * Only the open tab's tables are drawn, so the page is read one tab at a time:
 * settle on the first, open the next, settle again. The capture keeps each
 * table's last props after its tab is closed, so once every tab has been open
 * it holds all eight - each as it was drawn with identity and readiness in.
 */
const renderAdminPage: RenderAdminPageFunction = async (
  targetUserId: string = TARGET_USER_ID_STRING,
): Promise<HTMLElement> => {
  const container: HTMLElement = renderSection(
    targetUserId,
    <AdminOnCallSection />,
  );

  let expectedTableCount: number = TABLES_PER_TAB;

  await waitForSettledPage(expectedTableCount);

  for (const tabName of LATER_TAB_NAMES) {
    fireEvent.click(screen.getByTestId(`tab-${tabName}`));

    expectedTableCount += TABLES_PER_TAB;

    await waitForSettledPage(expectedTableCount);
  }

  expect(capturedTables).toHaveLength(ADMIN_TABLE_COUNT);

  return container;
};

type RenderSelfServePageFunction = (kind: OnCallRuleKind) => Promise<void>;

/*
 * The signed-in user's own On-Call Rules page in User Settings, opened on one
 * kind's tab through its address, as every link opens it.
 */
const renderSelfServePage: RenderSelfServePageFunction = async (
  kind: OnCallRuleKind,
): Promise<void> => {
  const address: string = `/dashboard/${PROJECT_ID_STRING}/user-settings/on-call-rules?type=${kind}`;

  // The tabs read the open tab from the browser's address.
  window.history.replaceState({}, "", address);

  render(
    <MemoryRouter initialEntries={[address]}>
      <UserSettingsOnCallRules {...pageProps} />
    </MemoryRouter>,
  );

  await waitForSettledPage(SELF_SERVE_TABLE_COUNT);
};

type RenderCardTitleFunction = (table: CapturedTableProps) => string;

// A card's title, drawn, as the text a reader sees.
const renderCardTitle: RenderCardTitleFunction = (
  table: CapturedTableProps,
): string => {
  const { container }: { container: HTMLElement } = render(
    table.cardProps.title,
  );

  const text: string = container.textContent || "";

  container.remove();

  return text;
};

type TablesForFunction = (
  ruleType: NotificationRuleType,
) => Array<CapturedTableProps>;

/*
 * Four components mount at once and each resolves its own fetches, so the order
 * capturedTables ends up in is not something to assert against. The rule type on
 * the query is the stable handle.
 */
const tablesFor: TablesForFunction = (
  ruleType: NotificationRuleType,
): Array<CapturedTableProps> => {
  return capturedTables.filter((table: CapturedTableProps) => {
    return table.query["ruleType"] === ruleType;
  });
};

type GetCapturedTablesFunction = () => Array<CapturedTableProps>;

/*
 * The captured list is REPLACED between tests rather than emptied in place, so
 * a closure built inside the `for` loops below would otherwise read whichever
 * array happened to be bound when the loop ran. Going through a stable function
 * makes each test see the list as it stands when that test executes, which is
 * also what stops eslint's no-loop-func from being right about it.
 */
const getCapturedTables: GetCapturedTablesFunction =
  (): Array<CapturedTableProps> => {
    return capturedTables;
  };

type FormFieldForFunction = (
  table: CapturedTableProps,
  key: string,
) => CapturedFormField;

/*
 * A form field by the column (or override key) it writes. Which columns the
 * form offers is the whole question on the edit path - the server decides what
 * it will accept from the column access control, and a field for anything else
 * is a control that is refused or, worse, silently dropped.
 */
const formFieldFor: FormFieldForFunction = (
  table: CapturedTableProps,
  key: string,
): CapturedFormField => {
  const field: CapturedFormField | undefined = table.formFields.find(
    (candidate: CapturedFormField): boolean => {
      return Boolean(
        candidate.field?.[key] ||
          candidate.overrideField?.[key] ||
          candidate.overrideFieldKey === key,
      );
    },
  );

  if (!field) {
    throw new Error(`no form field for ${key}`);
  }

  return field;
};

type FormFieldKeysFunction = (table: CapturedTableProps) => Array<string>;

const formFieldKeys: FormFieldKeysFunction = (
  table: CapturedTableProps,
): Array<string> => {
  return table.formFields.map((field: CapturedFormField): string => {
    return (
      field.overrideFieldKey ||
      Object.keys(field.field || field.overrideField || {})[0] ||
      ""
    );
  });
};

type MethodOptionsForFunction = (
  table: CapturedTableProps,
) => Array<{ label: string; value: string }>;

/*
 * What the create form's method dropdown is offering. This is the surface the
 * widening was done FOR, so it is the one that has to be shown working without
 * it: masked labels, real ids, and not one request for a method row.
 */
const methodOptionsFor: MethodOptionsForFunction = (
  table: CapturedTableProps,
): Array<{ label: string; value: string }> => {
  return formFieldFor(table, "notificationMethod").dropdownOptions || [];
};

type MethodColumnsSetFunction = (
  rule: UserNotificationRule,
) => Array<{ column: string; value: string }>;

const methodColumnsSet: MethodColumnsSetFunction = (
  rule: UserNotificationRule,
): Array<{ column: string; value: string }> => {
  const columns: Array<{ column: string; value: string }> = [];

  for (const foreignKey of METHOD_FOREIGN_KEYS) {
    const value: unknown = rule[foreignKey];

    if (value) {
      columns.push({
        column: foreignKey as string,
        value: (value as ObjectID).toString(),
      });
    }
  }

  return columns;
};

type RequestedModelTypesFunction = () => Array<unknown>;

const requestedModelTypes: RequestedModelTypesFunction = (): Array<unknown> => {
  return getListMock.mock.calls.map((call: Array<any>) => {
    return call[0].modelType;
  });
};

type ColumnNamedFunction = (
  table: CapturedTableProps,
  title: string,
) => CapturedColumn;

const columnNamed: ColumnNamedFunction = (
  table: CapturedTableProps,
  title: string,
): CapturedColumn => {
  const column: CapturedColumn | undefined = table.columns.find(
    (candidate: CapturedColumn): boolean => {
      return candidate.title === title;
    },
  );

  if (!column) {
    throw new Error(`no column titled ${title}`);
  }

  return column;
};

type MatrixForFunction = (label: string) => HTMLElement;

const matrixFor: MatrixForFunction = (label: string): HTMLElement => {
  return screen.getByRole("table", { name: `${label} coverage` });
};

type CardNamedFunction = (title: string) => HTMLElement;

const cardNamed: CardNamedFunction = (title: string): HTMLElement => {
  const card: HTMLElement | null = screen
    .getByText(title)
    .closest('[data-testid="card"]') as HTMLElement | null;

  if (!card) {
    throw new Error(`no card titled ${title}`);
  }

  return card;
};

type MailtoHrefInFunction = (element: HTMLElement) => string;

const mailtoHrefIn: MailtoHrefInFunction = (element: HTMLElement): string => {
  const href: string | null | undefined = element
    .querySelector('a[href^="mailto:"]')
    ?.getAttribute("href");

  if (!href) {
    throw new Error("no mailto link");
  }

  return decodeURIComponent(href);
};

/*
 * ------------------------------------------------------------------ *
 * The four rule types, stated as two independent axes
 * ------------------------------------------------------------------
 */

interface RuleTypeCase {
  label: string;
  ruleType: NotificationRuleType;
  severityModelType: SeverityModelType;
  wrongSeverityModelType: SeverityModelType;
  foreignKeyColumn: SeverityForeignKeyColumn;
  wrongForeignKeyColumn: SeverityForeignKeyColumn;
  severitySpecs: Array<SeveritySpec>;
  // The tab of the On-Call Rules page that holds these rules.
  kind: OnCallRuleKind;
  // What each card on that tab is for, on your own page and on a member's.
  ownDescription: string;
  memberDescription: string;
}

/*
 * Note the crossed pair: the ALERT episode tab reads AlertSeverity while the
 * INCIDENT episode tab reads IncidentSeverity. That crossing is the whole
 * reason the severity model and the foreign key column are two separate props,
 * and a case table is the only shape in which an accidental re-derivation of one
 * from the other fails on exactly one row rather than passing on all four.
 */
const RULE_TYPE_CASES: Array<RuleTypeCase> = [
  {
    label: "incident",
    ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
    kind: OnCallRuleKind.Incidents,
    severityModelType: IncidentSeverity,
    wrongSeverityModelType: AlertSeverity,
    foreignKeyColumn: "incidentSeverityId",
    wrongForeignKeyColumn: "alertSeverityId",
    severitySpecs: INCIDENT_SEVERITY_SPECS,
    ownDescription:
      "How you are notified when an incident of this severity is assigned to you while you are on call.",
    memberDescription: `How ${TARGET_USER_FIRST_NAME} is notified when an incident of this severity is assigned to them while they are on call.`,
  },
  {
    label: "incident episode",
    ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT_EPISODE,
    kind: OnCallRuleKind.IncidentEpisodes,
    severityModelType: IncidentSeverity,
    wrongSeverityModelType: AlertSeverity,
    foreignKeyColumn: "incidentSeverityId",
    wrongForeignKeyColumn: "alertSeverityId",
    severitySpecs: INCIDENT_SEVERITY_SPECS,
    ownDescription:
      "How you are notified when an incident episode of this severity is assigned to you while you are on call.",
    memberDescription: `How ${TARGET_USER_FIRST_NAME} is notified when an incident episode of this severity is assigned to them while they are on call.`,
  },
  {
    label: "alert",
    ruleType: NotificationRuleType.ON_CALL_EXECUTED_ALERT,
    kind: OnCallRuleKind.Alerts,
    severityModelType: AlertSeverity,
    wrongSeverityModelType: IncidentSeverity,
    foreignKeyColumn: "alertSeverityId",
    wrongForeignKeyColumn: "incidentSeverityId",
    severitySpecs: ALERT_SEVERITY_SPECS,
    ownDescription:
      "How you are notified when an alert of this severity is assigned to you while you are on call.",
    memberDescription: `How ${TARGET_USER_FIRST_NAME} is notified when an alert of this severity is assigned to them while they are on call.`,
  },
  {
    label: "alert episode",
    ruleType: NotificationRuleType.ON_CALL_EXECUTED_ALERT_EPISODE,
    kind: OnCallRuleKind.AlertEpisodes,
    severityModelType: AlertSeverity,
    wrongSeverityModelType: IncidentSeverity,
    foreignKeyColumn: "alertSeverityId",
    wrongForeignKeyColumn: "incidentSeverityId",
    severitySpecs: ALERT_SEVERITY_SPECS,
    ownDescription:
      "How you are notified when an alert episode of this severity is assigned to you while you are on call.",
    memberDescription: `How ${TARGET_USER_FIRST_NAME} is notified when an alert episode of this severity is assigned to them while they are on call.`,
  },
];

const ADMIN_PREFERENCES_PREFIX: string = "admin-user-notification-rules";
const SELF_SERVE_PREFERENCES_PREFIX: string = "user-notification-rules-table";

/*
 * What a severity with no rule says on your own page. It used to read "No
 * notification rules found for this user", which on your own settings page
 * is about nobody in particular.
 */
const NO_ITEMS_MESSAGE: string =
  "No rule for this severity yet. Add one to choose how you are notified.";

beforeEach((): void => {
  capturedTables = [];
  pendingRequestCount = 0;

  getListMock.mockReset();
  getItemMock.mockReset();
  getCommonHeadersMock.mockReset();
  apiGetMock.mockReset();

  setUpLists([buildTeamMember()]);

  const project: Project = new Project();
  project.disableOnCallNotificationFallback = false;
  getItemMock.mockResolvedValue(project as never);

  getCommonHeadersMock.mockReturnValue({} as never);
  respondWithReadiness(readinessJson());

  jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  jest.spyOn(UserUtil, "getUserId").mockReturnValue(SIGNED_IN_USER_ID);
  jest.spyOn(UserUtil, "isMasterAdmin").mockReturnValue(false);
  jest
    .spyOn(PermissionUtil, "getAllPermissions")
    .mockReturnValue([Permission.ProjectAdmin]);
});

afterEach(async (): Promise<void> => {
  cleanup();

  /*
   * Unmounting stops the RENDERING, not the fetching. A rule table that belongs
   * to the viewer loads the nine notification-method models one after another,
   * so a test that reads its own page leaves a chain of awaits running after its
   * last assertion - and every one of those calls is recorded on the same
   * `getListMock` the next test resets and then asserts against.
   *
   * That is how "never reads a notification method model" comes to fail on a
   * page that never asked for one: the request was the previous test's. Letting
   * the chain finish here, while the mocks are still the ones that started it,
   * keeps each test's call log its own.
   */
  for (
    let attempt: number = 0;
    pendingRequestCount > 0 && attempt < 100;
    attempt++
  ) {
    await new Promise<void>((resolve: () => void): void => {
      setTimeout(resolve, 0);
    });
  }

  jest.restoreAllMocks();
});

/*
 * ------------------------------------------------------------------ *
 * The harness, pinned
 * ------------------------------------------------------------------
 *
 * Everything below this block reads the page through `capturedTables`, and for
 * a while what it read depended on the weather.
 *
 * This page issues three kinds of read that nothing sequences: the identity, the
 * readiness summary, and one severity list per rule table. The tables appear
 * when the severity lists land; their props change again when readiness lands.
 * The file used to wait for the readiness request to be ISSUED and then for the
 * render log to be exactly eight entries long - a value that is true on the way
 * past, not at the end - so on a loaded machine the second redraw got there
 * first, eight never came back, and the wait spent its full second before
 * failing. Whichever tests happened to lose that race were the ones that went
 * red, which is why the failing set moved around between runs.
 *
 * These tests force both orderings on purpose rather than waiting to be unlucky
 * in CI. They are about the harness, not about the product, and they are here so
 * that the next person to reach for a render count in this file finds out
 * immediately.
 */
describe("the page is read at rest, whichever order its fetches land in", () => {
  /*
   * How late the slow read lands. waitFor polls every 50ms: a read landing
   * between polls is what a quiet machine sees, and React has drawn it before
   * the next look. One landing on a poll is what a busy runner sees, and is
   * the one a check can catch before React has drawn the answer. Each ordering
   * is read at all three.
   */
  const SLOW_FETCH_MS: Array<number> = [25, 50, 100];

  type AfterEverythingElseFunction = (
    value: unknown,
    delayMs: number,
  ) => Promise<unknown>;

  const afterEverythingElse: AfterEverythingElseFunction = (
    value: unknown,
    delayMs: number,
  ): Promise<unknown> => {
    return new Promise((resolve: (settled: unknown) => void): void => {
      setTimeout((): void => {
        resolve(value);
      }, delayMs);
    });
  };

  type DelayReadinessFunction = (delayMs: number) => void;

  /* Readiness lands last: the tables are drawn, then redrawn with the methods. */
  const readinessLandsAfterTheTables: DelayReadinessFunction = (
    delayMs: number,
  ): void => {
    const response: HTTPResponse<JSONObject> = new HTTPResponse<JSONObject>(
      200,
      readinessJson(),
      {},
    );

    apiGetMock.mockImplementation((): Promise<unknown> => {
      return afterEverythingElse(response, delayMs);
    });
  };

  type DelaySeveritiesFunction = (delayMs: number) => void;

  /* And the other way round: readiness is sitting there before a table exists. */
  const readinessLandsBeforeTheTables: DelaySeveritiesFunction = (
    delayMs: number,
  ): void => {
    const immediate: (data: any) => any =
      getListMock.getMockImplementation() as (data: any) => any;

    getListMock.mockImplementation((data: any): unknown => {
      const result: Promise<unknown> = immediate(data) as Promise<unknown>;

      if (
        data.modelType === IncidentSeverity ||
        data.modelType === AlertSeverity
      ) {
        return result.then((value: unknown): Promise<unknown> => {
          return afterEverythingElse(value, delayMs);
        });
      }

      return result;
    });
  };

  type AssertSettledFunction = () => void;

  /*
   * What "settled" has to mean, spelled out: not merely eight tables, but eight
   * tables holding the props they end up with. The two below are the props that
   * only exist once readiness and the project setting have both landed, so a
   * table captured mid-load fails them - which is exactly what several tests in
   * this file were quietly doing whenever they read `capturedTables[0]`.
   */
  const assertEveryTableIsSettled: AssertSettledFunction = (): void => {
    expect(capturedTables).toHaveLength(ADMIN_TABLE_COUNT);

    capturedTables.forEach((table: CapturedTableProps) => {
      expect(methodOptionsFor(table)).toEqual([
        {
          label: `Email: ${MASKED_EMAIL}`,
          value: EMAIL_METHOD_ID,
          ...NotificationMethodUtil.TRANSLATED_LABEL_OPTION,
        },
        {
          label: `SMS: ${MASKED_PHONE}`,
          value: SMS_METHOD_ID,
          ...NotificationMethodUtil.TRANSLATED_LABEL_OPTION,
        },
      ]);

      expect(table.noItemsMessage).toContain(
        "fall back to whatever verified method they have",
      );
      expect(table.noItemsMessage).not.toContain("could not be read");
    });
  };

  test("captures one entry per mounted table, not one per redraw", async () => {
    await renderAdminPage();

    const identities: Set<string> = new Set<string>(
      capturedTables.map((table: CapturedTableProps): string => {
        return `${String(table.query["ruleType"])}::${table.userPreferencesKey}`;
      }),
    );

    /*
     * Four rule types, two severity bands each. If this ever reads more than the
     * number of tables actually on the route, the capture has gone back to being
     * a render log and every length assertion in this file is a race again.
     */
    expect(identities.size).toBe(ADMIN_TABLE_COUNT);
    expect(capturedTables).toHaveLength(ADMIN_TABLE_COUNT);
  });

  test("a redraw replaces what a table captured rather than appending to it", async () => {
    await renderAdminPage();

    // The open tab is the last one visited: Alert Episodes.
    const before: CapturedTableProps = tablesFor(
      NotificationRuleType.ON_CALL_EXECUTED_ALERT_EPISODE,
    )[0]!;

    /*
     * Recheck refetches readiness and redraws the open tab's tables - the same
     * second pass that used to arrive uninvited and break the count. Driving it
     * deliberately is the cheapest way to prove the capture survives one.
     */
    fireEvent.click(screen.getByRole("button", { name: /Recheck/i }));

    await waitForSettledPage(ADMIN_TABLE_COUNT);

    const after: CapturedTableProps = tablesFor(
      NotificationRuleType.ON_CALL_EXECUTED_ALERT_EPISODE,
    )[0]!;

    expect(capturedTables).toHaveLength(ADMIN_TABLE_COUNT);
    expect(after).not.toBe(before);
    expect(after.userPreferencesKey).toBe(before.userPreferencesKey);
  });

  test("hands the test a page with nothing still in flight", async () => {
    await renderAdminPage();

    /*
     * The old wait was satisfied by the readiness request being ISSUED. A test
     * that then asserted on readiness-derived copy was asserting against a
     * response that had not arrived.
     */
    expect(pendingRequestCount).toBe(0);
    assertEveryTableIsSettled();
  });

  test.each(SLOW_FETCH_MS)(
    "reads the same page when readiness lands after the rule tables (%ims later)",
    async (delayMs: number) => {
      readinessLandsAfterTheTables(delayMs);

      await renderAdminPage();

      expect(pendingRequestCount).toBe(0);
      assertEveryTableIsSettled();
    },
  );

  test.each(SLOW_FETCH_MS)(
    "reads the same page when readiness lands before the rule tables (%ims earlier)",
    async (delayMs: number) => {
      readinessLandsBeforeTheTables(delayMs);

      await renderAdminPage();

      expect(pendingRequestCount).toBe(0);
      assertEveryTableIsSettled();
    },
  );

  test("waits out the nine method reads a self-serve page makes for its owner", async () => {
    // A self-serve page is always the viewer's own, so this is the owner path.
    await renderSelfServePage(OnCallRuleKind.Incidents);

    /*
     * A rule table belonging to the viewer loads the nine notification-method
     * models one after another, and unmounting the page does not stop that
     * chain - it stops the rendering. Any of those nine still running when the
     * next test resets `getListMock` is recorded as that test's request, which
     * is how "never reads a notification method model" comes to fail on a page
     * that never asked for one.
     *
     * Returning only once the chain is done is what keeps each test's call log
     * its own; the drain in `afterEach` is the same guarantee for a test that
     * renders without going through these helpers.
     */
    expect(pendingRequestCount).toBe(0);

    const requested: Array<unknown> = requestedModelTypes();

    for (const methodModel of NOTIFICATION_METHOD_MODELS) {
      expect(requested).toContain(methodModel);
    }
  });
});

describe("the shared rules table, as the admin page wires it", () => {
  for (const testCase of RULE_TYPE_CASES) {
    test(`${testCase.label} rules are banded by their own severity model and foreign key column`, async () => {
      await renderAdminPage();

      const tables: Array<CapturedTableProps> = tablesFor(testCase.ruleType);

      expect(tables).toHaveLength(testCase.severitySpecs.length);

      tables.forEach((table: CapturedTableProps, index: number) => {
        /*
         * The id proves BOTH axes at once. The two severity models return
         * disjoint id sets, so a table that enumerated the other model would
         * carry an id from the other set even with the right column name, and a
         * table that wrote the other column would not carry the id at all.
         */
        expect(table.query[testCase.foreignKeyColumn]?.toString()).toBe(
          testCase.severitySpecs[index]!.id,
        );

        /*
         * Absent, not merely undefined. A query that carries the other column at
         * all is the shape that reads as "no severity filter" once serialised
         * onto the wire, and a table with no severity filter lists every
         * severity's rules - a Sev 4 rule shown, and edited, as if it were Sev 1.
         */
        expect(Object.keys(table.query)).not.toContain(
          testCase.wrongForeignKeyColumn,
        );

        expect(table.query["projectId"]?.toString()).toBe(PROJECT_ID_STRING);
      });
    });

    test(`${testCase.label} rules stamp the same column on a newly created rule`, async () => {
      await renderAdminPage();

      const table: CapturedTableProps = tablesFor(testCase.ruleType)[0]!;

      const created: UserNotificationRule = await table.onBeforeCreate(
        new UserNotificationRule(),
        {},
      );

      expect(created.ruleType).toBe(testCase.ruleType);
      expect(created.projectId?.toString()).toBe(PROJECT_ID_STRING);

      /*
       * The created row has to land in the table that created it. A rule
       * stamped with one column while the table filters on the other simply
       * vanishes from the surface that made it, and the admin adds it again.
       */
      expect(created[testCase.foreignKeyColumn]?.toString()).toBe(
        testCase.severitySpecs[0]!.id,
      );
      expect(created[testCase.wrongForeignKeyColumn]).toBeUndefined();

      // Never the admin's own id. This is the paging hijack in one line.
      expect(created.userId?.toString()).toBe(TARGET_USER_ID_STRING);
    });
  }

  test("every table is scoped to the user in the URL, never to the signed-in admin", async () => {
    await renderAdminPage();

    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.query["userId"]?.toString()).toBe(TARGET_USER_ID_STRING);
      expect(table.query["userId"]?.toString()).not.toBe(
        SIGNED_IN_USER_ID_STRING,
      );
    });

    /*
     * And nothing this page reads is scoped to the ADMIN instead. A read of the
     * signed-in user's own rows would be the shape of a component that had
     * quietly fallen back to "well, load MY methods then" - which is the paging
     * hijack this phase guards against, offered as a convenience.
     */
    const queriedUserIds: Array<string | undefined> =
      getListMock.mock.calls.map((call: Array<any>) => {
        return call[0].query?.userId?.toString();
      });

    expect(queriedUserIds).not.toContain(SIGNED_IN_USER_ID_STRING);
    expect(queriedUserIds).toContain(TARGET_USER_ID_STRING);
  });

  test("never reads a notification method model", async () => {
    await renderAdminPage();

    /*
     * The redesign, in one assertion.
     *
     * These nine models are readable only by the person who owns the row, and
     * that is the whole protection: the table scope pins every read to the
     * caller. Widening it so this page could fill a dropdown exposed the raw
     * email and phone, the webhook url, the push device token, the telegram chat
     * id and the verification code of every member, and no column-level guard
     * held - it could not see nested relation selects, could not see `query`,
     * and could not see columns injected after it ran.
     *
     * This asserts the REQUEST, not the render. A page that asks and is refused
     * has still been written on the assumption that it may ask, and the next
     * person to widen the scope makes it work.
     */
    const requested: Array<unknown> = requestedModelTypes();

    for (const methodModel of NOTIFICATION_METHOD_MODELS) {
      expect(requested).not.toContain(methodModel);
    }

    // Not vacuous: it does read, just not those.
    expect(requested).toContain(TeamMember);
    expect(requested).toContain(IncidentSeverity);
    expect(requested).toContain(AlertSeverity);
  });

  test("asks the server for no column of a method model either", async () => {
    await renderAdminPage();

    /*
     * The same rule as the test above, applied to the OTHER way this page could
     * reach a method row - and the way it actually did.
     *
     * `requestedModelTypes` catches a direct getList over UserSMS. It does not
     * catch a nested relation select on the RULE, which is what
     * NotificationMethodUtil.getSelectForNotificationMethods produces
     * (`{ userSms: { phone: true } }`) and what this table used to ask for in
     * both its `selectMoreFields` and its method column. That select reaches the
     * raw phone number through UserNotificationRule - a table an administrator
     * IS allowed to read, and which is deliberately not row-scoped for them -
     * and the permission machinery permits it at every step: the nested key is
     * checked against the rule's own `userSms` column, whose read list is
     * [Permission.CurrentUser] and CurrentUser is auto-granted to every
     * authenticated caller; then `canReadOnRelationQuery: true` on UserSMS.phone
     * short-circuits the related model's own read list entirely.
     *
     * So the readiness card masked every identifier and the table one card below
     * printed them in full.
     */
    for (const table of capturedTables) {
      const projection: Array<string> = Object.keys(table.selectMoreFields);

      for (const column of table.columns) {
        projection.push(...Object.keys(column.field || {}));
      }

      for (const relation of METHOD_RELATION_KEYS) {
        expect(projection).not.toContain(relation);
      }

      /*
       * The ids instead - which carry nothing, are admin-readable by design, and
       * are what correlate a rule with the masked readiness entry.
       */
      expect(projection).toContain("userSmsId");
      expect(projection).toContain("userEmailId");
      expect(projection).toContain("isOptOut");
    }
  });

  test("labels a listed rule with the masked identifier, not the raw one", async () => {
    await renderAdminPage();

    const methodColumn: CapturedColumn = columnNamed(
      capturedTables[0]!,
      "Notification Method",
    );

    const rule: UserNotificationRule = new UserNotificationRule();
    rule.userSmsId = new ObjectID(SMS_METHOD_ID);
    rule.notifyAfterMinutes = 5;

    const { container } = render(methodColumn.getElement!(rule));

    /*
     * End to end: the page never read UserSMS, yet the cell still names the
     * method the rule pages - because the id it DID read is matched back onto
     * the masked readiness entry. That is the whole mechanism in one row.
     */
    expect(container.textContent).toContain(MASKED_PHONE);
    expect(container.textContent).not.toContain(RAW_PHONE);
    expect(container.textContent).not.toMatch(UNMASKED_PHONE_PATTERN);
  });

  test("builds the rule form's method dropdown out of the masked readiness payload", async () => {
    await renderAdminPage();

    capturedTables.forEach((table: CapturedTableProps) => {
      /*
       * Masked label, real foreign key. The admin picks "SMS: +1 ••• ••• 4821"
       * and the form submits `userSmsId`, so the page can point a rule at a
       * device whose number it was never told.
       */
      expect(methodOptionsFor(table)).toEqual([
        {
          label: `Email: ${MASKED_EMAIL}`,
          value: EMAIL_METHOD_ID,
          ...NotificationMethodUtil.TRANSLATED_LABEL_OPTION,
        },
        {
          label: `SMS: ${MASKED_PHONE}`,
          value: SMS_METHOD_ID,
          ...NotificationMethodUtil.TRANSLATED_LABEL_OPTION,
        },
      ]);
    });
  });

  test("the dropdown withholds the unverified method", async () => {
    await renderAdminPage();

    const values: Array<string> = methodOptionsFor(capturedTables[0]!).map(
      (option: { label: string; value: string }) => {
        return option.value;
      },
    );

    /*
     * Telegram is unverified in the fixture. The self-serve pages filter
     * `isVerified: true` in their own queries, so offering it here would be the
     * two surfaces disagreeing about what is pickable - and a rule pointed at an
     * unverified device pages nothing at all.
     */
    expect(values).not.toContain(TELEGRAM_METHOD_ID);
  });

  /*
   * A number an administrator added, not verified yet (#12627): readiness
   * says whether this server pages it before it is verified (#11265), and
   * the page offers it exactly then - saying under its name that it is
   * unverified, in the words the member's Notification Methods use.
   */
  const ADMIN_CALL_METHOD_ID: string = "60000000-0000-4000-8000-000000000004";

  const adminAddedCallMethod: (isUsableUnverified: boolean) => JSONObject = (
    isUsableUnverified: boolean,
  ): JSONObject => {
    return {
      ...methodJson({
        methodId: ADMIN_CALL_METHOD_ID,
        methodType: "Call",
        maskedIdentifier: MASKED_PHONE,
        isVerified: false,
        leakedRawValue: RAW_PHONE,
      }),
      isAddedByAdmin: true,
      isUsableUnverified: isUsableUnverified,
    };
  };

  test("the dropdown offers a number an admin added that the server pages before it is verified, saying it is unverified, and a rule created on it points at it (#12627)", async () => {
    respondWithReadiness(
      readinessJson({
        methods: [VERIFIED_EMAIL_METHOD, adminAddedCallMethod(true)],
      }),
    );

    await renderAdminPage();

    capturedTables.forEach((table: CapturedTableProps) => {
      expect(methodOptionsFor(table)).toEqual([
        {
          label: `Email: ${MASKED_EMAIL}`,
          value: EMAIL_METHOD_ID,
          ...NotificationMethodUtil.TRANSLATED_LABEL_OPTION,
        },
        {
          label: `Phone call: ${MASKED_PHONE}`,
          value: ADMIN_CALL_METHOD_ID,
          description: "Added by admin · Active (Unverified)",
          ...NotificationMethodUtil.TRANSLATED_LABEL_OPTION,
        },
      ]);
    });

    const created: UserNotificationRule =
      await capturedTables[0]!.onBeforeCreate(new UserNotificationRule(), {
        notificationMethod: ADMIN_CALL_METHOD_ID,
      });

    expect(methodColumnsSet(created)).toEqual([
      { column: "userCallId", value: ADMIN_CALL_METHOD_ID },
    ]);
    expect(created.userId?.toString()).toBe(TARGET_USER_ID_STRING);
  });

  test("the dropdown withholds that number where the server does not page it before it is verified (#12627)", async () => {
    respondWithReadiness(
      readinessJson({
        methods: [VERIFIED_EMAIL_METHOD, adminAddedCallMethod(false)],
      }),
    );

    await renderAdminPage();

    const values: Array<string> = methodOptionsFor(capturedTables[0]!).map(
      (option: { label: string; value: string }) => {
        return option.value;
      },
    );

    expect(values).toEqual([EMAIL_METHOD_ID]);

    const created: UserNotificationRule =
      await capturedTables[0]!.onBeforeCreate(new UserNotificationRule(), {
        notificationMethod: ADMIN_CALL_METHOD_ID,
      });

    expect(methodColumnsSet(created)).toEqual([]);
  });

  test("a rule created from that dropdown points at the method's own column", async () => {
    await renderAdminPage();

    const created: UserNotificationRule =
      await capturedTables[0]!.onBeforeCreate(new UserNotificationRule(), {
        notificationMethod: SMS_METHOD_ID,
      });

    /*
     * The nine foreign keys are mutually exclusive, and writing an SMS id into
     * `userEmailId` would page an address instead of a phone without erroring
     * anywhere, so the whole set is asserted rather than the one column.
     */
    expect(methodColumnsSet(created)).toEqual([
      { column: "userSmsId", value: SMS_METHOD_ID },
    ]);
    expect(created.userId?.toString()).toBe(TARGET_USER_ID_STRING);
  });

  test("with readiness unavailable the dropdown is empty rather than fetched", async () => {
    apiGetMock.mockResolvedValue(
      new HTTPErrorResponse(500, { message: "readiness is down" }, {}) as never,
    );

    await renderAdminPage();

    /*
     * The failure mode this seam had to be designed around. Readiness is the
     * only source of methods here, so when it is down there are none to offer -
     * and "then read the models directly" is not a fallback, it is nine refused
     * requests that would replace the rule tables with an error page. The rules
     * stay editable; only the method choice is missing.
     */
    for (const methodModel of NOTIFICATION_METHOD_MODELS) {
      expect(requestedModelTypes()).not.toContain(methodModel);
    }

    capturedTables.forEach((table: CapturedTableProps) => {
      expect(methodOptionsFor(table)).toEqual([]);
      expect(table.isCreateable).toBe(true);
    });
  });

  test("keeps the severity id in every preferences key and namespaces the admin surface away from user settings", async () => {
    await renderAdminPage();

    const adminKeys: Array<string> = capturedTables.map(
      (table: CapturedTableProps) => {
        return table.userPreferencesKey;
      },
    );

    for (const testCase of RULE_TYPE_CASES) {
      const keys: Array<string> = tablesFor(testCase.ruleType).map(
        (table: CapturedTableProps) => {
          return table.userPreferencesKey;
        },
      );

      testCase.severitySpecs.forEach((spec: SeveritySpec, index: number) => {
        expect(keys[index]).toBe(
          `${ADMIN_PREFERENCES_PREFIX}-${testCase.ruleType}-${spec.id}`,
        );
      });
    }

    /*
     * Eight tables across one route's tabs. Two sharing a key would share a
     * stored page size and a slice of the URL state, so paging one would
     * repaginate the other - invisible to the type checker, and the reason the
     * id is in there.
     */
    expect(new Set(adminKeys).size).toBe(8);

    cleanup();

    const selfServeKeys: Array<string> = [];

    for (const testCase of RULE_TYPE_CASES) {
      capturedTables = [];
      await renderSelfServePage(testCase.kind);

      capturedTables.forEach((table: CapturedTableProps) => {
        selfServeKeys.push(table.userPreferencesKey);
      });

      cleanup();
    }

    /*
     * And the admin surface has to be namespaced away from the self-serve one,
     * because both render the same component against the same rule types: a
     * shared prefix would make paging your own Sev 1 table repaginate the admin
     * table you last had open for a colleague.
     */
    expect(new Set([...adminKeys, ...selfServeKeys]).size).toBe(16);
  });

  test("never mounts a table over a notification method model", async () => {
    await renderAdminPage();

    /*
     * The structural form of "an admin may not add a method for somebody else".
     * A CRUD table over UserEmail or UserSMS is how that capability would
     * actually arrive - not as a sentence somebody deleted, but as one more
     * ModelTable next to the four that are meant to be here.
     */
    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.modelType).toBe(UserNotificationRule);
    });
  });
});

describe("your own On-Call Rules page, tab by tab", () => {
  for (const testCase of RULE_TYPE_CASES) {
    describe(testCase.label, () => {
      test("enumerates its own severity model and never the other one", async () => {
        await renderSelfServePage(testCase.kind);

        const requestedModelTypes: Array<unknown> = getListMock.mock.calls.map(
          (call: Array<any>) => {
            return call[0].modelType;
          },
        );

        expect(requestedModelTypes).toContain(testCase.severityModelType);
        expect(requestedModelTypes).not.toContain(
          testCase.wrongSeverityModelType,
        );
      });

      test("filters, creates and stores preferences exactly as it did before", async () => {
        await renderSelfServePage(testCase.kind);

        getCapturedTables().forEach(
          (table: CapturedTableProps, index: number): void => {
            const spec: SeveritySpec = testCase.severitySpecs[index]!;

            expect(table.query["ruleType"]).toBe(testCase.ruleType);
            expect(table.query["projectId"]?.toString()).toBe(
              PROJECT_ID_STRING,
            );
            expect(table.query["userId"]?.toString()).toBe(
              SIGNED_IN_USER_ID_STRING,
            );
            expect(table.query[testCase.foreignKeyColumn]?.toString()).toBe(
              spec.id,
            );
            expect(Object.keys(table.query)).not.toContain(
              testCase.wrongForeignKeyColumn,
            );

            // The prefix the deleted pages used, character for character.
            expect(table.userPreferencesKey).toBe(
              `${SELF_SERVE_PREFERENCES_PREFIX}-${testCase.ruleType}-${spec.id}`,
            );
          },
        );

        const created: UserNotificationRule =
          await getCapturedTables()[0]!.onBeforeCreate(
            new UserNotificationRule(),
            {
              notificationMethod: undefined,
            },
          );

        expect(created.ruleType).toBe(testCase.ruleType);
        expect(created.userId?.toString()).toBe(SIGNED_IN_USER_ID_STRING);
        expect(created.projectId?.toString()).toBe(PROJECT_ID_STRING);
        expect(created[testCase.foreignKeyColumn]?.toString()).toBe(
          testCase.severitySpecs[0]!.id,
        );
        expect(created[testCase.wrongForeignKeyColumn]).toBeUndefined();
      });

      test("titles each card by its severity, says what it is for, and keeps the table contract", async () => {
        await renderSelfServePage(testCase.kind);

        getCapturedTables().forEach(
          (table: CapturedTableProps, index: number): void => {
            const spec: SeveritySpec = testCase.severitySpecs[index]!;

            /*
             * The severity, as the project named it, rather than a sentence
             * around it: the tab says which kind of rule the cards are for.
             */
            expect(renderCardTitle(table)).toBe(spec.name);
            expect(table.cardProps.description).toBe(testCase.ownDescription);

            /*
             * The rest of the contract the copies carried, plus the one thing
             * that deliberately changed: `isEditable` is now on. It was
             * hardcoded false, which made the row editor unreachable from every
             * one of these surfaces - so opening `notifyAfterMinutes` to update
             * bought nothing anybody could click, and changing a delay meant
             * deleting the rule and adding it back, a window during which the
             * user is not paged at all. The edit form is not "empty" as the
             * previous note assumed: it carries exactly the columns the model's
             * update access control accepts.
             */
            expect(table.isCreateable).toBe(true);
            /*
             * DELIBERATELY false. The built-in delete is switched off on these
             * tables because deleting a notification rule now goes through the
             * impact confirmation, which names how many rules disappear and
             * which severity cells lose their last delivering rule. ModelTable's
             * own dialog cannot carry that, so the guard supplies its own action
             * button instead and this flag stays off.
             *
             * If this ever reads true again, the stock "are you sure" is back and
             * a responder can delete their last rule for a severity without being
             * told - which is the failure the guard exists to prevent.
             */
            expect(table.isDeleteable).toBe(false);
            expect(table.isEditable).toBe(true);
            expect(table.createVerb).toBe("Add");
            expect(table.sortBy).toBe("notifyAfterMinutes");
            expect(table.sortOrder).toBe(SortOrder.Ascending);
            expect(table.id).toBe("notification-rules");
            expect(table.name).toBe(
              `User Settings > Notification Rules > ${spec.name}`,
            );
            expect(table.noItemsMessage).toBe(NO_ITEMS_MESSAGE);

            /*
             * And the form copy stays in the first person here, because on
             * your own page it is true. `singularName` is left unset so the
             * modal, the create button and the delete confirmation keep saying
             * "Notification Rule" exactly as they always have.
             */
            expect(table.singularName).toBeUndefined();
            expect(formFieldFor(table, "notifyAfterMinutes").title).toBe(
              "Notify me after",
            );
            expect(formFieldFor(table, "notificationMethod").description).toBe(
              "How do you want to be notified?",
            );
          },
        );
      });
    });
  }
});

describe("a member's page says whose rules each card is about", () => {
  for (const testCase of RULE_TYPE_CASES) {
    test(`${testCase.label} cards are titled by severity and name the member`, async () => {
      await renderAdminPage();

      const tables: Array<CapturedTableProps> = tablesFor(testCase.ruleType);

      expect(tables).toHaveLength(testCase.severitySpecs.length);

      tables.forEach((table: CapturedTableProps, index: number): void => {
        expect(renderCardTitle(table)).toBe(
          testCase.severitySpecs[index]!.name,
        );
        expect(table.cardProps.description).toBe(testCase.memberDescription);
      });
    });
  }

  test("your own row in Users speaks in the first person, as your settings do", async () => {
    jest
      .spyOn(UserUtil, "getUserId")
      .mockReturnValue(new ObjectID(TARGET_USER_ID_STRING));

    await renderAdminPage();

    for (const testCase of RULE_TYPE_CASES) {
      for (const table of tablesFor(testCase.ruleType)) {
        expect(table.cardProps.description).toBe(testCase.ownDescription);
      }
    }
  });
});

describe("the on-behalf-of banner", () => {
  test("names the person being edited and says the change is recorded and disclosed", async () => {
    const container: HTMLElement = await renderAdminPage();

    expect(container.textContent).toContain(
      `You are editing on behalf of ${TARGET_USER_NAME}`,
    );

    /*
     * Said before the click, not after. The promise itself is kept by the
     * server - UserNotificationRuleService notifies the owner of every write
     * made by anybody else, off the server-resolved actor - but an admin should
     * know that their colleague is about to get an email before they start.
     */
    expect(container.textContent).toContain("recorded in the audit log");
    expect(container.textContent).toContain(
      `${TARGET_USER_FIRST_NAME} is notified of it`,
    );
  });

  test("a viewer who may read but not edit is told so, and gets no add or remove controls", async () => {
    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([Permission.ReadProjectUserNotificationRule]);

    const container: HTMLElement = await renderAdminPage();

    expect(container.textContent).toContain(
      `You are viewing ${TARGET_USER_NAME}`,
    );
    expect(container.textContent).toContain("Edit User Notification Rules");
    expect(container.textContent).not.toContain("editing on behalf of");

    /*
     * A convenience over the server's own check, never a substitute: the API
     * would refuse these writes anyway, so the page declines to draw buttons
     * that exist only to be rejected. All three affordances move together,
     * because they are one question - may this person rewrite how somebody
     * else gets paged? - and the server answers it once.
     */
    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.isCreateable).toBe(false);
      expect(table.isDeleteable).toBe(false);
      expect(table.isEditable).toBe(false);
    });
  });

  test("a Project Owner keeps the controls even without the granular permission", async () => {
    /*
     * Existing teams are seeded with ROLES, never with individual granular
     * permissions, so a permission introduced in this release is held by nobody
     * until an administrator grants it. A page that checked only
     * EditProjectUserNotificationRule would be dead on arrival for every project
     * that already exists - its owner would open this page and be refused.
     */
    jest
      .spyOn(PermissionUtil, "getAllPermissions")
      .mockReturnValue([Permission.ProjectOwner]);

    await renderAdminPage();

    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.isCreateable).toBe(true);
      expect(table.isDeleteable).toBe(true);
    });
  });

  test("reading your own page never claims you are acting on somebody's behalf", async () => {
    jest
      .spyOn(UserUtil, "getUserId")
      .mockReturnValue(new ObjectID(TARGET_USER_ID_STRING));
    jest.spyOn(PermissionUtil, "getAllPermissions").mockReturnValue([]);

    const container: HTMLElement = await renderAdminPage();

    expect(container.textContent).toContain(
      "This is your own on-call configuration.",
    );
    expect(container.textContent).not.toContain("on behalf of");

    /*
     * And a member with no admin permission at all still edits their own rules
     * here, exactly as they would in User Settings - the ownership branch of
     * the permission check, which is the one every ordinary member walks.
     */
    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.isCreateable).toBe(true);
    });
  });

  test("a member with no permission is refused, and the page reads nothing about the user", async () => {
    jest.spyOn(PermissionUtil, "getAllPermissions").mockReturnValue([]);

    renderSection(TARGET_USER_ID_STRING, <AdminOnCallSection />);

    expect(
      await screen.findByText(/do not have permission to view this user/),
    ).toBeInTheDocument();

    /*
     * Not merely "no tables drawn": no request issued either. A refused page
     * that still fetches a colleague's readiness has already disclosed the
     * thing it declined to render.
     */
    expect(capturedTables).toHaveLength(0);
    expect(apiGetMock).not.toHaveBeenCalled();
    expect(getListMock).not.toHaveBeenCalled();
  });

  test("survives a readiness outage with the repair still on offer", async () => {
    apiGetMock.mockResolvedValue(
      new HTTPErrorResponse(500, { message: "readiness is down" }, {}) as never,
    );

    const container: HTMLElement = await renderAdminPage();

    expect(container.textContent).toContain("readiness is down");
    expect(container.textContent).toContain(
      `You are editing on behalf of ${TARGET_USER_NAME}`,
    );

    /*
     * Readiness is a computed opinion; the rules underneath remain perfectly
     * editable without it. Folding the two into one state would let a readiness
     * outage take away the repair this page exists to offer.
     */
    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.isCreateable).toBe(true);
    });

    /*
     * And it must not invent a diagnosis out of a failed request. An unreported
     * coverage matrix and a matrix full of holes look identical once drawn, and
     * only one of them is a reason to go and add rules - so a failed readiness
     * read says so rather than rendering an empty grid.
     */
    expect(container.textContent).toContain("Coverage could not be loaded");
    expect(container.textContent).not.toContain(
      "has no notification methods at all",
    );
  });
});

describe("methods are a page of their own now, not a card on this one", () => {
  /*
   * WHAT THIS BLOCK USED TO SAY, AND WHY IT NO LONGER DOES.
   *
   * It asserted that an administrator was offered NO control for adding a
   * notification method to somebody else's account: a masked, read-only list
   * and a prefilled "please add one yourself" email. That was correct for what
   * the server could do at the time - the nine method models are scoped to
   * their owner and the attempt to widen them leaked every raw column behind
   * them - but it left the commonest broken responder, a new joiner with no
   * method at all, fixable by nobody but themselves.
   *
   * An administrator can now add one, through a narrow server-side capability
   * that never hands them the row, and CANNOT MAKE IT LIVE: the method is
   * written unverified, the code goes to the device, and every verify endpoint
   * refuses a caller who is not the row's owner. That capability and its
   * limits are tested in AdminUserNotificationMethodsPage.test.tsx and in the
   * server suites; what matters HERE is that the rule surfaces did not quietly
   * inherit it.
   */
  test("the readiness page no longer carries the method list", async () => {
    const container: HTMLElement = await renderAdminPage();

    /*
     * The masked identifiers are what the RULE dropdown is built from, so they
     * are still in the section's props - but the standing list of a colleague's
     * devices belongs on the page that manages them, not under a diagnosis.
     */
    expect(
      screen.queryByTestId("admin-notification-method-list"),
    ).not.toBeInTheDocument();

    expect(container.textContent).not.toContain(
      "Identifiers are masked and cannot be edited from here",
    );
  });

  test("points at the page that does manage them", async () => {
    const container: HTMLElement = await renderAdminPage();

    /*
     * A diagnosis with no route to the repair is how the single page this
     * replaced came to be scrolled past. The readiness page names every page
     * that can change the answer it just gave.
     */
    expect(container.textContent).toContain("Notification methods");
    // The person's own rules, by their page's name (#6817).
    expect(container.textContent).toContain("How to Reach Me");

    /*
     * One entry for the rules, not one per kind: they are one page with a tab
     * per kind now, and four links to it would be four ways to say one thing.
     */
    for (const retiredTitle of [
      "Incident on-call rules",
      "Incident episode on-call rules",
      "Alert on-call rules",
      "Alert episode on-call rules",
    ]) {
      expect(container.textContent).not.toContain(retiredTitle);
    }

    /*
     * The rules tabs below open with a definition of the same words - a
     * button that explains them, not a link - so the entry is the one the
     * words sit in an anchor for, and there is exactly one of those.
     */
    const rulesLinks: Array<HTMLAnchorElement> = screen
      .getAllByText("How to Reach Me")
      .map((element: HTMLElement): HTMLAnchorElement | null => {
        return element.closest("a");
      })
      .filter((link: HTMLAnchorElement | null): link is HTMLAnchorElement => {
        return link !== null;
      });

    expect(rulesLinks).toHaveLength(1);

    const rulesLink: HTMLAnchorElement = rulesLinks[0]!;

    expect(rulesLink.getAttribute("href")).toBe(
      `/dashboard/${PROJECT_ID_STRING}/users/${TARGET_USER_ID_STRING}/on-call-rules`,
    );
    expect(container.textContent).toContain(
      `How ${TARGET_USER_FIRST_NAME} is notified, for each severity, when an incident, an alert or one of their episodes is assigned to them.`,
    );
  });

  test("the rule tables stay editable for a user with no method at all", async () => {
    respondWithReadiness(NO_METHODS_READINESS);

    await renderAdminPage();

    /*
     * A responder with no verified method still needs rules waiting for the
     * moment one is added - by them, or now by an admin on the methods page.
     * Folding "cannot be reached" into "cannot be configured" would make the
     * broken case the one that is hardest to repair.
     */
    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.isCreateable).toBe(true);
      expect(table.isDeleteable).toBe(true);
      expect(table.modelType).toBe(UserNotificationRule);
    });
  });

  test("still asks the reader to chase the one thing an admin cannot do", async () => {
    respondWithReadiness(NO_METHODS_READINESS);

    await renderAdminPage();

    const href: string = mailtoHrefIn(cardNamed("On-call readiness"));

    expect(href).toContain(TARGET_LOGIN_EMAIL);
    expect(href).toContain("notification-methods");

    /*
     * The draft's ask moved with the capability. An admin can add a method now,
     * so asking the responder to add one would be asking them to do work that
     * has already been offered to the admin; what is still theirs alone is
     * VERIFYING it, because the code goes to their device.
     */
    expect(href).toContain(
      "only you can verify the device or address it sends to",
    );

    /*
     * And it has to say what is actually wrong, or it is a form letter. With no
     * method at all the consequence is not a late page, it is no page.
     */
    expect(href).toContain("dropped");
  });
});

/*
 * The coverage grid is shared code now.
 *
 * CoverageMatrix, CoverageModel and buildCoverageModel started module-private
 * inside Pages/OnCallDuty/Readiness.tsx; this page imported them from a
 * Components path that did not exist, so it could not compile at all. They live
 * in Components/OnCallPolicy/Readiness/CoverageMatrix now and both surfaces
 * import them from there - which is the only arrangement in which "see the gap
 * on the readiness page, fix it here" cannot become two different opinions about
 * what a gap is.
 *
 * The assertions below are about the property that mattered enough to build the
 * model around it: incident severities and alert severities are DISJOINT id
 * sets, so one shared axis draws cells that can never exist and a reader cannot
 * tell an impossible cell from a real hole.
 */
describe("the coverage grid, now shared with the readiness page", () => {
  test("draws one matrix per severity kind", async () => {
    await renderAdminPage();

    expect(matrixFor("Incident severities")).toBeInTheDocument();
    expect(matrixFor("Alert severities")).toBeInTheDocument();
  });

  test("neither kind's severities appear under the other kind's columns", async () => {
    await renderAdminPage();

    const incidentMatrix: HTMLElement = matrixFor("Incident severities");
    const alertMatrix: HTMLElement = matrixFor("Alert severities");

    expect(
      within(incidentMatrix).getByText(INCIDENT_SEVERITY_ONE_NAME),
    ).toBeInTheDocument();
    expect(
      within(incidentMatrix).queryByText(ALERT_SEVERITY_ONE_NAME),
    ).toBeNull();

    expect(
      within(alertMatrix).getByText(ALERT_SEVERITY_ONE_NAME),
    ).toBeInTheDocument();
    expect(
      within(alertMatrix).queryByText(INCIDENT_SEVERITY_ONE_NAME),
    ).toBeNull();
  });

  test("marks the severity with no rule as a gap rather than as covered", async () => {
    await renderAdminPage();

    const incidentMatrix: HTMLElement = matrixFor("Incident severities");

    /*
     * The fixture gives Sev One a rule and Sev Two none, so exactly one cell in
     * this matrix is a hole. Counting by the cell's own title is what makes the
     * assertion about MEANING rather than about a class name.
     */
    expect(
      incidentMatrix.querySelectorAll('span[title^="No rule"]'),
    ).toHaveLength(1);
  });

  test("a severity-less rule type is listed apart from the grids", async () => {
    const container: HTMLElement = await renderAdminPage();

    /*
     * WHEN_USER_GOES_ON_CALL carries no severity at all. Putting it in a
     * severity grid would need a row for a severity it does not have, so it
     * belongs under its own heading.
     */
    expect(container.textContent).toContain("Shift changes");
  });
});

/*
 * The edit path.
 *
 * `isEditable` was hardcoded false on the ModelTable, so this page issued no
 * PATCH at all: the phase opened `notifyAfterMinutes` (and the nine method
 * foreign keys) to update behind the largest guard in the codebase, and bought
 * zero capability anybody could reach. These assertions are about the two halves
 * of making that real - the editor being on for exactly the viewers allowed to
 * use it, and the form offering exactly the columns the server will actually
 * accept on the update path.
 */
describe("the rules are editable, not merely addable and removable", () => {
  test("an admin gets the row editor on every table", async () => {
    await renderAdminPage();

    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.isEditable).toBe(true);
    });
  });

  test("a member editing their own rules gets it too", async () => {
    jest
      .spyOn(UserUtil, "getUserId")
      .mockReturnValue(new ObjectID(TARGET_USER_ID_STRING));
    jest.spyOn(PermissionUtil, "getAllPermissions").mockReturnValue([]);

    await renderAdminPage();

    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.isEditable).toBe(true);
    });
  });

  test("the form offers the delay, which is what the server lets an editor change", async () => {
    await renderAdminPage();

    const table: CapturedTableProps = capturedTables[0]!;
    const delayField: CapturedFormField = formFieldFor(
      table,
      "notifyAfterMinutes",
    );

    /*
     * `notifyAfterMinutes` is `update: [CurrentUser, ...admin]` on the model -
     * the one plain preference an editor may rewrite - so it has to survive
     * into the edit form. A field marked doNotShowWhenEditing here would leave
     * the editor with nothing to change and the PATCH with no columns, which
     * the API rejects outright.
     */
    expect(delayField.doNotShowWhenEditing).toBeFalsy();
  });

  test("the form withholds the method dropdown when editing, because update cannot carry it", async () => {
    await renderAdminPage();

    const methodField: CapturedFormField = formFieldFor(
      capturedTables[0]!,
      "notificationMethod",
    );

    /*
     * The dropdown is an override field: its value travels in `miscDataProps`
     * and is mapped onto one of the nine foreign keys by `onBeforeCreate`.
     * ModelForm calls that hook only for FormType.Create and BaseAPI.updateItem
     * never reads `miscDataProps`, so on the edit path the choice is discarded
     * in transit. Rendering it anyway would give an administrator a control
     * that accepts a new device, reports success, and leaves the rule paging
     * the old one - a worse outcome than not offering it.
     */
    expect(methodField.doNotShowWhenEditing).toBe(true);
    expect(methodField.overrideFieldKey).toBe("notificationMethod");
  });

  test("the form offers nothing the model refuses to update", async () => {
    await renderAdminPage();

    const keys: Array<string> = formFieldKeys(capturedTables[0]!);

    /*
     * Every one of these is `update: []` on UserNotificationRule: they are the
     * rule's ADDRESS - whose it is, what fires it, at which severity - and a
     * form that offered them would be offering to move somebody else's rule
     * onto a different person or a different severity band. The API would
     * refuse; the form does not ask.
     */
    for (const frozenColumn of [
      "userId",
      "user",
      "projectId",
      "ruleType",
      "incidentSeverityId",
      "alertSeverityId",
    ]) {
      expect(keys).not.toContain(frozenColumn);
    }
  });
});

/*
 * Three ways this page told the truth on one screen and not on another.
 */
describe("the page says the same thing at the moment of the write", () => {
  test("the modal, the create button and the delete prompt all name the person", async () => {
    await renderAdminPage();

    /*
     * ModelTable derives the modal title, the create button and the delete
     * confirmation from `singularName`, so setting it once puts the name on all
     * three. This is the fix for the banner problem: the on-behalf-of strip is
     * sticky but a modal covers it, and the modal is open at exactly the moment
     * an administrator is about to rewrite how a colleague gets paged.
     */
    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.singularName).toBe(
        `Notification Rule for ${TARGET_USER_NAME}`,
      );
    });
  });

  test("the form fields stop speaking in the first person", async () => {
    await renderAdminPage();

    const table: CapturedTableProps = capturedTables[0]!;

    expect(formFieldFor(table, "notifyAfterMinutes").title).toBe(
      `Notify ${TARGET_USER_NAME} after`,
    );
    expect(formFieldFor(table, "notificationMethod").description).toBe(
      `How should ${TARGET_USER_NAME} be notified?`,
    );

    /*
     * "Notify me after" inside a modal opened from somebody else's page reads
     * as the admin's own configuration, which is the single mistake this whole
     * surface has to prevent.
     */
    expect(formFieldFor(table, "notifyAfterMinutes").title).not.toContain(
      " me ",
    );
  });

  test("reading your own page keeps the first person", async () => {
    jest
      .spyOn(UserUtil, "getUserId")
      .mockReturnValue(new ObjectID(TARGET_USER_ID_STRING));

    await renderAdminPage();

    const table: CapturedTableProps = capturedTables[0]!;

    expect(table.singularName).toBeUndefined();
    expect(formFieldFor(table, "notifyAfterMinutes").title).toBe(
      "Notify me after",
    );
  });

  test("an opt-out row is labelled rather than left blank", async () => {
    await renderAdminPage();

    const methodColumn: CapturedColumn = columnNamed(
      capturedTables[0]!,
      "Notification Method",
    );

    const optOutRule: UserNotificationRule = new UserNotificationRule();
    optOutRule.isOptOut = true;
    optOutRule.notifyAfterMinutes = 0;

    const { container } = render(methodColumn.getElement!(optOutRule));

    /*
     * An opt-out rule carries no notification method by design, so the method
     * cell renders empty - indistinguishable from a rule whose relation failed
     * to load, and from a corrupt row. An administrator who reads a blank as
     * broken deletes it, which silently turns paging back on for somebody who
     * asked for silence.
     */
    expect(container.textContent).toContain("Muted");
    expect(container.textContent).not.toBe("");
  });

  test("an ordinary rule is not labelled as muted", async () => {
    await renderAdminPage();

    const methodColumn: CapturedColumn = columnNamed(
      capturedTables[0]!,
      "Notification Method",
    );

    const plainRule: UserNotificationRule = new UserNotificationRule();
    plainRule.notifyAfterMinutes = 5;

    const { container } = render(methodColumn.getElement!(plainRule));

    expect(container.textContent).not.toContain("Muted");
  });

  test("the opt-out row is selected for, or the label could never fire", async () => {
    await renderAdminPage();

    /*
     * The cell can only branch on a column the table actually asked the API
     * for. Without this the flag arrives undefined on every row and every
     * opt-out renders blank again - the defect restored, with a passing-looking
     * component.
     */
    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.selectMoreFields["isOptOut"]).toBe(true);
    });
  });

  test("the empty state promises a fallback only where the project has one", async () => {
    await renderAdminPage();

    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.noItemsMessage).toContain(
        "fall back to whatever verified method they have",
      );
    });
  });

  test("with the fallback switched off it says the pages are dropped instead", async () => {
    const project: Project = new Project();
    project.disableOnCallNotificationFallback = true;
    getItemMock.mockResolvedValue(project as never);

    await renderAdminPage();

    /*
     * The same hole means two different things depending on one project
     * setting, and this page already prints a banner about it - so promising a
     * fallback in the empty state underneath was the page contradicting itself
     * on one screen. With the switch off a missing rule is not a late page, it
     * is no page.
     */
    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.noItemsMessage).toContain("dropped");
      expect(table.noItemsMessage).not.toContain("fall back to whatever");
    });
  });

  test("when the setting cannot be read it claims neither outcome", async () => {
    apiGetMock.mockResolvedValue(
      new HTTPErrorResponse(500, { message: "readiness is down" }, {}) as never,
    );

    await renderAdminPage();

    /*
     * A failed read is not a project with the fallback off. Saying "your pages
     * are dropped" because a request timed out is a specific and possibly false
     * claim, and saying they fall back is the comforting version of the same
     * mistake.
     */
    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.noItemsMessage).toContain("could not be read");
      expect(table.noItemsMessage).not.toContain("dropped");
      expect(table.noItemsMessage).not.toContain("fall back to whatever");
    });
  });
});

describe("no unmasked identifier reaches the DOM", () => {
  type AssertNoRawIdentifiersFunction = (container: HTMLElement) => void;

  const assertNoRawIdentifiers: AssertNoRawIdentifiersFunction = (
    container: HTMLElement,
  ): void => {
    /*
     * innerHTML rather than textContent, because a leak is just as real in an
     * href, a title or a data attribute as it is in visible copy.
     */
    for (const raw of ALL_RAW_IDENTIFIERS) {
      expect(container.innerHTML).not.toContain(raw);
    }

    /*
     * The scan above catches the planted values by name; these two catch the
     * shape, so an identifier this file never thought of is caught too.
     */
    expect(container.textContent || "").not.toMatch(UNMASKED_EMAIL_PATTERN);
    expect(container.textContent || "").not.toMatch(UNMASKED_PHONE_PATTERN);
  };

  test("the admin rule surfaces render no identifier at all", async () => {
    const container: HTMLElement = await renderAdminPage();

    /*
     * Not vacuous: readiness DID hand this section three methods, and their
     * masked labels are on the rule dropdown's props a few tests below. What
     * the rule surfaces render is none of them - the standing list of somebody
     * else's devices belongs on the page that manages them, and a page that
     * prints a colleague's channels under a diagnosis was one of the reasons
     * the old combined page was too long to read.
     */
    expect(capturedTables.length).toBeGreaterThan(0);
    expect(methodOptionsFor(capturedTables[0]!).length).toBeGreaterThan(0);

    expect(container.textContent).not.toContain(MASKED_EMAIL);
    expect(container.textContent).not.toContain(MASKED_PHONE);

    assertNoRawIdentifiers(container);
  });

  test("an unreachable user's readiness page leaks nothing either", async () => {
    respondWithReadiness(NO_METHODS_READINESS);

    const container: HTMLElement = await renderAdminPage();

    // Not vacuous: the page really is reporting the unreachable state.
    expect(container.textContent).toContain("Unreachable");

    assertNoRawIdentifiers(container);
  });

  /*
   * The dropdown labels are not in the DOM here - ModelTable is a stub, and the
   * real one renders them only once a modal is opened - so the scans above
   * cannot see them. They are the newest path a raw identifier could travel, so
   * they are checked at the prop.
   */
  test("no dropdown label carries a raw identifier", async () => {
    await renderAdminPage();

    const labels: Array<string> = [];

    capturedTables.forEach((table: CapturedTableProps) => {
      methodOptionsFor(table).forEach(
        (option: { label: string; value: string }) => {
          labels.push(option.label);
        },
      );
    });

    // Not vacuous: there are labels, and they are the masked ones.
    expect(labels.length).toBeGreaterThan(0);
    expect(labels.join(" ")).toContain(MASKED_PHONE);

    for (const label of labels) {
      for (const raw of ALL_RAW_IDENTIFIERS) {
        expect(label).not.toContain(raw);
      }

      expect(label).not.toMatch(UNMASKED_EMAIL_PATTERN);
      expect(label).not.toMatch(UNMASKED_PHONE_PATTERN);
    }
  });

  /*
   * The mail draft is the one place a whole address is legitimate - it is the
   * mailto recipient, and it is the login email an admin can already read on
   * every other screen in the product. It must never be a notification-method
   * identifier.
   */
  test("the mail draft carries the login address and no method identifier", async () => {
    respondWithReadiness(NO_METHODS_READINESS);

    await renderAdminPage();

    const href: string = mailtoHrefIn(cardNamed("On-call readiness"));

    expect(href).toContain(TARGET_LOGIN_EMAIL);

    for (const raw of ALL_RAW_IDENTIFIERS) {
      expect(href).not.toContain(raw);
    }
  });
});
