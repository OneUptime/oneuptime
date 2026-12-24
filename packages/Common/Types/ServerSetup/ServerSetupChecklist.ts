import { translationKey } from "../Translator";
import {
  BackupScriptOffsiteOutcome,
  BackupScriptRefusal,
  BackupScriptRun,
  BackupScriptRunSource,
  getBackupScriptRunSource,
  isBackupScriptClickhouseFailed,
  isBackupScriptOffsiteFailed,
} from "../Backup/BackupScriptRun";
import {
  getBackupScheduleStop,
  getBackupScheduleStopWords,
  ServerSetupBackupSchedule,
  ServerSetupBackupScheduleStop,
} from "./ServerSetupBackupSchedule";
import {
  BackupRestoreChecks,
  isBackupRestoreUnproven,
} from "../Backup/BackupRestoreChecks";
import {
  readServerSetupRestoreChecks,
  SERVER_SETUP_RESTORE_CHECK_WORDS,
  ServerSetupRestoreChecks,
  toServerSetupRestoreChecks,
} from "./ServerSetupRestoreChecks";
import { SERVER_SETUP_KUBERNETES_BACKUP_WORDS } from "./ServerSetupKubernetesBackups";
import ServerSendingStatusUtil, {
  ServerChannelStatus,
  ServerGlobalProbesStatus,
  ServerSendingChannel,
  ServerSendingState,
} from "../ServerSending/ServerSendingStatus";
import { ServerAlertReach } from "../ServerSending/ServerAlertReach";
import { SERVER_SETUP_UNDELIVERED_WORDS } from "./ServerSetupUndeliveredWords";
import { SERVER_SETUP_BROWSER_PUSH_WORDS } from "./ServerSetupBrowserPushWords";
import { SERVER_SETUP_CREDENTIALS_WORDS } from "./ServerSetupCredentialsWords";
import ServerSetUpProblem, {
  ServerSetUpProblemWords,
} from "../ServerSending/ServerSetUpProblem";
import {
  MASTER_ADMIN_TWO_FACTOR_REQUIRED_WORDS,
  MASTER_ADMINS_NAMED_LIMIT,
  readMasterAdminEmails,
} from "./MasterAdminTwoFactor";
import WorkspaceAppHealthUtil, {
  WORKSPACE_APP_GUIDES,
  WORKSPACE_APPS_TITLE,
  WorkspaceApp,
  WorkspaceAppState,
  WorkspaceAppStatus,
} from "../Workspace/WorkspaceAppHealth";
import GlobalRunnerHeartbeatsUtil, {
  GlobalRunnerHeartbeats,
} from "../Runner/GlobalRunnerHeartbeats";
import { ServerInstallKind } from "./ServerInstallKind";

/*
 * WHAT A NEW SELF-HOSTED SERVER NEEDS, AND WHERE EACH STANDS.
 *
 * A server that has just started is not finished: it cannot send email, SMS
 * or calls, it may be on plain HTTP, and nobody has decided who may sign up
 * (#6824). This is the one list of what it needs, in the order it matters,
 * each with what it is for, how it is checked, where it is fixed and how it
 * is tested:
 *
 *   - required:    email, HTTPS, who can sign up;
 *   - recommended: SMS and calls, a probe that reports, backups, update
 *                  checks, outage notifications that reach someone;
 *   - optional:    a global Runner that heartbeats, while there is one
 *                  (#12963), browser push, the Slack and Microsoft Teams
 *                  apps, an LLM provider, single sign-on.
 *
 * Whether each is done is worked out from the server's real state on every
 * read (Server/Utils/ServerSetup/ServerSetupChecklist reads the facts and
 * hands them to evaluate, below). The only things stored for it are what an
 * admin chose (GlobalConfig.serverSetupChoices): that a server does without
 * something ("We will use email and push only"), that it is backed up some
 * way the server cannot see, and each admin's "Hide" of the card - and the
 * last run of `npm run backup`, which tells the server itself
 * (GlobalConfig.backupScriptLastRun, Types/Backup/BackupScriptRun).
 *
 * Read by the Admin Dashboard's Server setup page (/admin/setup), the card a
 * master admin sees on the Dashboard while a required check is open, and
 * `npm run doctor` (#6826), which prints the same checks in a terminal:
 * every sentence here is plain English with {{placeholders}}, filled by
 * fillTemplate there and translated in the browsers.
 *
 * Pure, with no Node or browser APIs.
 */

export enum ServerSetupCheckId {
  Email = "email",
  Https = "https",
  Signups = "signups",
  // Two-factor authentication for every master admin (#12782).
  MasterAdminTwoFactor = "master-admin-two-factor",
  SmsAndCalls = "sms-and-calls",
  Probes = "probes",
  // Whether a global Runner heartbeats (#12963): only while there is one.
  GlobalRunners = "global-runners",
  Backups = "backups",
  UpdateChecks = "update-checks",
  // Whether a master admin is told when the server's email stops (#12787).
  OutageNotifications = "outage-notifications",
  BrowserPush = "browser-push",
  SlackAndMicrosoftTeams = "slack-and-microsoft-teams",
  AiProvider = "ai-provider",
  SingleSignOn = "single-sign-on",
}

export enum ServerSetupCheckTier {
  Required = "required",
  Recommended = "recommended",
  Optional = "optional",
}

/*
 * Where a check stands. Done, skipped and confirmed count as finished; the
 * others do not.
 *
 *   - not-set-up  nothing is set up for it yet;
 *   - untested    set up, and nothing has shown that it works yet (email,
 *                 SMS and calls: nothing has gone out since the settings
 *                 were saved);
 *   - failing     set up, and it does not work: why is in `failure`;
 *   - stale       it worked, but not lately: the last backup `npm run
 *                 backup` made is more than a week old;
 *   - done        it works, as the server can see;
 *   - skipped     an admin chose to do without it;
 *   - confirmed   an admin said it is done, where the server cannot see it.
 */
export enum ServerSetupStatus {
  NotSetUp = "not-set-up",
  Untested = "untested",
  Failing = "failing",
  Stale = "stale",
  Done = "done",
  Skipped = "skipped",
  Confirmed = "confirmed",
}

export const FINISHED_SERVER_SETUP_STATUSES: ReadonlyArray<ServerSetupStatus> =
  [
    ServerSetupStatus.Done,
    ServerSetupStatus.Skipped,
    ServerSetupStatus.Confirmed,
  ];

// What an admin can choose for a check, when the server cannot decide it.
export enum ServerSetupChoiceKind {
  // The server does without it: SMS and calls, probes, update checks, or sign-ups kept open.
  Skipped = "skipped",
  // It is done some way the server cannot see: backups.
  Confirmed = "confirmed",
}

// One check, as the catalogue below describes it.
export interface ServerSetupCheckDefinition {
  id: ServerSetupCheckId;
  tier: ServerSetupCheckTier;
  title: string;
  /*
   * Where it is fixed: a page of the Admin Dashboard (its path), a guide in
   * the docs, or both. `npm run doctor` prints them after the server's
   * address.
   */
  adminPath?: string | undefined;
  guidePath?: string | undefined;
  // What an admin may choose instead of the server's own answer, if anything.
  choice: ServerSetupChoiceKind | null;
  // The test sends that prove it works.
  tests: ReadonlyArray<ServerSendingChannel>;
}

/*
 * How this server was installed, as far as it can tell: which steps a guide
 * can send its admin to. It lives in ServerInstallKind, which imports
 * nothing, so an error explanation every frontend draws names the steps of
 * this install without loading the checklist; it is exported from here as
 * before.
 */
export { ServerInstallKind } from "./ServerInstallKind";

/*
 * The guides: docs pages the server serves itself (/docs/...), every one of
 * them, so an air-gapped server's admin can open each, and each describes
 * the version the server runs.
 */
export const SERVER_SETUP_GUIDES: {
  https: string;
  backups: string;
  backupsOnQuickstart: string;
  backupsOnKubernetes: string;
  updateChecks: string;
  browserPush: string;
} = {
  /*
   * The Self-Hosting Guide's HTTPS step, which has the Docker Compose and
   * the Kubernetes steps side by side as tabs (#7073): the Docker Compose
   * guide's detail page had only the first.
   */
  https: "/docs/installation/self-hosting-guide#turn-on-https",
  /*
   * `npm run backup`, on the Docker Compose server: the catalogue's guide,
   * which `npm run doctor` prints there.
   */
  backups: "/docs/installation/docker-compose#back-up-and-restore",
  /*
   * The standalone quickstart's own steps (#12839): it has no npm run
   * backup, and its keys live in its Docker volumes, which a backup of it
   * has to carry.
   */
  backupsOnQuickstart:
    "/docs/installation/docker-compose#back-up-the-quickstart",
  /*
   * What a Kubernetes install backs up with instead: the Kubernetes and
   * Helm docs page's Back up your data, as the Helm chart's production
   * checklist says it - the cloud's backups of the volumes, or
   * CloudNativePG's volume snapshots (#9378). It was that checklist on
   * GitHub's main branch, which an air-gapped server's admin could not
   * open, and which could describe a newer chart than the one installed
   * (#9438).
   */
  backupsOnKubernetes: "/docs/installation/kubernetes#back-up-your-data",
  updateChecks: "/docs/self-hosted/update-checks",
  browserPush: "/docs/self-hosted/push-notifications#self-hosted-setup",
};

// A guide to how to back up, for one kind of install.
export interface ServerSetupBackupGuide {
  installKind:
    | ServerInstallKind.DockerCompose
    | ServerInstallKind.DockerComposeQuickstart
    | ServerInstallKind.Kubernetes;
  path: string;
}

/*
 * How to back up, for this server: the steps its install can run, or, while
 * the server cannot tell how it was installed, both.
 */
export const getServerSetupBackupGuides: (
  installKind: ServerInstallKind | null | undefined,
) => Array<ServerSetupBackupGuide> = (
  installKind: ServerInstallKind | null | undefined,
): Array<ServerSetupBackupGuide> => {
  const dockerCompose: ServerSetupBackupGuide = {
    installKind: ServerInstallKind.DockerCompose,
    path: SERVER_SETUP_GUIDES.backups,
  };
  const kubernetes: ServerSetupBackupGuide = {
    installKind: ServerInstallKind.Kubernetes,
    path: SERVER_SETUP_GUIDES.backupsOnKubernetes,
  };

  switch (installKind) {
    case ServerInstallKind.DockerCompose:
      return [dockerCompose];
    case ServerInstallKind.DockerComposeQuickstart:
      return [
        {
          installKind: ServerInstallKind.DockerComposeQuickstart,
          path: SERVER_SETUP_GUIDES.backupsOnQuickstart,
        },
      ];
    case ServerInstallKind.Kubernetes:
      return [kubernetes];
    default:
      return [dockerCompose, kubernetes];
  }
};

/*
 * How old the last backup `npm run backup` made may be before the checklist
 * says it is out of date: a cron job that stopped is the way a server stops
 * being backed up without anyone noticing. A week, so a server backed up
 * every week is never told off; the guide asks for one a day.
 */
export const SERVER_SETUP_BACKUP_STALE_AFTER_DAYS: number = 7;

// Who made the last backup the Backups check reads.
export enum ServerSetupBackupMadeBy {
  // The Enterprise Edition's scheduled backups, or Back up now.
  Schedule = "schedule",
  // `npm run backup`, which told the server it ran (#7026).
  Script = "script",
  // A Kubernetes install's own backups, which told the server they ran (#12904).
  Kubernetes = "kubernetes",
}

