/*
 * The server's side of Server setup, in the page (#7027): the facts the
 * setup checklist is worked out from - by the rules the server uses
 * (Common/Types/ServerSetup) - the server's one settings row, the choices
 * and the hide an admin makes, what a test send answers, the email log
 * Settings > Emails lists (#6878), which keeps each test email, and what
 * else that page reads: whom outage notifications reach and where they go
 * (#12787, #12788, #12789), and the emails counted in the last day
 * (#12950). Only the data boundary is replaced: ModelAPI, API and the
 * signed-in master admin.
 *
 * Steered by the query string:
 *   - scene=fresh      a server that has just started: nothing set up (the
 *                      default)
 *   - scene=untested   email and SMS and calls set up, nothing tested yet
 *   - answer=accepted|refused|not-set-up   what every test send answers
 *                      (accepted when left out)
 *   - install=docker-compose|kubernetes    how the server was installed,
 *                      as it reads it; not known when left out
 *   - lang=de|fa       the frontends' German or Persian
 *
 * Recorded on window.__serverSetupFixture: every post the page makes
 * (posts), every change to the settings row (updates), and every read or
 * write the fixture does not model (unmodeled), which each spec expects to
 * stay empty.
 */
import GlobalConfig, {
  EmailServerType,
} from "Common/Models/DatabaseModels/GlobalConfig";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Hostname from "Common/Types/API/Hostname";
import ServerTwilioEnvironment, {
  SERVER_TWILIO_ENVIRONMENT_ROUTE,
} from "Common/Types/CallAndSMS/ServerTwilioEnvironment";
import Email from "Common/Types/Email";
import ServerEmailEnvironment, {
  SERVER_EMAIL_ENVIRONMENT_ROUTE,
} from "Common/Types/Email/ServerEmailEnvironment";
import ServerEmailLogUtil, {
  getServerEmailLogRetentionInDays,
  SERVER_EMAIL_LOG_FAILED_ONLY_QUERY,
  SERVER_EMAIL_LOG_PAGE_SIZE,
  SERVER_EMAIL_LOG_ROUTE,
  SERVER_EMAIL_LOG_SKIP_QUERY,
  ServerEmailLogStatus,
} from "Common/Types/Email/ServerEmailLog";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import Port from "Common/Types/Port";
import ServerSetupChecklistUtil from "Common/Types/ServerSetup/ServerSetupChecklist";
import NotificationDeliveryLedgerUtil from "Common/Types/NotificationDelivery/NotificationDeliveryLedger";
import { SERVER_ALERT_DESTINATIONS_ROUTE } from "Common/Types/ServerSending/ServerAlertDestinations";
import {
  ServerAlertChannel,
  ServerAlertSubject,
} from "Common/Types/ServerSending/ServerAlerts";
import { SERVER_ALERTS_ROUTE } from "Common/Types/ServerSending/ServerAlertsAnswer";
import ServerSendingStatusUtil from "Common/Types/ServerSending/ServerSendingStatus";
import { SERVER_SET_UP_PROBLEMS } from "Common/Types/ServerSending/ServerSetUpProblem";
import { SERVER_TEST_PUSH_REASONS } from "Common/Types/ServerSetup/ServerTestSend";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionUtil from "Common/UI/Utils/Permission";
import UserUtil from "Common/UI/Utils/User";

export const ADMIN_ID = "80000000-0000-4000-8000-000000000001";
export const ADMIN_EMAIL = "ada@acme-commerce.example";
const MAIL_SERVER = "smtp.acme-commerce.example";

const params = new URLSearchParams(window.location.search);

export const language = ["de", "fa"].includes(params.get("lang"))
  ? params.get("lang")
  : "en";
const isSetUp = params.get("scene") === "untested";
const testAnswer = ["refused", "not-set-up"].includes(params.get("answer"))
  ? params.get("answer")
  : "accepted";
const installKind = ["docker-compose", "kubernetes"].includes(
  params.get("install"),
)
  ? params.get("install")
  : "unknown";

const record = { posts: [], updates: [], unmodeled: [] };
window.__serverSetupFixture = record;

const now = () => {
  return new Date().toISOString();
};

/*
 * Why a channel sends nothing yet, in the server's words
 * (Common/Server/Utils/ServerSending/ServerChannelSetup), and why a test
 * push went nowhere: the admin has no device registered.
 */
const NOT_SET_UP = {
  email: SERVER_SET_UP_PROBLEMS.emailNotSetUp,
  sms: SERVER_SET_UP_PROBLEMS.smsNotSetUp,
  call: SERVER_SET_UP_PROBLEMS.callNotSetUp,
  push: SERVER_TEST_PUSH_REASONS.noDevices,
};

