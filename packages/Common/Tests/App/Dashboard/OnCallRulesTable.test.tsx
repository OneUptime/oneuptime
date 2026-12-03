import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, waitFor } from "@testing-library/react";
import React, { ReactElement } from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * The four kinds of on-call rule - incident, alert, incident episode, alert
 * episode - were four ~370-line page copies of one another, and are now four
 * tabs of one On-Call Rules page, each drawing one shared component with its
 * kind's props (Components/NotificationRule/OnCallRuleKinds.ts). Everything a copy-paste page got wrong loudly
 * (a compile error, a missing import) a props object gets wrong silently, and
 * two of those silent failures page real people at the wrong time:
 *
 *   - the severity FOREIGN KEY COLUMN. A rule is tied to its severity band by
 *     `incidentSeverityId` or `alertSeverityId`. Write one and filter on the
 *     other and nothing throws: the table lists rules for EVERY severity, so a
 *     Sev 4 pages exactly like a Sev 1, and rules created from that table are
 *     stamped with a column nobody reads back.
 *
 *   - the severity MODEL. It does NOT follow from the rule type the way the
 *     names suggest. The alert episode page enumerates AlertSeverity; the
 *     incident episode page enumerates IncidentSeverity. Anything that derives
 *     one of the two axes from the other gets one of those pages wrong.
 *
 * The third pin here is the stored-preferences key. It has to carry the
 * severity id because one table is rendered per severity on a single tab;
 * drop the id and paging one table repaginates every other table on the tab.
 * That is a pure-UX bug, invisible to the type checker, and it was already
 * explained in a comment in the original source - which is exactly why it is
 * asserted rather than trusted to survive the next edit.
 *
 * The fourth is where the "Notification Method" dropdown comes from, which is
 * now two different places depending on whose rules are on screen. For the
 * signed-in user it is still nine reads of the nine method models, and that
 * path is the On-Call Rules page every existing user relies on. For anybody
 * else those reads are REFUSED - the models are scoped to the person who owns
 * the device, because the columns behind them are the raw phone number, the
 * webhook bearer url, the push device token, the telegram chat id and the
 * verification code - so the caller hands the list over instead, masked. Both
 * halves are asserted here: that the self-serve path still reads what it always
 * read, and that pointing the table at somebody else reads nothing at all.
 */

const PROJECT_ID_STRING: string = "00000000-0000-4000-8000-0000000000a1";
const CURRENT_USER_ID_STRING: string = "00000000-0000-4000-8000-0000000000b1";
const OTHER_USER_ID_STRING: string = "00000000-0000-4000-8000-0000000000b2";
const SEVERITY_ONE_ID: string = "00000000-0000-4000-8000-0000000000c1";
const SEVERITY_TWO_ID: string = "00000000-0000-4000-8000-0000000000c2";

/*
 * The supplied methods. Each carries the id of its own row - which is what a
 * rule's userSmsId / userEmailId actually reference - alongside a mask in
 * exactly the shape OnCallReadinessService.maskIdentifier emits, and a raw value
 * that must never appear in a dropdown label.
 */
const SUPPLIED_SMS_ID: string = "00000000-0000-4000-8000-0000000000d1";
const SUPPLIED_EMAIL_ID: string = "00000000-0000-4000-8000-0000000000d2";
const SUPPLIED_TELEGRAM_ID: string = "00000000-0000-4000-8000-0000000000d3";
const UNKNOWN_METHOD_ID: string = "00000000-0000-4000-8000-0000000000d9";

const MASKED_SMS: string = "+1 ••• ••• 4821";
const MASKED_EMAIL: string = "j•••@example.com";
const MASKED_TELEGRAM: string = "@ja•••";

const RAW_PHONE: string = "+15551234821";

/*
 * Every method option is drawn as written, in the page's direction, as the
 * "Notification Method" column draws the same line: never looked up again,
 * and on a Persian page "پیامک: ..." and "WhatsApp: ..." both read from the
 * right. Restated rather than imported, so dropping either flag fails here.
 */
const TRANSLATED_LABEL_OPTION: {
  isUserContent: boolean;
  isInPageDirection: boolean;
} = {
  isUserContent: true,
  isInPageDirection: true,
};

/*
 * Restated rather than imported, so that changing the wording in the component
 * fails here. This string is what distinguishes "deliberately never page me for
 * this" from a row that merely looks broken, and the whole risk it guards
 * against is somebody deleting the row because the cell was blank.
 */
const OPT_OUT_LABEL: string = "Muted - notifications turned off for this rule";

/* The signed-in user's own email, which their own page IS allowed to read. */
const OWN_EMAIL_ID: string = "00000000-0000-4000-8000-0000000000e1";
const OWN_EMAIL_ADDRESS: string = "self.serve@example.com";

const getListMock: MockFunction = getJestMockFunction();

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
        return getListMock(...args);
      },
      // The headers of a read that is not a model's: whether the server pages a number (#12627).
      getCommonHeaders: () => {
        return {};
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      getUserId: () => {
        return currentUserId;
      },
      /*
       * The delete guard asks whether the viewer is a master admin before it
       * offers a Delete control at all. A stub missing this method does not
       * make the guard fail an assertion - it throws
       * "isMasterAdmin is not a function" at render, taking every test in the
       * file with it, which reads as 33 unrelated failures rather than one
       * missing stub.
       */
      isMasterAdmin: () => {
        return false;
      },
    },
  };
});

/*
 * A stand-in ModelTable that records the props it was handed. Rendering the
 * real one would drag in the pager, the facet bar and the URL state, none of
 * which this file is about - what matters is the query the table is given, the
 * row it builds on create, and the key it stores preferences under.
 */
interface CapturedFormField {
  overrideFieldKey?: string | undefined;
  dropdownOptions?: Array<{ label: string; value: string }> | undefined;
}

/*
 * A declared column. `field` is captured because ModelTable folds it into the
 * projection it sends alongside `selectMoreFields` - so a column is a REQUEST,
 * not merely a renderer, and asserting only on selectMoreFields would miss half
 * of what goes on the wire.
 */
interface CapturedColumn {
  title: string;
  field: Record<string, unknown>;
  getElement?: ((item: UserNotificationRule) => ReactElement) | undefined;
}

interface CapturedTableProps {
  userPreferencesKey: string;
  query: Record<string, ObjectID | NotificationRuleType | undefined>;
  onBeforeCreate: (
    model: UserNotificationRule,
    miscDataProps: Record<string, unknown>,
  ) => Promise<UserNotificationRule>;
  isCreateable: boolean;
  isDeleteable: boolean;
  isEditable: boolean;
  formFields: Array<CapturedFormField>;
  selectMoreFields: Record<string, unknown>;
  columns: Array<CapturedColumn>;
  cardProps: { title: ReactElement; description: string };
}

let capturedTables: Array<CapturedTableProps> = [];

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: CapturedTableProps) => {
      capturedTables.push(props);
      return null;
    },
  };
});