// The Admin Dashboard's pages each check is fixed on.
export const SERVER_SETUP_ADMIN_PATHS: {
  setup: string;
  email: string;
  authentication: string;
  users: string;
  callAndSms: string;
  probes: string;
  globalRunners: string;
  backups: string;
  llmProviders: string;
  singleSignOn: string;
} = {
  setup: "/admin/setup",
  email: "/admin/settings/smtp",
  authentication: "/admin/settings/authentication",
  // Who is a master admin, and who has two-factor authentication on.
  users: "/admin/users",
  callAndSms: "/admin/settings/call-and-sms",
  probes: "/admin/settings/probes",
  globalRunners: "/admin/settings/global-runners",
  // Scheduled backups are the Enterprise Edition's (ee/AdminDashboard/Backups).
  backups: "/admin/settings/backups",
  llmProviders: "/admin/settings/llm-providers",
  singleSignOn: "/admin/settings/sso",
};

// Every check, in the order it matters.
export const SERVER_SETUP_CHECKS: ReadonlyArray<ServerSetupCheckDefinition> = [
  {
    id: ServerSetupCheckId.Email,
    tier: ServerSetupCheckTier.Required,
    title: translationKey("Email"),
    adminPath: SERVER_SETUP_ADMIN_PATHS.email,
    choice: null,
    tests: [ServerSendingChannel.Email],
  },
  {
    id: ServerSetupCheckId.Https,
    tier: ServerSetupCheckTier.Required,
    title: translationKey("HTTPS"),
    guidePath: SERVER_SETUP_GUIDES.https,
    choice: null,
    tests: [],
  },
  {
    id: ServerSetupCheckId.Signups,
    tier: ServerSetupCheckTier.Required,
    title: translationKey("Sign-ups"),
    adminPath: SERVER_SETUP_ADMIN_PATHS.authentication,
    choice: ServerSetupChoiceKind.Skipped,
    tests: [],
  },
  {
    id: ServerSetupCheckId.MasterAdminTwoFactor,
    tier: ServerSetupCheckTier.Recommended,
    title: translationKey("Two-factor authentication for master admins"),
    adminPath: SERVER_SETUP_ADMIN_PATHS.users,
    choice: null,
    tests: [],
  },
  {
    id: ServerSetupCheckId.SmsAndCalls,
    tier: ServerSetupCheckTier.Recommended,
    title: translationKey("SMS and calls"),
    adminPath: SERVER_SETUP_ADMIN_PATHS.callAndSms,
    choice: ServerSetupChoiceKind.Skipped,
    tests: [ServerSendingChannel.SMS, ServerSendingChannel.Call],
  },
  {
    id: ServerSetupCheckId.Probes,
    tier: ServerSetupCheckTier.Recommended,
    title: translationKey("Probes"),
    adminPath: SERVER_SETUP_ADMIN_PATHS.probes,
    choice: ServerSetupChoiceKind.Skipped,
    tests: [],
  },
  {
    id: ServerSetupCheckId.Backups,
    tier: ServerSetupCheckTier.Recommended,
    title: translationKey("Backups"),
    guidePath: SERVER_SETUP_GUIDES.backups,
    choice: ServerSetupChoiceKind.Confirmed,
    tests: [],
  },
  {
    id: ServerSetupCheckId.UpdateChecks,
    tier: ServerSetupCheckTier.Recommended,
    title: translationKey("Update checks"),
    guidePath: SERVER_SETUP_GUIDES.updateChecks,
    choice: ServerSetupChoiceKind.Skipped,
    tests: [],
  },
  {
    /*
     * Who is told when the server's email stops working (#12787): set on
     * the Emails page's Outage Notifications card, which sends a test.
     */
    id: ServerSetupCheckId.OutageNotifications,
    tier: ServerSetupCheckTier.Recommended,
    title: translationKey("Outage notifications"),
    adminPath: SERVER_SETUP_ADMIN_PATHS.email,
    choice: ServerSetupChoiceKind.Skipped,
    tests: [],
  },
  /*
   * Listed only while there is a global Runner, and Runbooks or Code is on
   * to send it work (#12963): an install that turned its own off has none.
   * Optional, so OneUptime Health says a silent one once, in its own
   * finding, and not again as an open step.
   */
  {
    id: ServerSetupCheckId.GlobalRunners,
    tier: ServerSetupCheckTier.Optional,
    title: translationKey("Global Runners"),
    adminPath: SERVER_SETUP_ADMIN_PATHS.globalRunners,
    choice: null,
    tests: [],
  },
  {
    id: ServerSetupCheckId.BrowserPush,
    tier: ServerSetupCheckTier.Optional,
    title: translationKey("Browser push notifications"),
    guidePath: SERVER_SETUP_GUIDES.browserPush,
    choice: null,
    // A test push to the admin's own phones and browsers (#7028).
    tests: [ServerSendingChannel.Push],
  },
  {
    /*
     * The Slack and Microsoft Teams apps the server runs with (#12944):
     * each has its own guide, which the row offers; Slack's is the
     * catalogue's.
     */
    id: ServerSetupCheckId.SlackAndMicrosoftTeams,
    tier: ServerSetupCheckTier.Optional,
    title: WORKSPACE_APPS_TITLE,
    guidePath: WORKSPACE_APP_GUIDES[WorkspaceApp.Slack].setUp,
    choice: null,
    tests: [],
  },
  {
    id: ServerSetupCheckId.AiProvider,
    tier: ServerSetupCheckTier.Optional,
    title: translationKey("LLM provider"),
    adminPath: SERVER_SETUP_ADMIN_PATHS.llmProviders,
    choice: null,
    tests: [],
  },
  {
    id: ServerSetupCheckId.SingleSignOn,
    tier: ServerSetupCheckTier.Optional,
    title: translationKey("Single sign-on"),
    adminPath: SERVER_SETUP_ADMIN_PATHS.singleSignOn,
    choice: null,
    tests: [],
  },
];

/*
 * What each check says, per status: one line that says what it is for and
 * where it stands. A status a check never takes has no line.
 */
export const SERVER_SETUP_STATUS_WORDS: Readonly<
  Record<ServerSetupCheckId, Partial<Record<ServerSetupStatus, string>>>
> = {
  [ServerSetupCheckId.Email]: {
    [ServerSetupStatus.NotSetUp]: translationKey(
      "Not set up yet: OneUptime cannot send invitations, password resets or alerts by email.",
    ),
    [ServerSetupStatus.Untested]: translationKey(
      "Set up, but not tested yet: send a test email to make sure it arrives.",
    ),
    [ServerSetupStatus.Failing]: translationKey(
      "Failing: emails have not gone out since {{time}}.",
    ),
    [ServerSetupStatus.Done]: translationKey(
      "Set up: OneUptime sends invitations, password resets and alerts by email.",
    ),
  },
  [ServerSetupCheckId.Https]: {
    [ServerSetupStatus.NotSetUp]: translationKey(
      "Not set up yet: passwords and sessions cross the network unencrypted, and passkeys need HTTPS.",
    ),
    // HTTP_PROTOCOL=https, with a certificate browsers refuse (#12970).
    [ServerSetupStatus.Failing]: translationKey(
      "Not working: browsers refuse the certificate people get at this server's address. OneUptime Health says why.",
    ),
    [ServerSetupStatus.Done]: translationKey(
      "People reach this server over HTTPS.",
    ),
  },
  [ServerSetupCheckId.Signups]: {
    [ServerSetupStatus.NotSetUp]: translationKey(
      "Anyone who can open this server can create an account. Turn this off once your team has its accounts.",
    ),
    [ServerSetupStatus.Done]: translationKey(
      "Only people you invite can create an account.",
    ),
    [ServerSetupStatus.Skipped]: translationKey(
      "Anyone who can open this server can create an account, as chosen.",
    ),
  },
  [ServerSetupCheckId.MasterAdminTwoFactor]: {
    [ServerSetupStatus.NotSetUp]: translationKey(
      "Not every master admin has it on: a password alone signs them in, and a master admin can change every setting of this server.",
    ),
    // The master admins could not be read: never done for want of an answer.
    [ServerSetupStatus.Failing]: translationKey(
      "Could not read which master admins have two-factor authentication on.",
    ),
    [ServerSetupStatus.Done]: translationKey(
      "Every master admin signs in with a second factor.",
    ),
  },
  [ServerSetupCheckId.SmsAndCalls]: {
    [ServerSetupStatus.NotSetUp]: translationKey(
      "Not set up yet: on-call alerts can only go out by email and push.",
    ),
    [ServerSetupStatus.Untested]: translationKey(
      "Set up, but not tested yet: send a test SMS or make a test call.",
    ),
    [ServerSetupStatus.Failing]: translationKey(
      "Failing: SMS or calls have not gone out since {{time}}.",
    ),
    [ServerSetupStatus.Done]: translationKey(
      "Set up: OneUptime sends on-call alerts by SMS and calls.",
    ),
    [ServerSetupStatus.Skipped]: translationKey(
      "Not used: on-call alerts go out by email and push.",
    ),
  },
  [ServerSetupCheckId.Probes]: {
    [ServerSetupStatus.NotSetUp]: translationKey(
      "No global probe is reporting, so monitors that run on global probes are not checked.",
    ),
    [ServerSetupStatus.Done]: translationKey(
      "A global probe is reporting, so monitors are being checked.",
    ),
    [ServerSetupStatus.Skipped]: translationKey("Marked as not needed."),
  },
  [ServerSetupCheckId.GlobalRunners]: {
    [ServerSetupStatus.NotSetUp]: translationKey(
      "No global Runner is heartbeating, so runbook steps that use global Runners wait and then fail.",
    ),
    [ServerSetupStatus.Done]: translationKey(
      "A global Runner is heartbeating, so runbook steps that use global Runners run.",
    ),
  },
  [ServerSetupCheckId.Backups]: {
    [ServerSetupStatus.NotSetUp]: translationKey(
      "Not set up yet: back up the database regularly, so a lost disk does not lose your monitors, incidents and history.",
    ),
    [ServerSetupStatus.Failing]: translationKey(
      "Failing: the last backup failed on {{time}}.",
    ),
    [ServerSetupStatus.Stale]: translationKey(
      "Out of date: the last backup finished on {{time}}, more than a week ago.",
    ),
    // The Enterprise Edition's; `npm run backup`'s are SERVER_SETUP_BACKUP_SCRIPT_WORDS'.
    [ServerSetupStatus.Done]: translationKey("Backed up on a schedule."),
    [ServerSetupStatus.Confirmed]: translationKey(
      "Backed up, as an admin confirmed.",
    ),
  },
  [ServerSetupCheckId.UpdateChecks]: {
    [ServerSetupStatus.NotSetUp]: translationKey(
      "Off: nobody is told about new releases or security fixes.",
    ),
    [ServerSetupStatus.Failing]: translationKey(
      "On, but the last check could not reach GitHub.",
    ),
    [ServerSetupStatus.Done]: translationKey(
      "On: OneUptime checks every day for new releases and security fixes.",
    ),
    [ServerSetupStatus.Skipped]: translationKey("Marked as not needed."),
  },
  [ServerSetupCheckId.OutageNotifications]: {
    [ServerSetupStatus.NotSetUp]: translationKey(
      "Nobody is told when this server's email stops working: no master admin has a device push reaches, and no number is texted.",
    ),
    // Who they reach could not be read: that says nothing either way.
    [ServerSetupStatus.Untested]: translationKey(
      "Not checked: OneUptime could not read who outage notifications reach.",
    ),
    [ServerSetupStatus.Done]: translationKey(
      "Master admins are told by push or SMS, even when this server's email stops working.",
    ),
    [ServerSetupStatus.Skipped]: translationKey("Marked as not needed."),
  },
  [ServerSetupCheckId.BrowserPush]: {
    /*
     * Both installs, each named, while the server cannot tell how it was
     * installed; each install's own: SERVER_SETUP_BROWSER_PUSH_WORDS (#12793).
     */
    [ServerSetupStatus.NotSetUp]: translationKey(
      "Not set up: browser notifications need VAPID keys, in config.env on Docker Compose or in the Helm values on Kubernetes. Mobile push works without them.",
    ),
    // The server's own pushes fail: the push relay unreachable, its keys refused (#6881).
    [ServerSetupStatus.Failing]: translationKey(
      "Failing: push notifications have not gone out since {{time}}.",
    ),
    [ServerSetupStatus.Done]: translationKey(
      "Set up: people can get alerts as browser notifications.",
    ),
  },
  [ServerSetupCheckId.SlackAndMicrosoftTeams]: {
    [ServerSetupStatus.NotSetUp]: translationKey(
      "Not set up: let projects post incidents and alerts to Slack or Microsoft Teams, and act on them there.",
    ),
    [ServerSetupStatus.Untested]: translationKey(
      "Set up, but not checked yet: OneUptime checks each app as it is used.",
    ),
    // Each app's problem is said under it, in OneUptime Health's words.
    [ServerSetupStatus.Failing]: translationKey(
      "Failing: an app this server runs with does not work in any project.",
    ),
    [ServerSetupStatus.Done]: translationKey(
      "Set up, and working in every project.",
    ),
  },
  [ServerSetupCheckId.AiProvider]: {
    [ServerSetupStatus.NotSetUp]: translationKey(
      "Not set up: add an LLM provider so projects can use OneUptime AI.",
    ),
    [ServerSetupStatus.Done]: translationKey(
      "Set up: projects can use OneUptime AI.",
    ),
  },
  [ServerSetupCheckId.SingleSignOn]: {
    [ServerSetupStatus.NotSetUp]: translationKey(
      "Not set up: let people sign in with your company's identity provider.",
    ),
    [ServerSetupStatus.Done]: translationKey(
      "Set up: people can sign in with your identity provider.",
    ),
  },
};

