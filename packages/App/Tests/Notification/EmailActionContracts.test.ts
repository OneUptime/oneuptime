import Handlebars from "handlebars";
import { registerEmailLanguageHelpers } from "../../FeatureSet/Notification/Utils/EmailLanguage";
import fs from "fs";
import Path from "path";
import { beforeAll, describe, expect, test } from "@jest/globals";
import { registerEmailBrandHelpers } from "./Fixtures/EmailBrandHelpers";
import { decodeHtmlEntities, htmlAsText } from "Common/Tests/Helpers/HtmlText";

const TEMPLATES_DIR: string = Path.resolve(
  __dirname,
  "../../FeatureSet/Notification/Templates",
);
const handlebars: typeof Handlebars = Handlebars.create();
// The email language helpers the templates word their text with.
registerEmailLanguageHelpers(handlebars);

/*
 * Every navigation input has a different destination. A logo, preferences link,
 * copyable fallback, or another action therefore cannot satisfy the primary
 * button assertion by accident. These inputs and the contracts below are
 * explicit test data, not extracted from the templates being tested.
 */
const DESTINATION_KEYS: ReadonlyArray<string> = [
  "homeURL",
  "homeUrl",
  "statusPageUrl",
  "detailsUrl",
  "tokenVerifyUrl",
  "registrationLink",
  "registerLink",
  "signInLink",
  "confirmationUrl",
  "manageSubscriptionUrl",
  "unsubscribeUrl",
  "notificationPreferencesUrl",
  "preferencesLink",
  "projectHomeLink",
  "dashboardLink",
  "adminDashboardLink",
  "invoicePdfUrl",
  "incidentViewLink",
  "alertViewLink",
  "episodeViewLink",
  "monitorViewLink",
  "scheduledMaintenanceViewLink",
  "onCallPolicyViewLink",
  "scheduleViewLink",
  "getCoverLink",
  "statusPageViewLink",
  "viewAIAgentLink",
  "viewAIAgentsLink",
  "viewProbeLink",
  "viewProbesLink",
  "viewRunnerLink",
  "viewMonitorsLink",
  "sloViewLink",
  "tableViewLink",
  "pipelineViewLink",
  "dataStoreViewLink",
  "resourceViewLink",
  "acknowledgeIncidentLink",
  "acknowledgeAlertLink",
  "acknowledgeIncidentEpisodeLink",
  "acknowledgeAlertEpisodeLink",
  "passOnLink",
  "twoFactorAuthUrl",
  "forgotPasswordUrl",
  "capacityPageLink",
  "healthPageLink",
  "upgradeGuideLink",
  "usageLink",
  "billingLink",
];
type DestinationKey = (typeof DESTINATION_KEYS)[number];

function destination(key: DestinationKey): string {
  return `https://actions.example.com/${key}?token=${key}-42&label="A & B"&next=%2Foverview%3Fa%3D1%26b%3D2#details`;
}

interface Anchor {
  href: string;
  text: string;
  classes: Array<string>;
}

interface ExpectedAnchor {
  href: string;
  text: string;
}