/*
 * The same, as words the page says in its reader's language (#9437), as
 * the server sends them beside the English. A test push's own reasons are
 * keys of the Admin Dashboard already, and come as they are.
 */
const NOT_SET_UP_WORDS = {
  email: { template: SERVER_SET_UP_PROBLEMS.emailNotSetUp, values: {} },
  sms: { template: SERVER_SET_UP_PROBLEMS.smsNotSetUp, values: {} },
  call: { template: SERVER_SET_UP_PROBLEMS.callNotSetUp, values: {} },
};

// What took a test, as the server names it.
const SENT_THROUGH = {
  email: MAIL_SERVER,
  sms: "Twilio",
  call: "Twilio",
  push: null,
};

// What each provider said when it refused one, word for word.
const REFUSED = {
  email: "535 5.7.8 Username and Password not accepted",
  sms: "The 'From' phone number +14155550100 is not a valid, SMS-capable inbound phone number.",
  call: "The 'From' phone number +14155550100 is not a valid, voice-capable inbound phone number.",
  push: "Chrome on Linux: 410 Gone",
};

function channel(name, state, extra) {
  return {
    channel: name,
    state: state,
    hasWorked: state === "working",
    lastWorkedAt: state === "working" ? now() : null,
    failingSince: null,
    lastFailure: null,
    setUpProblem: state === "not-set-up" ? NOT_SET_UP[name] : null,
    ...(state === "not-set-up" && NOT_SET_UP_WORDS[name]
      ? { setUpProblemWords: NOT_SET_UP_WORDS[name] }
      : {}),
    ...(extra || {}),
  };
}

// What the server reads: a server that has just started, or one set up.
const facts = {
  isHttpsSetUp: false,
  areSignupsClosed: false,
  email: channel("email", isSetUp ? "untested" : "not-set-up"),
  sms: channel("sms", isSetUp ? "untested" : "not-set-up"),
  call: channel("call", isSetUp ? "untested" : "not-set-up"),
  // Push is on, as on every server until it is turned off.
  push: channel("push", "untested"),
  emailSentThrough: isSetUp ? MAIL_SERVER : null,
  smsSentThrough: "Twilio",
  callSentThrough: "Twilio",
  globalProbes: { total: 1, reporting: 0 },
  updateChecks: {
    isDisabled: false,
    lastCheckedAt: now(),
    lastFailure: null,
  },
  lastBackup: null,
  lastScriptBackup: null,
  hasScheduledBackups: false,
  installKind: installKind,
  isBrowserPushSetUp: false,
  hasAiProvider: false,
  hasSingleSignOn: false,
  choices: { choices: {}, hiddenBy: {} },
};

/*
 * The server's email log (GET /global-config/email-log, #6878), newest
 * first: what it keeps of each email it sent that belongs to no project, and
 * of each it failed to send. Neither scene has sent one yet - a fresh server
 * has nothing set up, and an untested one has never sent - so it starts
 * empty; each test email Settings > Emails sends through the server's
 * settings is kept, sent or failed with the mail server's words, as
 * ServerTestSendService sends it. One that is not set up sends nothing,
 * and keeps nothing.
 */
const emailLog = [];

function logTestEmail(toEmail, failure) {
  emailLog.unshift({
    id: `5e000000-0000-4000-8000-${String(emailLog.length + 1).padStart(12, "0")}`,
    at: now(),
    toEmail: toEmail,
    subject: "Test Email from OneUptime",
    templateName: "SMTPTest",
    status: failure ? ServerEmailLogStatus.Failed : ServerEmailLogStatus.Sent,
    statusMessage: failure || null,
    projectId: null,
    projectName: null,
  });
}

// One page of the log, as the route reads its query.
function emailLogPage(url) {
  const query = ServerEmailLogUtil.readQuery({
    [SERVER_EMAIL_LOG_FAILED_ONLY_QUERY]: url.searchParams.get(
      SERVER_EMAIL_LOG_FAILED_ONLY_QUERY,
    ),
    [SERVER_EMAIL_LOG_SKIP_QUERY]: url.searchParams.get(
      SERVER_EMAIL_LOG_SKIP_QUERY,
    ),
  });
  const rows = emailLog.filter((entry) => {
    return !query.failedOnly || entry.status === ServerEmailLogStatus.Failed;
  });
  const entries = rows.slice(
    query.skip,
    query.skip + SERVER_EMAIL_LOG_PAGE_SIZE,
  );

  return {
    entries: entries,
    hasMore: rows.length > query.skip + entries.length,
    // A self-hosted server keeps them a month.
    retentionInDays: getServerEmailLogRetentionInDays(false),
  };
}