/*
 * What the Backups check says when `npm run backup` made the last backup
 * (#7026), where it differs from SERVER_SETUP_STATUS_WORDS: what it is
 * backed up with, and why a run that failed did - the script prints that,
 * on the server, not the server. A run that backed up PostgreSQL but not
 * the ClickHouse it was asked for says which part failed (#12910), and one
 * refused because the disk had no room for its dump says so (#12897). A
 * backup copied off the server is told from one on the server only, and a
 * copy that failed from a backup that did (#12899). A copy whose native
 * ClickHouse backup stays where ClickHouse wrote it says that (#13028).
 */
export const SERVER_SETUP_BACKUP_SCRIPT_WORDS: {
  done: string;
  failed: string;
  clickhouseFailed: string;
  failedForRoom: string;
  noRoom: string;
  doneCopied: string;
  doneCopiedClickhouseNotCopied: string;
  clickhouseNotCopied: string;
  doneHereOnly: string;
  hereOnly: string;
  failedCopy: string;
  copyFailed: string;
} = {
  done: translationKey("Backed up with npm run backup."),
  failed: translationKey(
    "npm run backup did not finish a backup. Run it on the server to see why.",
  ),
  clickhouseFailed: translationKey(
    "PostgreSQL was backed up, but the ClickHouse backup failed. Run npm run backup on the server to see why.",
  ),
  // The status line of a run refused for room, in place of "Failing: the last backup failed on {{time}}.".
  failedForRoom: translationKey(
    "Failing: the last backup failed on {{time}} for lack of disk space.",
  ),
  noRoom: translationKey(
    "There was not enough free disk space for the next backup, so nothing was written. Free some space, or keep fewer days of backups (BACKUP_KEEP_DAYS in config.env). Run npm run backup on the server to see how much it needs.",
  ),
  // The status line of a backup copied off the server (BACKUP_OFFSITE_DESTINATION), in place of `done`.
  doneCopied: translationKey(
    "Backed up with npm run backup, and copied off the server.",
  ),
  /*
   * The status line of a backup copied off the server whose native
   * ClickHouse backup was not (#13028), in place of `done`, and what to
   * know of it, under that line.
   */
  doneCopiedClickhouseNotCopied: translationKey(
    "Backed up with npm run backup, and copied off the server, except its ClickHouse part.",
  ),
  clickhouseNotCopied: translationKey(
    "ClickHouse's native backup is not copied with it: it stays where CLICKHOUSE_BACKUP_DESTINATION put it, and File(...) is ClickHouse's volume, on this server. To have it off the server too, back ClickHouse up to S3(...), or with --with-clickhouse, whose export is copied with each backup.",
  ),
  // The status line of a backup kept on the server only, in place of `done`.
  doneHereOnly: translationKey(
    "Backed up with npm run backup, on this server only.",
  ),
  // What to do about it, under that line.
  hereOnly: translationKey(
    "A backup on the same disk as the database does not survive the loss of that disk. Set BACKUP_OFFSITE_DESTINATION in config.env to copy each backup off the server.",
  ),
  // The status line of a backup whose copy off the server failed, in place of "Failing: the last backup failed on {{time}}.".
  failedCopy: translationKey(
    "Failing: the last backup, on {{time}}, was not copied off the server.",
  ),
  copyFailed: translationKey(
    "The backup is on this server, but copying it off the server failed. Run npm run backup on the server to see why.",
  ),
};

/*
 * What a check's "done" was checked against, or why it is not: the second,
 * smaller line under it. "smtp.example.com accepted an email on 11 Nov" says
 * more than a tick.
 */
export const SERVER_SETUP_CHECKED_WORDS: {
  emailAccepted: string;
  smsAccepted: string;
  callAccepted: string;
  providerSaid: string;
  lastBackup: string;
  lastUpdateCheck: string;
  chosenBy: string;
  chosenOn: string;
} = {
  emailAccepted: translationKey(
    "{{sentThrough}} accepted an email on {{time}}.",
  ),
  smsAccepted: translationKey("{{sentThrough}} accepted an SMS on {{time}}."),
  callAccepted: translationKey("{{sentThrough}} accepted a call on {{time}}."),
  providerSaid: translationKey("{{sentThrough}} said: {{reason}}"),
  lastBackup: translationKey("The last backup finished on {{time}}."),
  lastUpdateCheck: translationKey("Last checked on {{time}}."),
  chosenBy: translationKey("Chosen by {{name}} on {{time}}."),
  chosenOn: translationKey("Chosen on {{time}}."),
};

// An admin's choice, as stored and as answered.
export interface ServerSetupChoice {
  kind: ServerSetupChoiceKind;
  // When it was chosen, as an ISO date.
  at: string;
  byUserId: string | null;
  // Who chose it, filled in when the checklist is answered; never stored.
  byName?: string | null | undefined;
}

/*
 * An admin's "Hide" of the card: when, and which required checks were open
 * then. The card comes back when a required check opens that was not.
 */
export interface ServerSetupHidden {
  at: string;
  openRequired: Array<ServerSetupCheckId>;
}

// GlobalConfig.serverSetupChoices.
export interface ServerSetupChoices {
  choices: Partial<Record<ServerSetupCheckId, ServerSetupChoice>>;
  hiddenBy: Record<string, ServerSetupHidden>;
}

// What the server reads to answer every check.
export interface ServerSetupFacts {
  // HTTP_PROTOCOL=https: the links OneUptime sends and its cookies say HTTPS.
  isHttpsSetUp: boolean;
  /*
   * Browsers refuse the certificate people get at HOST, read from the
   * server itself (#12970): the ingress's temporary one, or one that is
   * untrusted, for another name or expired. Left out, or false, when it
   * is valid, could not be read, or HTTP_PROTOCOL is not https.
   */
  isServedCertificateRefused?: boolean | undefined;
  areSignupsClosed: boolean;
  /*
   * The master admins who sign in with a password alone, by email
   * (#12782): no two-factor authentication, a password of their own, not
   * blocked. Null when they could not be read; left out by an older server.
   */
  masterAdminsWithoutTwoFactor?: Array<string> | null | undefined;
  /*
   * Whether the server requires two-factor authentication of every master
   * admin (#13125, GlobalConfig.requireTwoFactorAuthForMasterAdmins): the
   * check is done then, and names nobody. Left out by an older server.
   */
  isTwoFactorAuthRequiredOfMasterAdmins?: boolean | undefined;
  email: ServerChannelStatus;
  sms: ServerChannelStatus;
  call: ServerChannelStatus;
  // What takes each channel's sends: smtp.example.com, Amazon SES, Twilio.
  emailSentThrough: string | null;
  smsSentThrough: string | null;
  callSentThrough: string | null;
  globalProbes: ServerGlobalProbesStatus | null;
  /*
   * The global Runners and their last heartbeats (#12963): none while
   * Runbooks and Code are both switched off; null when they could not be
   * read, and left out by an older server - the check is not listed then.
   */
  globalRunners?: GlobalRunnerHeartbeats | null | undefined;
  updateChecks: {
    isDisabled: boolean;
    lastCheckedAt: string | null;
    // Why the last attempt failed, while it is the latest news.
    lastFailure: string | null;
  };
  // The last backup an Enterprise schedule or Back up now finished.
  lastBackup: {
    succeeded: boolean;
    finishedAt: string | null;
    error: string | null;
  } | null;
  /*
   * The Enterprise Edition's backup schedule (#12900): whether it is on,
   * how often, when it runs next and whether the license lets it. Null
   * where backups are not set up, or the schedule could not be read; left
   * out by an older server. The last backup is not judged by it then.
   */
  backupSchedule?: ServerSetupBackupSchedule | null | undefined;
  /*
   * The Enterprise Edition's restore drills (#12907): whether they run
   * weekly, and the newest that passed and failed. Null where none ran and
   * none is scheduled; left out by an older server. `npm run backup`'s
   * checks are its last run's (lastScriptBackup.restoreChecks).
   */
  restoreDrills?: BackupRestoreChecks | null | undefined;
  /*
   * The last run of `npm run backup` that told the server it ran (#7026):
   * none on a server it never told, or whose script is older than that.
   */
  lastScriptBackup?: BackupScriptRun | null | undefined;
  // Whether scheduled backups can be set up here (the Enterprise Edition).
  hasScheduledBackups: boolean;
  // How the server was installed, for the guides that differ: unknown when left out.
  installKind?: ServerInstallKind | undefined;
  /*
   * Whom outage notifications reach (#12787, ServerAlertReach): null when
   * it could not be read, which the check says it could not check. Left
   * out by an older server.
   */
  outageNotifications?: ServerAlertReach | null | undefined;
  isBrowserPushSetUp: boolean;
  /*
   * Where push stands (ServerSendingStatus): not set up while a master
   * admin turned it off, when no test push can go out either.
   */
  push?: ServerChannelStatus | undefined;
  /*
   * The Slack and Microsoft Teams apps the server runs with, each where it
   * stands (Server/Utils/Workspace/WorkspaceAppHealthStatus, #12944).
   * Neither set up when left out.
   */
  workspaceApps?: Array<WorkspaceAppStatus> | undefined;
  hasAiProvider: boolean;
  hasSingleSignOn: boolean;
  choices: ServerSetupChoices;
  /*
   * What is wrong with GLOBAL_TWILIO_CALL_VOICE (#11064), by the variable's
   * name: a voice OneUptime does not offer. Calls still go out, in the
   * account's default voice, so it leaves SMS and calls as they stand, and
   * is said beside them. None from an older server.
   */
  callVoiceProblem?: string | null | undefined;
  /*
   * What is wrong with GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE
   * (#11462), by the variable's name: a value that is neither true nor
   * false, while projects speak with the server's voice, or one set where
   * it is ignored. Calls still go out, so it leaves SMS and calls as they
   * stand, and is said beside them. None from an older server.
   */
  projectCallVoicesProblem?: string | null | undefined;
}

