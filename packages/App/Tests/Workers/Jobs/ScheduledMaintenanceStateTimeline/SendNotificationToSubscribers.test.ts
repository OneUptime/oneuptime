import Monitor from "Common/Models/DatabaseModels/Monitor";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import ScheduledMaintenanceStateTimeline from "Common/Models/DatabaseModels/ScheduledMaintenanceStateTimeline";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import StatusPageGroup from "Common/Models/DatabaseModels/StatusPageGroup";
import StatusPageResource from "Common/Models/DatabaseModels/StatusPageResource";
import StatusPageSubscriber from "Common/Models/DatabaseModels/StatusPageSubscriber";
import StatusPageSubscriberNotificationTemplate from "Common/Models/DatabaseModels/StatusPageSubscriberNotificationTemplate";
import URL from "Common/Types/API/URL";
import Color from "Common/Types/Color";
import OneUptimeDate from "Common/Types/Date";
import { writeInLanguage } from "Common/Server/Utils/ServerTranslation";
import EmailColorUtil from "Common/Utils/Email/EmailColorUtil";
import Email from "Common/Types/Email";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import StatusPageSubscriberNotificationEventType from "Common/Types/StatusPage/StatusPageSubscriberNotificationEventType";
import StatusPageSubscriberNotificationMethod from "Common/Types/StatusPage/StatusPageSubscriberNotificationMethod";
import StatusPageSubscriberNotificationStatus from "Common/Types/StatusPage/StatusPageSubscriberNotificationStatus";
import { NOT_PUBLISHED_YET_SKIPPED_MESSAGE } from "Common/Types/ScheduledMaintenance/ScheduledMaintenancePublication";
import { STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE } from "Common/Types/StatusPage/StatusPageProjectBlock";
import SubscriberNotificationTemplateVariables from "Common/Types/StatusPage/SubscriberNotificationTemplateVariables";

/*
 * Scheduled maintenance state change notifications. Custom templates for this
 * event are promised every variable SubscriberNotificationTemplateVariables
 * lists for it, on every channel that compiles one: email (with the page's own
 * SMTP), SMS (with the page's own Twilio), Slack and Microsoft Teams.
 * {{scheduledMaintenanceDescription}} used to be listed but never passed, so
 * it rendered as an empty string everywhere.
 *
 * Each channel gets the values in the format it renders: HTML in the custom
 * email body (it is wrapped only by BlankTemplate), plain text in SMS and the
 * email subject, and the Markdown as written in Slack and Teams. The resource
 * list is formatted by the real StatusPageResourceUtil, so the grouped
 * resource tests see the same "<br/>" and "; " separators production does.
 */

type CronHandler = () => Promise<void>;

const mockCapturedJobs: Record<string, CronHandler> = {};

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, _options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
      },
    ),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    EXTERNAL_FAULT: {},
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("Common/Server/DatabaseConfig", () => {
  return {
    __esModule: true,
    default: { getHost: jest.fn(), getHttpProtocol: jest.fn() },
  };
});

jest.mock(
  "Common/Server/Services/ScheduledMaintenanceStateTimelineService",
  () => {
    return {
      __esModule: true,
      default: { findAllBy: jest.fn(), updateOneById: jest.fn() },
    };
  },
);

jest.mock("Common/Server/Services/ScheduledMaintenanceService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: jest.fn(),
      getScheduledMaintenanceLinkInDashboard: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/ScheduledMaintenanceFeedService", () => {
  return {
    __esModule: true,
    default: { createScheduledMaintenanceFeedItem: jest.fn() },
  };
});

jest.mock("Common/Server/Services/StatusPageResourceService", () => {
  return { __esModule: true, default: { findByMonitors: jest.fn() } };
});