import { NotificationMethodChoice } from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationRule/NotificationMethodChoice";
import OnCallRulesTable from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationRule/OnCallRulesTable";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import UserSettingsOnCallRules from "../../../../App/FeatureSet/Dashboard/src/Pages/UserSettings/OnCallRules";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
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
import Color from "../../../Types/Color";
import Email from "../../../Types/Email";
import { JSONObject } from "../../../Types/JSON";
import Phone from "../../../Types/Phone";
import API from "../../../UI/Utils/API/API";
import NotificationRuleType from "../../../Types/NotificationRule/NotificationRuleType";
import OnCallRuleKind from "../../../Types/NotificationRule/OnCallRuleKind";
import ObjectID from "../../../Types/ObjectID";
import ProjectUtil from "../../../UI/Utils/Project";
import { ProjectCanSendLoader } from "../../../UI/Utils/ServerSending";
import { PROJECT_CAN_SEND_EVERYTHING } from "../../../Types/ServerSending/ProjectCanSend";
import { standInForGlobalConfig } from "../../Helpers/GlobalConfigStandIn";
import { stubDashboardCustomNotificationChannels } from "./CustomNotificationChannelsStub";

// The custom channels that are on, answered here rather than over the network: none.
beforeEach((): void => {
  stubDashboardCustomNotificationChannels();
});

// The server's global config, answered here rather than over the network.
beforeEach((): void => {
  standInForGlobalConfig();
});

/*
 * Whether this server can send email, SMS and calls (GET /project-can-send),
 * which How to Reach Me reads to mark the steps it can't send (#9446),
 * answered here rather than over the network: it can, as on OneUptime
 * Cloud. What the ladder says when it cannot is HowToReachMe's to test.
 */
beforeEach((): void => {
  jest
    .spyOn(ProjectCanSendLoader, "load")
    .mockResolvedValue({ ...PROJECT_CAN_SEND_EVERYTHING });
});

/*
 * The ten models whose rows only their owner may read. They are listed
 * together because the assertion that matters is about the SET: an admin
 * surface that reads any one of them is reading a row it is not entitled to,
 * and which one hardly matters.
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
 * What the admin surface hands over in place of those reads: a channel name, the
 * id of the row, and a mask. Telegram is unverified on purpose - the self-serve
 * path filters `isVerified: true` in nine of its ten queries, so a supplied
 * list that offered unverified methods would be the two paths disagreeing about
 * what is pickable.
 */