// One check's answer.
export interface ServerSetupCheckResult {
  id: ServerSetupCheckId;
  tier: ServerSetupCheckTier;
  status: ServerSetupStatus;
  isFinished: boolean;
  // When: since when it fails, when it last worked, when it was checked.
  time: string | null;
  // What took it: smtp.example.com, Twilio.
  sentThrough: string | null;
  // Why it fails, in the provider's words, or what its settings are missing.
  reason: string | null;
  /*
   * What its settings are missing, in words every language has
   * (ServerSetUpProblem, #9437): beside `reason`, while it is one of
   * OneUptime's own sentences. Left out by an older server.
   */
  reasonWords?: ServerSetUpProblemWords | undefined;
  /*
   * Failing because the messages the provider took were not delivered
   * (#12936): the status line says so (getStatusWords). Left out
   * otherwise, and by an older server.
   */
  isUndelivered?: boolean | undefined;
  /*
   * Failing because the provider refused the credentials when they were
   * last checked (#12949), at `time`: the status line says so
   * (getStatusWords). Left out otherwise, and by an older server.
   */
  isCredentialsRefused?: boolean | undefined;
  // Per channel, for SMS and calls: what went out when.
  channels: Array<ServerChannelStatus & { sentThrough: string | null }>;
  choice: ServerSetupChoice | null;
  // The choice an admin can make here now (the catalogue's, while it applies).
  canChoose: ServerSetupChoiceKind | null;
  // The test sends that apply now: the channels that are set up.
  tests: Array<ServerSendingChannel>;
  // Scheduled backups can be set up on this server (Backups only).
  hasScheduledBackups?: boolean | undefined;
  /*
   * How the server was installed, so "How to back up" opens steps it can
   * run, and the push row says where its VAPID keys go (#12793): Backups
   * and browser push only.
   */
  installKind?: ServerInstallKind | undefined;
  // What made the last backup the check read, when it read one (Backups only).
  backupMadeBy?: ServerSetupBackupMadeBy | undefined;
  // Why the last run of `npm run backup` made no dump, when it was refused (Backups only, #12897).
  backupRefused?: BackupScriptRefusal | undefined;
  /*
   * How the last run of `npm run backup` copied its backup off the server,
   * when it backed up and said (Backups only, #12899).
   */
  backupOffsite?: BackupScriptOffsiteOutcome | undefined;
  /*
   * Why the Enterprise Edition's scheduled backups made no backup lately,
   * when the check is out of date for it (Backups only, #12900).
   */
  backupScheduleStop?: ServerSetupBackupScheduleStop | undefined;
  // When the schedule runs the next backup, as an ISO date, while it backs up on time (Backups only, #12900).
  nextBackupAt?: string | undefined;
  /*
   * What restoring the backups proved (Backups only, #12907): when a
   * restore drill or `npm run backup -- --verify` last passed and how long
   * its restore took, and a check since that did not pass.
   */
  restoreChecks?: ServerSetupRestoreChecks | undefined;
  /*
   * Out of date because checks run on a schedule and none passed in 30
   * days (Backups only, #12907).
   */
  isRestoreUnproven?: boolean | undefined;
  /*
   * A Kubernetes install's backups said nothing since the server moved on
   * from a release before 18.8.0, whose command for this is gone (Backups
   * only, #18753).
   */
  isBackupCommandChanged?: boolean | undefined;
  /*
   * Each app, where it stands and why it fails (Slack and Microsoft Teams
   * only, #12944): what the row says under it, and OneUptime Health's
   * findings. Left out by an older server.
   */
  workspaceApps?: Array<WorkspaceAppStatus> | undefined;
  // The master admins without two-factor authentication, by email (MasterAdminTwoFactor only).
  masterAdminsWithoutTwoFactor?: Array<string> | undefined;
  /*
   * The server requires it of every master admin (MasterAdminTwoFactor
   * only, #13125): done, naming nobody.
   */
  isRequiredOfMasterAdmins?: boolean | undefined;
  /*
   * How many master admins have yet to set it up while it is required, at
   * most MASTER_ADMINS_NAMED_LIMIT (MasterAdminTwoFactor only, #13125): each
   * does at their next sign-in. Left out when none has, or none could be
   * read.
   */
  masterAdminsYetToSetUpCount?: number | undefined;
  /*
   * What else the check says, as the server wrote it: what is wrong with a
   * setting that leaves the check as it stands - GLOBAL_TWILIO_CALL_VOICE's
   * voice, for SMS and calls (#11064). Left out when there is none, and by
   * an older server.
   */
  notes?: Array<string> | undefined;
}

// The body of GET /global-config/setup-checklist (master admins only).
export interface ServerSetupChecklistAnswer {
  checks: Array<ServerSetupCheckResult>;
  // The required checks that are still open, in order: what the card counts.
  openRequired: Array<ServerSetupCheckId>;
  // The reader hid the card, and nothing new has opened since.
  isHiddenForReader: boolean;
  /*
   * The facts that could not be read, and were taken as not set up (#12759):
   * "the last backup", "single sign-on". Left out when every one was read.
   */
  unreadable?: Array<string> | undefined;
}

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const readDate: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string" && !(value instanceof Date)) {
    return null;
  }

  const date: Date = value instanceof Date ? value : new Date(value);

  return Number.isNaN(date.getTime()) ? null : date.toISOString();
};

const readText: (value: unknown, limit?: number) => string | null = (
  value: unknown,
  limit: number = 500,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = value.trim();

  return text ? text.slice(0, limit) : null;
};

/*
 * A count of master admins a row carries: a whole number, at most
 * MASTER_ADMINS_NAMED_LIMIT, as the server counts them. None otherwise.
 */
const readMasterAdminCount: (value: unknown) => number = (
  value: unknown,
): number => {
  if (typeof value !== "number" || !Number.isInteger(value) || value < 0) {
    return 0;
  }

  return Math.min(value, MASTER_ADMINS_NAMED_LIMIT);
};

export default class ServerSetupChecklistUtil {
  public static getDefinition(
    id: ServerSetupCheckId,
  ): ServerSetupCheckDefinition {
    return SERVER_SETUP_CHECKS.find(
      (check: ServerSetupCheckDefinition): boolean => {
        return check.id === id;
      },
    )!;
  }

  public static isCheckId(value: unknown): value is ServerSetupCheckId {
    return Object.values(ServerSetupCheckId).includes(
      value as ServerSetupCheckId,
    );
  }

  public static isFinished(status: ServerSetupStatus): boolean {
    return FINISHED_SERVER_SETUP_STATUSES.includes(status);
  }

  // What was stored, read whole: anything that is not a choice or a hide is left out.
  public static readChoices(value: unknown): ServerSetupChoices {
    const choices: ServerSetupChoices = { choices: {}, hiddenBy: {} };

    if (!isObject(value)) {
      return choices;
    }

    if (isObject(value["choices"])) {
      for (const [id, stored] of Object.entries(value["choices"])) {
        if (!ServerSetupChecklistUtil.isCheckId(id) || !isObject(stored)) {
          continue;
        }

        const kind: unknown = stored["kind"];
        const at: string | null = readDate(stored["at"]);

        // Only the choice the catalogue allows for that check.
        if (
          !at ||
          kind !== ServerSetupChecklistUtil.getDefinition(id).choice ||
          !kind
        ) {
          continue;
        }

        choices.choices[id] = {
          kind: kind as ServerSetupChoiceKind,
          at: at,
          byUserId: readText(stored["byUserId"], 100),
        };
      }
    }

    if (isObject(value["hiddenBy"])) {
      for (const [userId, stored] of Object.entries(value["hiddenBy"])) {
        if (!isObject(stored)) {
          continue;
        }

        const at: string | null = readDate(stored["at"]);

        if (!at) {
          continue;
        }

        choices.hiddenBy[userId] = {
          at: at,
          openRequired: Array.isArray(stored["openRequired"])
            ? (stored["openRequired"] as Array<unknown>).filter(
                (id: unknown): id is ServerSetupCheckId => {
                  return ServerSetupChecklistUtil.isCheckId(id);
                },
              )
            : [],
        };
      }
    }

    return choices;
  }

  /*
   * The choices with one check's choice made (or undone, with null), by
   * whom and when. A choice the catalogue does not allow for that check is
   * refused.
   */
  public static withChoice(data: {
    choices: ServerSetupChoices;
    check: ServerSetupCheckId;
    kind: ServerSetupChoiceKind | null;
    byUserId: string | null;
    now: Date;
  }): ServerSetupChoices {
    const next: ServerSetupChoices = {
      choices: { ...data.choices.choices },
      hiddenBy: { ...data.choices.hiddenBy },
    };

    if (data.kind === null) {
      delete next.choices[data.check];
      return next;
    }

    if (
      ServerSetupChecklistUtil.getDefinition(data.check).choice !== data.kind
    ) {
      throw new Error(`${data.check} cannot be marked as ${data.kind}.`);
    }

    next.choices[data.check] = {
      kind: data.kind,
      at: data.now.toISOString(),
      byUserId: data.byUserId,
    };

    return next;
  }

  // The choices with the card hidden for one admin, over the checks open now.
  public static withHidden(data: {
    choices: ServerSetupChoices;
    userId: string;
    openRequired: Array<ServerSetupCheckId>;
    now: Date;
  }): ServerSetupChoices {
    return {
      choices: { ...data.choices.choices },
      hiddenBy: {
        ...data.choices.hiddenBy,
        [data.userId]: {
          at: data.now.toISOString(),
          openRequired: [...data.openRequired],
        },
      },
    };
  }

  /*
   * Whether the card stays hidden for an admin: they hid it, and every
   * required check open now was open then. One that opened since (email
   * that starts failing, say) brings it back.
   */
  public static isHiddenFor(data: {
    choices: ServerSetupChoices;
    userId: string | null;
    openRequired: Array<ServerSetupCheckId>;
  }): boolean {
    if (!data.userId) {
      return false;
    }

    const hidden: ServerSetupHidden | undefined =
      data.choices.hiddenBy[data.userId];

    if (!hidden) {
      return false;
    }

    return data.openRequired.every((id: ServerSetupCheckId): boolean => {
      return hidden.openRequired.includes(id);
    });
  }

  /*
   * The time a failing channel's check says: since when it fails - or,
   * while it fails because its credentials were refused, when they were
   * checked (#12949).
   */
  private static getFailingTime(status: ServerChannelStatus): string | null {
    return status.isCredentialsRefused && status.credentialsCheckedAt
      ? status.credentialsCheckedAt
      : status.failingSince;
  }

  // A channel that sends: its status, from the channel's own state.
  private static channelStatus(status: ServerChannelStatus): ServerSetupStatus {
    switch (status.state) {
      case ServerSendingState.NotSetUp:
        return ServerSetupStatus.NotSetUp;
      case ServerSendingState.Untested:
        return ServerSetupStatus.Untested;
      case ServerSendingState.Failing:
        return ServerSetupStatus.Failing;
      default:
        return ServerSetupStatus.Done;
    }
  }