jest.mock("Common/Server/Services/StatusPageSubscriberService", () => {
  return {
    __esModule: true,
    default: {
      getStatusPagesToSendNotification: jest.fn(),
      getSubscribersByStatusPage: jest.fn(),
      shouldSendNotification: jest.fn(),
      getUnsubscribeLink: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/StatusPageService", () => {
  return {
    __esModule: true,
    default: { getStatusPageURL: jest.fn() },
    Service: {
      getSubscriberEmailFooterText: jest.fn(() => {
        return "Footer text";
      }),
    },
  };
});

jest.mock(
  "Common/Server/Services/StatusPageSubscriberNotificationTemplateService",
  () => {
    return {
      __esModule: true,
      default: { getTemplateForStatusPage: jest.fn() },
      /*
       * The real substitution: {{name}} -> value. A jest.fn so the tests can
       * read the variables each channel was given; clearAllMocks keeps the
       * implementation.
       */
      Service: {
        /*
         * The real email body compile, which escapes every plain value and
         * inserts only SafeHtml ones as HTML, recorded so tests can read what
         * each email body was given (see SubscriberTemplateCompileFixtures).
         */
        compileEmailBodyTemplate: jest.fn(
          (template: string, variables: Record<string, unknown>): string => {
            return (
              jest.requireActual(
                "Common/Types/StatusPage/SubscriberNotificationTemplateCompiler",
              ) as {
                default: {
                  compileEmailBodyTemplate: (
                    template: string,
                    variables: Record<string, unknown>,
                  ) => string;
                };
              }
            ).default.compileEmailBodyTemplate(template, variables);
          },
        ),
        compileTemplate: jest.fn(
          (template: string, variables: Record<string, string>): string => {
            let compiled: string = template;
            for (const [key, value] of Object.entries(variables)) {
              compiled = compiled.replace(
                new RegExp(`{{\\s*${key}\\s*}}`, "g"),
                value || "",
              );
            }
            return compiled;
          },
        ),
      },
    };
  },
);

jest.mock("Common/Server/Services/MailService", () => {
  return { __esModule: true, default: { sendMail: jest.fn() } };
});

jest.mock("Common/Server/Services/SmsService", () => {
  return { __esModule: true, default: { sendSms: jest.fn() } };
});

jest.mock("Common/Server/Services/ProjectCallSMSConfigService", () => {
  return {
    __esModule: true,
    default: { toTwilioConfig: jest.fn(() => {}) },
  };
});

jest.mock("Common/Server/Services/ProjectSmtpConfigService", () => {
  return {
    __esModule: true,
    default: { toEmailServer: jest.fn(() => {}) },
  };
});

jest.mock("Common/Server/Types/Markdown", () => {
  return {
    __esModule: true,
    MarkdownContentType: { Email: "Email" },
    default: { convertToHTML: jest.fn(), convertToPlainText: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/Workspace/Slack/Slack", () => {
  return {
    __esModule: true,
    default: {
      sendMessageToChannelViaIncomingWebhook: jest.fn(),
      convertMarkdownToSlackRichText: jest.fn((text: string) => {
        return text;
      }),
    },
  };
});

jest.mock("Common/Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeams", () => {
  return {
    __esModule: true,
    default: { sendMessageToChannelViaIncomingWebhook: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/StatusPageSubscriberWebhook", () => {
  return { __esModule: true, default: { sendWebhookNotification: jest.fn() } };
});

// Whether the event's project is blocked (BlockedProjectStatusPages).
jest.mock("Common/Server/Services/ProjectService", () => {
  return { __esModule: true, default: { isProjectBlocked: jest.fn() } };
});

import DatabaseConfig from "Common/Server/DatabaseConfig";
import MailService from "Common/Server/Services/MailService";
import ProjectService from "Common/Server/Services/ProjectService";
import ScheduledMaintenanceFeedService from "Common/Server/Services/ScheduledMaintenanceFeedService";
import ScheduledMaintenanceService from "Common/Server/Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateTimelineService from "Common/Server/Services/ScheduledMaintenanceStateTimelineService";
import SmsService from "Common/Server/Services/SmsService";
import StatusPageResourceService from "Common/Server/Services/StatusPageResourceService";
import StatusPageService from "Common/Server/Services/StatusPageService";
import StatusPageSubscriberNotificationTemplateService, {
  Service as StatusPageSubscriberNotificationTemplateServiceClass,
} from "Common/Server/Services/StatusPageSubscriberNotificationTemplateService";
import StatusPageSubscriberService from "Common/Server/Services/StatusPageSubscriberService";
import Markdown, { MarkdownContentType } from "Common/Server/Types/Markdown";
import SlackUtil from "Common/Server/Utils/Workspace/Slack/Slack";
import MicrosoftTeamsUtil from "Common/Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeams";
import StatusPageSubscriberWebhookUtil from "Common/Server/Utils/StatusPageSubscriberWebhook";
import Hostname from "Common/Types/API/Hostname";
import Protocol from "Common/Types/API/Protocol";
import { getDefaultSubscriberNotificationTemplate } from "../../../../FeatureSet/Dashboard/src/Utils/SubscriberNotificationTemplateDefaults";
import {
  expectEveryUnsubscribeLinkToCarryAToken,
  fakeGetUnsubscribeLink,
  unsubscribeLinkFor,
  withUnsubscribeToken,
} from "../Fixtures/UnsubscribeLinkFixtures";
import {
  HOSTILE_PAGE_NAME,
  HOSTILE_PAGE_NAME_HTML,
  HOSTILE_PAGE_NAME_MARKDOWN,
  HOSTILE_RESOURCES_HTML,
  HOSTILE_RESOURCES_MARKDOWN,
  HOSTILE_RESOURCES_TEXT,
  HOSTILE_TITLE,
  HOSTILE_TITLE_HTML,
  HOSTILE_TITLE_MARKDOWN,
  MULTILINE_PAGE_NAME,
  MULTILINE_RESOURCE_NAME,
  MULTILINE_STATE_NAME,
  MULTILINE_TITLE,
  RecordedCompile,
  expectChatMessageShowsValuesAsText,
  expectNoHtmlEntities,
  expectNoUnescapedAngleBracket,
  expectOnlyTheListedHtmlVariables,
  hostileResources,
  onOneLine,
  recordedCompiles,
  withoutMarkdownEscapes,
} from "../Fixtures/SubscriberTemplateCompileFixtures";
import {
  ResourceFan,
  decideWithTheRealSubscriberPreferences,
  fanEmail,
  fansOn,
  lettingSubscribersChooseResources,
  pageShowingTheMonitorThroughAGroup,
  pageShowingTheMonitorTwice,
} from "../Fixtures/MonitorGroupSubscriberFixtures";
import "../../../../FeatureSet/Workers/Jobs/ScheduledMaintenanceStateTimeline/SendNotificationToSubscribers";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

const JOB: string =
  "ScheduledMaintenanceStateTimeline:SendNotificationToSubscribers";

const EVENT_TYPE: StatusPageSubscriberNotificationEventType =
  StatusPageSubscriberNotificationEventType.SubscriberScheduledMaintenanceStateChanged;

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const STATUS_PAGE_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const EVENT_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const TIMELINE_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const SUBSCRIBER_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);
const OTHER_STATUS_PAGE_ID: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "77777777-7777-4777-8777-777777777777",
);
const STATE_ID: ObjectID = new ObjectID("88888888-8888-4888-8888-888888888888");
const CORE_GROUP_ID: ObjectID = new ObjectID(
  "99999999-9999-4999-8999-999999999999",
);

interface PageFixture {
  id: ObjectID;
  name: string;
  pageTitle: string;
  host: string;
  url: string;
}

const MAIN_PAGE: PageFixture = {
  id: STATUS_PAGE_ID,
  name: "Acme",
  pageTitle: "Acme Status",
  host: "status.acme.com",
  url: "https://status.acme.com",
};

// A second status page showing the same maintenance.
const OTHER_PAGE: PageFixture = {
  id: OTHER_STATUS_PAGE_ID,
  name: "Acme EU",
  pageTitle: "Acme EU Status",
  host: "status.acme.eu",
  url: "https://status.acme.eu",
};

const PAGES: Array<PageFixture> = [MAIN_PAGE, OTHER_PAGE];

function detailsUrlFor(page: PageFixture): string {
  return `${page.url}/scheduled-events/${EVENT_ID.toString()}`;
}

function unsubscribeUrlFor(page: PageFixture): string {
  return unsubscribeLinkFor(page.url, SUBSCRIBER_ID);
}

const STATUS_PAGE_URL: string = MAIN_PAGE.url;
const DETAILS_URL: string = detailsUrlFor(MAIN_PAGE);
const UNSUBSCRIBE_URL: string = unsubscribeUrlFor(MAIN_PAGE);
// An SMS carries the same token link as every other message, on a public page too.
const SMS_UNSUBSCRIBE_URL: string = unsubscribeLinkFor(
  MAIN_PAGE.url,
  SUBSCRIBER_ID,
);
const DASHBOARD_URL: string =
  "https://oneuptime.acme.com/dashboard/scheduled-maintenance/12";

const EVENT_TITLE: string = "Payments cluster failover drill";
const DESCRIPTION: string =
  "Traffic moves to the **standby** region. See [the runbook](https://docs.acme.com/drill).";
const DESCRIPTION_HTML: string =
  '<p>Traffic moves to the <strong>standby</strong> region. See <a href="https://docs.acme.com/drill">the runbook</a>.</p>';
const DESCRIPTION_TEXT: string =
  "Traffic moves to the standby region. See the runbook.";

// What the mocked Markdown.convertToPlainText returns for each input.
const PLAIN_TEXT: Record<string, string> = {
  [DESCRIPTION]: DESCRIPTION_TEXT,
};

// What the mocked Markdown.convertToHTML returns for each email input.
const EMAIL_HTML: Record<string, string> = {
  [DESCRIPTION]: DESCRIPTION_HTML,
};

/*
 * The state this timeline row moved the maintenance to. The event itself is
 * given a different current state, so reading the state from the wrong place
 * shows up as a wrong value rather than a lucky match.
 */
const STATE_NAME: string = "Verifying Rollback";
const EVENT_CURRENT_STATE_NAME: string = "Completed";

const STARTS_AT: Date = new Date("2026-09-20T02:00:00.000Z");
const STARTS_AT_STRING: string =
  OneUptimeDate.getDateAsUserFriendlyFormattedString(STARTS_AT);

// The default fixture: one ungrouped resource on the main status page.
const DEFAULT_RESOURCES_AFFECTED: string = "Payments API";

/*
 * Two resources in the "Core" group and one ungrouped resource on the main
 * status page, and one resource on the other status page. Email bodies get
 * one group per line; every other channel gets them on one line.
 */
const GROUPED_RESOURCES_HTML: string =
  "Core: Payments API, Card vault<br/>Public website";
const GROUPED_RESOURCES_TEXT: string =
  "Core: Payments API, Card vault; Public website";
const OTHER_PAGE_RESOURCES_AFFECTED: string = "Billing API";

let pendingTimelines: Array<ScheduledMaintenanceStateTimeline> = [];
let storedEvent: ScheduledMaintenance | null = null;

function stateTimeline(overrides?: {
  isScheduledState?: boolean;
  withoutStateName?: boolean;
}): ScheduledMaintenanceStateTimeline {
  const timeline: ScheduledMaintenanceStateTimeline =
    new ScheduledMaintenanceStateTimeline();
  timeline._id = TIMELINE_ID.toString();
  timeline.scheduledMaintenanceId = EVENT_ID;
  timeline.scheduledMaintenanceStateId = STATE_ID;

  const state: ScheduledMaintenanceState = new ScheduledMaintenanceState();
  if (!overrides?.withoutStateName) {
    state.name = STATE_NAME;
  }
  state.isScheduledState = Boolean(overrides?.isScheduledState);
  timeline.scheduledMaintenanceState = state;

  return timeline;
}

function scheduledEvent(overrides?: {
  withoutDescription?: boolean;
}): ScheduledMaintenance {
  const event: ScheduledMaintenance = new ScheduledMaintenance();
  event._id = EVENT_ID.toString();
  event.title = EVENT_TITLE;
  if (!overrides?.withoutDescription) {
    event.description = DESCRIPTION;
  }
  event.projectId = PROJECT_ID;
  event.startsAt = STARTS_AT;
  event.isVisibleOnStatusPage = true;
  event.scheduledMaintenanceNumber = 12;

  const currentState: ScheduledMaintenanceState =
    new ScheduledMaintenanceState();
  currentState.name = EVENT_CURRENT_STATE_NAME;
  event.currentScheduledMaintenanceState = currentState;

  const monitor: Monitor = new Monitor();
  monitor._id = MONITOR_ID.toString();
  event.monitors = [monitor];

  event.statusPages = PAGES.map((fixture: PageFixture): StatusPage => {
    const page: StatusPage = new StatusPage();
    page._id = fixture.id.toString();
    return page;
  });

  return event;
}

function statusPage(overrides?: {
  page?: PageFixture;
  // Custom SMTP and Twilio, so the custom email and SMS templates are used.
  withCustomDelivery?: boolean;
}): StatusPage {
  const fixture: PageFixture = overrides?.page || MAIN_PAGE;
  const page: StatusPage = new StatusPage();
  page._id = fixture.id.toString();
  page.projectId = PROJECT_ID;
  page.name = fixture.name;
  page.pageTitle = fixture.pageTitle;
  page.isPublicStatusPage = true;
  page.showScheduledMaintenanceEventsOnStatusPage = true;

  if (overrides?.withCustomDelivery) {
    (page as unknown as JSONObject)["smtpConfig"] = { _id: "smtp" };
    (page as unknown as JSONObject)["callSmsConfig"] = { _id: "twilio" };
  }

  return page;
}

function resource(data: {
  statusPageId: ObjectID;
  displayName: string;
  groupName?: string;
}): StatusPageResource {
  const row: StatusPageResource = new StatusPageResource();
  row._id = ObjectID.generate().toString();
  row.statusPageId = data.statusPageId;
  row.displayName = data.displayName;

  if (data.groupName) {
    const group: StatusPageGroup = new StatusPageGroup();
    group._id = CORE_GROUP_ID.toString();
    group.name = data.groupName;
    row.statusPageGroupId = CORE_GROUP_ID;
    row.statusPageGroup = group;
  }

  return row;
}

function groupedResources(): Array<StatusPageResource> {
  return [
    resource({
      statusPageId: STATUS_PAGE_ID,
      displayName: "Payments API",
      groupName: "Core",
    }),
    resource({
      statusPageId: STATUS_PAGE_ID,
      displayName: "Card vault",
      groupName: "Core",
    }),
    resource({
      statusPageId: STATUS_PAGE_ID,
      displayName: "Public website",
    }),
    resource({
      statusPageId: OTHER_STATUS_PAGE_ID,
      displayName: "Billing API",
    }),
  ];
}

function subscriber(): StatusPageSubscriber {
  const row: StatusPageSubscriber = new StatusPageSubscriber();
  row._id = SUBSCRIBER_ID.toString();
  row.subscriberEmail = new Email("customer@example.com");
  row.subscriberPhone = new Phone("+15555550100");
  row.slackIncomingWebhookUrl = URL.fromString(
    "https://hooks.slack.com/services/T000/B000/XXXX",
  );
  row.microsoftTeamsIncomingWebhookUrl = URL.fromString(
    "https://outlook.office.com/webhook/abc",
  );
  row.subscriberWebhook = URL.fromString("https://hooks.acme.com/status");
  return withUnsubscribeToken(row);
}

function mock(fn: unknown): jest.Mock {
  return fn as unknown as jest.Mock;
}

function statusWrites(): Array<JSONObject> {
  return mock(
    ScheduledMaintenanceStateTimelineService.updateOneById,
  ).mock.calls.map((call: Array<unknown>): JSONObject => {
    return (call[0] as { data: JSONObject }).data;
  });
}

function sentMail(): Array<JSONObject> {
  return mock(MailService.sendMail).mock.calls.map(
    (call: Array<unknown>): JSONObject => {
      return call[0] as JSONObject;
    },
  );
}

function sentSms(): Array<string> {
  return mock(SmsService.sendSms).mock.calls.map(
    (call: Array<unknown>): string => {
      return (call[0] as { message: string }).message;
    },
  );
}

function sentSlack(): Array<string> {
  return mock(SlackUtil.sendMessageToChannelViaIncomingWebhook).mock.calls.map(
    (call: Array<unknown>): string => {
      return (call[0] as { text: string }).text;
    },
  );
}

function sentTeams(): Array<string> {
  return mock(
    MicrosoftTeamsUtil.sendMessageToChannelViaIncomingWebhook,
  ).mock.calls.map((call: Array<unknown>): string => {
    return (call[0] as { text: string }).text;
  });
}

function sentWebhooks(): Array<JSONObject> {
  return mock(
    StatusPageSubscriberWebhookUtil.sendWebhookNotification,
  ).mock.calls.map((call: Array<unknown>): JSONObject => {
    return (call[0] as { payload: JSONObject }).payload;
  });
}

function feedItems(): Array<JSONObject> {
  return mock(
    ScheduledMaintenanceFeedService.createScheduledMaintenanceFeedItem,
  ).mock.calls.map((call: Array<unknown>): JSONObject => {
    return call[0] as JSONObject;
  });
}

interface CompileTemplateCall {
  // The channel the template belongs to: the label before the first "|".
  channel: string;
  template: string;
  variables: Record<string, string>;
}

// Every compileTemplate call, in order.
function compileTemplateCalls(): Array<CompileTemplateCall> {
  // Text and email body compiles, in order (see SubscriberTemplateCompileFixtures).
  return recordedCompiles(
    StatusPageSubscriberNotificationTemplateServiceClass.compileTemplate,
    StatusPageSubscriberNotificationTemplateServiceClass.compileEmailBodyTemplate,
  ).map((call: RecordedCompile): CompileTemplateCall => {
    const template: string = call.template;
    return {
      channel: template.split("|")[0]!,
      template: template,
      variables: call.variables,
    };
  });
}

function compiledChannels(): Array<string> {
  return compileTemplateCalls()
    .map((call: CompileTemplateCall): string => {
      return call.channel;
    })
    .sort();
}

// The event type of every custom template lookup, in order.
function templateLookups(): Array<unknown> {
  return mock(
    StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage,
  ).mock.calls.map((call: Array<unknown>): unknown => {
    return (call[0] as JSONObject)["eventType"];
  });
}

function queryArgs(fn: unknown): { query: JSONObject; select: JSONObject } {
  return mock(fn).mock.calls[0]![0] as {
    query: JSONObject;
    select: JSONObject;
  };
}

function customTemplate(
  body: string,
  emailSubject?: string,
): StatusPageSubscriberNotificationTemplate {
  const template: StatusPageSubscriberNotificationTemplate =
    new StatusPageSubscriberNotificationTemplate();
  template.templateBody = body;

  if (emailSubject) {
    template.emailSubject = emailSubject;
  }

  return template;
}

/*
 * Gives the status page a custom template on all four templated channels,
 * with the custom SMTP and Twilio config that email and SMS need to use them.
 * Each body starts with its channel's name so a test can tell which channel a
 * compiled message came from. The email template also has a custom subject
 * unless `withoutSubject` is set.
 *
 * The templates exist only for the state changed event. A lookup for any
 * other event finds nothing, so a job that asks for the wrong event's
 * templates sends the defaults and the test fails.
 */
function useCustomTemplates(data: {
  body: string;
  subject?: string;
  withoutSubject?: boolean;
}): void {
  mock(
    StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage,
  ).mockImplementation(async (args: unknown) => {
    if ((args as JSONObject)["eventType"] !== EVENT_TYPE) {
      return null;
    }

    const method: StatusPageSubscriberNotificationMethod = (args as JSONObject)[
      "notificationMethod"
    ] as StatusPageSubscriberNotificationMethod;

    if (method === StatusPageSubscriberNotificationMethod.Email) {
      return customTemplate(
        `Email|${data.body}`,
        data.withoutSubject
          ? undefined
          : `Subject|${data.subject || data.body}`,
      );
    }

    return customTemplate(`${method}|${data.body}`);
  });

  mock(
    StatusPageSubscriberService.getStatusPagesToSendNotification,
  ).mockResolvedValue([statusPage({ withCustomDelivery: true })] as never);
}

// The email sent with a custom template: its compiled body and subject.
function sentCustomEmails(): Array<{ body: string; subject: string }> {
  return sentMail().map(
    (mail: JSONObject): { body: string; subject: string } => {
      expect(mail["templateType"]).toBe(EmailTemplateType.BlankTemplate);
      return {
        body: (mail["vars"] as JSONObject)["body"] as string,
        subject: mail["subject"] as string,
      };
    },
  );
}

/*
 * Every message a custom template produced, labelled by channel: the email
 * body, the email subject, SMS, Slack and Teams.
 */
function sentCustomMessages(): Array<string> {
  return [
    ...sentCustomEmails().flatMap(
      (email: { body: string; subject: string }): Array<string> => {
        return [email.body, email.subject];
      },
    ),
    ...sentSms(),
    ...sentSlack(),
    ...sentTeams(),
  ];
}

/*
 * The message each templated channel gets from a template rendering `body`,
 * in the order sentCustomMessages lists them. `body` is what Slack and Teams
 * render (the Markdown as written). `emailBody` is the HTML email body and
 * `plainTextBody` the email subject and SMS; each defaults to `body` for
 * templates whose values read the same in every format.
 */
function expectedCustomMessages(data: {
  body: string;
  emailBody?: string;
  plainTextBody?: string;
}): Array<string> {
  return [
    `Email|${data.emailBody ?? data.body}`,
    `Subject|${data.plainTextBody ?? data.body}`,
    // An SMS carries the same token link as every other message, on a public page too.
    `SMS|${(data.plainTextBody ?? data.body)
      .split(UNSUBSCRIBE_URL)
      .join(SMS_UNSUBSCRIBE_URL)}`,
    `Slack|${data.body}`,
    `Microsoft Teams|${data.body}`,
  ];
}

/*
 * The variables each templated channel must be given for the main status page
 * with the grouped resources, by channel label.
 */
function expectedVariablesByChannel(): Record<string, Record<string, string>> {
  const shared: Record<string, string> = {
    statusPageName: "Acme Status",
    statusPageUrl: STATUS_PAGE_URL,
    unsubscribeUrl: UNSUBSCRIBE_URL,
    detailsUrl: DETAILS_URL,
    scheduledMaintenanceTitle: EVENT_TITLE,
    scheduledMaintenanceState: STATE_NAME,
    // Not advertised, but always passed, so existing templates keep it.
    scheduledAt: STARTS_AT_STRING,
  };
  const emailBody: Record<string, string> = {
    ...shared,
    resourcesAffected: GROUPED_RESOURCES_HTML,
    scheduledMaintenanceDescription: DESCRIPTION_HTML,
  };
  const plainText: Record<string, string> = {
    ...shared,
    resourcesAffected: GROUPED_RESOURCES_TEXT,
    scheduledMaintenanceDescription: DESCRIPTION_TEXT,
  };
  const markdown: Record<string, string> = {
    ...shared,
    resourcesAffected: GROUPED_RESOURCES_TEXT,
    scheduledMaintenanceDescription: DESCRIPTION,
  };

  return {
    Email: emailBody,
    Subject: plainText,
    // An SMS carries the same token link as every other message, on a public page too.
    SMS: { ...plainText, unsubscribeUrl: SMS_UNSUBSCRIBE_URL },
    Slack: markdown,
    "Microsoft Teams": markdown,
  };
}

// The description each channel's template is given.
function descriptionForChannel(channel: string): string {
  switch (channel) {
    case "Email":
      return DESCRIPTION_HTML;
    case "Subject":
    case "SMS":
      return DESCRIPTION_TEXT;
    case "Slack":
    case "Microsoft Teams":
      return DESCRIPTION;
    default:
      throw new Error(`Unexpected channel ${channel}`);
  }
}

function nothingSent(): void {
  expect(MailService.sendMail).not.toHaveBeenCalled();
  expect(SmsService.sendSms).not.toHaveBeenCalled();
  expect(
    SlackUtil.sendMessageToChannelViaIncomingWebhook,
  ).not.toHaveBeenCalled();
  expect(
    MicrosoftTeamsUtil.sendMessageToChannelViaIncomingWebhook,
  ).not.toHaveBeenCalled();
  expect(
    StatusPageSubscriberWebhookUtil.sendWebhookNotification,
  ).not.toHaveBeenCalled();
}

// The dashboard's starter template for a channel, rendered with the fixture.
function dashboardDefault(
  method: StatusPageSubscriberNotificationMethod,
): string {
  const template: string =
    getDefaultSubscriberNotificationTemplate(EVENT_TYPE, method)?.body || "";
  expect(template).not.toBe("");

  const variables: Record<string, string> = {
    statusPageName: MAIN_PAGE.pageTitle,
    statusPageUrl: STATUS_PAGE_URL,
    detailsUrl: DETAILS_URL,
    unsubscribeUrl:
      method === StatusPageSubscriberNotificationMethod.SMS
        ? SMS_UNSUBSCRIBE_URL
        : UNSUBSCRIBE_URL,
    resourcesAffected: DEFAULT_RESOURCES_AFFECTED,
    scheduledMaintenanceTitle: EVENT_TITLE,
    scheduledMaintenanceState: STATE_NAME,
  };

  return template.replace(/{{\s*(\w+)\s*}}/g, (_match: string, key: string) => {
    return variables[key] ?? "";
  });
}

async function runJob(): Promise<void> {
  expect(mockCapturedJobs[JOB]).toBeDefined();
  await mockCapturedJobs[JOB]!();
}

beforeEach(() => {
  jest.clearAllMocks();

  pendingTimelines = [stateTimeline()];
  storedEvent = scheduledEvent();

  mock(ScheduledMaintenanceStateTimelineService.findAllBy).mockImplementation(
    async (): Promise<Array<ScheduledMaintenanceStateTimeline>> => {
      return pendingTimelines;
    },
  );
  mock(
    ScheduledMaintenanceStateTimelineService.updateOneById,
  ).mockResolvedValue(1 as never);

  mock(ScheduledMaintenanceService.findOneById).mockImplementation(async () => {
    return storedEvent;
  });
  mock(
    ScheduledMaintenanceService.getScheduledMaintenanceLinkInDashboard,
  ).mockResolvedValue(URL.fromString(DASHBOARD_URL) as never);
  mock(
    ScheduledMaintenanceFeedService.createScheduledMaintenanceFeedItem,
  ).mockResolvedValue(undefined as never);

  mock(StatusPageResourceService.findByMonitors).mockResolvedValue([
    resource({
      statusPageId: STATUS_PAGE_ID,
      displayName: DEFAULT_RESOURCES_AFFECTED,
    }),
  ] as never);

  mock(DatabaseConfig.getHost).mockResolvedValue(
    Hostname.fromString("oneuptime.acme.com") as never,
  );
  mock(DatabaseConfig.getHttpProtocol).mockResolvedValue(
    Protocol.HTTPS as never,
  );

  mock(
    StatusPageSubscriberService.getStatusPagesToSendNotification,
  ).mockResolvedValue([statusPage()] as never);
  mock(
    StatusPageSubscriberService.getSubscribersByStatusPage,
  ).mockResolvedValue([subscriber()] as never);
  mock(StatusPageSubscriberService.shouldSendNotification).mockReturnValue(
    true,
  );
  // Each status page's unsubscribe link is on its own host.
  mock(StatusPageSubscriberService.getUnsubscribeLink).mockImplementation(
    fakeGetUnsubscribeLink,
  );
  mock(StatusPageService.getStatusPageURL).mockImplementation(
    async (statusPageId: unknown): Promise<string> => {
      const page: PageFixture | undefined = PAGES.find(
        (fixture: PageFixture): boolean => {
          return (
            fixture.id.toString() === (statusPageId as ObjectID).toString()
          );
        },
      );
      return page!.url;
    },
  );
  mock(
    StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage,
  ).mockResolvedValue(null as never);
  mock(ProjectService.isProjectBlocked).mockResolvedValue(false as never);

  mock(Markdown.convertToPlainText).mockImplementation(
    (markdown: unknown): string => {
      return PLAIN_TEXT[markdown as string] ?? (markdown as string);
    },
  );
  mock(Markdown.convertToHTML).mockImplementation(
    async (markdown: unknown, contentType: unknown): Promise<string> => {
      if (contentType !== MarkdownContentType.Email) {
        return "HTML for the wrong content type";
      }
      return EMAIL_HTML[markdown as string] ?? "";
    },
  );

  mock(MailService.sendMail).mockResolvedValue(undefined as never);
  mock(SmsService.sendSms).mockResolvedValue(undefined as never);
  mock(SlackUtil.sendMessageToChannelViaIncomingWebhook).mockResolvedValue(
    undefined as never,
  );
  mock(
    MicrosoftTeamsUtil.sendMessageToChannelViaIncomingWebhook,
  ).mockResolvedValue(undefined as never);
  mock(
    StatusPageSubscriberWebhookUtil.sendWebhookNotification,
  ).mockResolvedValue(undefined as never);
});

describe("ScheduledMaintenanceStateTimeline:SendNotificationToSubscribers", () => {
  test("is registered", () => {
    expect(mockCapturedJobs[JOB]).toBeDefined();
  });

  test("looks for pending state changes whose author asked to notify", async () => {
    await runJob();

    const args: { query: JSONObject; select: JSONObject } = queryArgs(
      ScheduledMaintenanceStateTimelineService.findAllBy,
    );

    expect(args.query).toEqual({
      subscriberNotificationStatus:
        StatusPageSubscriberNotificationStatus.Pending,
      shouldStatusPageSubscribersBeNotified: true,
    });
    expect(args.select["scheduledMaintenanceState"]).toEqual({
      name: true,
      // The default email paints the event state in its own colour.
      color: true,
      isScheduledState: true,
    });
  });

  test("sends the default SMS, Slack and Teams messages, matching the dashboard starters", async () => {
    await runJob();

    expect(compileTemplateCalls()).toEqual([]);

    expect(sentSms()).toEqual([
      `Maintenance ${EVENT_TITLE} on Acme Status is ${STATE_NAME}. Details: ${DETAILS_URL}. Unsub: ${SMS_UNSUBSCRIBE_URL}`,
    ]);
    expect(sentSms()[0]).toBe(
      dashboardDefault(StatusPageSubscriberNotificationMethod.SMS),
    );

    expect(sentSlack()).toEqual([
      `## Scheduled Maintenance State Update - Acme Status

**Event:** ${EVENT_TITLE}

**State Changed To:** ${STATE_NAME}

**Resources Affected:** ${DEFAULT_RESOURCES_AFFECTED}

[View Status Page](${STATUS_PAGE_URL}) | [Unsubscribe](${UNSUBSCRIBE_URL})`,
    ]);
    expect(sentSlack()[0]).toBe(
      dashboardDefault(StatusPageSubscriberNotificationMethod.Slack),
    );

    expect(sentTeams()).toEqual([
      `## Scheduled Maintenance State Update - Acme Status
**Event:** ${EVENT_TITLE}
**State Changed To:** ${STATE_NAME}
**Resources Affected:** ${DEFAULT_RESOURCES_AFFECTED}
[View Status Page](${STATUS_PAGE_URL}) | [Unsubscribe](${UNSUBSCRIBE_URL})`,
    ]);
    expect(sentTeams()[0]).toBe(
      dashboardDefault(StatusPageSubscriberNotificationMethod.MicrosoftTeams),
    );
  });

  test("sends the default state change email it always has", async () => {
    await runJob();

    expect(sentMail()).toHaveLength(1);
    expect(sentMail()[0]!["templateType"]).toBe(
      EmailTemplateType.SubscriberScheduledMaintenanceEventStateChanged,
    );
    expect(sentMail()[0]!["subject"]).toBe(
      `[${STATE_NAME} Scheduled Maintenance] ${EVENT_TITLE}`,
    );
    expect(sentMail()[0]!["vars"]).toEqual({
      statusPageName: "Acme Status",
      statusPageUrl: STATUS_PAGE_URL,
      detailsUrl: DETAILS_URL,
      logoUrl: "",
      isPublicStatusPage: "true",
      resourcesAffected: DEFAULT_RESOURCES_AFFECTED,
      eventState: STATE_NAME,
      scheduledAt: STARTS_AT_STRING,
      eventTitle: EVENT_TITLE,
      unsubscribeUrl: UNSUBSCRIBE_URL,
      subscriberEmailNotificationFooterText: "Footer text",
    });
  });

  /*
   * The default email paints the event's new state the way the owner emails
   * paint theirs: a dot in the state's colour and the name in a readable
   * shade of it. The other channels carry the name as before.
   */
  test("the default email paints the event state in its own colour", async () => {
    pendingTimelines[0]!.scheduledMaintenanceState!.color = new Color(
      "#22C55E",
    );

    await runJob();

    expect(sentMail()[0]!["vars"]).toEqual(
      expect.objectContaining({
        eventState: STATE_NAME,
        eventStateColor: "#22c55e",
        eventStateTextColor: EmailColorUtil.getColorPair("#22c55e")!.textColor,
      }),
    );
    expect(JSON.stringify(sentWebhooks())).not.toContain("#22c55e");
    expect(sentSms().join(" ")).not.toContain("#22c55e");
  });

  test("an event state without a usable colour sends the plain name", async () => {
    pendingTimelines[0]!.scheduledMaintenanceState!.color = new Color(
      "#fff; background: url(https://evil.example/t.gif)",
    );

    await runJob();

    const vars: JSONObject = sentMail()[0]!["vars"] as JSONObject;

    expect(vars["eventState"]).toBe(STATE_NAME);
    expect(vars).not.toHaveProperty("eventStateColor");
    expect(vars).not.toHaveProperty("eventStateTextColor");
  });

  test("sends the webhook payload it always has, plus the description as written", async () => {
    await runJob();

    expect(sentWebhooks()).toEqual([
      {
        eventType: "ScheduledMaintenanceStateChanged",
        statusPageId: STATUS_PAGE_ID.toString(),
        statusPageName: "Acme Status",
        statusPageUrl: STATUS_PAGE_URL,
        unsubscribeUrl: UNSUBSCRIBE_URL,
        data: {
          scheduledMaintenanceId: EVENT_ID.toString(),
          scheduledMaintenanceTitle: EVENT_TITLE,
          scheduledMaintenanceDescription: DESCRIPTION,
          scheduledMaintenanceState: STATE_NAME,
          resourcesAffected: DEFAULT_RESOURCES_AFFECTED,
          detailsUrl: DETAILS_URL,
        },
      },
    ]);
  });

  test("sends webhooks the grouped resources as a plain-text list", async () => {
    mock(StatusPageResourceService.findByMonitors).mockResolvedValue(
      groupedResources() as never,
    );

    await runJob();

    expect(sentWebhooks()).toHaveLength(1);
    expect(sentWebhooks()[0]!["eventType"]).toBe(
      "ScheduledMaintenanceStateChanged",
    );
    expect(sentWebhooks()[0]!["data"]).toEqual({
      scheduledMaintenanceId: EVENT_ID.toString(),
      scheduledMaintenanceTitle: EVENT_TITLE,
      scheduledMaintenanceDescription: DESCRIPTION,
      scheduledMaintenanceState: STATE_NAME,
      resourcesAffected: GROUPED_RESOURCES_TEXT,
      detailsUrl: DETAILS_URL,
    });
  });

  test("still gives the default email the grouped resources as HTML", async () => {
    mock(StatusPageResourceService.findByMonitors).mockResolvedValue(
      groupedResources() as never,
    );

    await runJob();

    expect(sentMail()).toHaveLength(1);
    expect(sentMail()[0]!["templateType"]).toBe(
      EmailTemplateType.SubscriberScheduledMaintenanceEventStateChanged,
    );
    expect(sentMail()[0]!["vars"]).toEqual(
      expect.objectContaining({
        resourcesAffected: GROUPED_RESOURCES_HTML,
      }),
    );
  });

  test("records the notification in the feed and marks the state change sent", async () => {
    await runJob();

    expect(feedItems()).toHaveLength(1);
    expect(feedItems()[0]!["feedInfoInMarkdown"]).toBe(
      `📧 **Status Page Subscribers have been notified** about the state change of the [Scheduled Maintenance 12](${DASHBOARD_URL}) to **${STATE_NAME}**`,
    );
    expect(statusWrites()).toEqual([
      {
        subscriberNotificationStatus:
          StatusPageSubscriberNotificationStatus.InProgress,
      },
      {
        subscriberNotificationStatus:
          StatusPageSubscriberNotificationStatus.Success,
        subscriberNotificationStatusMessage:
          "Notifications sent successfully to all subscribers",
      },
    ]);
  });

  /*
   * Send Notifications to Subscribers off (Common/Types/StatusPage/
   * SubscriberNotificationsSwitch): the page is passed over before a single
   * subscriber is read.
   */
  test("sends nothing from a status page that sends its subscribers nothing", async () => {
    const page: StatusPage = statusPage();
    page.sendSubscriberNotifications = false;
    mock(
      StatusPageSubscriberService.getStatusPagesToSendNotification,
    ).mockResolvedValue([page] as never);

    await runJob();

    nothingSent();
    expect(
      StatusPageSubscriberService.getSubscribersByStatusPage,
    ).not.toHaveBeenCalled();
  });

  test("skips the move to the scheduled state, which the created notification covers", async () => {
    pendingTimelines = [stateTimeline({ isScheduledState: true })];

    await runJob();

    nothingSent();
    expect(ScheduledMaintenanceService.findOneById).not.toHaveBeenCalled();
    expect(statusWrites()[statusWrites().length - 1]).toEqual(
      expect.objectContaining({
        subscriberNotificationStatus:
          StatusPageSubscriberNotificationStatus.Skipped,
      }),
    );
  });

  test("marks the state change Failed with the reason when the description cannot be converted", async () => {
    useCustomTemplates({ body: "desc={{scheduledMaintenanceDescription}}" });
    mock(Markdown.convertToHTML).mockRejectedValue(
      new Error("markdown exploded") as never,
    );

    await runJob();

    nothingSent();
    expect(statusWrites()[statusWrites().length - 1]).toEqual({
      subscriberNotificationStatus:
        StatusPageSubscriberNotificationStatus.Failed,
      subscriberNotificationStatusMessage: "markdown exploded",
    });
  });

  test("skips a state with no name", async () => {
    pendingTimelines = [stateTimeline({ withoutStateName: true })];

    await runJob();

    nothingSent();
    expect(statusWrites()[statusWrites().length - 1]).toEqual({
      subscriberNotificationStatus:
        StatusPageSubscriberNotificationStatus.Skipped,
      subscriberNotificationStatusMessage:
        "Scheduled maintenance state has no name. Skipping notifications.",
    });
  });

  /*
   * Kept to the team until its publish time (#5249): its subscribers have
   * not heard of the event, so a change of its state tells them nothing -
   * they hear of it when it is published, and see its state on the page
   * from then on. Once its time has come, it tells them as any event does.
   */
  describe("an event kept to the team until its publish time", () => {
    test("reads both columns the rule decides by", async () => {
      await runJob();

      const select: Record<string, unknown> = queryArgs(
        ScheduledMaintenanceService.findOneById,
      ).select;

      expect(select["isVisibleOnStatusPage"]).toBe(true);
      expect(select["publishOnStatusPageAt"]).toBe(true);
    });

    test("a state change before its publish time is skipped, saying why, with no feed item", async () => {
      storedEvent!.publishOnStatusPageAt = new Date(
        Date.now() + 7 * 24 * 60 * 60 * 1000,
      );

      await runJob();

      nothingSent();
      expect(feedItems()).toHaveLength(0);
      expect(statusWrites()[statusWrites().length - 1]).toEqual({
        subscriberNotificationStatus:
          StatusPageSubscriberNotificationStatus.Skipped,
        subscriberNotificationStatusMessage: NOT_PUBLISHED_YET_SKIPPED_MESSAGE,
      });
    });

    test("one hidden from its status pages is still skipped as hidden, whatever its time", async () => {
      storedEvent!.isVisibleOnStatusPage = false;
      storedEvent!.publishOnStatusPageAt = new Date(Date.now() - 60 * 1000);

      await runJob();

      nothingSent();
      expect(statusWrites()[statusWrites().length - 1]).toEqual({
        subscriberNotificationStatus:
          StatusPageSubscriberNotificationStatus.Skipped,
        subscriberNotificationStatusMessage:
          "Scheduled maintenance is not visible on status page. Skipping notifications.",
      });
    });

    test("a state change once its publish time has come is sent", async () => {
      storedEvent!.publishOnStatusPageAt = new Date(Date.now() - 60 * 1000);

      await runJob();

      expect(MailService.sendMail).toHaveBeenCalled();
      expect(statusWrites()[statusWrites().length - 1]).toEqual({
        subscriberNotificationStatus:
          StatusPageSubscriberNotificationStatus.Success,
        subscriberNotificationStatusMessage:
          "Notifications sent successfully to all subscribers",
      });
    });

    test("settles as Skipped when no subscribers matched", async () => {
      mock(
        StatusPageSubscriberService.getSubscribersByStatusPage,
      ).mockResolvedValue([] as never);

      await runJob();

      nothingSent();
      expect(statusWrites()[statusWrites().length - 1]).toEqual({
        subscriberNotificationStatus:
          StatusPageSubscriberNotificationStatus.Skipped,
        subscriberNotificationStatusMessage:
          "Not sent to any subscriber. All associated status pages either do not send notifications to their subscribers, hide maintenance events, or had no matching subscribers.",
      });
    });
  });
});

/*
 * Custom templates can use every variable SubscriberNotificationTemplateVariables
 * advertises for the state changed event, on every templated channel.
 */
describe("ScheduledMaintenanceStateTimeline custom template variables", () => {
  test("looks up custom templates for the state changed event", async () => {
    await runJob();

    expect(templateLookups()).toEqual([
      EVENT_TYPE,
      EVENT_TYPE,
      EVENT_TYPE,
      EVENT_TYPE,
    ]);
  });

  test("passes every advertised variable to every custom template", async () => {
    useCustomTemplates({ body: "Hello", subject: "Subject" });

    await runJob();

    const names: Array<string> =
      SubscriberNotificationTemplateVariables.getVariableNamesForEventType(
        EVENT_TYPE,
      );
    expect(names).toContain("scheduledMaintenanceDescription");
    expect(names).toContain("scheduledMaintenanceState");
    expect(names).toContain("resourcesAffected");

    const calls: Array<CompileTemplateCall> = compileTemplateCalls();

    // Email body, email subject, SMS, Slack and Teams: all four channels.
    expect(calls).toHaveLength(5);
    expect(compiledChannels()).toEqual([
      "Email",
      "Microsoft Teams",
      "SMS",
      "Slack",
      "Subject",
    ]);

    const missing: Array<string> = [];

    for (const call of calls) {
      for (const name of names) {
        if (
          !Object.prototype.hasOwnProperty.call(call.variables, name) ||
          typeof call.variables[name] !== "string"
        ) {
          missing.push(`${call.template}: ${name}`);
        }
      }
    }

    expect(missing).toEqual([]);
  });

  test("gives every channel the same variables, each in the format that channel renders", async () => {
    mock(StatusPageResourceService.findByMonitors).mockResolvedValue(
      groupedResources() as never,
    );
    useCustomTemplates({ body: "Hello", subject: "Subject" });

    await runJob();

    const expected: Record<
      string,
      Record<string, string>
    > = expectedVariablesByChannel();

    const calls: Array<CompileTemplateCall> = compileTemplateCalls();
    expect(calls).toHaveLength(5);
    expect(compiledChannels()).toEqual(Object.keys(expected).sort());

    for (const call of calls) {
      expect({ channel: call.channel, variables: call.variables }).toEqual({
        channel: call.channel,
        variables: expected[call.channel],
      });
    }

    // Only the HTML email body gets "<br/>" or HTML markup.
    for (const call of calls) {
      if (call.channel === "Email") {
        continue;
      }
      for (const value of Object.values(call.variables)) {
        expect(value).not.toContain("<");
      }
    }
  });

  test("gives every channel the same variables, with only the description and the resource list's separator in each channel's format", async () => {
    mock(StatusPageResourceService.findByMonitors).mockResolvedValue(
      groupedResources() as never,
    );
    useCustomTemplates({ body: "Hello", subject: "Subject" });

    await runJob();

    const expected: Record<string, string> = {
      statusPageName: "Acme Status",
      statusPageUrl: STATUS_PAGE_URL,
      unsubscribeUrl: UNSUBSCRIBE_URL,
      detailsUrl: DETAILS_URL,
      resourcesAffected: GROUPED_RESOURCES_TEXT,
      scheduledMaintenanceTitle: EVENT_TITLE,
      scheduledMaintenanceDescription: DESCRIPTION,
      scheduledMaintenanceState: STATE_NAME,
      // Not advertised, but always passed, so existing templates keep it.
      scheduledAt: STARTS_AT_STRING,
    };

    const calls: Array<CompileTemplateCall> = compileTemplateCalls();
    expect(calls).toHaveLength(5);

    for (const call of calls) {
      expect({ channel: call.channel, variables: call.variables }).toEqual({
        channel: call.channel,
        variables: {
          ...expected,
          // The email body lists the groups one per line ("<br/>").
          resourcesAffected:
            call.channel === "Email"
              ? GROUPED_RESOURCES_HTML
              : GROUPED_RESOURCES_TEXT,
          scheduledMaintenanceDescription: descriptionForChannel(call.channel),
          // An SMS carries the same token link as every other message, on a public page too.
          unsubscribeUrl:
            call.channel === "SMS" ? SMS_UNSUBSCRIBE_URL : UNSUBSCRIBE_URL,
        },
      });
    }

    const descriptions: Record<string, string> = {};
    for (const call of calls) {
      descriptions[call.channel] =
        call.variables["scheduledMaintenanceDescription"]!;
    }
    expect(descriptions).toEqual({
      Email: DESCRIPTION_HTML,
      Subject: DESCRIPTION_TEXT,
      SMS: DESCRIPTION_TEXT,
      Slack: DESCRIPTION,
      "Microsoft Teams": DESCRIPTION,
    });
  });

  test("renders HTML in the email body, plain text in SMS and the subject, and Markdown in chat", async () => {
    mock(StatusPageResourceService.findByMonitors).mockResolvedValue(
      groupedResources() as never,
    );
    useCustomTemplates({
      body: "{{scheduledMaintenanceState}}: {{scheduledMaintenanceDescription}} ({{resourcesAffected}})",
      subject:
        "{{scheduledMaintenanceTitle}} is {{scheduledMaintenanceState}}: {{scheduledMaintenanceDescription}} ({{resourcesAffected}})",
    });

    await runJob();

    expect(sentMail()).toHaveLength(1);
    expect(sentMail()[0]!["templateType"]).toBe(
      EmailTemplateType.BlankTemplate,
    );
    expect(sentMail()[0]!["vars"]).toEqual({
      body: `Email|${STATE_NAME}: ${DESCRIPTION_HTML} (${GROUPED_RESOURCES_HTML})`,
    });
    expect(sentMail()[0]!["subject"]).toBe(
      `Subject|${EVENT_TITLE} is ${STATE_NAME}: ${DESCRIPTION_TEXT} (${GROUPED_RESOURCES_TEXT})`,
    );
    expect(sentSms()).toEqual([
      `SMS|${STATE_NAME}: ${DESCRIPTION_TEXT} (${GROUPED_RESOURCES_TEXT})`,
    ]);
    expect(sentSlack()).toEqual([
      `Slack|${STATE_NAME}: ${DESCRIPTION} (${GROUPED_RESOURCES_TEXT})`,
    ]);
    expect(sentTeams()).toEqual([
      `Microsoft Teams|${STATE_NAME}: ${DESCRIPTION} (${GROUPED_RESOURCES_TEXT})`,
    ]);
  });

  test("renders a template that uses every advertised variable with nothing left over", async () => {
    mock(StatusPageResourceService.findByMonitors).mockResolvedValue(
      groupedResources() as never,
    );

    const names: Array<string> =
      SubscriberNotificationTemplateVariables.getVariableNamesForEventType(
        EVENT_TYPE,
      );
    const body: string = names
      .map((name: string): string => {
        return `${name}=[{{${name}}}]`;
      })
      .join("\n");

    useCustomTemplates({ body: body });

    await runJob();

    const messages: Array<string> = sentCustomMessages();
    expect(messages).toHaveLength(5);

    for (const message of messages) {
      expect(message).not.toMatch(/{{.*?}}/);

      for (const name of names) {
        expect(message).toContain(`${name}=[`);
        expect(message).not.toContain(`${name}=[]`);
      }
    }

    // The value each variable must render as in Slack and Teams.
    const values: Record<string, string> = {
      statusPageName: "Acme Status",
      statusPageUrl: STATUS_PAGE_URL,
      unsubscribeUrl: UNSUBSCRIBE_URL,
      resourcesAffected: GROUPED_RESOURCES_TEXT,
      scheduledMaintenanceTitle: EVENT_TITLE,
      scheduledMaintenanceDescription: DESCRIPTION,
      scheduledMaintenanceState: STATE_NAME,
      detailsUrl: DETAILS_URL,
    };
    // The email body gets HTML.
    const emailBodyValues: Record<string, string> = {
      ...values,
      resourcesAffected: GROUPED_RESOURCES_HTML,
      scheduledMaintenanceDescription: DESCRIPTION_HTML,
    };
    // SMS and the email subject get plain text.
    const plainTextValues: Record<string, string> = {
      ...values,
      scheduledMaintenanceDescription: DESCRIPTION_TEXT,
    };
    expect(Object.keys(values).sort()).toEqual([...names].sort());

    const render: (valuesToUse: Record<string, string>) => string = (
      valuesToUse: Record<string, string>,
    ): string => {
      return names
        .map((name: string): string => {
          return `${name}=[${valuesToUse[name]}]`;
        })
        .join("\n");
    };

    expect(messages).toEqual(
      expectedCustomMessages({
        body: render(values),
        emailBody: render(emailBodyValues),
        plainTextBody: render(plainTextValues),
      }),
    );
  });

  test("gives the description as HTML in the email body, plain text in SMS and the subject, and as written in chat", async () => {
    useCustomTemplates({ body: "desc={{scheduledMaintenanceDescription}}" });

    await runJob();

    expect(DESCRIPTION_TEXT).not.toBe(DESCRIPTION);
    expect(DESCRIPTION_HTML).not.toBe(DESCRIPTION);
    expect(sentCustomMessages()).toEqual(
      expectedCustomMessages({
        body: `desc=${DESCRIPTION}`,
        emailBody: `desc=${DESCRIPTION_HTML}`,
        plainTextBody: `desc=${DESCRIPTION_TEXT}`,
      }),
    );
    expect(Markdown.convertToPlainText).toHaveBeenCalledWith(DESCRIPTION);
    expect(Markdown.convertToHTML).toHaveBeenCalledWith(
      DESCRIPTION,
      MarkdownContentType.Email,
    );
    expect(
      queryArgs(ScheduledMaintenanceService.findOneById).select["description"],
    ).toBe(true);
  });

  test("gives the description as HTML in the email body, as plain text in the email subject and SMS, and as written in Slack and Teams", async () => {
    useCustomTemplates({ body: "desc={{scheduledMaintenanceDescription}}" });

    await runJob();

    expect(
      new Set([DESCRIPTION, DESCRIPTION_HTML, DESCRIPTION_TEXT]).size,
    ).toBe(3);
    expect(sentCustomMessages()).toEqual(
      expectedCustomMessages({
        body: `desc=${DESCRIPTION}`,
        emailBody: `desc=${DESCRIPTION_HTML}`,
        plainTextBody: `desc=${DESCRIPTION_TEXT}`,
      }),
    );
    expect(mock(Markdown.convertToHTML).mock.calls).toEqual([
      [DESCRIPTION, MarkdownContentType.Email],
    ]);
    expect(mock(Markdown.convertToPlainText).mock.calls).toEqual([
      [DESCRIPTION],
    ]);
    expect(
      queryArgs(ScheduledMaintenanceService.findOneById).select["description"],
    ).toBe(true);
  });

  test("renders an empty description when the maintenance has none", async () => {
    storedEvent = scheduledEvent({ withoutDescription: true });
    useCustomTemplates({ body: "desc=[{{scheduledMaintenanceDescription}}]" });

    await runJob();

    expect(sentCustomMessages()).toEqual(
      expectedCustomMessages({ body: "desc=[]" }),
    );

    const calls: Array<CompileTemplateCall> = compileTemplateCalls();
    expect(calls).toHaveLength(5);
    for (const call of calls) {
      expect(call.variables["scheduledMaintenanceDescription"]).toBe("");
    }
    expect(
      (sentWebhooks()[0]!["data"] as JSONObject)[
        "scheduledMaintenanceDescription"
      ],
    ).toBe("");
  });

  test("gives the state the maintenance moved to, not its current state or start date", async () => {
    useCustomTemplates({ body: "state={{scheduledMaintenanceState}}" });

    await runJob();

    expect(STATE_NAME).not.toBe(EVENT_CURRENT_STATE_NAME);
    expect(sentCustomMessages()).toEqual(
      expectedCustomMessages({ body: `state=${STATE_NAME}` }),
    );
    for (const message of sentCustomMessages()) {
      expect(message).not.toContain(EVENT_CURRENT_STATE_NAME);
      expect(message).not.toContain(STARTS_AT_STRING);
    }
  });

  test("lists the affected resources on this status page, by group", async () => {
    mock(StatusPageResourceService.findByMonitors).mockResolvedValue(
      groupedResources() as never,
    );
    useCustomTemplates({ body: "resources={{resourcesAffected}}" });

    await runJob();

    // One group per line in the email body, all on one line elsewhere.
    expect(sentCustomMessages()).toEqual(
      expectedCustomMessages({
        body: `resources=${GROUPED_RESOURCES_TEXT}`,
        emailBody: `resources=${GROUPED_RESOURCES_HTML}`,
      }),
    );
    for (const message of sentCustomMessages()) {
      expect(message).not.toContain(OTHER_PAGE_RESOURCES_AFFECTED);
    }
    // Webhooks are not templated, but list the same resources, as plain text.
    expect(
      (sentWebhooks()[0]!["data"] as JSONObject)["resourcesAffected"],
    ).toBe(GROUPED_RESOURCES_TEXT);

    const args: {
      monitorIds: Array<ObjectID>;
      statusPageIds: Array<ObjectID>;
      select: JSONObject;
    } = mock(StatusPageResourceService.findByMonitors).mock.calls[0]![0] as {
      monitorIds: Array<ObjectID>;
      statusPageIds: Array<ObjectID>;
      select: JSONObject;
    };
    expect(
      args.monitorIds.map((monitorId: ObjectID): string => {
        return monitorId.toString();
      }),
    ).toEqual([MONITOR_ID.toString()]);
    // Only the pages the event is on.
    expect(
      args.statusPageIds.map((statusPageId: ObjectID): string => {
        return statusPageId.toString();
      }),
    ).toEqual(
      PAGES.map((fixture: PageFixture): string => {
        return fixture.id.toString();
      }),
    );
    expect(args.select["statusPageGroupId"]).toBe(true);
    expect(args.select["statusPageGroup"]).toEqual({ name: true });
  });

  test("renders no resources when the maintenance affects none on this status page", async () => {
    mock(StatusPageResourceService.findByMonitors).mockResolvedValue([
      resource({
        statusPageId: OTHER_STATUS_PAGE_ID,
        displayName: OTHER_PAGE_RESOURCES_AFFECTED,
      }),
    ] as never);
    useCustomTemplates({ body: "resources=[{{resourcesAffected}}]" });

    await runJob();

    expect(sentCustomMessages()).toEqual(
      expectedCustomMessages({ body: "resources=[]" }),
    );
  });

  test("builds each status page's variables from that page", async () => {
    mock(StatusPageResourceService.findByMonitors).mockResolvedValue(
      groupedResources() as never,
    );
    useCustomTemplates({ body: "Hello" });
    mock(
      StatusPageSubscriberService.getStatusPagesToSendNotification,
    ).mockResolvedValue([
      statusPage({ page: MAIN_PAGE, withCustomDelivery: true }),
      statusPage({ page: OTHER_PAGE, withCustomDelivery: true }),
    ] as never);

    await runJob();

    // The email body gets the main page's groups one per line.
    const htmlResourcesByPage: Record<string, string> = {
      [MAIN_PAGE.url]: GROUPED_RESOURCES_HTML,
      [OTHER_PAGE.url]: OTHER_PAGE_RESOURCES_AFFECTED,
    };
    const plainTextResourcesByPage: Record<string, string> = {
      [MAIN_PAGE.url]: GROUPED_RESOURCES_TEXT,
      [OTHER_PAGE.url]: OTHER_PAGE_RESOURCES_AFFECTED,
    };

    const calls: Array<CompileTemplateCall> = compileTemplateCalls();
    // Five compiled messages for each of the two status pages.
    expect(calls).toHaveLength(10);

    const pagesSeen: Array<string> = [];

    for (const call of calls) {
      const page: PageFixture | undefined = PAGES.find(
        (fixture: PageFixture): boolean => {
          return fixture.url === call.variables["statusPageUrl"];
        },
      );
      expect(page).toBeDefined();
      pagesSeen.push(`${page!.pageTitle}:${call.channel}`);

      expect(call.variables).toEqual(
        expect.objectContaining({
          statusPageName: page!.pageTitle,
          statusPageUrl: page!.url,
          detailsUrl: detailsUrlFor(page!),
          // An SMS carries the same token link as every other message, on a public page too.
          unsubscribeUrl:
            call.channel === "SMS"
              ? unsubscribeLinkFor(page!.url, SUBSCRIBER_ID)
              : unsubscribeUrlFor(page!),
          resourcesAffected:
            call.channel === "Email"
              ? htmlResourcesByPage[page!.url]
              : plainTextResourcesByPage[page!.url],
          scheduledMaintenanceTitle: EVENT_TITLE,
          scheduledMaintenanceDescription: descriptionForChannel(call.channel),
          scheduledMaintenanceState: STATE_NAME,
        }),
      );
    }

    expect(pagesSeen.sort()).toEqual(
      [
        "Acme EU Status:Email",
        "Acme EU Status:Microsoft Teams",
        "Acme EU Status:SMS",
        "Acme EU Status:Slack",
        "Acme EU Status:Subject",
        "Acme Status:Email",
        "Acme Status:Microsoft Teams",
        "Acme Status:SMS",
        "Acme Status:Slack",
        "Acme Status:Subject",
      ].sort(),
    );
    // The description is converted once for the state change, not per page.
    expect(Markdown.convertToHTML).toHaveBeenCalledTimes(1);
    expect(Markdown.convertToPlainText).toHaveBeenCalledTimes(1);
  });

  test("falls back to the default custom subject when the email template has none", async () => {
    useCustomTemplates({
      body: "desc={{scheduledMaintenanceDescription}}",
      withoutSubject: true,
    });

    await runJob();

    expect(sentCustomEmails()).toEqual([
      {
        body: `Email|desc=${DESCRIPTION_HTML}`,
        subject: `[Scheduled Maintenance ${STATE_NAME}] ${EVENT_TITLE}`,
      },
    ]);
    expect(compiledChannels()).toEqual([
      "Email",
      "Microsoft Teams",
      "SMS",
      "Slack",
    ]);
  });

  test("uses custom email and SMS templates only with the page's own SMTP and Twilio", async () => {
    useCustomTemplates({ body: "desc={{scheduledMaintenanceDescription}}" });
    // Custom email and SMS templates need the page's own SMTP and Twilio.
    mock(
      StatusPageSubscriberService.getStatusPagesToSendNotification,
    ).mockResolvedValue([statusPage()] as never);

    await runJob();

    expect(sentMail()[0]!["templateType"]).toBe(
      EmailTemplateType.SubscriberScheduledMaintenanceEventStateChanged,
    );
    expect(sentSms()).toEqual([
      dashboardDefault(StatusPageSubscriberNotificationMethod.SMS),
    ]);
    expect(sentSlack()).toEqual([`Slack|desc=${DESCRIPTION}`]);
    expect(sentTeams()).toEqual([`Microsoft Teams|desc=${DESCRIPTION}`]);
    expect(
      compileTemplateCalls().map((call: CompileTemplateCall): string => {
        return call.template;
      }),
    ).toEqual([
      "Slack|desc={{scheduledMaintenanceDescription}}",
      "Microsoft Teams|desc={{scheduledMaintenanceDescription}}",
    ]);
  });
});

interface TemplateSyntaxDescription {
  name: string;
  markdown: string;
  // The plain text the Markdown helper turns it into.
  text: string;
}

/*
 * Descriptions quoting template syntax. The subject is finished text when the
 * worker sends it, so the mail is marked literal: compiling it again read the
 * braces as Handlebars, and the email either failed to render and was never
 * sent or lost the quoted words. Tests/Notification/
 * SubscriberEmailSubjectLiteral.test.ts follows such a subject to SMTP.
 */
const TEMPLATE_SYNTAX_DESCRIPTIONS: Array<TemplateSyntaxDescription> = [
  {
    name: "a bare expression",
    markdown: "Deploy blocked on {{ x }}",
    text: "Deploy blocked on {{ x }}",
  },
  {
    name: "a quoted Helm value",
    markdown: "Helm upgrade failed: `{{ .Values.image.tag }}` was empty",
    text: "Helm upgrade failed: {{ .Values.image.tag }} was empty",
  },
  {
    name: "a lone opening pair of braces",
    markdown: "Config parser stopped at {{ on line 3",
    text: "Config parser stopped at {{ on line 3",
  },
];

describe("ScheduledMaintenanceStateTimeline email subjects are sent as written", () => {
  test.each(TEMPLATE_SYNTAX_DESCRIPTIONS)(
    "a description with $name reaches the custom subject as written",
    async ({ markdown, text }: TemplateSyntaxDescription) => {
      const event: ScheduledMaintenance = scheduledEvent();
      event.description = markdown;
      storedEvent = event;
      mock(Markdown.convertToPlainText).mockImplementation(
        (value: unknown): string => {
          return value === markdown ? text : "";
        },
      );
      useCustomTemplates({
        body: "{{scheduledMaintenanceDescription}}",
        subject:
          "{{scheduledMaintenanceTitle}} is {{scheduledMaintenanceState}}: {{scheduledMaintenanceDescription}}",
      });

      await runJob();

      expect(sentMail()).toHaveLength(1);
      expect(sentMail()[0]!["subject"]).toBe(
        `Subject|${EVENT_TITLE} is ${STATE_NAME}: ${text}`,
      );
      expect(sentMail()[0]!["isSubjectLiteral"]).toBe(true);
    },
  );

  test("a title with template syntax reaches the default subject as written", async () => {
    const event: ScheduledMaintenance = scheduledEvent();
    event.title = "Upgrade to {{ .Values.image.tag }}";
    storedEvent = event;

    await runJob();

    expect(sentMail()).toHaveLength(1);
    expect(sentMail()[0]!["subject"]).toBe(
      `[${STATE_NAME} Scheduled Maintenance] Upgrade to {{ .Values.image.tag }}`,
    );
    expect(sentMail()[0]!["isSubjectLiteral"]).toBe(true);
  });
});

/*
 * Escaping. The maintenance title and state, the status page's name and the
 * names of its resources and groups are plain text a project member typed.
 * In an email they must read as those characters; the description is
 * Markdown rendered to HTML and stays HTML. Text channels (a subject, SMS,
 * webhooks) show text as written, and Slack and Teams - Markdown - get each
 * plain value escaped for Markdown, so it reads as written once rendered:
 * none of them gets an HTML entity.
 */
describe("ScheduledMaintenanceStateTimeline escapes plain values in email", () => {
  const HOSTILE_STATE: string = "Ongoing <now> & 'later'";
  const HOSTILE_STATE_HTML: string =
    "Ongoing &lt;now&gt; &amp; &#39;later&#39;";
  const HOSTILE_STATE_MARKDOWN: string = "Ongoing \\<now> & 'later'";
  const HOSTILE_PAGE: PageFixture = {
    ...MAIN_PAGE,
    pageTitle: HOSTILE_PAGE_NAME,
  };

  const ESCAPING_EMAIL_BODY: string =
    '<h1>{{scheduledMaintenanceTitle}}</h1><p>{{statusPageName}} / {{scheduledMaintenanceState}}</p><div>{{resourcesAffected}}</div><div>{{scheduledMaintenanceDescription}}</div><a href="{{detailsUrl}}">Details</a>';
  const ESCAPING_TEXT: string =
    "{{scheduledMaintenanceTitle}} on {{statusPageName}} is {{scheduledMaintenanceState}}: {{resourcesAffected}}";

  beforeEach(() => {
    const timeline: ScheduledMaintenanceStateTimeline = stateTimeline();
    timeline.scheduledMaintenanceState!.name = HOSTILE_STATE;
    pendingTimelines = [timeline];
    const event: ScheduledMaintenance = scheduledEvent();
    event.title = HOSTILE_TITLE;
    storedEvent = event;
    mock(StatusPageResourceService.findByMonitors).mockResolvedValue(
      hostileResources(STATUS_PAGE_ID) as never,
    );
  });

  describe("with custom templates", () => {
    beforeEach(() => {
      mock(
        StatusPageSubscriberService.getStatusPagesToSendNotification,
      ).mockResolvedValue([
        statusPage({ page: HOSTILE_PAGE, withCustomDelivery: true }),
      ] as never);
      mock(
        StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage,
      ).mockImplementation(async (args: unknown) => {
        const method: string = (args as JSONObject)[
          "notificationMethod"
        ] as string;
        return method === StatusPageSubscriberNotificationMethod.Email
          ? customTemplate(ESCAPING_EMAIL_BODY, ESCAPING_TEXT)
          : customTemplate(`${method}: ${ESCAPING_TEXT}`);
      });
    });

    test("the email body escapes the plain values and keeps the description and the resource list as HTML", async () => {
      await runJob();

      expect(sentMail()).toHaveLength(1);
      expect((sentMail()[0]!["vars"] as JSONObject)["body"]).toBe(
        `<h1>${HOSTILE_TITLE_HTML}</h1><p>${HOSTILE_PAGE_NAME_HTML} / ${HOSTILE_STATE_HTML}</p><div>${HOSTILE_RESOURCES_HTML}</div><div>${DESCRIPTION_HTML}</div><a href="${DETAILS_URL}">Details</a>`,
      );

      const emailBody: Array<RecordedCompile> = recordedCompiles(
        StatusPageSubscriberNotificationTemplateServiceClass.compileTemplate,
        StatusPageSubscriberNotificationTemplateServiceClass.compileEmailBodyTemplate,
      ).filter((call: RecordedCompile): boolean => {
        return call.emailBody;
      });
      expect(emailBody).toHaveLength(1);
      expectOnlyTheListedHtmlVariables(emailBody[0]!.rawVariables, EVENT_TYPE);
    });

    test("the subject, SMS and webhooks get every value as written, and Slack and Teams get each escaped for Markdown", async () => {
      await runJob();

      const text: string = `${HOSTILE_TITLE} on ${HOSTILE_PAGE_NAME} is ${HOSTILE_STATE}: ${HOSTILE_RESOURCES_TEXT}`;
      const markdown: string = `${HOSTILE_TITLE_MARKDOWN} on ${HOSTILE_PAGE_NAME_MARKDOWN} is ${HOSTILE_STATE_MARKDOWN}: ${HOSTILE_RESOURCES_MARKDOWN}`;

      expect(sentMail()[0]!["subject"]).toBe(text);
      expect(sentSms()).toEqual([
        `${StatusPageSubscriberNotificationMethod.SMS}: ${text}`,
      ]);
      expect(sentSlack()).toEqual([
        `${StatusPageSubscriberNotificationMethod.Slack}: ${markdown}`,
      ]);
      expect(sentTeams()).toEqual([
        `${StatusPageSubscriberNotificationMethod.MicrosoftTeams}: ${markdown}`,
      ]);
      // Rendered, the chat message reads exactly what was written.
      expect(withoutMarkdownEscapes(markdown)).toBe(text);
      for (const message of [
        sentMail()[0]!["subject"] as string,
        ...sentSms(),
        ...sentSlack(),
        ...sentTeams(),
      ]) {
        expectNoHtmlEntities(message);
      }
      for (const message of [...sentSlack(), ...sentTeams()]) {
        expectNoUnescapedAngleBracket(message);
      }

      expect(sentWebhooks()[0]!["statusPageName"]).toBe(HOSTILE_PAGE_NAME);
      expect(sentWebhooks()[0]!["data"]).toEqual(
        expect.objectContaining({
          scheduledMaintenanceTitle: HOSTILE_TITLE,
          resourcesAffected: HOSTILE_RESOURCES_TEXT,
        }),
      );
    });
  });

  test("the default email gets the resource list escaped, and the chat defaults get every plain value escaped for Markdown", async () => {
    mock(
      StatusPageSubscriberService.getStatusPagesToSendNotification,
    ).mockResolvedValue([statusPage({ page: HOSTILE_PAGE })] as never);

    await runJob();

    expect(sentMail()[0]!["vars"]).toEqual(
      expect.objectContaining({
        resourcesAffected: HOSTILE_RESOURCES_HTML,
        eventTitle: HOSTILE_TITLE,
        eventState: HOSTILE_STATE,
        statusPageName: HOSTILE_PAGE_NAME,
      }),
    );
    for (const message of [sentSlack()[0]!, sentTeams()[0]!]) {
      expect(message).toContain(
        `## Scheduled Maintenance State Update - ${HOSTILE_PAGE_NAME_MARKDOWN}`,
      );
      expect(message).toContain(`**Event:** ${HOSTILE_TITLE_MARKDOWN}`);
      expect(message).toContain(
        `**State Changed To:** ${HOSTILE_STATE_MARKDOWN}`,
      );
      expect(message).toContain(
        `**Resources Affected:** ${HOSTILE_RESOURCES_MARKDOWN}`,
      );
      expectNoUnescapedAngleBracket(message);
    }
    for (const message of [...sentSms(), ...sentSlack(), ...sentTeams()]) {
      expectNoHtmlEntities(message);
      expect(message).not.toContain("<br/>");
    }
  });
});

/*
 * A title, a state's name, a status page's name or a resource's name can
 * hold a line break, a link whose words hide where it goes and a Slack
 * mention: the API, an import or a monitor can set one so. A Slack or Teams
 * message is Markdown, so each is escaped there, in the default messages and
 * in a custom template alike: it reads on one line, exactly as written, and
 * notifies nobody. The feed line naming the new state reads it as text too.
 */
describe("ScheduledMaintenanceStateTimeline chat messages show values as text", () => {
  beforeEach(() => {
    const timeline: ScheduledMaintenanceStateTimeline = stateTimeline();
    timeline.scheduledMaintenanceState!.name = MULTILINE_STATE_NAME;
    pendingTimelines = [timeline];

    const event: ScheduledMaintenance = scheduledEvent();
    event.title = MULTILINE_TITLE;
    storedEvent = event;

    mock(
      StatusPageSubscriberService.getStatusPagesToSendNotification,
    ).mockResolvedValue([
      statusPage({ page: { ...MAIN_PAGE, pageTitle: MULTILINE_PAGE_NAME } }),
    ] as never);
    mock(StatusPageResourceService.findByMonitors).mockResolvedValue([
      resource({
        statusPageId: STATUS_PAGE_ID,
        displayName: MULTILINE_RESOURCE_NAME,
      }),
    ] as never);
  });

  test("the default Slack and Teams messages", async () => {
    await runJob();

    expect(sentSlack()).toHaveLength(1);
    expect(sentTeams()).toHaveLength(1);

    for (const message of [...sentSlack(), ...sentTeams()]) {
      expectChatMessageShowsValuesAsText(message, [
        MULTILINE_PAGE_NAME,
        MULTILINE_TITLE,
        MULTILINE_STATE_NAME,
        MULTILINE_RESOURCE_NAME,
      ]);
      // The page's name starts no block of its own under the heading.
      expect(withoutMarkdownEscapes(message.split("\n")[0]!)).toBe(
        `## Scheduled Maintenance State Update - ${onOneLine(MULTILINE_PAGE_NAME)}`,
      );
      // The message's own links are still links.
      expect(message).toContain(`[View Status Page](${STATUS_PAGE_URL})`);
    }
  });

  test("a custom Slack or Teams template", async () => {
    mock(
      StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage,
    ).mockImplementation(async (args: unknown) => {
      const method: string = (args as JSONObject)[
        "notificationMethod"
      ] as string;
      return method === StatusPageSubscriberNotificationMethod.Slack ||
        method === StatusPageSubscriberNotificationMethod.MicrosoftTeams
        ? customTemplate(
            "**{{scheduledMaintenanceTitle}}** on {{statusPageName}} is {{scheduledMaintenanceState}}: {{resourcesAffected}}\n\n{{scheduledMaintenanceDescription}}\n\n[Details]({{detailsUrl}})",
          )
        : null;
    });

    await runJob();

    expect(sentSlack()).toHaveLength(1);
    expect(sentTeams()).toHaveLength(1);

    for (const message of [...sentSlack(), ...sentTeams()]) {
      expectChatMessageShowsValuesAsText(message, [
        MULTILINE_TITLE,
        MULTILINE_PAGE_NAME,
        MULTILINE_STATE_NAME,
        MULTILINE_RESOURCE_NAME,
      ]);
      // The description is Markdown its author wrote, and keeps its formatting.
      expect(message).toContain(
        `\n\n${DESCRIPTION}\n\n[Details](${DETAILS_URL})`,
      );
    }

    // Webhooks are not Markdown: they get the values as written.
    expect(sentWebhooks()[0]!["statusPageName"]).toBe(MULTILINE_PAGE_NAME);
    expect(sentWebhooks()[0]!["data"]).toEqual(
      expect.objectContaining({
        scheduledMaintenanceTitle: MULTILINE_TITLE,
        scheduledMaintenanceState: MULTILINE_STATE_NAME,
        resourcesAffected: MULTILINE_RESOURCE_NAME,
      }),
    );
  });

  test("the feed line names the new state as text", async () => {
    await runJob();

    const feedInfo: string = feedItems()[0]!["feedInfoInMarkdown"] as string;

    expectChatMessageShowsValuesAsText(feedInfo, [MULTILINE_STATE_NAME]);
    expect(feedInfo).toContain(`(${DASHBOARD_URL})`);
  });
});

/*
 * Subscribers who chose resources, on a page that shows the event's monitor
 * through a monitor group: whoever picked the group hears that the event
 * started or ended, as whoever picked the monitor does.
 */
describe("ScheduledMaintenanceStateTimeline subscribers who picked a monitor group", () => {
  function emailsSentTo(): Array<string> {
    return sentMail().map((mail: JSONObject): string => {
      return (mail["toEmail"] as Email).toString();
    });
  }

  function givenSubscribers(subscribers: Array<StatusPageSubscriber>): void {
    mock(
      StatusPageSubscriberService.getSubscribersByStatusPage,
    ).mockResolvedValue(subscribers as never);
  }

  beforeEach(() => {
    mock(
      StatusPageSubscriberService.getStatusPagesToSendNotification,
    ).mockResolvedValue([
      lettingSubscribersChooseResources(statusPage()),
    ] as never);
    decideWithTheRealSubscriberPreferences(
      StatusPageSubscriberService.shouldSendNotification,
    );
  });

  test("a page that shows the monitor only through a group tells the group's subscribers, and not another group's", async () => {
    const page: ReturnType<typeof pageShowingTheMonitorThroughAGroup> =
      pageShowingTheMonitorThroughAGroup(STATUS_PAGE_ID);
    mock(StatusPageResourceService.findByMonitors).mockResolvedValue(
      page.affectedResources as never,
    );
    givenSubscribers(page.subscribers);

    await runJob();

    expect(emailsSentTo()).toEqual(page.told);
    expect(emailsSentTo()).not.toContain(fanEmail(ResourceFan.OtherGroup));
  });

  test("a page that lists the monitor and its group tells each of their subscribers once", async () => {
    const page: ReturnType<typeof pageShowingTheMonitorTwice> =
      pageShowingTheMonitorTwice(STATUS_PAGE_ID);
    mock(StatusPageResourceService.findByMonitors).mockResolvedValue(
      page.affectedResources as never,
    );
    givenSubscribers(page.subscribers);

    await runJob();

    expect(emailsSentTo()).toEqual(page.told);
  });

  test("nobody who picked only another group is told", async () => {
    mock(StatusPageResourceService.findByMonitors).mockResolvedValue(
      pageShowingTheMonitorThroughAGroup(STATUS_PAGE_ID)
        .affectedResources as never,
    );
    givenSubscribers(fansOn(STATUS_PAGE_ID, [ResourceFan.OtherGroup]));

    await runJob();

    expect(sentMail()).toHaveLength(0);
  });
});

describe("ScheduledMaintenanceStateTimeline unsubscribe links", () => {
  test("every message links to the subscriber's own unsubscribe page, token included", async () => {
    await runJob();

    /*
     * The job hands getUnsubscribeLink the subscriber row it read - with its
     * unsubscribe token - so the link works on private status pages without
     * signing in. An id alone, or the old manage page, would not.
     */
    expectEveryUnsubscribeLinkToCarryAToken(
      StatusPageSubscriberService.getUnsubscribeLink,
    );
  });
});

/*
 * A blocked project's status pages send nothing: the one lookup every
 * subscriber notification reads (getStatusPagesToSendNotification) leaves
 * them out, so the job finds no page to send from. It says why, rather than
 * that every page hides maintenance events, and does not report the state
 * change as sent.
 */
describe("ScheduledMaintenanceStateTimeline notifications of a blocked project", () => {
  beforeEach(() => {
    mock(
      StatusPageSubscriberService.getStatusPagesToSendNotification,
    ).mockResolvedValue([] as never);
    mock(ProjectService.isProjectBlocked).mockResolvedValue(true as never);
  });

  test("the state change is marked Skipped with the reason, and nothing is sent", async () => {
    await runJob();

    nothingSent();
    expect(
      StatusPageSubscriberService.getSubscribersByStatusPage,
    ).not.toHaveBeenCalled();
    expect(ProjectService.isProjectBlocked).toHaveBeenCalledWith(PROJECT_ID);
    expect(statusWrites()[statusWrites().length - 1]).toEqual({
      subscriberNotificationStatus:
        StatusPageSubscriberNotificationStatus.Skipped,
      subscriberNotificationStatusMessage:
        STATUS_PAGE_OF_BLOCKED_PROJECT_SENDS_NOTHING_MESSAGE,
    });
    // No feed item says subscribers were, or were not, told of it.
    expect(feedItems()).toEqual([]);
  });

  test("with no page left in a project that is not blocked, settles as before", async () => {
    mock(ProjectService.isProjectBlocked).mockResolvedValue(false as never);

    await runJob();

    nothingSent();
    expect(statusWrites()[statusWrites().length - 1]).toEqual({
      subscriberNotificationStatus:
        StatusPageSubscriberNotificationStatus.Skipped,
      subscriberNotificationStatusMessage:
        "Not sent to any subscriber. All associated status pages either do not send notifications to their subscribers, hide maintenance events, or had no matching subscribers.",
    });
  });

  test("a live project's state change is sent without asking about its project", async () => {
    mock(
      StatusPageSubscriberService.getStatusPagesToSendNotification,
    ).mockResolvedValue([statusPage()] as never);
    mock(ProjectService.isProjectBlocked).mockResolvedValue(false as never);

    await runJob();

    expect(MailService.sendMail).toHaveBeenCalled();
    expect(ProjectService.isProjectBlocked).not.toHaveBeenCalled();
  });
});

/*
 * A CUSTOM TEMPLATE'S VALUES, IN ITS PAGE'S LANGUAGE: OneUptime's default
 * state names and the event's date are in the page's default language
 * (SubscriberTemplateValues), a project's own state as written, English
 * for a page with no default language.
 */
describe("ScheduledMaintenanceStateTimeline custom templates, in the page's language", () => {
  const VALUES: string =
    "{{scheduledMaintenanceState}}|{{scheduledAt}}|{{scheduledMaintenanceTitle}}";

  const usePageIn: (language: string) => void = (language: string): void => {
    useCustomTemplates({ body: VALUES });

    const page: StatusPage = statusPage({ withCustomDelivery: true });
    page.defaultLanguage = language;

    mock(
      StatusPageSubscriberService.getStatusPagesToSendNotification,
    ).mockResolvedValue([page] as never);
  };

  test("a default state name, and the date, are the page's language's", async () => {
    pendingTimelines[0]!.scheduledMaintenanceState!.name = "Ongoing";
    usePageIn("de");

    await runJob();

    const germanDate: string = writeInLanguage("de", (): string => {
      return OneUptimeDate.getDateAsUserFriendlyFormattedString(STARTS_AT);
    });

    expect(germanDate).not.toBe(STARTS_AT_STRING);

    const calls: Array<CompileTemplateCall> = compileTemplateCalls();
    expect(calls.length).toBeGreaterThan(0);
    for (const call of calls) {
      expect(call.variables["scheduledMaintenanceState"]).toBe("Laufend");
      expect(call.variables["scheduledAt"]).toBe(germanDate);
      expect(call.variables["scheduledMaintenanceTitle"]).toBe(EVENT_TITLE);
    }
  });

  test("a project's own state name reads as written", async () => {
    usePageIn("de");

    await runJob();

    for (const call of compileTemplateCalls()) {
      expect(call.variables["scheduledMaintenanceState"]).toBe(STATE_NAME);
    }
  });

  test("a page without a default language fills them in English", async () => {
    pendingTimelines[0]!.scheduledMaintenanceState!.name = "Ongoing";
    useCustomTemplates({ body: VALUES });

    await runJob();

    for (const call of compileTemplateCalls()) {
      expect(call.variables["scheduledMaintenanceState"]).toBe("Ongoing");
      expect(call.variables["scheduledAt"]).toBe(STARTS_AT_STRING);
    }
  });
});