function anchors(html: string): Array<Anchor> {
  return Array.from(html.matchAll(/<a\b([^>]*)>([\s\S]*?)<\/a>/gi)).map(
    (match: RegExpMatchArray): Anchor => {
      const attributes: Record<string, string> = {};
      for (const attribute of match[1]!.matchAll(
        /\b([\w-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g,
      )) {
        attributes[attribute[1]!.toLowerCase()] = decodeHtmlEntities(
          attribute[2] ?? attribute[3] ?? "",
        );
      }
      return {
        href: attributes["href"] ?? "",
        text: htmlAsText(match[2]!).trim(),
        classes: (attributes["class"] ?? "").split(/\s+/),
      };
    },
  );
}

function action(key: DestinationKey, text: string): ExpectedAnchor {
  return { href: destination(key), text };
}

function copyable(key: DestinationKey): ExpectedAnchor {
  return { href: destination(key), text: destination(key) };
}

function render(
  template: string,
  overrides: Record<string, unknown> = {},
): string {
  const vars: Record<string, unknown> = {
    year: "2026",
    logoUrl: "",
    statusPageName: "Acme Status",
    title: "Service update",
    subject: "Service update",
    projectName: "Acme Production",
    healthPageButtonText: "Inspect database health & capacity",
    hasResources: "false",
    hasMore: "false",
    rows: [],
    alerts: [],
    incidents: [],
  };
  for (const key of DESTINATION_KEYS) {
    vars[key] = destination(key);
  }
  return handlebars.compile(
    fs.readFileSync(Path.join(TEMPLATES_DIR, `${template}.hbs`), "utf8"),
  )({ ...vars, ...overrides });
}

function expectNavigation(
  html: string,
  expectedActions: Array<ExpectedAnchor>,
  expectedFallbacks: Array<ExpectedAnchor>,
): void {
  const parsed: Array<Anchor> = anchors(html);
  const primary: Array<Anchor> = parsed.filter((anchor: Anchor): boolean => {
    return anchor.classes.includes("st-Button-link");
  });
  const fallbacks: Array<Anchor> = parsed.filter((anchor: Anchor): boolean => {
    return (
      !anchor.classes.includes("st-Button-link") &&
      anchor.href !== "" &&
      anchor.text === anchor.href
    );
  });
  const navigation: (anchor: Anchor) => ExpectedAnchor = (
    anchor: Anchor,
  ): ExpectedAnchor => {
    return { href: anchor.href, text: anchor.text };
  };

  /*
   * Compare actual controls, including their labels and order. Merely finding a
   * URL somewhere in the document would pass when only a fallback survived.
   */
  expect(primary.map(navigation)).toEqual(expectedActions);
  expect(fallbacks.map(navigation)).toEqual(expectedFallbacks);
}

beforeAll(() => {
  for (const filename of fs.readdirSync(Path.join(TEMPLATES_DIR, "Partials"))) {
    if (filename.endsWith(".hbs")) {
      handlebars.registerPartial(
        filename.slice(0, -4),
        fs.readFileSync(Path.join(TEMPLATES_DIR, "Partials", filename), "utf8"),
      );
    }
  }
  handlebars.registerHelper("concat", (...args: Array<unknown>): string => {
    return args
      .slice(0, -1)
      .map((value: unknown): string => {
        return value === null || value === undefined ? "" : String(value);
      })
      .join("");
  });
  handlebars.registerHelper(
    "ifCond",
    function (
      this: unknown,
      left: unknown,
      right: unknown,
      options: Handlebars.HelperOptions,
    ): string {
      return left === right ? options.fn(this) : options.inverse(this);
    },
  );
  handlebars.registerHelper(
    "ifNotCond",
    function (
      this: unknown,
      left: unknown,
      right: unknown,
      options: Handlebars.HelperOptions,
    ): string {
      return left !== right ? options.fn(this) : options.inverse(this);
    },
  );
  registerEmailBrandHelpers(handlebars);
});

/*
 * [template, primary destination input, primary label, copyable destination]
 * A null copyable destination means the email deliberately has no URL fallback.
 */
const SINGLE_ACTION_CONTRACTS: Array<
  [string, DestinationKey, string, DestinationKey | null]
> = [
  [
    "AIAgentConnectionStatusChange",
    "viewAIAgentsLink",
    "Open Code",
    "viewAIAgentsLink",
  ],
  [
    "AIAgentOwnerAdded",
    "viewAIAgentLink",
    "View on Dashboard",
    "viewAIAgentLink",
  ],
  [
    "AlertEpisodeOwnerAdded",
    "episodeViewLink",
    "View on Dashboard",
    "episodeViewLink",
  ],
  [
    "AlertEpisodeOwnerAlertAdded",
    "episodeViewLink",
    "View Alert Episode",
    "episodeViewLink",
  ],
  [
    "AlertEpisodeOwnerNotePosted",
    "episodeViewLink",
    "View on Dashboard",
    "episodeViewLink",
  ],
  [
    "AlertEpisodeOwnerResourceCreated",
    "episodeViewLink",
    "View on Dashboard",
    "episodeViewLink",
  ],
  [
    "AlertEpisodeOwnerStateChanged",
    "episodeViewLink",
    "View on Dashboard",
    "episodeViewLink",
  ],
  ["AlertOwnerAdded", "alertViewLink", "View on Dashboard", "alertViewLink"],
  [
    "AlertOwnerNotePosted",
    "alertViewLink",
    "View on Dashboard",
    "alertViewLink",
  ],
  [
    "AlertOwnerResourceCreated",
    "alertViewLink",
    "View on Dashboard",
    "alertViewLink",
  ],
  [
    "AlertOwnerStateChanged",
    "alertViewLink",
    "View on Dashboard",
    "alertViewLink",
  ],
  [
    "AlertOwnerUnresolvedReminder",
    "alertViewLink",
    "View on Dashboard",
    "alertViewLink",
  ],
  [
    "ClickhouseCapacityWarning",
    "capacityPageLink",
    "View ClickHouse Capacity",
    null,
  ],
  [
    "CompleteRegistration",
    "registrationLink",
    "Complete Registration",
    "registrationLink",
  ],
  // Made an owner of a table, a pipeline or a data store (#9681).
  [
    "DataAssetOwnerAdded",
    "tableViewLink",
    "View on Dashboard",
    "tableViewLink",
  ],
  [
    "DataPipelineOwnerAdded",
    "pipelineViewLink",
    "View on Dashboard",
    "pipelineViewLink",
  ],
  [
    "DataStoreOwnerAdded",
    "dataStoreViewLink",
    "View on Dashboard",
    "dataStoreViewLink",
  ],
  // Made an owner of a service, infrastructure, a dashboard, on-call (#9700).
  [
    "ResourceOwnerAdded",
    "resourceViewLink",
    "View on Dashboard",
    "resourceViewLink",
  ],
  [
    "ConfirmProjectSsoSignIn",
    "confirmationUrl",
    "Confirm Sign-In",
    "confirmationUrl",
  ],
  [
    "ConfirmStatusPageSubscription",
    "confirmationUrl",
    "Confirm Subscription",
    "statusPageUrl",
  ],
  ["EmailChanged", "tokenVerifyUrl", "Verify Email", "tokenVerifyUrl"],
  ["ForgotPassword", "tokenVerifyUrl", "Reset Password", "tokenVerifyUrl"],
  // The first password of an account a master admin created (#9139).
  ["SetPassword", "tokenVerifyUrl", "Set Your Password", "tokenVerifyUrl"],
  /*
   * "Your password was changed": the way out for somebody who did not
   * change it is a reset, sent to the address on the account.
   */
  ["PasswordChanged", "forgotPasswordUrl", "Reset your password", null],
  [
    "IncidentEpisodeOwnerAdded",
    "episodeViewLink",
    "View on Dashboard",
    "episodeViewLink",
  ],
  [
    "IncidentEpisodeOwnerIncidentAdded",
    "episodeViewLink",
    "View Incident Episode",
    "episodeViewLink",
  ],
  [
    "IncidentEpisodeOwnerNotePosted",
    "episodeViewLink",
    "View on Dashboard",
    "episodeViewLink",
  ],
  [
    "IncidentEpisodeOwnerResourceCreated",
    "episodeViewLink",
    "View on Dashboard",
    "episodeViewLink",
  ],
  [
    "IncidentEpisodeOwnerStateChanged",
    "episodeViewLink",
    "View on Dashboard",
    "episodeViewLink",
  ],
  [
    "IncidentMemberAdded",
    "incidentViewLink",
    "View on Dashboard",
    "incidentViewLink",
  ],
  [
    "IncidentOwnerAdded",
    "incidentViewLink",
    "View on Dashboard",
    "incidentViewLink",
  ],
  [
    "IncidentOwnerNotePosted",
    "incidentViewLink",
    "View on Dashboard",
    "incidentViewLink",
  ],
  [
    "IncidentOwnerResourceCreated",
    "incidentViewLink",
    "View on Dashboard",
    "incidentViewLink",
  ],
  [
    "IncidentOwnerStateChanged",
    "incidentViewLink",
    "View on Dashboard",
    "incidentViewLink",
  ],
  [
    "IncidentOwnerUnresolvedReminder",
    "incidentViewLink",
    "View on Dashboard",
    "incidentViewLink",
  ],
  [
    "InstanceCapacityWarning",
    "healthPageLink",
    "Inspect database health & capacity",
    null,
  ],
  ["MagicLink", "tokenVerifyUrl", "Sign In", "tokenVerifyUrl"],
  [
    "ManageExistingStatusPageSubscriberSubscription",
    "manageSubscriptionUrl",
    "Manage Subscription",
    "statusPageUrl",
  ],
  [
    "MonitorOwnerAdded",
    "monitorViewLink",
    "View on Dashboard",
    "monitorViewLink",
  ],
  [
    "MonitorOwnerResourceCreated",
    "monitorViewLink",
    "View on Dashboard",
    "monitorViewLink",
  ],
  [
    "MonitorOwnerStatusChanged",
    "monitorViewLink",
    "View on Dashboard",
    "monitorViewLink",
  ],
  [
    "MonitorProbesStatus",
    "monitorViewLink",
    "View on Dashboard",
    "monitorViewLink",
  ],
  [
    "MonitorsAffectedByProbeStatus",
    "viewMonitorsLink",
    "View Monitors",
    "viewMonitorsLink",
  ],
  ["NotificationRollup", "projectHomeLink", "View Your Project", null],
  [
    "PostgresHealthWarning",
    "healthPageLink",
    "Inspect database health & capacity",
    null,
  ],
  [
    "ProbeConnectionStatusChange",
    "viewProbesLink",
    "View Probes",
    "viewProbesLink",
  ],
  ["ProbeOwnerAdded", "viewProbeLink", "View on Dashboard", "viewProbeLink"],
  // A Runner went offline, or is back (#12963).
  [
    "RunnerConnectionStatusChange",
    "viewRunnerLink",
    "View Runner",
    "viewRunnerLink",
  ],
  [
    "ProjectSubscriptionOverdue",
    "dashboardLink",
    "View on Dashboard",
    "dashboardLink",
  ],
  [
    "RedisHealthWarning",
    "healthPageLink",
    "Inspect database health & capacity",
    null,
  ],
  [
    "SecurityAdvisoryAffectsInstallation",
    "upgradeGuideLink",
    "How to Upgrade",
    "upgradeGuideLink",
  ],
  [
    "ScheduledMaintenanceOwnerAdded",
    "scheduledMaintenanceViewLink",
    "View on Dashboard",
    "scheduledMaintenanceViewLink",
  ],
  [
    "ScheduledMaintenanceOwnerNotePosted",
    "scheduledMaintenanceViewLink",
    "View on Dashboard",
    "scheduledMaintenanceViewLink",
  ],
  [
    "ScheduledMaintenanceOwnerResourceCreated",
    "scheduledMaintenanceViewLink",
    "View on Dashboard",
    "scheduledMaintenanceViewLink",
  ],
  [
    "ScheduledMaintenanceOwnerStateChanged",
    "scheduledMaintenanceViewLink",
    "View on Dashboard",
    "scheduledMaintenanceViewLink",
  ],
  [
    "ScheduledMaintenanceOwnerUnresolvedReminder",
    "scheduledMaintenanceViewLink",
    "View on Dashboard",
    "scheduledMaintenanceViewLink",
  ],
  [
    "SignupWelcomeEmail",
    "tokenVerifyUrl",
    "Verify Email Address",
    "tokenVerifyUrl",
  ],
  // A self-hosted account is ready at sign-up: it opens the Dashboard (#7988).
  [
    "SignupAccountReadyEmail",
    "dashboardLink",
    "Open OneUptime",
    "dashboardLink",
  ],
  ["SloOwnerStatusChanged", "sloViewLink", "View on Dashboard", "sloViewLink"],
  [
    "StatusPageForgotPassword",
    "tokenVerifyUrl",
    "Reset your password",
    "tokenVerifyUrl",
  ],
  ["StatusPageMagicLink", "tokenVerifyUrl", "Sign In", "tokenVerifyUrl"],
  [
    "StatusPageOwnerAdded",
    "statusPageViewLink",
    "View on Dashboard",
    "statusPageViewLink",
  ],
  [
    "StatusPageOwnerResourceCreated",
    "statusPageViewLink",
    "View on Dashboard",
    "statusPageViewLink",
  ],
  ["StatusPagePasswordChanged", "homeURL", "Login to your account", "homeURL"],
  [
    "StatusPageWelcomeEmail",
    "tokenVerifyUrl",
    "Set up my account",
    "tokenVerifyUrl",
  ],
  [
    "SubscribedToStatusPage",
    "statusPageUrl",
    "Go to Status Page",
    "statusPageUrl",
  ],
  [
    "TwoFactorBackupCodeUsed",
    "twoFactorAuthUrl",
    "Manage Two-Factor Authentication",
    null,
  ],
  [
    "TwoFactorBackupCodesCreated",
    "twoFactorAuthUrl",
    "Manage two factor authentication",
    null,
  ],
  [
    "TwoFactorBackupCodesRegenerated",
    "twoFactorAuthUrl",
    "Manage two factor authentication",
    null,
  ],
  ["TwoFactorWrongCodes", "forgotPasswordUrl", "Reset your password", null],
  [
    "UserAddedToOnCallPolicy",
    "onCallPolicyViewLink",
    "View on Dashboard",
    "onCallPolicyViewLink",
  ],
  [
    "UserCurrentlyOnOnCallRoster",
    "onCallPolicyViewLink",
    "View on Dashboard",
    "onCallPolicyViewLink",
  ],
  [
    "UserNoLongerActiveOnOnCallRoster",
    "onCallPolicyViewLink",
    "View on Dashboard",
    "onCallPolicyViewLink",
  ],
  [
    "UserOnCallShiftReassigned",
    "scheduleViewLink",
    "View on Dashboard",
    "scheduleViewLink",
  ],
  [
    "UserRemovedFromOnCallPolicy",
    "onCallPolicyViewLink",
    "View on Dashboard",
    "onCallPolicyViewLink",
  ],
];

describe("the primary and copyable actions have independent destinations", () => {
  test.each(SINGLE_ACTION_CONTRACTS)(
    "%s keeps its named primary action and copyable fallback",
    (
      template: string,
      key: DestinationKey,
      label: string,
      fallback: DestinationKey | null,
    ) => {
      expectNavigation(
        render(template),
        [action(key, label)],
        fallback ? [copyable(fallback)] : [],
      );
    },
  );
});

/*
 * The four page-out emails: Acknowledge, with its link to copy, and - for
 * somebody who cannot take the page - "Escalate" under it, a second,
 * quieter button (OnCallPagePassOn). An email sent without a pass-on link
 * has Acknowledge alone.
 */
const PAGE_OUT_CONTRACTS: Array<[string, DestinationKey, string]> = [
  ["AcknowledgeAlert", "acknowledgeAlertLink", "Acknowledge Alert"],
  [
    "AcknowledgeAlertEpisode",
    "acknowledgeAlertEpisodeLink",
    "Acknowledge Alert Episode",
  ],
  ["AcknowledgeIncident", "acknowledgeIncidentLink", "Acknowledge Incident"],
  [
    "AcknowledgeIncidentEpisode",
    "acknowledgeIncidentEpisodeLink",
    "Acknowledge Incident Episode",
  ],
];

describe.each(PAGE_OUT_CONTRACTS)(
  "%s",
  (template: string, key: DestinationKey, label: string) => {
    test("acknowledges first, then offers escalating the page", () => {
      expectNavigation(
        render(template),
        [action(key, label), action("passOnLink", "Escalate")],
        [copyable(key)],
      );
    });

    test("escalating is the quieter, secondary button", () => {
      const passOn: Anchor | undefined = anchors(render(template)).find(
        (anchor: Anchor): boolean => {
          return anchor.text === "Escalate";
        },
      );

      expect(passOn).toBeDefined();
      expect(render(template)).toContain("#f1f5f9");
    });

    test.each([undefined, "", null])(
      "keeps Acknowledge alone when the pass-on link is %s",
      (passOnLink: unknown) => {
        expectNavigation(
          render(template, { passOnLink }),
          [action(key, label)],
          [copyable(key)],
        );
      },
    );
  },
);

/*
 * Upcoming shift emails: view the schedule/policy first, and - when the
 * shift can be covered - a secondary "Get Cover" button pre-filled with the
 * shift window (#11840). Without a cover link (e.g. a covering shift), the
 * primary button stands alone.
 */
const UPCOMING_SHIFT_CONTRACTS: Array<[string, DestinationKey, string]> = [
  ["UserOnCallShiftReminder", "scheduleViewLink", "View Schedule"],
  ["UserNextOnOnCallRoster", "onCallPolicyViewLink", "View on Dashboard"],
];

describe.each(UPCOMING_SHIFT_CONTRACTS)(
  "%s",
  (template: string, key: DestinationKey, label: string) => {
    test("opens the schedule/policy first, then offers Get Cover", () => {
      expectNavigation(
        render(template),
        [action(key, label), action("getCoverLink", "Get Cover")],
        [copyable(key)],
      );
    });

    test("Get Cover is the quieter, secondary button", () => {
      const getCover: Anchor | undefined = anchors(render(template)).find(
        (anchor: Anchor): boolean => {
          return anchor.text === "Get Cover";
        },
      );

      expect(getCover).toBeDefined();
      expect(render(template)).toContain("#f1f5f9");
    });

    test.each([undefined, "", null])(
      "keeps the primary action alone when the cover link is %s",
      (getCoverLink: unknown) => {
        expectNavigation(
          render(template, { getCoverLink }),
          [action(key, label)],
          [copyable(key)],
        );
      },
    );
  },
);

/*
 * The note/state-only notices offer a copyable link rather than a button.
 * Declaring both variants explicitly also protects their absence of a CTA.
 */
const SUBSCRIBER_CONTRACTS: Array<[string, string | null, string | null]> = [
  ["SubscriberIncidentCreated", "View Incident Details", "View Status Page"],
  [
    "SubscriberIncidentStateChanged",
    "View Incident Details",
    "View Status Page",
  ],
  [
    "SubscriberIncidentPostmortemCreated",
    "Read Full Postmortem",
    "View Status Page",
  ],
  ["SubscriberEpisodeCreated", "View Incident Details", "View Status Page"],
  [
    "SubscriberEpisodeStateChanged",
    "View Incident Details",
    "View Status Page",
  ],
  [
    "SubscriberScheduledMaintenanceEventCreated",
    "View Maintenance Details",
    "View Status Page",
  ],
  ["SubscriberAnnouncementCreated", "View Announcement", "View Status Page"],
  ["SubscriberAnnouncementUpdated", "View Announcement", "View Status Page"],
  [
    "StatusPageSubscriberReport",
    "View Full Status Page",
    "View Full Status Page",
  ],
  ["SubscriberIncidentNoteCreated", null, null],
  ["SubscriberIncidentNoteUpdated", null, null],
  ["SubscriberEpisodeNoteCreated", null, null],
  ["SubscriberEpisodeNoteUpdated", null, null],
  ["SubscriberScheduledMaintenanceEventNoteCreated", null, null],
  ["SubscriberScheduledMaintenanceEventNoteUpdated", null, null],
  ["SubscriberScheduledMaintenanceEventStateChanged", null, null],
];

describe.each(SUBSCRIBER_CONTRACTS)(
  "%s subscriber navigation",
  (
    template: string,
    detailsLabel: string | null,
    statusLabel: string | null,
  ) => {
    test("uses the event destination when both event and status destinations are present", () => {
      expectNavigation(
        render(template),
        detailsLabel ? [action("detailsUrl", detailsLabel)] : [],
        detailsLabel ? [] : [copyable("detailsUrl")],
      );
    });

    test.each([undefined, "", null])(
      "falls back to the status page for detailsUrl=%s",
      (detailsUrl: unknown) => {
        expectNavigation(
          render(template, { detailsUrl }),
          statusLabel ? [action("statusPageUrl", statusLabel)] : [],
          statusLabel ? [] : [copyable("statusPageUrl")],
        );
      },
    );

    test("keeps the event action when the general status destination is absent", () => {
      expectNavigation(
        render(template, { statusPageUrl: undefined }),
        detailsLabel ? [action("detailsUrl", detailsLabel)] : [],
        detailsLabel ? [] : [copyable("detailsUrl")],
      );
    });

    test("omits event navigation when neither destination is supplied", () => {
      expectNavigation(
        render(template, { detailsUrl: undefined, statusPageUrl: undefined }),
        [],
        [],
      );
    });
  },
);

describe("invitation actions respect membership and account state", () => {
  test.each([
    ["true", "true", "registerLink", "Create Your Account"],
    ["true", "false", "signInLink", "Sign In to OneUptime"],
    ["false", "true", "registerLink", "Create Your Account"],
    ["false", "false", "signInLink", "Sign In to OneUptime"],
    [undefined, undefined, "signInLink", "Sign In to OneUptime"],
  ] as Array<[string | undefined, string | undefined, DestinationKey, string]>)(
    "accepted=%s newUser=%s chooses the intended account action",
    (
      isInvitationAccepted: string | undefined,
      isNewUser: string | undefined,
      key: DestinationKey,
      label: string,
    ) => {
      expectNavigation(
        render("InviteMember", { isInvitationAccepted, isNewUser }),
        [action(key, label)],
        [copyable(key)],
      );
    },
  );
});

/*
 * The first account on a self-hosted server is its master admin: its
 * welcome opens the Dashboard, then - the quieter button - the Admin
 * Dashboard, where the server's settings are (#7988).
 */
describe("the welcome of a server's first account", () => {
  test("opens the Dashboard first, then the Admin Dashboard", () => {
    expectNavigation(
      render("SignupAccountReadyEmail", { isMasterAdmin: "true" }),
      [
        action("dashboardLink", "Open OneUptime"),
        action("adminDashboardLink", "Open Admin Dashboard"),
      ],
      [copyable("dashboardLink")],
    );
  });

  test.each([undefined, "", null])(
    "keeps the Dashboard alone when the Admin Dashboard's link is %s",
    (adminDashboardLink: unknown) => {
      expectNavigation(
        render("SignupAccountReadyEmail", {
          isMasterAdmin: "true",
          adminDashboardLink,
        }),
        [action("dashboardLink", "Open OneUptime")],
        [copyable("dashboardLink")],
      );
    },
  );
});

describe("invoice actions are independently available", () => {
  test("keeps PDF, its fallback, billing, and usage navigation distinct when all are present", () => {
    expectNavigation(
      render("Invoice"),
      [
        action("invoicePdfUrl", "View Invoice PDF"),
        action("dashboardLink", "View Billing Dashboard"),
        action("usageLink", "View Telemetry Usage & Budgets"),
      ],
      [copyable("invoicePdfUrl")],
    );
  });

  test.each([undefined, "", null])(
    "keeps PDF and usage navigation when the billing destination is %s",
    (dashboardLink: unknown) => {
      expectNavigation(
        render("Invoice", { dashboardLink }),
        [
          action("invoicePdfUrl", "View Invoice PDF"),
          action("usageLink", "View Telemetry Usage & Budgets"),
        ],
        [copyable("invoicePdfUrl")],
      );
    },
  );

  test.each([undefined, "", null])(
    "keeps billing and usage navigation when the PDF destination is %s",
    (invoicePdfUrl: unknown) => {
      expectNavigation(
        render("Invoice", { invoicePdfUrl }),
        [
          action("dashboardLink", "View Billing Dashboard"),
          action("usageLink", "View Telemetry Usage & Budgets"),
        ],
        [],
      );
    },
  );

  test.each([undefined, "", null])(
    "keeps PDF and billing navigation when the usage destination is %s",
    (usageLink: unknown) => {
      expectNavigation(
        render("Invoice", { usageLink }),
        [
          action("invoicePdfUrl", "View Invoice PDF"),
          action("dashboardLink", "View Billing Dashboard"),
        ],
        [copyable("invoicePdfUrl")],
      );
    },
  );

  test("omits all controls when no destination is supplied", () => {
    expectNavigation(
      render("Invoice", {
        invoicePdfUrl: undefined,
        dashboardLink: undefined,
        usageLink: undefined,
      }),
      [],
      [],
    );
  });
});

describe("telemetry spend alert actions are independently available", () => {
  test("keeps Usage, its fallback, and Billing navigation distinct when both are present", () => {
    expectNavigation(
      render("TelemetrySpendAlert"),
      [
        action("usageLink", "View Telemetry Usage & Budgets"),
        action("billingLink", "View Billing Settings"),
      ],
      [copyable("usageLink")],
    );
  });

  test.each([undefined, "", null])(
    "keeps Usage navigation when the billing destination is %s",
    (billingLink: unknown) => {
      expectNavigation(
        render("TelemetrySpendAlert", { billingLink }),
        [action("usageLink", "View Telemetry Usage & Budgets")],
        [copyable("usageLink")],
      );
    },
  );

  test.each([undefined, "", null])(
    "keeps Billing navigation when the usage destination is %s",
    (usageLink: unknown) => {
      expectNavigation(
        render("TelemetrySpendAlert", { usageLink }),
        [action("billingLink", "View Billing Settings")],
        [],
      );
    },
  );

  test("omits both controls when neither destination is supplied", () => {
    expectNavigation(
      render("TelemetrySpendAlert", {
        usageLink: undefined,
        billingLink: undefined,
      }),
      [],
      [],
    );
  });
});

/*
 * The grouped probe email names its action for the direction of the change:
 * a disconnect opens the list of monitors that lost their probes, a reconnect
 * the monitor list. Its per-monitor rows link each monitor's own page and are
 * neither a primary action nor a copyable fallback.
 */
describe("the grouped probe email labels its action for the direction", () => {
  test.each([
    ["true", "View Affected Monitors"],
    ["false", "View Monitors"],
  ] as Array<[string, string]>)(
    "isProbeDisconnected=%s uses %s",
    (isProbeDisconnected: string, label: string) => {
      expectNavigation(
        render("MonitorsAffectedByProbeStatus", {
          isProbeDisconnected,
          monitors: [
            {
              monitorName: "Checkout API",
              monitorViewLink: destination("monitorViewLink"),
            },
          ],
        }),
        [action("viewMonitorsLink", label)],
        [copyable("viewMonitorsLink")],
      );
    },
  );

  test("omits both controls when the destination is absent", () => {
    expectNavigation(
      render("MonitorsAffectedByProbeStatus", {
        isProbeDisconnected: "true",
        viewMonitorsLink: undefined,
      }),
      [],
      [],
    );
  });
});

describe("optional administrator actions do not become dead controls", () => {
  test.each([
    ["ClickhouseCapacityWarning", "capacityPageLink"],
    ["InstanceCapacityWarning", "healthPageLink"],
    ["PostgresHealthWarning", "healthPageLink"],
    ["RedisHealthWarning", "healthPageLink"],
    ["SecurityAdvisoryAffectsInstallation", "upgradeGuideLink"],
    ["ServedCertificateWarning", "healthPageLink"],
  ] as Array<[string, DestinationKey]>)(
    "%s omits its action when the destination is absent",
    (template: string, key: DestinationKey) => {
      expectNavigation(render(template, { [key]: undefined }), [], []);
    },
  );
});