  private static result(data: {
    id: ServerSetupCheckId;
    status: ServerSetupStatus;
    facts: ServerSetupFacts;
    time?: string | null | undefined;
    sentThrough?: string | null | undefined;
    reason?: string | null | undefined;
    reasonWords?: ServerSetUpProblemWords | null | undefined;
    // Failing because what was sent was not delivered (#12936).
    isUndelivered?: boolean | undefined;
    // Failing because the credentials were refused when checked (#12949).
    isCredentialsRefused?: boolean | undefined;
    channels?: ServerSetupCheckResult["channels"] | undefined;
    tests?: Array<ServerSendingChannel> | undefined;
    // What else the check says (ServerSetupCheckResult.notes).
    notes?: Array<string> | undefined;
    /*
     * False when the check's choice would change nothing now: SMS and calls
     * once one of them is set up, backups once the server has made one.
     * The real state decides those, so the choice is not offered.
     */
    isChoiceApplicable?: boolean | undefined;
  }): ServerSetupCheckResult {
    const definition: ServerSetupCheckDefinition =
      ServerSetupChecklistUtil.getDefinition(data.id);
    const isFinished: boolean = ServerSetupChecklistUtil.isFinished(
      data.status,
    );
    const isChoiceApplicable: boolean = data.isChoiceApplicable !== false;

    // A choice is shown only while it is what the check stands on.
    const stored: ServerSetupChoice | undefined =
      data.facts.choices.choices[data.id];
    const choice: ServerSetupChoice | null =
      stored &&
      (data.status === ServerSetupStatus.Skipped ||
        data.status === ServerSetupStatus.Confirmed)
        ? stored
        : null;

    return {
      id: data.id,
      tier: definition.tier,
      status: data.status,
      isFinished: isFinished,
      time: data.time || null,
      sentThrough: data.sentThrough || null,
      reason: data.reason || null,
      // Words only beside the sentence they say.
      ...(data.reason && data.reasonWords
        ? { reasonWords: data.reasonWords }
        : {}),
      ...(data.isUndelivered && data.status === ServerSetupStatus.Failing
        ? { isUndelivered: true }
        : {}),
      ...(data.isCredentialsRefused && data.status === ServerSetupStatus.Failing
        ? { isCredentialsRefused: true }
        : {}),
      channels: data.channels || [],
      choice: choice,
      /*
       * Offered while the check is open and the choice would count, or
       * while it stands on the choice (to undo it).
       */
      canChoose:
        choice || (!isFinished && isChoiceApplicable)
          ? definition.choice
          : null,
      tests: data.tests || [],
      ...(data.notes && data.notes.length > 0 ? { notes: data.notes } : {}),
      // Where the push row's VAPID keys go depends on the install (#12793).
      ...(data.id === ServerSetupCheckId.BrowserPush
        ? { installKind: data.facts.installKind || ServerInstallKind.Unknown }
        : {}),
    };
  }

  private static evaluateEmail(
    facts: ServerSetupFacts,
  ): ServerSetupCheckResult {
    const status: ServerSetupStatus = ServerSetupChecklistUtil.channelStatus(
      facts.email,
    );

    return ServerSetupChecklistUtil.result({
      id: ServerSetupCheckId.Email,
      status: status,
      facts: facts,
      time:
        status === ServerSetupStatus.Failing
          ? ServerSetupChecklistUtil.getFailingTime(facts.email)
          : facts.email.lastWorkedAt,
      isCredentialsRefused: facts.email.isCredentialsRefused,
      sentThrough: facts.emailSentThrough,
      reason:
        status === ServerSetupStatus.Failing
          ? facts.email.lastFailure
          : status === ServerSetupStatus.NotSetUp
            ? facts.email.setUpProblem
            : null,
      // What is missing, in words every language has (#9437); a provider's answer has none.
      reasonWords:
        status === ServerSetupStatus.NotSetUp
          ? facts.email.setUpProblemWords
          : null,
      tests:
        status === ServerSetupStatus.NotSetUp
          ? []
          : [ServerSendingChannel.Email],
      /*
       * Email's own status, for what Settings > Emails says beside the
       * check: the addresses refused while email works (#9217).
       */
      channels: [{ ...facts.email, sentThrough: facts.emailSentThrough }],
    });
  }

  /*
   * SMS and calls, as one check: each that is set up has to have worked
   * since its settings were saved (an account used for SMS only needs no
   * calls). Failing wins, then untested. Nothing set up is open - unless an
   * admin chose to do without them, which applies only while nothing is.
   */
  private static evaluateSmsAndCalls(
    facts: ServerSetupFacts,
  ): ServerSetupCheckResult {
    /*
     * A voice GLOBAL_TWILIO_CALL_VOICE names that OneUptime does not offer
     * (#11064), and a GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE that is
     * neither true nor false (#11462): said beside SMS and calls whatever
     * they stand at.
     */
    const notes: Array<string> = [
      facts.callVoiceProblem,
      facts.projectCallVoicesProblem,
    ].filter((note: string | null | undefined): note is string => {
      return typeof note === "string" && note.length > 0;
    });

    const channels: ServerSetupCheckResult["channels"] = [
      { ...facts.sms, sentThrough: facts.smsSentThrough },
      { ...facts.call, sentThrough: facts.callSentThrough },
    ];

    const setUp: ServerSetupCheckResult["channels"] = channels.filter(
      (channel: ServerChannelStatus): boolean => {
        return channel.state !== ServerSendingState.NotSetUp;
      },
    );

    const tests: Array<ServerSendingChannel> = setUp.map(
      (channel: ServerChannelStatus): ServerSendingChannel => {
        return channel.channel;
      },
    );

    if (setUp.length === 0) {
      return ServerSetupChecklistUtil.result({
        id: ServerSetupCheckId.SmsAndCalls,
        status: facts.choices.choices[ServerSetupCheckId.SmsAndCalls]
          ? ServerSetupStatus.Skipped
          : ServerSetupStatus.NotSetUp,
        facts: facts,
        channels: channels,
        notes: notes,
      });
    }

    const failing: (ServerChannelStatus & { sentThrough: string | null })[] =
      setUp.filter((channel: ServerChannelStatus): boolean => {
        return channel.state === ServerSendingState.Failing;
      });

    if (failing.length > 0) {
      const first: ServerChannelStatus & { sentThrough: string | null } =
        failing[0]!;

      return ServerSetupChecklistUtil.result({
        id: ServerSetupCheckId.SmsAndCalls,
        status: ServerSetupStatus.Failing,
        facts: facts,
        time: ServerSetupChecklistUtil.getFailingTime(first),
        sentThrough: first.sentThrough,
        reason: first.lastFailure,
        isUndelivered: first.isUndelivered,
        isCredentialsRefused: first.isCredentialsRefused,
        channels: channels,
        tests: tests,
        notes: notes,
        isChoiceApplicable: false,
      });
    }

    const isUntested: boolean = setUp.some(
      (channel: ServerChannelStatus): boolean => {
        return channel.state === ServerSendingState.Untested;
      },
    );

    return ServerSetupChecklistUtil.result({
      id: ServerSetupCheckId.SmsAndCalls,
      status: isUntested ? ServerSetupStatus.Untested : ServerSetupStatus.Done,
      facts: facts,
      channels: channels,
      tests: tests,
      notes: notes,
      isChoiceApplicable: false,
    });
  }

  // When a date was, in milliseconds; never for one that is not a date.
  private static timeOf(value: string | null | undefined): number | null {
    if (!value) {
      return null;
    }

    const time: number = new Date(value).getTime();

    return Number.isNaN(time) ? null : time;
  }

  /*
   * Backups, from the last backup the server knows of: the Enterprise
   * Edition's scheduled ones (BackupRun), and `npm run backup` on the
   * Community Edition, which tells the server each time it runs (#7026).
   * The newer of the two decides.
   *
   *   - A scheduled backup: done or failing, as #6824 had it. A failed one
   *     is the server's own job failing, and no confirmation undoes it.
   *     One that succeeded is out of date (stale) when the schedule stopped
   *     making backups (#12900): turned off, no longer licensed, or late
   *     (ServerSetupBackupSchedule). An admin may then say the server is
   *     backed up some other way, and a confirmation made after that backup
   *     says more than it; the schedule's next backup says more again. On
   *     time, it says when the next one runs.
   *   - A script's run: done while it is less than a week old, then out of
   *     date (stale); failing when pg_dump did not finish - or was refused
   *     for lack of disk space (#12897), which it says - or when it did
   *     and the ClickHouse part asked for failed (#12910). The script is the
   *     operator's own cron job, which they may retire for backups the
   *     server cannot see, so a confirmation made after the run - "This
   *     server is backed up", offered while it is failing or out of date -
   *     says more than it, and the next run says more than the confirmation.
   *     Its copy off the server (#12899): failing when the copy failed, said
   *     apart from the backup, which is there; and a backup copied off the
   *     server is told from one on the server only. A Kubernetes install's
   *     own backups report the same way (#12904), dated when the backup
   *     finished, and are judged as the script's runs are, in their words.
   *   - Neither: the admin's confirmation, or not set up.
   *
   * What restoring them proved is said over this (withRestoreChecks, #12907).
   */
  private static evaluateBackups(
    facts: ServerSetupFacts,
    now: Date,
  ): ServerSetupCheckResult {
    const scheduled: ServerSetupFacts["lastBackup"] = facts.lastBackup;
    const script: BackupScriptRun | null = facts.lastScriptBackup || null;
    const choice: ServerSetupChoice | undefined =
      facts.choices.choices[ServerSetupCheckId.Backups];

    const scheduledAt: number | null = scheduled
      ? ServerSetupChecklistUtil.timeOf(scheduled.finishedAt) || 0
      : null;
    const scriptAt: number | null = script
      ? ServerSetupChecklistUtil.timeOf(script.at)
      : null;

    const withBackupFacts: (
      answer: ServerSetupCheckResult,
      madeBy: ServerSetupBackupMadeBy | null,
    ) => ServerSetupCheckResult = (
      answer: ServerSetupCheckResult,
      madeBy: ServerSetupBackupMadeBy | null,
    ): ServerSetupCheckResult => {
      answer.hasScheduledBackups = facts.hasScheduledBackups;
      answer.installKind = facts.installKind || ServerInstallKind.Unknown;

      if (madeBy) {
        answer.backupMadeBy = madeBy;
      }

      return answer;
    };

    // The script's run, when it is the newer of the two.
    if (
      script &&
      scriptAt !== null &&
      (scheduledAt === null || scriptAt >= scheduledAt)
    ) {
      const choiceAt: number | null = choice
        ? ServerSetupChecklistUtil.timeOf(choice.at)
        : null;

      if (choiceAt !== null && choiceAt > scriptAt) {
        return withBackupFacts(
          ServerSetupChecklistUtil.result({
            id: ServerSetupCheckId.Backups,
            status: ServerSetupStatus.Confirmed,
            facts: facts,
          }),
          null,
        );
      }

      const isStale: boolean =
        now.getTime() - scriptAt >
        SERVER_SETUP_BACKUP_STALE_AFTER_DAYS * 24 * 60 * 60 * 1000;
      const isClickhouseFailed: boolean =
        isBackupScriptClickhouseFailed(script);
      // Said when nothing else of the run failed: a failed ClickHouse part is said first.
      const isCopyFailed: boolean =
        !isClickhouseFailed && isBackupScriptOffsiteFailed(script);

      const status: ServerSetupStatus =
        !script.succeeded || isClickhouseFailed || isCopyFailed
          ? ServerSetupStatus.Failing
          : isStale
            ? ServerSetupStatus.Stale
            : ServerSetupStatus.Done;

      const isRefusedForRoom: boolean =
        !script.succeeded && script.refused === BackupScriptRefusal.NoRoom;
      // A Kubernetes install's own backups, which reported it (#12904): where to look is the cluster.
      const isKubernetes: boolean =
        getBackupScriptRunSource(script) === BackupScriptRunSource.Kubernetes;
      const answer: ServerSetupCheckResult = withBackupFacts(
        ServerSetupChecklistUtil.result({
          id: ServerSetupCheckId.Backups,
          status: status,
          facts: facts,
          time: script.at,
          reason: isKubernetes
            ? !script.succeeded
              ? SERVER_SETUP_KUBERNETES_BACKUP_WORDS.failed
              : null
            : isRefusedForRoom
              ? SERVER_SETUP_BACKUP_SCRIPT_WORDS.noRoom
              : !script.succeeded
                ? SERVER_SETUP_BACKUP_SCRIPT_WORDS.failed
                : isClickhouseFailed
                  ? SERVER_SETUP_BACKUP_SCRIPT_WORDS.clickhouseFailed
                  : isCopyFailed
                    ? SERVER_SETUP_BACKUP_SCRIPT_WORDS.copyFailed
                    : null,
          // Offered while it fails or is out of date: the operator's word then.
          isChoiceApplicable: true,
        }),
        isKubernetes
          ? ServerSetupBackupMadeBy.Kubernetes
          : ServerSetupBackupMadeBy.Script,
      );

      if (isRefusedForRoom) {
        answer.backupRefused = BackupScriptRefusal.NoRoom;
      }

      if (
        script.succeeded &&
        script.offsite &&
        (isCopyFailed || script.offsite !== BackupScriptOffsiteOutcome.Failed)
      ) {
        answer.backupOffsite = script.offsite;
      }

      return answer;
    }

    // A backup the server made that succeeded, judged by the schedule that made it (#12900).
    if (scheduled && scheduled.succeeded && facts.backupSchedule) {
      return ServerSetupChecklistUtil.evaluateScheduledBackup({
        facts: facts,
        scheduled: scheduled,
        schedule: facts.backupSchedule,
        choice: choice || null,
        now: now,
        withBackupFacts: withBackupFacts,
      });
    }

    let status: ServerSetupStatus = choice
      ? ServerSetupStatus.Confirmed
      : ServerSetupStatus.NotSetUp;

    // A backup the server made itself says more than a confirmation.
    if (scheduled && scheduled.succeeded) {
      status = ServerSetupStatus.Done;
    } else if (scheduled && !scheduled.succeeded) {
      status = ServerSetupStatus.Failing;
    }

    return withBackupFacts(
      ServerSetupChecklistUtil.result({
        id: ServerSetupCheckId.Backups,
        status: status,
        facts: facts,
        time: scheduled ? scheduled.finishedAt : null,
        reason: scheduled && !scheduled.succeeded ? scheduled.error : null,
        // A failed backup the server made is not undone by a confirmation.
        isChoiceApplicable: !scheduled,
      }),
      scheduled ? ServerSetupBackupMadeBy.Schedule : null,
    );
  }