const SUPPLIED_METHODS: Array<NotificationMethodChoice> = [
  {
    methodType: "SMS",
    methodId: SUPPLIED_SMS_ID,
    maskedIdentifier: MASKED_SMS,
    isVerified: true,
  },
  {
    methodType: "Email",
    methodId: SUPPLIED_EMAIL_ID,
    maskedIdentifier: MASKED_EMAIL,
    isVerified: true,
  },
  {
    methodType: "Telegram",
    methodId: SUPPLIED_TELEGRAM_ID,
    maskedIdentifier: MASKED_TELEGRAM,
    isVerified: false,
  },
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

const PROJECT_ID: ObjectID = new ObjectID(PROJECT_ID_STRING);
const currentUserId: ObjectID = new ObjectID(CURRENT_USER_ID_STRING);
const OTHER_USER_ID: ObjectID = new ObjectID(OTHER_USER_ID_STRING);

type SeverityModelType = { new (): IncidentSeverity | AlertSeverity };

type BuildSeverities = (
  modelType: SeverityModelType,
) => Array<IncidentSeverity | AlertSeverity>;

const SEVERITY_ONE_COLOR: string = "#ef4444";

const buildSeverities: BuildSeverities = (
  modelType: SeverityModelType,
): Array<IncidentSeverity | AlertSeverity> => {
  return [
    { id: SEVERITY_ONE_ID, name: "Sev 1", color: SEVERITY_ONE_COLOR },
    // A severity without a colour: its card has no dot, and nothing breaks.
    { id: SEVERITY_TWO_ID, name: "Sev 2", color: "" },
  ].map((spec: { id: string; name: string; color: string }) => {
    const severity: IncidentSeverity | AlertSeverity = new modelType();
    severity._id = spec.id;
    severity.name = spec.name;
    if (spec.color) {
      severity.color = new Color(spec.color);
    }
    return severity;
  });
};

const pageProps: PageComponentProps = {
  pageRoute: new Route("/user-settings/on-call-rules"),
  currentProject: null,
  hasPaymentMethod: false,
};

/*
 * Which model each getList call asked for. The severity fetch is the only one
 * that varies between the four pages, so this is how "the right severity model
 * is used" gets asserted without reaching inside the component.
 */
type GetRequestedModelTypes = () => Array<unknown>;

const getRequestedModelTypes: GetRequestedModelTypes = (): Array<unknown> => {
  return getListMock.mock.calls.map((call: Array<any>) => {
    return call[0].modelType;
  });
};

type GetCapturedTables = () => Array<CapturedTableProps>;

/*
 * The captured list is REPLACED between tests rather than emptied in place, so a
 * closure built inside the `for` loop below would otherwise read whichever array
 * happened to be bound when the loop ran rather than the one the test is
 * filling. Going through a stable function is also what stops eslint's
 * no-loop-func from being right about it.
 */
const getCapturedTables: GetCapturedTables = (): Array<CapturedTableProps> => {
  return capturedTables;
};

type GetQueriedUserIds = () => Array<string | undefined>;

const getQueriedUserIds: GetQueriedUserIds = (): Array<string | undefined> => {
  return getListMock.mock.calls.map((call: Array<any>) => {
    return call[0].query.userId?.toString();
  });
};

/*
 * The options the create form's "Notification Method" dropdown is offering. It
 * is an override field - its value travels in `miscDataProps` rather than as a
 * column - so it is found by its override key rather than by a field name.
 */
type GetMethodOptions = (
  table: CapturedTableProps,
) => Array<{ label: string; value: string }>;

const getMethodOptions: GetMethodOptions = (
  table: CapturedTableProps,
): Array<{ label: string; value: string }> => {
  const field: CapturedFormField | undefined = table.formFields.find(
    (candidate: CapturedFormField): boolean => {
      return candidate.overrideFieldKey === "notificationMethod";
    },
  );

  if (!field) {
    throw new Error("no notification method form field");
  }

  return field.dropdownOptions || [];
};

/*
 * The nine RELATION spellings. Selecting any of these on a rule pulls columns
 * out of the method models themselves - the raw address, the raw number, the
 * telegram handle - through a table an administrator is allowed to read.
 *
 * That route is not refused, and it is worth being precise about why, because
 * "the model is owner-scoped" is the reason everybody assumes covers it and it
 * does not. SelectPermission checks the nested key against UserNotificationRule's
 * own `userEmail` column, whose read list is [Permission.CurrentUser] - and
 * CurrentUser is auto-granted to every authenticated caller. Then
 * QueryPermission.checkRelationQueryPermission sees `canReadOnRelationQuery:
 * true` on UserEmail.email and returns early without consulting UserEmail's own
 * read list at all. And a read of UserNotificationRule is deliberately NOT
 * row-scoped for an administrator, since that is what the admin surface is for.
 * Three permissive steps compose into a leak that no single one of them looks
 * like.
 */
const METHOD_RELATIONS: Array<string> = [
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

/*
 * Everything the table asks the server for about a method, from BOTH of the
 * places ModelTable builds its projection out of. Asserting on the union is the
 * point: the two are unioned on the wire, so a guard applied to one of them is
 * no guard at all.
 */
type GetMethodProjectionKeys = (table: CapturedTableProps) => Array<string>;

const getMethodProjectionKeys: GetMethodProjectionKeys = (
  table: CapturedTableProps,
): Array<string> => {
  const keys: Array<string> = Object.keys(table.selectMoreFields || {});

  for (const column of table.columns || []) {
    keys.push(...Object.keys(column.field || {}));
  }

  return keys;
};

/* The rendered "Notification Method" cell for one rule, as plain text. */
type RenderMethodCell = (
  table: CapturedTableProps,
  rule: UserNotificationRule,
) => string;

const renderMethodCell: RenderMethodCell = (
  table: CapturedTableProps,
  rule: UserNotificationRule,
): string => {
  const column: CapturedColumn | undefined = (table.columns || []).find(
    (candidate: CapturedColumn): boolean => {
      return candidate.title === "Notification Method";
    },
  );

  if (!column || !column.getElement) {
    throw new Error("no notification method column");
  }

  const { container }: { container: HTMLElement } = render(
    column.getElement(rule),
  );

  return container.textContent || "";
};

type GetMethodColumnsSet = (
  rule: UserNotificationRule,
) => Array<{ column: string; value: string }>;

/*
 * Which of the seven method foreign keys a created rule ended up carrying. The
 * assertion is always about the whole set, never about one column: a rule that
 * sets the wrong one pages the wrong device, and a rule that sets two is a shape
 * the create path has no meaning for.
 */
const getMethodColumnsSet: GetMethodColumnsSet = (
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

type RenderAndSettle = (element: ReactElement) => Promise<void>;

const renderAndSettle: RenderAndSettle = async (
  element: ReactElement,
): Promise<void> => {
  render(element);

  await waitFor(() => {
    expect(capturedTables.length).toBeGreaterThan(0);
  });
};

/*
 * The signed-in user's own On-Call Rules page (User Settings), opened on one
 * kind's tab through its address, the way every link opens it.
 */
type OwnPageAt = (kind: OnCallRuleKind) => ReactElement;

const ownPageAt: OwnPageAt = (kind: OnCallRuleKind): ReactElement => {
  const address: string = `/dashboard/${PROJECT_ID_STRING}/user-settings/on-call-rules?type=${kind}`;

  // The tabs read the open tab from the browser's address.
  window.history.replaceState({}, "", address);

  return (
    <MemoryRouter initialEntries={[address]}>
      <UserSettingsOnCallRules {...pageProps} />
    </MemoryRouter>
  );
};

// A card's title is an element: the severity's colour and name.
type RenderTitle = (table: CapturedTableProps) => HTMLElement;

const renderTitle: RenderTitle = (table: CapturedTableProps): HTMLElement => {
  const { container }: { container: HTMLElement } = render(
    table.cardProps.title,
  );

  return container;
};

interface RuleTypeCase {
  label: string;
  kind: OnCallRuleKind;
  severityModelType: SeverityModelType;
  wrongSeverityModelType: SeverityModelType;
  foreignKeyColumn: "incidentSeverityId" | "alertSeverityId";
  wrongForeignKeyColumn: "incidentSeverityId" | "alertSeverityId";
  ruleType: NotificationRuleType;
}

/*
 * Note the crossed pair in the middle two rows: the ALERT episode tab reads
 * AlertSeverity while the INCIDENT episode tab reads IncidentSeverity. That
 * crossing is the whole reason the severity model and the foreign key column
 * are two separate props, and a case table is the only shape that makes an
 * accidental re-derivation fail on exactly one row instead of passing on all
 * four.
 */
const RULE_TYPE_CASES: Array<RuleTypeCase> = [
  {
    label: "incident",
    kind: OnCallRuleKind.Incidents,
    severityModelType: IncidentSeverity,
    wrongSeverityModelType: AlertSeverity,
    foreignKeyColumn: "incidentSeverityId",
    wrongForeignKeyColumn: "alertSeverityId",
    ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT,
  },
  {
    label: "alert",
    kind: OnCallRuleKind.Alerts,
    severityModelType: AlertSeverity,
    wrongSeverityModelType: IncidentSeverity,
    foreignKeyColumn: "alertSeverityId",
    wrongForeignKeyColumn: "incidentSeverityId",
    ruleType: NotificationRuleType.ON_CALL_EXECUTED_ALERT,
  },
  {
    label: "alert episode",
    kind: OnCallRuleKind.AlertEpisodes,
    severityModelType: AlertSeverity,
    wrongSeverityModelType: IncidentSeverity,
    foreignKeyColumn: "alertSeverityId",
    wrongForeignKeyColumn: "incidentSeverityId",
    ruleType: NotificationRuleType.ON_CALL_EXECUTED_ALERT_EPISODE,
  },
  {
    label: "incident episode",
    kind: OnCallRuleKind.IncidentEpisodes,
    severityModelType: IncidentSeverity,
    wrongSeverityModelType: AlertSeverity,
    foreignKeyColumn: "incidentSeverityId",
    wrongForeignKeyColumn: "alertSeverityId",
    ruleType: NotificationRuleType.ON_CALL_EXECUTED_INCIDENT_EPISODE,
  },
];

describe("OnCallRulesTable", () => {
  beforeEach(() => {
    capturedTables = [];
    getListMock.mockReset();

    /*
     * Whichever severity model the page asks for is the one it gets back. A
     * page that asked for the wrong one would still render two tables, so the
     * assertions below check the REQUEST rather than inferring it from what
     * came back.
     */
    getListMock.mockImplementation((data: any) => {
      if (
        data.modelType === IncidentSeverity ||
        data.modelType === AlertSeverity
      ) {
        return Promise.resolve({
          data: buildSeverities(data.modelType),
          count: 2,
          skip: 0,
          limit: 2,
        });
      }

      /*
       * One real row on the self-serve path, so "the dropdown is built from the
       * models" is asserted against a label rather than against an empty list -
       * which is what every method model returned before, and which a component
       * that had stopped reading them entirely would also produce.
       */
      if (data.modelType === UserEmail) {
        const userEmail: UserEmail = new UserEmail();
        userEmail._id = OWN_EMAIL_ID;
        userEmail.email = new Email(OWN_EMAIL_ADDRESS);

        return Promise.resolve({
          data: [userEmail],
          count: 1,
          skip: 0,
          limit: 1,
        });
      }

      return Promise.resolve({ data: [], count: 0, skip: 0, limit: 0 });
    });

    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  for (const testCase of RULE_TYPE_CASES) {
    describe(`${testCase.label} rules`, () => {
      test("enumerates its own severity model and never the other one", async () => {
        await renderAndSettle(ownPageAt(testCase.kind));

        const requested: Array<unknown> = getRequestedModelTypes();

        expect(requested).toContain(testCase.severityModelType);
        expect(requested).not.toContain(testCase.wrongSeverityModelType);
      });

      test("filters each table on its own severity foreign key column", async () => {
        await renderAndSettle(ownPageAt(testCase.kind));

        expect(getCapturedTables()).toHaveLength(2);

        const severityIds: Array<string> = [SEVERITY_ONE_ID, SEVERITY_TWO_ID];

        getCapturedTables().forEach((table: CapturedTableProps, i: number) => {
          expect(table.query["ruleType"]).toBe(testCase.ruleType);
          expect(table.query["projectId"]?.toString()).toBe(PROJECT_ID_STRING);
          expect(table.query["userId"]?.toString()).toBe(
            CURRENT_USER_ID_STRING,
          );

          expect(table.query[testCase.foreignKeyColumn]?.toString()).toBe(
            severityIds[i],
          );

          /*
           * Absent, not merely undefined. A query that carries the other column
           * at all is the shape that reads as "no severity filter" once it is
           * serialised onto the wire.
           */
          expect(Object.keys(table.query)).not.toContain(
            testCase.wrongForeignKeyColumn,
          );
        });
      });

      test("stamps the same severity foreign key column on a newly created rule", async () => {
        await renderAndSettle(ownPageAt(testCase.kind));

        const created: UserNotificationRule =
          await getCapturedTables()[0]!.onBeforeCreate(
            new UserNotificationRule(),
            {
              notificationMethod: undefined,
            },
          );

        expect(created.ruleType).toBe(testCase.ruleType);
        expect(created.projectId?.toString()).toBe(PROJECT_ID_STRING);
        expect(created.userId?.toString()).toBe(CURRENT_USER_ID_STRING);

        expect(created[testCase.foreignKeyColumn]?.toString()).toBe(
          SEVERITY_ONE_ID,
        );
        expect(created[testCase.wrongForeignKeyColumn]).toBeUndefined();
      });

      test("keeps the severity id in each table's user preferences key", async () => {
        await renderAndSettle(ownPageAt(testCase.kind));

        const keys: Array<string> = getCapturedTables().map(
          (table: CapturedTableProps) => {
            return table.userPreferencesKey;
          },
        );

        expect(keys[0]).toContain(SEVERITY_ONE_ID);
        expect(keys[1]).toContain(SEVERITY_TWO_ID);
        expect(keys[0]).not.toBe(keys[1]);

        keys.forEach((key: string) => {
          expect(key).toContain(testCase.ruleType);
        });
      });
    });
  }

  test("gives every table across all four rule types a distinct preferences key", async () => {
    const keys: Array<string> = [];

    for (const testCase of RULE_TYPE_CASES) {
      capturedTables = [];
      await renderAndSettle(ownPageAt(testCase.kind));

      capturedTables.forEach((table: CapturedTableProps) => {
        keys.push(table.userPreferencesKey);
      });

      cleanup();
    }

    /*
     * Four tabs, two severities each. If any two keys collided the distinct
     * count would drop, and the two tables sharing a key would share a stored
     * page size and a slice of URL state.
     */
    expect(keys).toHaveLength(8);
    expect(new Set(keys).size).toBe(8);
  });

  /*
   * Pointed at somebody else - the admin surface.
   *
   * The rules still move with the user, but the METHODS no longer do: a read of
   * UserSMS for a colleague is refused, because the row behind the label holds
   * their raw number. Widening that scope so this dropdown could be filled was
   * tried and could not be contained, so the list is handed in already masked
   * and the table reads nothing.
   */
  type RenderForOtherUser = (
    notificationMethods?: Array<NotificationMethodChoice> | undefined,
  ) => Promise<void>;

  const renderForOtherUser: RenderForOtherUser = async (
    notificationMethods?: Array<NotificationMethodChoice> | undefined,
  ): Promise<void> => {
    await renderAndSettle(
      <OnCallRulesTable
        severityModelType={IncidentSeverity}
        severityForeignKeyColumn="incidentSeverityId"
        ruleType={NotificationRuleType.ON_CALL_EXECUTED_INCIDENT}
        userPreferencesKeyPrefix="admin-notification-rules-table"
        userId={OTHER_USER_ID}
        notificationMethods={notificationMethods}
        cardDescription="What these rules are for."
      />,
    );
  };

  test("scopes rules to the user it is given, and reads no method model for them", async () => {
    await renderForOtherUser(SUPPLIED_METHODS);

    expect(capturedTables[0]!.query["userId"]?.toString()).toBe(
      OTHER_USER_ID_STRING,
    );

    /*
     * The whole point of the redesign, in one assertion. Not "reads them and
     * shows fewer columns" - does not read them. Each of these nine models is
     * scoped to the person who owns the device, and the columns behind them are
     * the raw phone number, the webhook bearer url, the push device token, the
     * telegram chat id and the verification code. A request here is a request
     * the server refuses, and a component that issues it renders an error page
     * where the rules should be.
     */
    const requested: Array<unknown> = getRequestedModelTypes();

    for (const methodModel of NOTIFICATION_METHOD_MODELS) {
      expect(requested).not.toContain(methodModel);
    }

    expect(requested).toEqual([IncidentSeverity]);

    // Nor may it quietly fall back to reading the ADMIN's own methods instead.
    expect(getQueriedUserIds()).not.toContain(CURRENT_USER_ID_STRING);

    const created: UserNotificationRule =
      await capturedTables[0]!.onBeforeCreate(new UserNotificationRule(), {});

    expect(created.userId?.toString()).toBe(OTHER_USER_ID_STRING);
  });

  test("reads no method model even when it is handed no methods at all", async () => {
    /*
     * The readiness payload the admin page sources these from is fetched
     * asynchronously and can fail outright, so an absent list is a real state
     * rather than a caller mistake. Treating it as "then fetch them yourself"
     * would fire nine refused requests and turn this component's error state on
     * - taking the rule repair away because a DIFFERENT read failed.
     */
    await renderForOtherUser(undefined);

    const requested: Array<unknown> = getRequestedModelTypes();

    for (const methodModel of NOTIFICATION_METHOD_MODELS) {
      expect(requested).not.toContain(methodModel);
    }

    expect(capturedTables).toHaveLength(2);
    expect(getMethodOptions(capturedTables[0]!)).toEqual([]);
  });

  test("builds the dropdown from the masked methods it is handed", async () => {
    await renderForOtherUser(SUPPLIED_METHODS);

    const options: Array<{ label: string; value: string }> = getMethodOptions(
      capturedTables[0]!,
    );

    /*
     * Label from the mask, value from the method id. That pairing is the entire
     * trick: the viewer picks "SMS: +1 ••• ••• 4821" and the form submits a
     * foreign key, so the number itself is never in the page to begin with.
     */
    expect(options).toEqual([
      {
        label: `SMS: ${MASKED_SMS}`,
        value: SUPPLIED_SMS_ID,
        ...TRANSLATED_LABEL_OPTION,
      },
      {
        label: `Email: ${MASKED_EMAIL}`,
        value: SUPPLIED_EMAIL_ID,
        ...TRANSLATED_LABEL_OPTION,
      },
    ]);

    for (const option of options) {
      expect(option.label).not.toContain(RAW_PHONE);
    }

    /*
     * The unverified Telegram method is absent, which mirrors the
     * `isVerified: true` filter on eight of the nine self-serve queries. A rule
     * pointed at an unverified device is a rule that pages nothing.
     */
    expect(
      options.map((option: { label: string; value: string }) => {
        return option.value;
      }),
    ).not.toContain(SUPPLIED_TELEGRAM_ID);
  });

  test("points the created rule at the column the chosen method belongs to", async () => {
    await renderForOtherUser(SUPPLIED_METHODS);

    const created: UserNotificationRule =
      await capturedTables[0]!.onBeforeCreate(new UserNotificationRule(), {
        notificationMethod: SUPPLIED_SMS_ID,
      });

    /*
     * The nine foreign keys are mutually exclusive and nothing validates that
     * client-side, so this asserts the whole set: an SMS id written to
     * `userEmailId` would page an address rather than a phone, and would not
     * error anywhere on the way.
     */
    expect(getMethodColumnsSet(created)).toEqual([
      { column: "userSmsId", value: SUPPLIED_SMS_ID },
    ]);
  });

  test("sets no method at all for an id it was never handed", async () => {
    await renderForOtherUser(SUPPLIED_METHODS);

    const created: UserNotificationRule =
      await capturedTables[0]!.onBeforeCreate(new UserNotificationRule(), {
        notificationMethod: UNKNOWN_METHOD_ID,
      });

    /*
     * A rule with no method is refused by the server, which is the right
     * failure. The wrong one would be guessing a column for an unrecognised id -
     * that produces a rule which pages some other device and never errors.
     */
    expect(getMethodColumnsSet(created)).toEqual([]);
  });

  test("sets no method for an id the dropdown deliberately withheld", async () => {
    await renderForOtherUser(SUPPLIED_METHODS);

    const created: UserNotificationRule =
      await capturedTables[0]!.onBeforeCreate(new UserNotificationRule(), {
        notificationMethod: SUPPLIED_TELEGRAM_ID,
      });

    /*
     * The unverified method IS in the supplied list - it is shown on the methods
     * card - and is only kept out of the dropdown. Matching on the list alone
     * would let a value that was never offered become a rule anyway, so the
     * offered set and the accepted set are one predicate rather than two.
     */
    expect(getMethodColumnsSet(created)).toEqual([]);
  });

  test("asks for no method column of any method model when the table is about somebody else", async () => {
    await renderForOtherUser(SUPPLIED_METHODS);

    /*
     * The SECOND door, and the one that was open.
     *
     * "Reads no method model" is usually taken to mean "issues no getList over
     * UserEmail", which the test above already pins. But the rules table also
     * asked for `{ userEmail: { email: true }, userSms: { phone: true }, ... }`
     * as a nested select ON THE RULE, to render its "Notification Method" cell.
     * That reaches the same columns through a table an administrator may read,
     * it is not row-scoped for them, and the permission machinery lets it
     * through - see METHOD_RELATIONS above for the three steps. The admin page
     * masked every identifier on its readiness card and then printed the raw
     * ones in a table one card below.
     */
    const projection: Array<string> = getMethodProjectionKeys(
      capturedTables[0]!,
    );

    for (const relation of METHOD_RELATIONS) {
      expect(projection).not.toContain(relation);
    }

    /*
     * The ids are asked for instead, and are the mechanism rather than a
     * consolation prize: an id carries nothing, it is admin-readable by design,
     * and matching it against the masked payload is what lets the cell name a
     * method whose row was never read.
     */
    for (const foreignKey of METHOD_FOREIGN_KEYS) {
      expect(projection).toContain(foreignKey as string);
    }

    // Not vacuous - it still asks for the things the other cells need.
    expect(projection).toContain("isOptOut");
    expect(projection).toContain("notifyAfterMinutes");
  });

  test("labels somebody else's rule from the mask, never from the row", async () => {
    await renderForOtherUser(SUPPLIED_METHODS);

    const rule: UserNotificationRule = new UserNotificationRule();
    rule.userSmsId = new ObjectID(SUPPLIED_SMS_ID);

    const cell: string = renderMethodCell(capturedTables[0]!, rule);

    expect(cell).toBe(`SMS: ${MASKED_SMS}`);
    expect(cell).not.toContain(RAW_PHONE);
  });

  test("names the method behind a rule even once that method stops being verified", async () => {
    await renderForOtherUser(SUPPLIED_METHODS);

    const rule: UserNotificationRule = new UserNotificationRule();
    rule.userTelegramId = new ObjectID(SUPPLIED_TELEGRAM_ID);

    /*
     * The dropdown withholds this method, and the cell must NOT. A rule still
     * pointing at a method that has since become unverified is precisely the
     * misconfiguration an administrator opened this page to find, so hiding it
     * behind the same filter that governs the dropdown would blank out the one
     * row worth looking at.
     */
    expect(renderMethodCell(capturedTables[0]!, rule)).toBe(
      `Telegram: ${MASKED_TELEGRAM}`,
    );
  });

  test("a rule whose method is not in the payload is labelled, not left blank", async () => {
    await renderForOtherUser(SUPPLIED_METHODS);

    const rule: UserNotificationRule = new UserNotificationRule();
    rule.userCallId = new ObjectID(UNKNOWN_METHOD_ID);

    const cell: string = renderMethodCell(capturedTables[0]!, rule);

    /*
     * Readiness can be down, or the method deleted, and then the cell cannot
     * name it. Rendering nothing is the one genuinely wrong answer: a blank
     * method cell is exactly what an OPT-OUT row looks like, and the two mean
     * opposite things - "never page me here" against "paged on a device this
     * screen cannot name". An admin who reads the second as the first deletes a
     * working rule and silently stops somebody's pages.
     */
    expect(cell.length).toBeGreaterThan(0);
    expect(cell).not.toBe(OPT_OUT_LABEL);
  });

  test("an opt-out row is still labelled as muted for somebody else", async () => {
    await renderForOtherUser(SUPPLIED_METHODS);

    const rule: UserNotificationRule = new UserNotificationRule();
    (rule as unknown as Record<string, unknown>)["isOptOut"] = true;

    expect(renderMethodCell(capturedTables[0]!, rule)).toBe(OPT_OUT_LABEL);
  });

  test("the signed-in user's own table still asks for the method relations", async () => {
    /*
     * The other half of the seam, and the regression that would actually be
     * noticed: your own On-Call Rules page renders this same cell from the
     * nested relations, and reading your own address unmasked is both allowed
     * and the more useful thing to show. Narrowing the projection for
     * everybody would blank the method column on every tab of it.
     */
    await renderAndSettle(ownPageAt(OnCallRuleKind.Incidents));

    const projection: Array<string> = getMethodProjectionKeys(
      capturedTables[0]!,
    );

    for (const relation of METHOD_RELATIONS) {
      expect(projection).toContain(relation);
    }
  });

  test("the signed-in user's own table still reads the method models itself", async () => {
    /*
     * The regression surface. The settings page every existing user already
     * relies on reads their own ten models to fill this dropdown, and reading
     * your own rows is exactly what those models allow. Nothing about the admin
     * surface is a reason to change it - and an unmasked label is more use to
     * somebody looking at their own phone number than a mask of it.
     */
    await renderAndSettle(ownPageAt(OnCallRuleKind.Incidents));

    const requested: Array<unknown> = getRequestedModelTypes();

    for (const methodModel of NOTIFICATION_METHOD_MODELS) {
      expect(requested).toContain(methodModel);
    }

    expect(
      getQueriedUserIds().filter((userId: string | undefined) => {
        return userId === CURRENT_USER_ID_STRING;
      }),
    ).toHaveLength(10);

    expect(getMethodOptions(capturedTables[0]!)).toEqual([
      {
        label: `Email: ${OWN_EMAIL_ADDRESS}`,
        value: OWN_EMAIL_ID,
        ...TRANSLATED_LABEL_OPTION,
      },
    ]);

    const created: UserNotificationRule =
      await capturedTables[0]!.onBeforeCreate(new UserNotificationRule(), {
        notificationMethod: OWN_EMAIL_ID,
      });

    expect(getMethodColumnsSet(created)).toEqual([
      { column: "userEmailId", value: OWN_EMAIL_ID },
    ]);
  });

  test("a table handed methods for the signed-in user still reads their own rows", async () => {
    /*
     * The fourth corner of the seam, stated so it cannot be read the other way:
     * WHOSE rules these are decides where the methods come from, not whether a
     * list happened to be passed. The admin page renders this component for the
     * viewer's own id too, and there the supplied masks are the wrong thing to
     * show somebody about their own devices.
     */
    await renderAndSettle(
      <OnCallRulesTable
        severityModelType={IncidentSeverity}
        severityForeignKeyColumn="incidentSeverityId"
        ruleType={NotificationRuleType.ON_CALL_EXECUTED_INCIDENT}
        userPreferencesKeyPrefix="admin-notification-rules-table"
        userId={currentUserId}
        notificationMethods={SUPPLIED_METHODS}
        cardDescription="What these rules are for."
      />,
    );

    expect(getMethodOptions(capturedTables[0]!)).toEqual([
      {
        label: `Email: ${OWN_EMAIL_ADDRESS}`,
        value: OWN_EMAIL_ID,
        ...TRANSLATED_LABEL_OPTION,
      },
    ]);
  });

  test("drops the create and delete affordances when it is not editable", async () => {
    await renderAndSettle(
      <OnCallRulesTable
        severityModelType={AlertSeverity}
        severityForeignKeyColumn="alertSeverityId"
        ruleType={NotificationRuleType.ON_CALL_EXECUTED_ALERT}
        userPreferencesKeyPrefix="admin-notification-rules-table"
        userId={OTHER_USER_ID}
        isEditable={false}
        cardDescription="What these rules are for."
      />,
    );

    expect(capturedTables).toHaveLength(2);

    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.isCreateable).toBe(false);
      expect(table.isDeleteable).toBe(false);

      /*
       * Including the row editor. Leaving it on for a viewer who may not create
       * or delete would draw the one control that rewrites an existing rule for
       * exactly the person the server will refuse.
       */
      expect(table.isEditable).toBe(false);
    });
  });

  test("turns the row editor on for a viewer who may edit, along with add and remove", async () => {
    /*
     * All three affordances answer ONE question - may this person rewrite how
     * somebody gets paged? - and the server answers it once, so they move
     * together.
     *
     * The editor used to be hardcoded off, on the assumption that a notification
     * rule is only ever added and removed. That made the whole edit capability
     * inert: no PATCH was ever issued from this table, so opening
     * `notifyAfterMinutes` to update bought nothing anybody could click. The
     * delay is the single most common repair on this screen, and doing it by
     * deleting the rule and adding it back is a window during which the person
     * is not paged at all.
     */
    await renderAndSettle(ownPageAt(OnCallRuleKind.Incidents));

    capturedTables.forEach((table: CapturedTableProps) => {
      expect(table.isCreateable).toBe(true);
      /*
       * Off by design, and NOT the same thing as "cannot delete". Deleting a
       * rule goes through the impact confirmation instead - the guard supplies
       * its own action button, because ModelTable's built-in dialog cannot say
       * how many rules disappear or which severity loses its last delivering
       * rule. "Remove" in this test's name is that button, not this flag.
       */
      expect(table.isDeleteable).toBe(false);
      expect(table.isEditable).toBe(true);
    });
  });

  /*
   * A card is titled by its severity - the name the project gave it, and its
   * colour - rather than a sentence around the name: every new project's first
   * incident severity is "Critical Incident", so "<severity> incidents" would
   * read "Critical Incident incidents". The tab says which kind; the
   * description says what the card is for.
   */
  test("titles each card by its severity: the project's name and its colour", async () => {
    await renderAndSettle(ownPageAt(OnCallRuleKind.Incidents));

    const first: HTMLElement = renderTitle(capturedTables[0]!);

    expect(first.textContent).toBe("Sev 1");

    const dot: HTMLElement | null = first.querySelector(
      '[data-testid="on-call-rules-severity-title"] [aria-hidden="true"]',
    );

    expect(dot).not.toBeNull();
    expect(dot!.style.backgroundColor).toBe("rgb(239, 68, 68)");
  });

  test("a severity without a colour is titled by its name alone", async () => {
    await renderAndSettle(ownPageAt(OnCallRuleKind.Incidents));

    const second: HTMLElement = renderTitle(capturedTables[1]!);

    expect(second.textContent).toBe("Sev 2");
    expect(second.querySelector('[aria-hidden="true"]')).toBeNull();
  });

  test.each([
    [
      OnCallRuleKind.Incidents,
      "How you are notified when an incident of this severity is assigned to you while you are on call.",
    ],
    [
      OnCallRuleKind.IncidentEpisodes,
      "How you are notified when an incident episode of this severity is assigned to you while you are on call.",
    ],
    [
      OnCallRuleKind.Alerts,
      "How you are notified when an alert of this severity is assigned to you while you are on call.",
    ],
    [
      OnCallRuleKind.AlertEpisodes,
      "How you are notified when an alert episode of this severity is assigned to you while you are on call.",
    ],
  ])(
    "the %s tab says what each of its cards is for",
    async (kind: OnCallRuleKind, description: string) => {
      await renderAndSettle(ownPageAt(kind));

      expect(getCapturedTables()).toHaveLength(2);

      for (const table of getCapturedTables()) {
        expect(table.cardProps.description).toBe(description);
      }
    },
  );

  test("an empty card on your own page says what to do, about you, not 'this user'", async () => {
    await renderAndSettle(ownPageAt(OnCallRuleKind.Incidents));

    for (const table of getCapturedTables()) {
      expect(
        (table as unknown as { noItemsMessage: string }).noItemsMessage,
      ).toBe(
        "No rule for this severity yet. Add one to choose how you are notified.",
      );
    }
  });

  test("lists the severities most severe first, with their colours", async () => {
    await renderAndSettle(ownPageAt(OnCallRuleKind.Alerts));

    const severityRead: any = getListMock.mock.calls.find(
      (call: Array<any>) => {
        return call[0].modelType === AlertSeverity;
      },
    );

    expect(severityRead).toBeDefined();
    expect(severityRead[0].sort).toEqual({ order: SortOrder.Ascending });
    // Whether each is archived too: an archived one is drawn last, marked.
    expect(severityRead[0].select).toEqual({
      name: true,
      color: true,
      isArchived: true,
    });
    expect(severityRead[0].query.projectId.toString()).toBe(PROJECT_ID_STRING);
  });

  /*
   * A NUMBER AN ADMINISTRATOR ADDED, NOT VERIFIED YET (#12627). A
   * self-hosted server may page it before it is verified (#11265); then a
   * rule may name it, as a page reaches it, and the dropdown says it is
   * unverified under its name - in the words the person's Notification
   * Methods use for it. A server that does not page it never offers it.
   */
  describe("a number an administrator added, not verified yet (#12627)", () => {
    const UNVERIFIED_BUT_PAGED_DESCRIPTION: string =
      "Added by admin · Active (Unverified)";

    const SUPPLIED_ADMIN_CALL_ID: string =
      "00000000-0000-4000-8000-0000000000d4";
    const MASKED_ADMIN_CALL: string = "+1 ••• ••• 0199";

    // The signed-in user's own numbers: one an admin added, one they added.
    const OWN_ADMIN_SMS_ID: string = "00000000-0000-4000-8000-0000000000e2";
    const OWN_SELF_SMS_ID: string = "00000000-0000-4000-8000-0000000000e3";
    const OWN_ADMIN_CALL_ID: string = "00000000-0000-4000-8000-0000000000e4";

    const suppliedAdminCall: (
      isUsableUnverified: boolean,
    ) => NotificationMethodChoice = (
      isUsableUnverified: boolean,
    ): NotificationMethodChoice => {
      return {
        methodType: "Call",
        methodId: SUPPLIED_ADMIN_CALL_ID,
        maskedIdentifier: MASKED_ADMIN_CALL,
        isVerified: false,
        ...(isUsableUnverified ? { isUsableUnverified: true } : {}),
      };
    };

    let policyReads: Array<string> = [];

    /*
     * Whether this server pages such numbers, as the person's own
     * Notification Methods read answers it (GET
     * /user-notification-method-admin/user/:id).
     */
    const givenPolicy: (allow: boolean | "fails") => void = (
      allow: boolean | "fails",
    ): void => {
      policyReads = [];

      jest.spyOn(API, "get").mockImplementation((data: unknown) => {
        policyReads.push(
          (data as { url: { toString: () => string } }).url.toString(),
        );

        if (allow === "fails") {
          return Promise.resolve(
            new HTTPErrorResponse(500, { message: "down" }, {}),
          ) as never;
        }

        return Promise.resolve(
          new HTTPResponse<JSONObject>(
            200,
            { methods: [], allowUnverifiedAdminPhoneNotifications: allow },
            {},
          ),
        ) as never;
      });
    };

    const phoneRow: <TModel extends UserSMS | UserCall>(
      modelType: { new (): TModel },
      id: string,
      phone: string,
      flags: { isVerified: boolean; isAddedByAdmin: boolean },
    ) => TModel = <TModel extends UserSMS | UserCall>(
      modelType: { new (): TModel },
      id: string,
      phone: string,
      flags: { isVerified: boolean; isAddedByAdmin: boolean },
    ): TModel => {
      const row: TModel = new modelType();
      row._id = id;
      row.phone = new Phone(phone);
      row.isVerified = flags.isVerified;
      row.isAddedByAdmin = flags.isAddedByAdmin;
      return row;
    };

    // The signed-in user's numbers, beside the severities and their email.
    const givenOwnPhones: (data: {
      smses: Array<UserSMS>;
      calls: Array<UserCall>;
    }) => void = (data: {
      smses: Array<UserSMS>;
      calls: Array<UserCall>;
    }): void => {
      getListMock.mockImplementation((request: any) => {
        if (
          request.modelType === IncidentSeverity ||
          request.modelType === AlertSeverity
        ) {
          return Promise.resolve({
            data: buildSeverities(request.modelType),
            count: 2,
            skip: 0,
            limit: 2,
          });
        }

        if (request.modelType === UserEmail) {
          const userEmail: UserEmail = new UserEmail();
          userEmail._id = OWN_EMAIL_ID;
          userEmail.email = new Email(OWN_EMAIL_ADDRESS);

          return Promise.resolve({
            data: [userEmail],
            count: 1,
            skip: 0,
            limit: 1,
          });
        }

        if (request.modelType === UserSMS) {
          return Promise.resolve({
            data: data.smses,
            count: data.smses.length,
            skip: 0,
            limit: data.smses.length,
          });
        }

        if (request.modelType === UserCall) {
          return Promise.resolve({
            data: data.calls,
            count: data.calls.length,
            skip: 0,
            limit: data.calls.length,
          });
        }

        return Promise.resolve({ data: [], count: 0, skip: 0, limit: 0 });
      });
    };

    const OWN_PHONES: { smses: Array<UserSMS>; calls: Array<UserCall> } = {
      smses: [
        phoneRow(UserSMS, OWN_ADMIN_SMS_ID, "+15550199", {
          isVerified: false,
          isAddedByAdmin: true,
        }),
        phoneRow(UserSMS, OWN_SELF_SMS_ID, "+15550177", {
          isVerified: false,
          isAddedByAdmin: false,
        }),
      ],
      calls: [
        phoneRow(UserCall, OWN_ADMIN_CALL_ID, "+15550199", {
          isVerified: false,
          isAddedByAdmin: true,
        }),
      ],
    };

    const optionValues: (table: CapturedTableProps) => Array<string> = (
      table: CapturedTableProps,
    ): Array<string> => {
      return getMethodOptions(table).map(
        (option: { label: string; value: string }): string => {
          return option.value;
        },
      );
    };

    test("for somebody else, while the server pages it: offered, saying it is unverified, and a rule created on it points at it", async () => {
      await renderForOtherUser([...SUPPLIED_METHODS, suppliedAdminCall(true)]);

      const options: Array<{ label: string; value: string }> = getMethodOptions(
        capturedTables[0]!,
      );

      expect(options).toContainEqual({
        label: `Phone call: ${MASKED_ADMIN_CALL}`,
        value: SUPPLIED_ADMIN_CALL_ID,
        description: UNVERIFIED_BUT_PAGED_DESCRIPTION,
        ...TRANSLATED_LABEL_OPTION,
      });

      // A verified method says nothing more than its name.
      expect(
        options.find((option: { label: string; value: string }) => {
          return option.value === SUPPLIED_SMS_ID;
        }),
      ).toEqual({
        label: `SMS: ${MASKED_SMS}`,
        value: SUPPLIED_SMS_ID,
        ...TRANSLATED_LABEL_OPTION,
      });

      // The unverified Telegram, which nothing pages, is still withheld.
      expect(optionValues(capturedTables[0]!)).not.toContain(
        SUPPLIED_TELEGRAM_ID,
      );

      const created: UserNotificationRule =
        await capturedTables[0]!.onBeforeCreate(new UserNotificationRule(), {
          notificationMethod: SUPPLIED_ADMIN_CALL_ID,
        });

      expect(getMethodColumnsSet(created)).toEqual([
        { column: "userCallId", value: SUPPLIED_ADMIN_CALL_ID },
      ]);
    });

    test("for somebody else, while the server does not page it: neither offered nor accepted", async () => {
      await renderForOtherUser([...SUPPLIED_METHODS, suppliedAdminCall(false)]);

      expect(optionValues(capturedTables[0]!)).not.toContain(
        SUPPLIED_ADMIN_CALL_ID,
      );

      const created: UserNotificationRule =
        await capturedTables[0]!.onBeforeCreate(new UserNotificationRule(), {
          notificationMethod: SUPPLIED_ADMIN_CALL_ID,
        });

      expect(getMethodColumnsSet(created)).toEqual([]);
    });

    test("on your own page, while the server pages it: your number an admin added is offered, saying so; one you added yourself is not", async () => {
      givenOwnPhones(OWN_PHONES);
      givenPolicy(true);

      await renderAndSettle(ownPageAt(OnCallRuleKind.Incidents));

      await waitFor(() => {
        expect(
          optionValues(capturedTables[capturedTables.length - 1]!),
        ).toContain(OWN_ADMIN_SMS_ID);
      });

      const options: Array<{ label: string; value: string }> = getMethodOptions(
        capturedTables[capturedTables.length - 1]!,
      );

      expect(options).toEqual([
        {
          label: "Phone call: +15550199",
          value: OWN_ADMIN_CALL_ID,
          description: UNVERIFIED_BUT_PAGED_DESCRIPTION,
          ...TRANSLATED_LABEL_OPTION,
        },
        {
          label: `Email: ${OWN_EMAIL_ADDRESS}`,
          value: OWN_EMAIL_ID,
          ...TRANSLATED_LABEL_OPTION,
        },
        {
          label: "SMS: +15550199",
          value: OWN_ADMIN_SMS_ID,
          description: UNVERIFIED_BUT_PAGED_DESCRIPTION,
          ...TRANSLATED_LABEL_OPTION,
        },
      ]);

      // Asked once per table, about the signed-in user.
      expect(policyReads.length).toBeGreaterThan(0);
      for (const url of policyReads) {
        expect(url).toContain(
          `/user-notification-method-admin/user/${CURRENT_USER_ID_STRING}`,
        );
      }

      const created: UserNotificationRule = await capturedTables[
        capturedTables.length - 1
      ]!.onBeforeCreate(new UserNotificationRule(), {
        notificationMethod: OWN_ADMIN_SMS_ID,
      });

      expect(getMethodColumnsSet(created)).toEqual([
        { column: "userSmsId", value: OWN_ADMIN_SMS_ID },
      ]);

      // One you added yourself waits for its code: not taken either.
      const notOffered: UserNotificationRule = await capturedTables[
        capturedTables.length - 1
      ]!.onBeforeCreate(new UserNotificationRule(), {
        notificationMethod: OWN_SELF_SMS_ID,
      });

      expect(getMethodColumnsSet(notOffered)).toEqual([]);
    });

    test("on your own page, your numbers are read verified or not, with who added each", async () => {
      givenOwnPhones(OWN_PHONES);
      givenPolicy(true);

      await renderAndSettle(ownPageAt(OnCallRuleKind.Incidents));

      for (const modelType of [UserSMS, UserCall]) {
        const read: any = getListMock.mock.calls.find((call: Array<any>) => {
          return call[0].modelType === modelType;
        });

        expect(read).toBeDefined();
        expect(read[0].query["isVerified"]).toBeUndefined();
        expect(read[0].select).toEqual({
          phone: true,
          isVerified: true,
          isAddedByAdmin: true,
        });
      }
    });

    test.each([
      ["does not page them", false as boolean | "fails"],
      ["cannot be asked", "fails" as boolean | "fails"],
    ])(
      "on your own page, while the server %s: no number waiting for its code is offered",
      async (_when: string, allow: boolean | "fails") => {
        givenOwnPhones(OWN_PHONES);
        givenPolicy(allow);

        await renderAndSettle(ownPageAt(OnCallRuleKind.Incidents));

        await waitFor(() => {
          expect(policyReads.length).toBeGreaterThan(0);
        });
        await waitFor(() => {
          expect(
            optionValues(capturedTables[capturedTables.length - 1]!),
          ).toEqual([OWN_EMAIL_ID]);
        });
      },
    );

    test("on your own page, the server is not asked when no number of yours waits for its code after an admin added it", async () => {
      givenOwnPhones({
        smses: [
          phoneRow(UserSMS, OWN_SELF_SMS_ID, "+15550177", {
            isVerified: false,
            isAddedByAdmin: false,
          }),
        ],
        calls: [
          phoneRow(UserCall, OWN_ADMIN_CALL_ID, "+15550199", {
            isVerified: true,
            isAddedByAdmin: true,
          }),
        ],
      });
      givenPolicy(true);

      await renderAndSettle(ownPageAt(OnCallRuleKind.Incidents));

      await waitFor(() => {
        expect(
          optionValues(capturedTables[capturedTables.length - 1]!),
        ).toContain(OWN_ADMIN_CALL_ID);
      });

      expect(policyReads).toEqual([]);

      // A verified number reads as it always did: its name, nothing more.
      expect(
        getMethodOptions(capturedTables[capturedTables.length - 1]!).find(
          (option: { label: string; value: string }) => {
            return option.value === OWN_ADMIN_CALL_ID;
          },
        ),
      ).toEqual({
        label: "Phone call: +15550199",
        value: OWN_ADMIN_CALL_ID,
        ...TRANSLATED_LABEL_OPTION,
      });
      expect(
        optionValues(capturedTables[capturedTables.length - 1]!),
      ).not.toContain(OWN_SELF_SMS_ID);
    });
  });
});