// Whether the server can send through a channel now: set up, and not failing.
function canSend(channel) {
  return !ServerSendingStatusUtil.needsAttention(channel);
}

/*
 * Whom outage notifications reach now (#12787), as the server answers it:
 * nobody chose anything yet, so push is on, as on every self-hosted server,
 * no number is texted and there is no Admin Notification Email. The server's
 * one master admin has signed in to the OneUptime app on no device, so push
 * reaches nobody, and nothing tells them when the server's email stops. The
 * checklist's Outage notifications step reads it, as does the Outage
 * Notifications card.
 */
function outageNotificationReach() {
  return {
    push: {
      isOn: true,
      canSend: canSend(facts.push),
      reaches: false,
      devices: 0,
      masterAdminsWithDevices: 0,
      masterAdmins: 1,
    },
    sms: { isOn: false, canSend: canSend(facts.sms), reaches: false },
    adminNotificationEmail: {
      isOn: false,
      canSend: canSend(facts.email),
      reaches: false,
    },
    masterAdminsEmail: {
      isOn: true,
      canSend: canSend(facts.email),
      reaches: canSend(facts.email),
      masterAdmins: 1,
    },
    reachesWhenEmailFails: false,
  };
}

function checklist() {
  return JSON.parse(
    JSON.stringify(
      ServerSetupChecklistUtil.getAnswer({
        facts: { ...facts, outageNotifications: outageNotificationReach() },
        readerUserId: ADMIN_ID,
      }),
    ),
  );
}

/*
 * The Outage Notifications card's answer (GET /global-config/server-alerts):
 * whom they reach, and that no subject has told anything yet, with where a
 * message about each would go now (#12788).
 */
function serverAlerts() {
  return {
    reach: outageNotificationReach(),
    told: Object.values(ServerAlertSubject).map((subject) => {
      return {
        subject: subject,
        told: null,
        toldAt: null,
        channels:
          subject === ServerAlertSubject.Push ? [] : [ServerAlertChannel.Push],
      };
    }),
  };
}

/*
 * How notifications went in the last day (GET /admin/health/delivery,
 * #12948), as the server counts them: nothing counted yet, as each scene
 * opens its page, so Settings > Emails says the server sent no email
 * through its own settings in the last 24 hours (#12950).
 */
function delivery() {
  return JSON.parse(
    JSON.stringify(
      NotificationDeliveryLedgerUtil.summarize(
        { minutes: [], hours: [], projects: [] },
        new Date(),
      ),
    ),
  );
}

// What the pages saved in the settings row since they were opened.
const saved = {};

// The server's one settings row: nothing saved, or its mail server and Twilio.
function globalConfig() {
  const config = new GlobalConfig();

  config._id = ObjectID.getZeroObjectID().toString();
  config.id = ObjectID.getZeroObjectID();

  if (isSetUp) {
    Object.assign(config, {
      emailServerType: EmailServerType.CustomSMTP,
      smtpHost: new Hostname(MAIL_SERVER),
      smtpPort: new Port(587),
      smtpUsername: "oneuptime@acme-commerce.example",
      smtpFromEmail: new Email("oneuptime@acme-commerce.example"),
      smtpFromName: "Acme OneUptime",
      twilioAccountSID: "AC11111111111111111111111111111111",
      twilioPrimaryPhoneNumber: new Phone("+14155550100"),
    });
  }

  return Object.assign(config, saved);
}

// The signed-in reader: the server's master admin.
UserUtil.isMasterAdmin = () => {
  return true;
};
UserUtil.isLoggedIn = () => {
  return true;
};
UserUtil.getUserId = () => {
  return new ObjectID(ADMIN_ID);
};
UserUtil.getEmail = () => {
  return new Email(ADMIN_EMAIL);
};
PermissionUtil.getAllPermissions = () => {
  return [];
};
PermissionUtil.getProjectPermissions = () => {
  return null;
};
PermissionUtil.getGlobalPermissions = () => {
  return null;
};

function tableOf(options) {
  return options && options.modelType
    ? new options.modelType().tableName
    : "unknown";
}

ModelAPI.getItem = async (options) => {
  if (options.modelType === GlobalConfig) {
    return globalConfig();
  }

  record.unmodeled.push({ what: "getItem", table: tableOf(options) });
  return null;
};

ModelAPI.getList = async (options) => {
  record.unmodeled.push({ what: "getList", table: tableOf(options) });
  return { data: [], count: 0, skip: 0, limit: options.limit || 10 };
};

ModelAPI.count = async (options) => {
  record.unmodeled.push({ what: "count", table: tableOf(options) });
  return 0;
};