  /*
   * A scheduled backup that succeeded (#12900): done while the schedule
   * makes backups on time, with when the next one runs; out of date when
   * it stopped, and why. A confirmation made after that backup says the
   * server is backed up some other way.
   */
  private static evaluateScheduledBackup(data: {
    facts: ServerSetupFacts;
    scheduled: NonNullable<ServerSetupFacts["lastBackup"]>;
    schedule: ServerSetupBackupSchedule;
    choice: ServerSetupChoice | null;
    now: Date;
    withBackupFacts: (
      answer: ServerSetupCheckResult,
      madeBy: ServerSetupBackupMadeBy | null,
    ) => ServerSetupCheckResult;
  }): ServerSetupCheckResult {
    const stop: ServerSetupBackupScheduleStop | null = getBackupScheduleStop({
      schedule: data.schedule,
      lastFinishedAt: data.scheduled.finishedAt,
      now: data.now,
    });

    if (!stop) {
      const answer: ServerSetupCheckResult = data.withBackupFacts(
        ServerSetupChecklistUtil.result({
          id: ServerSetupCheckId.Backups,
          status: ServerSetupStatus.Done,
          facts: data.facts,
          time: data.scheduled.finishedAt,
          isChoiceApplicable: false,
        }),
        ServerSetupBackupMadeBy.Schedule,
      );

      if (data.schedule.nextBackupAt) {
        answer.nextBackupAt = data.schedule.nextBackupAt;
      }

      return answer;
    }

    const finishedAt: number | null = ServerSetupChecklistUtil.timeOf(
      data.scheduled.finishedAt,
    );
    const choiceAt: number | null = data.choice
      ? ServerSetupChecklistUtil.timeOf(data.choice.at)
      : null;

    if (choiceAt !== null && (finishedAt === null || choiceAt > finishedAt)) {
      return data.withBackupFacts(
        ServerSetupChecklistUtil.result({
          id: ServerSetupCheckId.Backups,
          status: ServerSetupStatus.Confirmed,
          facts: data.facts,
        }),
        null,
      );
    }

    const answer: ServerSetupCheckResult = data.withBackupFacts(
      ServerSetupChecklistUtil.result({
        id: ServerSetupCheckId.Backups,
        status: ServerSetupStatus.Stale,
        facts: data.facts,
        time: data.scheduled.finishedAt,
        // Offered while it is out of date: an admin who backs the server up some other way says so.
        isChoiceApplicable: true,
      }),
      ServerSetupBackupMadeBy.Schedule,
    );

    answer.backupScheduleStop = stop;

    return answer;
  }

  /*
   * The Backups item with what restoring its backups proved (#12907): the
   * restore drills of the schedule that made them, or the checks of the
   * script that did. It says when one last passed, and a check since that
   * did not. A backup done on time is out of date when checks run on a
   * schedule and none passed in 30 days - never before the first check, nor
   * in its first 30 days. Nothing else changes: a failing or out-of-date
   * backup says that first, and no choice is offered for it, as "This
   * server is backed up" proves no restore.
   */
  private static withRestoreChecks(data: {
    answer: ServerSetupCheckResult;
    facts: ServerSetupFacts;
    now: Date;
  }): ServerSetupCheckResult {
    const checks: BackupRestoreChecks | null | undefined =
      data.answer.backupMadeBy === ServerSetupBackupMadeBy.Script
        ? data.facts.lastScriptBackup?.restoreChecks
        : data.answer.backupMadeBy === ServerSetupBackupMadeBy.Schedule
          ? data.facts.restoreDrills
          : null;

    if (!checks) {
      return data.answer;
    }

    const said: ServerSetupRestoreChecks | null =
      toServerSetupRestoreChecks(checks);
    const answer: ServerSetupCheckResult = said
      ? { ...data.answer, restoreChecks: said }
      : data.answer;

    if (
      answer.status !== ServerSetupStatus.Done ||
      !isBackupRestoreUnproven({ checks: checks, now: data.now })
    ) {
      return answer;
    }

    return {
      ...answer,
      status: ServerSetupStatus.Stale,
      isFinished: ServerSetupChecklistUtil.isFinished(ServerSetupStatus.Stale),
      isRestoreUnproven: true,
    };
  }

  /*
   * The Backups step alone, from the facts it reads, as the whole
   * checklist answers it: for outage notifications (BackupAlerts, #12788),
   * which read only those, so the step and the notification never disagree
   * on them. The schedule that made the backups is one of them (#12900):
   * left out, a scheduled backup that succeeded was done however old it
   * was, and a schedule that stopped was told to nobody (#13089). The whole
   * checklist reads one more, which BackupAlerts' words do not say: what
   * restoring them proved (#12907). A restore not proven is said by the
   * step and OneUptime Health alone.
   */
  public static getBackupsCheck(
    facts: Pick<
      ServerSetupFacts,
      | "lastBackup"
      | "lastScriptBackup"
      | "hasScheduledBackups"
      | "backupSchedule"
      | "installKind"
      | "choices"
    >,
    now: Date,
  ): ServerSetupCheckResult {
    // evaluateBackups, and the result it builds, read no other fact.
    return ServerSetupChecklistUtil.evaluateBackups(
      facts as ServerSetupFacts,
      now,
    );
  }

  private static evaluateUpdateChecks(
    facts: ServerSetupFacts,
  ): ServerSetupCheckResult {
    const updates: ServerSetupFacts["updateChecks"] = facts.updateChecks;

    let status: ServerSetupStatus = ServerSetupStatus.Done;

    if (updates.isDisabled) {
      status = ServerSetupStatus.NotSetUp;
    } else if (updates.lastFailure) {
      status = ServerSetupStatus.Failing;
    }

    if (
      status !== ServerSetupStatus.Done &&
      facts.choices.choices[ServerSetupCheckId.UpdateChecks]
    ) {
      status = ServerSetupStatus.Skipped;
    }

    return ServerSetupChecklistUtil.result({
      id: ServerSetupCheckId.UpdateChecks,
      status: status,
      facts: facts,
      time: updates.isDisabled ? null : updates.lastCheckedAt,
      reason: status === ServerSetupStatus.Failing ? updates.lastFailure : null,
    });
  }

  /*
   * Outage notifications (#12787): done while a master admin is told when
   * the server's email stops working - push reaches a device of theirs,
   * or an SMS goes to the number given (ServerAlertReach) - and not set up
   * while nobody would be, unless an admin chose to do without. While who
   * they reach could not be read it is not checked (untested), which says
   * nothing either way: never done, and never "nobody".
   */
  private static evaluateOutageNotifications(
    facts: ServerSetupFacts,
  ): ServerSetupCheckResult {
    if (!facts.outageNotifications) {
      return ServerSetupChecklistUtil.result({
        id: ServerSetupCheckId.OutageNotifications,
        status: ServerSetupStatus.Untested,
        facts: facts,
        isChoiceApplicable: false,
      });
    }

    return ServerSetupChecklistUtil.evaluateYesNo({
      id: ServerSetupCheckId.OutageNotifications,
      isDone: facts.outageNotifications.reachesWhenEmailFails,
      facts: facts,
    });
  }

  /*
   * HTTPS: HTTP_PROTOCOL=https, and browsers take the certificate people
   * get at HOST (#12970) - or it could not be read from the server, which
   * says nothing against it. One they refuse is failing: the server's
   * links say https://, and people get a warning.
   */
  private static evaluateHttps(
    facts: ServerSetupFacts,
  ): ServerSetupCheckResult {
    if (facts.isHttpsSetUp && facts.isServedCertificateRefused === true) {
      return ServerSetupChecklistUtil.result({
        id: ServerSetupCheckId.Https,
        status: ServerSetupStatus.Failing,
        facts: facts,
      });
    }

    return ServerSetupChecklistUtil.evaluateYesNo({
      id: ServerSetupCheckId.Https,
      isDone: facts.isHttpsSetUp,
      facts: facts,
    });
  }