ModelAPI.updateById = async (options) => {
  // A switch of Settings > Authentication, saved in the settings row.
  if (options.modelType === GlobalConfig) {
    const data = JSON.parse(JSON.stringify(options.data));

    record.updates.push(data);
    Object.assign(saved, data);
    return new HTTPResponse(200, {}, {});
  }

  record.unmodeled.push({ what: "updateById", table: tableOf(options) });
  return {};
};

ModelAPI.createOrUpdate = async (options) => {
  record.unmodeled.push({ what: "createOrUpdate", table: tableOf(options) });
  return { data: options.model };
};

function urlOf(options) {
  return String((options && options.url) || "").split("?")[0];
}

function ok(body) {
  return new HTTPResponse(200, body, {});
}

function notModelled(what, url) {
  record.unmodeled.push({ what, url });
  return new HTTPErrorResponse(404, { message: "Not modelled." }, {});
}

// What the pages read.
function read(url) {
  if (url.endsWith("/global-config/setup-checklist")) {
    return ok(checklist());
  }

  // Nothing set by environment variables: the saved settings are the server's.
  if (url.endsWith(SERVER_EMAIL_ENVIRONMENT_ROUTE)) {
    return ok(ServerEmailEnvironment.answerFromJSON(null));
  }

  if (url.endsWith(SERVER_TWILIO_ENVIRONMENT_ROUTE)) {
    return ok(ServerTwilioEnvironment.answerFromJSON(null));
  }

  // OneUptime Health's Outage Notifications card (#12787, #12788).
  if (url.endsWith(SERVER_ALERTS_ROUTE)) {
    return ok(serverAlerts());
  }

  // Its alert destinations (#12789): none added yet.
  if (url.endsWith(SERVER_ALERT_DESTINATIONS_ROUTE)) {
    return ok({ destinations: [] });
  }

  // Settings > Emails' bounce and complaint rates (#12950).
  if (url.endsWith("/admin/health/delivery")) {
    return ok(delivery());
  }

  return null;
}

API.fetch = async (options) => {
  const url = urlOf(options);

  // The server's email log, a page at a time, as its query asks.
  if (url.endsWith(SERVER_EMAIL_LOG_ROUTE)) {
    return ok(emailLogPage(new window.URL(String(options.url))));
  }

  return read(url) || notModelled("fetch", url);
};

API.get = async (options) => {
  const url = urlOf(options);
  return read(url) || notModelled("get", url);
};

/*
 * A test send, as the server answers it: through the channel's provider,
 * which takes it, refuses it or is not there. What it answered changes
 * the channel, as the server records it.
 */
function testSend(name, body) {
  const to =
    name === "email"
      ? String(body.toEmail || "")
      : name === "push"
        ? ""
        : String(body.toPhone || "");

  if (testAnswer === "refused") {
    facts[name] = channel(name, "failing", {
      failingSince: now(),
      lastFailure: REFUSED[name],
    });

    if (name === "email") {
      logTestEmail(to, REFUSED.email);
    }

    return {
      channel: name,
      result: "refused",
      to: to,
      sentThrough: SENT_THROUGH[name],
      message: REFUSED[name],
    };
  }

  if (testAnswer === "not-set-up") {
    return {
      channel: name,
      result: "not-set-up",
      to: to,
      sentThrough: null,
      message: NOT_SET_UP[name],
      ...(NOT_SET_UP_WORDS[name]
        ? { messageWords: NOT_SET_UP_WORDS[name] }
        : {}),
    };
  }

  facts[name] = channel(name, "working");

  if (name === "email") {
    logTestEmail(to, null);
  }

  return {
    channel: name,
    result: "accepted",
    // A test push names the admin's devices that took it.
    to: name === "push" ? "Pixel 8, Chrome on Linux" : to,
    sentThrough: SENT_THROUGH[name],
    message: null,
  };
}

API.post = async (options) => {
  const url = urlOf(options);
  const body = JSON.parse(JSON.stringify((options && options.data) || {}));

  record.posts.push({ url: url, body: body });

  if (url.endsWith("/global-config/setup-checklist/choice")) {
    facts.choices = ServerSetupChecklistUtil.withChoice({
      choices: facts.choices,
      check: body.check,
      kind: body.choice === undefined ? null : body.choice,
      byUserId: ADMIN_ID,
      now: new Date(),
    });
    return ok(checklist());
  }

  if (url.endsWith("/global-config/setup-checklist/hide")) {
    facts.choices = ServerSetupChecklistUtil.withHidden({
      choices: facts.choices,
      userId: ADMIN_ID,
      openRequired: checklist().openRequired,
      now: new Date(),
    });
    return ok(checklist());
  }

  const test = /\/server-test\/(email|sms|call|push)$/.exec(url);

  if (test) {
    return ok(testSend(test[1], body));
  }

  return notModelled("post", url);
};