  // A check that is done or not, with the choice to do without it.
  private static evaluateYesNo(data: {
    id: ServerSetupCheckId;
    isDone: boolean;
    facts: ServerSetupFacts;
    tests?: Array<ServerSendingChannel> | undefined;
  }): ServerSetupCheckResult {
    let status: ServerSetupStatus = data.isDone
      ? ServerSetupStatus.Done
      : ServerSetupStatus.NotSetUp;

    if (
      !data.isDone &&
      ServerSetupChecklistUtil.getDefinition(data.id).choice ===
        ServerSetupChoiceKind.Skipped &&
      data.facts.choices.choices[data.id]
    ) {
      status = ServerSetupStatus.Skipped;
    }

    return ServerSetupChecklistUtil.result({
      id: data.id,
      status: status,
      facts: data.facts,
      tests: data.tests,
    });
  }

  /*
   * The test push (#7028) goes to the admin's own phones and browsers,
   * which need no VAPID keys on a phone: offered whenever push is not
   * turned off for the server, done or not - browser push set up says
   * nothing of phones. A server that does not say where push stands offers
   * none.
   */
  private static getPushTests(
    facts: ServerSetupFacts,
  ): Array<ServerSendingChannel> {
    return facts.push && facts.push.state !== ServerSendingState.NotSetUp
      ? [ServerSendingChannel.Push]
      : [];
  }

  /*
   * Push: done once browsers can be pushed to (VAPID keys) - and failing,
   * whatever the keys, while the server's own pushes fail (#6881): the push
   * relay cannot be reached, or the keys are refused. Then no phone and no
   * browser gets a page, and the row says since when and why. Optional
   * still: it never brings the Dashboard's card back.
   */
  private static evaluatePush(facts: ServerSetupFacts): ServerSetupCheckResult {
    const tests: Array<ServerSendingChannel> =
      ServerSetupChecklistUtil.getPushTests(facts);

    if (facts.push && facts.push.state === ServerSendingState.Failing) {
      return ServerSetupChecklistUtil.result({
        id: ServerSetupCheckId.BrowserPush,
        status: ServerSetupStatus.Failing,
        facts: facts,
        time: facts.push.failingSince,
        reason: facts.push.lastFailure,
        isUndelivered: facts.push.isUndelivered,
        tests: tests,
      });
    }

    return ServerSetupChecklistUtil.evaluateYesNo({
      id: ServerSetupCheckId.BrowserPush,
      isDone: facts.isBrowserPushSetUp,
      facts: facts,
      tests: tests,
    });
  }

  /*
   * Two-factor authentication for master admins (#12782): done once every
   * master admin who signs in with a password has it on, and naming the
   * others. Failing while they could not be read: never done for want of
   * an answer. Left out by facts that do not say (an older server).
   *
   * Done, naming nobody, while the server requires it of every master
   * admin (#13125): none signs in with a password alone then, and one
   * without it sets it up at their next sign-in. How many have yet to is
   * kept for OneUptime Health, when they could be read.
   */
  private static evaluateMasterAdminTwoFactor(
    facts: ServerSetupFacts,
  ): Array<ServerSetupCheckResult> {
    if (facts.isTwoFactorAuthRequiredOfMasterAdmins === true) {
      const yetToSetUp: number = Array.isArray(
        facts.masterAdminsWithoutTwoFactor,
      )
        ? readMasterAdminEmails(facts.masterAdminsWithoutTwoFactor).length
        : 0;

      return [
        {
          ...ServerSetupChecklistUtil.result({
            id: ServerSetupCheckId.MasterAdminTwoFactor,
            status: ServerSetupStatus.Done,
            facts: facts,
          }),
          isRequiredOfMasterAdmins: true,
          ...(yetToSetUp > 0
            ? { masterAdminsYetToSetUpCount: yetToSetUp }
            : {}),
        },
      ];
    }

    if (facts.masterAdminsWithoutTwoFactor === undefined) {
      return [];
    }

    if (!Array.isArray(facts.masterAdminsWithoutTwoFactor)) {
      return [
        ServerSetupChecklistUtil.result({
          id: ServerSetupCheckId.MasterAdminTwoFactor,
          status: ServerSetupStatus.Failing,
          facts: facts,
        }),
      ];
    }

    const emails: Array<string> = readMasterAdminEmails(
      facts.masterAdminsWithoutTwoFactor,
    );
    const result: ServerSetupCheckResult = ServerSetupChecklistUtil.result({
      id: ServerSetupCheckId.MasterAdminTwoFactor,
      status:
        emails.length > 0 ? ServerSetupStatus.NotSetUp : ServerSetupStatus.Done,
      facts: facts,
    });

    return [
      emails.length > 0
        ? { ...result, masterAdminsWithoutTwoFactor: emails }
        : result,
    ];
  }

  /*
   * The Slack and Microsoft Teams apps the server runs with (#12944): not
   * set up while neither is; failing while either is refused, or set up in
   * part, since the first failure began; done once each that is set up has
   * worked with the settings it runs with, and not checked yet until then.
   * Optional: it never brings the Dashboard's card back.
   */
  private static evaluateWorkspaceApps(
    facts: ServerSetupFacts,
  ): ServerSetupCheckResult {
    const apps: Array<WorkspaceAppStatus> = facts.workspaceApps || [];
    const summary: { state: WorkspaceAppState; time: string | null } =
      WorkspaceAppHealthUtil.summarize(apps);

    let status: ServerSetupStatus = ServerSetupStatus.Done;

    switch (summary.state) {
      case WorkspaceAppState.NotSetUp:
        status = ServerSetupStatus.NotSetUp;
        break;
      case WorkspaceAppState.Untested:
        status = ServerSetupStatus.Untested;
        break;
      case WorkspaceAppState.Failing:
        status = ServerSetupStatus.Failing;
        break;
      default:
        status = ServerSetupStatus.Done;
    }

    return {
      ...ServerSetupChecklistUtil.result({
        id: ServerSetupCheckId.SlackAndMicrosoftTeams,
        status: status,
        facts: facts,
        time: summary.time,
      }),
      workspaceApps: apps,
    };
  }

  /*
   * Whether a global Runner heartbeats now (#12963): listed only while
   * there is one to send work to - none is while Runbooks and Code are both
   * off, or the install turned its own off - and never when they could not
   * be read.
   */
  private static evaluateGlobalRunners(
    facts: ServerSetupFacts,
  ): Array<ServerSetupCheckResult> {
    if (!facts.globalRunners || facts.globalRunners.runners.length === 0) {
      return [];
    }

    return [
      ServerSetupChecklistUtil.evaluateYesNo({
        id: ServerSetupCheckId.GlobalRunners,
        isDone: GlobalRunnerHeartbeatsUtil.isAnyHeartbeating(
          facts.globalRunners,
        ),
        facts: facts,
      }),
    ];
  }

  // Every check, in the catalogue's order, as they stand at `now`.
  public static evaluate(
    facts: ServerSetupFacts,
    now: Date = new Date(),
  ): Array<ServerSetupCheckResult> {
    return [
      ServerSetupChecklistUtil.evaluateEmail(facts),
      ServerSetupChecklistUtil.evaluateHttps(facts),
      ServerSetupChecklistUtil.evaluateYesNo({
        id: ServerSetupCheckId.Signups,
        isDone: facts.areSignupsClosed,
        facts: facts,
      }),
      ...ServerSetupChecklistUtil.evaluateMasterAdminTwoFactor(facts),
      ServerSetupChecklistUtil.evaluateSmsAndCalls(facts),
      ServerSetupChecklistUtil.evaluateYesNo({
        id: ServerSetupCheckId.Probes,
        isDone: Boolean(facts.globalProbes && facts.globalProbes.reporting > 0),
        facts: facts,
      }),
      // What restoring the backups proved (#12907), over how they are made.
      ServerSetupChecklistUtil.withRestoreChecks({
        answer: ServerSetupChecklistUtil.evaluateBackups(facts, now),
        facts: facts,
        now: now,
      }),
      ServerSetupChecklistUtil.evaluateUpdateChecks(facts),
      ServerSetupChecklistUtil.evaluateOutageNotifications(facts),
      ...ServerSetupChecklistUtil.evaluateGlobalRunners(facts),
      ServerSetupChecklistUtil.evaluatePush(facts),
      ServerSetupChecklistUtil.evaluateWorkspaceApps(facts),
      ServerSetupChecklistUtil.evaluateYesNo({
        id: ServerSetupCheckId.AiProvider,
        isDone: facts.hasAiProvider,
        facts: facts,
      }),
      ServerSetupChecklistUtil.evaluateYesNo({
        id: ServerSetupCheckId.SingleSignOn,
        isDone: facts.hasSingleSignOn,
        facts: facts,
      }),
    ];
  }

  public static getOpenRequired(
    checks: Array<ServerSetupCheckResult>,
  ): Array<ServerSetupCheckId> {
    return checks
      .filter((check: ServerSetupCheckResult): boolean => {
        return (
          check.tier === ServerSetupCheckTier.Required && !check.isFinished
        );
      })
      .map((check: ServerSetupCheckResult): ServerSetupCheckId => {
        return check.id;
      });
  }

  // The whole answer, for one reader, as it stands at `now` (now, unless a test says).
  public static getAnswer(data: {
    facts: ServerSetupFacts;
    readerUserId: string | null;
    now?: Date | undefined;
  }): ServerSetupChecklistAnswer {
    const checks: Array<ServerSetupCheckResult> =
      ServerSetupChecklistUtil.evaluate(data.facts, data.now || new Date());
    const openRequired: Array<ServerSetupCheckId> =
      ServerSetupChecklistUtil.getOpenRequired(checks);

    return {
      checks: checks,
      openRequired: openRequired,
      isHiddenForReader: ServerSetupChecklistUtil.isHiddenFor({
        choices: data.facts.choices,
        userId: data.readerUserId,
        openRequired: openRequired,
      }),
    };
  }

  /*
   * The status line of a check, in English with its placeholders. Backups
   * that `npm run backup` made say so: "Backed up with npm run backup.",
   * where the Enterprise Edition's say "Backed up on a schedule.", and a
   * run refused for lack of disk space says that (#12897). Whether it was
   * copied off the server is said too, and a copy that failed (#12899).
   * Scheduled backups that stopped say why (#12900), and backups no
   * restore check proved for 30 days say that (#12907).
   */
  public static getStatusWords(check: {
    id: ServerSetupCheckId;
    status: ServerSetupStatus;
    backupMadeBy?: ServerSetupBackupMadeBy | undefined;
    backupRefused?: BackupScriptRefusal | undefined;
    backupOffsite?: BackupScriptOffsiteOutcome | undefined;
    backupScheduleStop?: ServerSetupBackupScheduleStop | undefined;
    isRestoreUnproven?: boolean | undefined;
    isUndelivered?: boolean | undefined;
    installKind?: ServerInstallKind | undefined;
    isCredentialsRefused?: boolean | undefined;
    isRequiredOfMasterAdmins?: boolean | undefined;
  }): string {
    // Required of every master admin (#13125): said so, naming nobody.
    if (
      check.id === ServerSetupCheckId.MasterAdminTwoFactor &&
      check.status === ServerSetupStatus.Done &&
      check.isRequiredOfMasterAdmins
    ) {
      return MASTER_ADMIN_TWO_FACTOR_REQUIRED_WORDS.checklist;
    }

    /*
     * The credentials refused when they were checked (#12949): said so,
     * not that nothing went out - nothing may have been sent.
     */
    if (
      check.status === ServerSetupStatus.Failing &&
      check.isCredentialsRefused &&
      (check.id === ServerSetupCheckId.Email ||
        check.id === ServerSetupCheckId.SmsAndCalls)
    ) {
      return SERVER_SETUP_CREDENTIALS_WORDS.refused;
    }

    // Sent, and not delivered (#12936): said so, not that nothing went out.
    if (check.status === ServerSetupStatus.Failing && check.isUndelivered) {
      if (check.id === ServerSetupCheckId.SmsAndCalls) {
        return SERVER_SETUP_UNDELIVERED_WORDS.smsAndCalls;
      }

      if (check.id === ServerSetupCheckId.BrowserPush) {
        return SERVER_SETUP_UNDELIVERED_WORDS.push;
      }
    }

    if (
      check.id === ServerSetupCheckId.Backups &&
      check.status === ServerSetupStatus.Done &&
      check.backupMadeBy === ServerSetupBackupMadeBy.Script
    ) {
      if (check.backupOffsite === BackupScriptOffsiteOutcome.Ok) {
        return SERVER_SETUP_BACKUP_SCRIPT_WORDS.doneCopied;
      }

      // Its native ClickHouse backup stays where ClickHouse wrote it (#13028).
      if (
        check.backupOffsite === BackupScriptOffsiteOutcome.ClickhouseNotCopied
      ) {
        return SERVER_SETUP_BACKUP_SCRIPT_WORDS.doneCopiedClickhouseNotCopied;
      }

      if (check.backupOffsite === BackupScriptOffsiteOutcome.Skipped) {
        return SERVER_SETUP_BACKUP_SCRIPT_WORDS.doneHereOnly;
      }

      return SERVER_SETUP_BACKUP_SCRIPT_WORDS.done;
    }

    // Backed up by a Kubernetes install's own backups, which reported it (#12904).
    if (
      check.id === ServerSetupCheckId.Backups &&
      check.status === ServerSetupStatus.Done &&
      check.backupMadeBy === ServerSetupBackupMadeBy.Kubernetes
    ) {
      return SERVER_SETUP_KUBERNETES_BACKUP_WORDS.done;
    }

    if (
      check.id === ServerSetupCheckId.Backups &&
      check.status === ServerSetupStatus.Failing &&
      check.backupMadeBy === ServerSetupBackupMadeBy.Script &&
      check.backupOffsite === BackupScriptOffsiteOutcome.Failed
    ) {
      return SERVER_SETUP_BACKUP_SCRIPT_WORDS.failedCopy;
    }

    if (
      check.id === ServerSetupCheckId.Backups &&
      check.status === ServerSetupStatus.Failing &&
      check.backupMadeBy === ServerSetupBackupMadeBy.Script &&
      check.backupRefused === BackupScriptRefusal.NoRoom
    ) {
      return SERVER_SETUP_BACKUP_SCRIPT_WORDS.failedForRoom;
    }

    // Scheduled backups that stopped making backups, and why (#12900).
    if (
      check.id === ServerSetupCheckId.Backups &&
      check.status === ServerSetupStatus.Stale &&
      check.backupScheduleStop
    ) {
      return getBackupScheduleStopWords(check.backupScheduleStop);
    }

    // Backups made on time that no restore check proved in 30 days (#12907).
    if (
      check.id === ServerSetupCheckId.Backups &&
      check.status === ServerSetupStatus.Stale &&
      check.isRestoreUnproven
    ) {
      return SERVER_SETUP_RESTORE_CHECK_WORDS.unproven;
    }

    // Where this install's VAPID keys go (#12793); both, each named, while unknown.
    if (
      check.id === ServerSetupCheckId.BrowserPush &&
      check.status === ServerSetupStatus.NotSetUp
    ) {
      if (check.installKind === ServerInstallKind.DockerCompose) {
        return SERVER_SETUP_BROWSER_PUSH_WORDS.notSetUpOnDockerCompose;
      }

      if (check.installKind === ServerInstallKind.Kubernetes) {
        return SERVER_SETUP_BROWSER_PUSH_WORDS.notSetUpOnKubernetes;
      }
    }

    return SERVER_SETUP_STATUS_WORDS[check.id][check.status] || "";
  }

  /*
   * The answer of GET /global-config/setup-checklist, read in a browser, or
   * null when it is not one (a failed read, a proxy's page): nothing is
   * drawn then. A check row that is not one is left out.
   */
  public static parseAnswer(value: unknown): ServerSetupChecklistAnswer | null {
    if (!isObject(value) || !Array.isArray(value["checks"])) {
      return null;
    }

    const checks: Array<ServerSetupCheckResult> = [];

    for (const row of value["checks"] as Array<unknown>) {
      if (
        !isObject(row) ||
        !ServerSetupChecklistUtil.isCheckId(row["id"]) ||
        !Object.values(ServerSetupStatus).includes(
          row["status"] as ServerSetupStatus,
        )
      ) {
        continue;
      }

      const id: ServerSetupCheckId = row["id"];
      const status: ServerSetupStatus = row["status"] as ServerSetupStatus;
      const definition: ServerSetupCheckDefinition =
        ServerSetupChecklistUtil.getDefinition(id);
      const storedChoice: unknown = row["choice"];
      const canChoose: unknown = row["canChoose"];

      const channels: ServerSetupCheckResult["channels"] = [];
      const parsedChannels: Array<ServerChannelStatus> | undefined =
        ServerSendingStatusUtil.parseAnswer({
          channels: Array.isArray(row["channels"]) ? row["channels"] : [],
        })?.channels;

      for (const channel of parsedChannels || []) {
        const raw: unknown = (row["channels"] as Array<unknown>).find(
          (candidate: unknown): boolean => {
            return (
              isObject(candidate) && candidate["channel"] === channel.channel
            );
          },
        );

        channels.push({
          ...channel,
          sentThrough: isObject(raw) ? readText(raw["sentThrough"], 200) : null,
        });
      }

      const reason: string | null = readText(row["reason"]);
      // Words only beside the sentence they say, and only ones this page knows.
      const reasonWords: ServerSetUpProblemWords | null = reason
        ? ServerSetUpProblem.parse(row["reasonWords"])
        : null;

      checks.push({
        id: id,
        tier: definition.tier,
        status: status,
        isFinished: ServerSetupChecklistUtil.isFinished(status),
        time: readDate(row["time"]),
        sentThrough: readText(row["sentThrough"], 200),
        reason: reason,
        ...(reasonWords ? { reasonWords: reasonWords } : {}),
        ...(status === ServerSetupStatus.Failing &&
        row["isUndelivered"] === true
          ? { isUndelivered: true }
          : {}),
        ...(status === ServerSetupStatus.Failing &&
        row["isCredentialsRefused"] === true
          ? { isCredentialsRefused: true }
          : {}),
        channels: channels,
        choice:
          isObject(storedChoice) &&
          storedChoice["kind"] === definition.choice &&
          readDate(storedChoice["at"])
            ? {
                kind: definition.choice!,
                at: readDate(storedChoice["at"])!,
                byUserId: readText(storedChoice["byUserId"], 100),
                byName: readText(storedChoice["byName"], 200),
              }
            : null,
        canChoose:
          definition.choice && canChoose === definition.choice
            ? definition.choice
            : null,
        tests: (Array.isArray(row["tests"]) ? row["tests"] : []).filter(
          (test: unknown): test is ServerSendingChannel => {
            return (
              ServerSendingStatusUtil.isChannel(test) &&
              definition.tests.includes(test)
            );
          },
        ),
        ...(id === ServerSetupCheckId.Backups
          ? {
              hasScheduledBackups: row["hasScheduledBackups"] === true,
              // An older server says nothing: both guides, each named.
              installKind: Object.values(ServerInstallKind).includes(
                row["installKind"] as ServerInstallKind,
              )
                ? (row["installKind"] as ServerInstallKind)
                : ServerInstallKind.Unknown,
              ...(Object.values(ServerSetupBackupMadeBy).includes(
                row["backupMadeBy"] as ServerSetupBackupMadeBy,
              )
                ? {
                    backupMadeBy: row[
                      "backupMadeBy"
                    ] as ServerSetupBackupMadeBy,
                  }
                : {}),
              ...(Object.values(BackupScriptRefusal).includes(
                row["backupRefused"] as BackupScriptRefusal,
              )
                ? {
                    backupRefused: row["backupRefused"] as BackupScriptRefusal,
                  }
                : {}),
              ...(Object.values(BackupScriptOffsiteOutcome).includes(
                row["backupOffsite"] as BackupScriptOffsiteOutcome,
              )
                ? {
                    backupOffsite: row[
                      "backupOffsite"
                    ] as BackupScriptOffsiteOutcome,
                  }
                : {}),
              ...(Object.values(ServerSetupBackupScheduleStop).includes(
                row["backupScheduleStop"] as ServerSetupBackupScheduleStop,
              )
                ? {
                    backupScheduleStop: row[
                      "backupScheduleStop"
                    ] as ServerSetupBackupScheduleStop,
                  }
                : {}),
              ...(typeof row["nextBackupAt"] === "string" &&
              !Number.isNaN(new Date(row["nextBackupAt"]).getTime())
                ? { nextBackupAt: row["nextBackupAt"] }
                : {}),
              ...(readServerSetupRestoreChecks(row["restoreChecks"])
                ? {
                    restoreChecks: readServerSetupRestoreChecks(
                      row["restoreChecks"],
                    ),
                  }
                : {}),
              ...(row["isRestoreUnproven"] === true
                ? { isRestoreUnproven: true }
                : {}),
              ...(row["isBackupCommandChanged"] === true
                ? { isBackupCommandChanged: true }
                : {}),
            }
          : {}),
        // Where its VAPID keys go (#12793); an older server says nothing: both.
        ...(id === ServerSetupCheckId.BrowserPush
          ? {
              installKind: Object.values(ServerInstallKind).includes(
                row["installKind"] as ServerInstallKind,
              )
                ? (row["installKind"] as ServerInstallKind)
                : ServerInstallKind.Unknown,
            }
          : {}),
        ...(id === ServerSetupCheckId.SlackAndMicrosoftTeams
          ? {
              workspaceApps: WorkspaceAppHealthUtil.parseStatuses(
                row["workspaceApps"],
              ),
            }
          : {}),
        ...(id === ServerSetupCheckId.MasterAdminTwoFactor &&
        readMasterAdminEmails(row["masterAdminsWithoutTwoFactor"]).length > 0
          ? {
              masterAdminsWithoutTwoFactor: readMasterAdminEmails(
                row["masterAdminsWithoutTwoFactor"],
              ),
            }
          : {}),
        // Required of every master admin (#13125); an older server says nothing.
        ...(id === ServerSetupCheckId.MasterAdminTwoFactor &&
        row["isRequiredOfMasterAdmins"] === true
          ? { isRequiredOfMasterAdmins: true }
          : {}),
        ...(id === ServerSetupCheckId.MasterAdminTwoFactor &&
        readMasterAdminCount(row["masterAdminsYetToSetUpCount"]) > 0
          ? {
              masterAdminsYetToSetUpCount: readMasterAdminCount(
                row["masterAdminsYetToSetUpCount"],
              ),
            }
          : {}),
      });
    }

    const openRequired: Array<ServerSetupCheckId> =
      ServerSetupChecklistUtil.getOpenRequired(checks);

    return {
      checks: checks,
      openRequired: openRequired,
      isHiddenForReader: value["isHiddenForReader"] === true,
    };
  }

  public static getCheck(
    answer: ServerSetupChecklistAnswer,
    id: ServerSetupCheckId,
  ): ServerSetupCheckResult | null {
    return (
      answer.checks.find((check: ServerSetupCheckResult): boolean => {
        return check.id === id;
      }) || null
    );
  }
}
