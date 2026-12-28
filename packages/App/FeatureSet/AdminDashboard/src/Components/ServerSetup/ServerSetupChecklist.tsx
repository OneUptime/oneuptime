import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import ServerTestSendButton from "./ServerTestSendButton";
import Protocol from "Common/Types/API/Protocol";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import {
  ServerSendingChannel,
  ServerSendingState,
} from "Common/Types/ServerSending/ServerSendingStatus";
import { BackupScriptOffsiteOutcome } from "Common/Types/Backup/BackupScriptRun";
import { SERVER_SETUP_BACKUP_SCHEDULE_WORDS } from "Common/Types/ServerSetup/ServerSetupBackupSchedule";
import { SERVER_SETUP_KUBERNETES_BACKUP_WORDS } from "Common/Types/ServerSetup/ServerSetupKubernetesBackups";
import { getServerSetupRestoreCheckLines } from "Common/Types/ServerSetup/ServerSetupRestoreChecks";
import ServerSetupChecklistUtil, {
  getServerSetupBackupGuides,
  SERVER_SETUP_ADMIN_PATHS,
  SERVER_SETUP_BACKUP_SCRIPT_WORDS,
  SERVER_SETUP_CHECKED_WORDS,
  SERVER_SETUP_CHECKS,
  SERVER_SETUP_GUIDES,
  ServerInstallKind,
  ServerSetupBackupGuide,
  ServerSetupCheckDefinition,
  ServerSetupCheckId,
  ServerSetupCheckResult,
  ServerSetupCheckTier,
  ServerSetupChecklistAnswer,
  ServerSetupChoiceKind,
  ServerSetupStatus,
} from "Common/Types/ServerSetup/ServerSetupChecklist";
import {
  MASTER_ADMIN_TWO_FACTOR_PROFILE_PATH,
  SERVER_SETUP_MASTER_ADMINS_WITHOUT_TWO_FACTOR_WORDS,
} from "Common/Types/ServerSetup/MasterAdminTwoFactor";
import { SERVER_SETUP_CREDENTIALS_WORDS } from "Common/Types/ServerSetup/ServerSetupCredentialsWords";
import { ServerTestSendAnswer } from "Common/Types/ServerSetup/ServerTestSend";
import ServerSetUpProblem from "Common/Types/ServerSending/ServerSetUpProblem";
import WorkspaceAppHealthUtil, {
  WORKSPACE_APP_GUIDES,
  WorkspaceApp,
  WorkspaceAppSetupLine,
  WorkspaceAppState,
  WorkspaceAppStatus,
} from "Common/Types/Workspace/WorkspaceAppHealth";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import { HOST, HTTP_PROTOCOL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ServerSetupChecklistLoader from "Common/UI/Utils/ServerSetupChecklist";
import {
  TemplateValues,
  Translator,
  translateText,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useState } from "react";

/*
 * FINISH SETTING UP THIS SERVER: EVERY CHECK, WHERE IT STANDS, AND THE ONE
 * THING TO DO NEXT FOR EACH.
 *
 * The Admin Dashboard's Server setup page (/admin/setup) draws the server's
 * answer (Types/ServerSetup/ServerSetupChecklist, read from the server's
 * real state): required first - email, HTTPS, who can sign up - then what
 * most servers want - SMS and calls, a probe that reports, backups, update
 * checks - and, folded away, the optional ones.
 *
 * Each row says what it is for and where it stands in one line, then what
 * that was checked against in a smaller one ("smtp.example.com accepted an
 * email on 11 Nov", "Chosen by Ada Lovelace on 11 Nov"), and offers one
 * action: the page that sets it up, a test send, a guide - and, where the
 * server cannot decide, the admin's own choice ("Use email and push only",
 * "This server is backed up"), which can be undone.
 *
 * HTTPS is the one check the browser knows more about: the server reads
 * HTTP_PROTOCOL, and this page knows whether it came over HTTPS - a proxy in
 * front that OneUptime was not told about, or an http:// bookmark to a
 * server set to HTTPS, each said as what it is.
 */

export const SERVER_SETUP_COPY: {
  title: string;
  description: string;
  allDone: string;
  required: string;
  recommended: string;
  optional: string;
  progress: string;
  doneLabel: string;
  openLabel: string;
  failingLabel: string;
  opensInNewTab: string;
  https: {
    onlyBeforeOneUptime: string;
    openedOverHttp: string;
    action: string;
    openOverHttps: string;
  };
  actions: {
    setUpEmail: string;
    openSettings: string;
    chooseWhoCanSignUp: string;
    keepSignupsOpen: string;
    turnOnTwoFactor: string;
    requireTwoFactorOfMasterAdmins: string;
    setUpSmsAndCalls: string;
    useEmailAndPushOnly: string;
    seeGlobalProbes: string;
    setUpOutageNotifications: string;
    seeGlobalRunners: string;
    notNeeded: string;
    howToBackUp: string;
    howToBackUpWithDockerCompose: string;
    howToBackUpOnKubernetes: string;
    setUpBackups: string;
    isBackedUp: string;
    readTheGuide: string;
    howToSetUpSlack: string;
    howToSetUpMicrosoftTeams: string;
    howToFixSlack: string;
    howToFixMicrosoftTeams: string;
    addLlmProvider: string;
    setUpSingleSignOn: string;
    undo: string;
  };
} = {
  title: "Finish setting up this server",
  description:
    "What a new server needs before people rely on it, most important first.",
  allDone: "Everything this server needs is set up.",
  required: "Required",
  recommended: "Recommended",
  optional: "Optional",
  progress: "{{done}} of {{total}} done",
  doneLabel: "Done",
  openLabel: "Still to do",
  failingLabel: "Failing",
  opensInNewTab: "Opens in a new tab",
  https: {
    onlyBeforeOneUptime:
      "Almost: this page came over HTTPS, but OneUptime is still set to HTTP, so the links it sends start with http://. Set HTTP_PROTOCOL=https.",
    openedOverHttp:
      "Almost: OneUptime is set to HTTPS, but this page came over HTTP, so this visit is not encrypted.",
    action: "How to set up HTTPS",
    openOverHttps: "Open over HTTPS",
  },
  actions: {
    setUpEmail: "Set up email",
    openSettings: "Open settings",
    chooseWhoCanSignUp: "Choose who can sign up",
    keepSignupsOpen: "Keep sign-ups open",
    // Each master admin turns it on on their own profile (#12782).
    turnOnTwoFactor: "Turn it on in your profile",
    // Or the server requires it of every master admin (#13125).
    requireTwoFactorOfMasterAdmins: "Require it of every master admin",
    setUpSmsAndCalls: "Set up SMS and calls",
    useEmailAndPushOnly: "Use email and push only",
    seeGlobalProbes: "See global probes",
    // OneUptime Health > Outage Notifications (#12787, #18913).
    setUpOutageNotifications: "Set up outage notifications",
    seeGlobalRunners: "See global Runners",
    notNeeded: "Not needed",
    howToBackUp: "How to back up",
    // While the server cannot tell how it was installed: both, each named (#9378).
    howToBackUpWithDockerCompose: "How to back up with Docker Compose",
    howToBackUpOnKubernetes: "How to back up on Kubernetes",
    setUpBackups: "Set up backups",
    isBackedUp: "This server is backed up",
    readTheGuide: "Read the guide",
    // The Slack and Microsoft Teams apps' own guides, each named (#12944).
    howToSetUpSlack: "How to set up Slack",
    howToSetUpMicrosoftTeams: "How to set up Microsoft Teams",
    howToFixSlack: "How to fix Slack",
    howToFixMicrosoftTeams: "How to fix Microsoft Teams",
    addLlmProvider: "Add an LLM provider",
    setUpSingleSignOn: "Set up single sign-on",
    undo: "Undo",
  },
};

/*
 * "Set up email" opens Settings > Emails in the form of the server that
 * sends the email (#7460): that page reads this from its address
 * (Pages/Settings/Email), opens the form, and takes it off again.
 */
export const SERVER_SETUP_SET_UP_EMAIL_QUERY: { name: string; value: string } =
  {
    name: "set-up",
    value: "email",
  };

/*
 * Whether people reach the server over HTTPS: OneUptime is told so
 * (HTTP_PROTOCOL=https, which its links and cookies follow) and this page
 * came over HTTPS. A page that came over HTTPS to a server still set to HTTP
 * - a proxy in front that nobody told OneUptime about - is not done.
 */
export const isServedOverHttps: (
  httpProtocol: Protocol,
  pageProtocol: string,
) => boolean = (httpProtocol: Protocol, pageProtocol: string): boolean => {
  return httpProtocol === Protocol.HTTPS && pageProtocol === "https:";
};

/*
 * A proxy in front of OneUptime answers over HTTPS, and nobody told
 * OneUptime: the connection is encrypted, but the links OneUptime sends and
 * its sign-in cookies still say HTTP. The row says exactly that - not that
 * passwords cross the network unencrypted, which here they do not.
 */
export const isHttpsOnlyBeforeOneUptime: (
  httpProtocol: Protocol,
  pageProtocol: string,
) => boolean = (httpProtocol: Protocol, pageProtocol: string): boolean => {
  return httpProtocol !== Protocol.HTTPS && pageProtocol === "https:";
};

/*
 * The reverse: OneUptime is told it is reached over HTTPS, and this page
 * came over plain HTTP all the same - an http:// bookmark, the server's IP
 * address, a visit while the certificate was on its way. The links
 * OneUptime sends are right; this visit is not encrypted, and the row says
 * that - not "Not set up yet", which would send the admin to a guide whose
 * steps are done.
 */
export const isOpenedOverHttpWhileSetToHttps: (
  httpProtocol: Protocol,
  pageProtocol: string,
) => boolean = (httpProtocol: Protocol, pageProtocol: string): boolean => {
  return httpProtocol === Protocol.HTTPS && pageProtocol === "http:";
};

/*
 * This page over HTTPS, at the address OneUptime's own links point to
 * (HOST): a visit through the server's IP address moves to its name, whose
 * certificate it is. Without a HOST, the address the page came to.
 */
export const getHttpsAddress: (data: {
  host: string;
  location: { host: string; pathname: string; search: string };
}) => string = (data: {
  host: string;
  location: { host: string; pathname: string; search: string };
}): string => {
  const host: string = data.host.trim() || data.location.host;

  return `https://${host}${data.location.pathname}${data.location.search}`;
};

// One action a row offers.
export interface ServerSetupAction {
  kind: "route" | "guide" | "address" | "test" | "choose" | "undo";
  title: string;
  route?: Route | undefined;
  url?: string | undefined;
  channel?: ServerSendingChannel | undefined;
  choice?: ServerSetupChoiceKind | undefined;
  /*
   * The quieter of two actions, drawn as a muted link beside the main fix:
   * Open settings, and every choice the admin makes in the server's place -
   * Not needed, Keep sign-ups open, Use email and push only, This server is
   * backed up - and its Undo (#7030).
   */
  isSecondary?: boolean | undefined;
}

/*
 * How a quiet action is drawn, a link or a button alike: muted words,
 * underlined, as tall as a finger needs (Docs/ux/README.md, "A finger can
 * hit it"), on a line with the main fix (#7030). The choices used to be
 * indigo links padded as big as a button, louder than the fix beside them.
 * Never wider than its row: words too long for a phone's line wrap.
 */
export const SERVER_SETUP_QUIET_ACTION_CLASS_NAME: string =
  "inline-flex max-w-full items-center text-start text-sm font-medium text-gray-600 underline decoration-gray-300 underline-offset-2 hover:text-gray-900 [@media(pointer:coarse)]:min-h-11";

/*
 * How a guide's address is opened: a docs page this server serves itself
 * (/docs/...) at this server, and the Helm chart's docs, which only GitHub
 * has, as they are.
 */
export const getServerSetupGuideUrl: (data: {
  guide: string;
  origin: string;
}) => string = (data: { guide: string; origin: string }): string => {
  return data.guide.startsWith("https://")
    ? data.guide
    : `${data.origin}${data.guide}`;
};

// A row as drawn: its words and its actions.
export interface ServerSetupRow {
  id: ServerSetupCheckId;
  tier: ServerSetupCheckTier;
  title: string;
  isFinished: boolean;
  isFailing: boolean;
  // The status line: an English template and what fills it.
  status: { template: string; values: TemplateValues };
  /*
   * What it was checked against, each an English template and its values:
   * a setting's name among them is looked up with the sentence (#9437).
   */
  checked: Array<{ template: string; values: TemplateValues }>;
  actions: Array<ServerSetupAction>;
}

// The browser's own view of HTTPS, for the HTTPS row.
export interface ServerSetupPageFacts {
  httpProtocol: Protocol;
  pageProtocol: string;
  httpsAddress: string;
  hasScheduledBackups?: boolean | undefined;
}

const route: (page: PageMap) => Route = (page: PageMap): Route => {
  return RouteUtil.populateRouteParams(RouteMap[page] as Route);
};

type FormatTime = (iso: string | null) => string;

/*
 * Every row, in the catalogue's order, from the server's answer and what
 * this page knows: what each says, and what it offers.
 */
export const getServerSetupRows: (data: {
  answer: ServerSetupChecklistAnswer;
  page: ServerSetupPageFacts;
  formatTime: FormatTime;
}) => Array<ServerSetupRow> = (data: {
  answer: ServerSetupChecklistAnswer;
  page: ServerSetupPageFacts;
  formatTime: FormatTime;
}): Array<ServerSetupRow> => {
  const rows: Array<ServerSetupRow> = [];

  for (const definition of SERVER_SETUP_CHECKS) {
    const check: ServerSetupCheckResult | null =
      ServerSetupChecklistUtil.getCheck(data.answer, definition.id);

    if (!check) {
      continue;
    }

    rows.push(getServerSetupRow({ ...data, check, definition }));
  }

  return rows;
};

const getChoiceTitle: (id: ServerSetupCheckId) => string = (
  id: ServerSetupCheckId,
): string => {
  switch (id) {
    case ServerSetupCheckId.Signups:
      return SERVER_SETUP_COPY.actions.keepSignupsOpen;
    case ServerSetupCheckId.SmsAndCalls:
      return SERVER_SETUP_COPY.actions.useEmailAndPushOnly;
    case ServerSetupCheckId.Backups:
      return SERVER_SETUP_COPY.actions.isBackedUp;
    default:
      return SERVER_SETUP_COPY.actions.notNeeded;
  }
};

/*
 * A line the Slack and Microsoft Teams row says of an app, with its times
 * written the reader's way.
 */
const getWorkspaceAppLine: (
  line: WorkspaceAppSetupLine,
  formatTime: FormatTime,
) => { template: string; values: TemplateValues } = (
  line: WorkspaceAppSetupLine,
  formatTime: FormatTime,
): { template: string; values: TemplateValues } => {
  const values: TemplateValues = { ...line.values };

  for (const [key, iso] of Object.entries(line.times)) {
    values[key] = formatTime(iso);
  }

  return { template: line.template, values: values };
};

/*
 * Whether the row offers an app's guide to fixing it: while it fails, and
 * while the server's own check of it could not ask (Microsoft Teams).
 */
const needsWorkspaceAppGuide: (app: WorkspaceAppStatus) => boolean = (
  app: WorkspaceAppStatus,
): boolean => {
  return (
    app.state === WorkspaceAppState.Failing ||
    (app.state === WorkspaceAppState.Untested && Boolean(app.checkProblem))
  );
};

export const getServerSetupRow: (data: {
  check: ServerSetupCheckResult;
  definition: ServerSetupCheckDefinition;
  page: ServerSetupPageFacts;
  formatTime: FormatTime;
}) => ServerSetupRow = (data: {
  check: ServerSetupCheckResult;
  definition: ServerSetupCheckDefinition;
  page: ServerSetupPageFacts;
  formatTime: FormatTime;
}): ServerSetupRow => {
  const check: ServerSetupCheckResult = data.check;
  const time: string = data.formatTime(check.time);
  const actions: Array<ServerSetupAction> = [];
  const checked: ServerSetupRow["checked"] = [];

  let status: ServerSetupRow["status"] = {
    template: ServerSetupChecklistUtil.getStatusWords(check),
    values: {
      time: time,
      // Who refused the credentials when they were checked (#12949).
      ...(check.isCredentialsRefused
        ? {
            sentThrough:
              check.sentThrough || (translateText("The provider") as string),
          }
        : {}),
    },
  };
  let isFinished: boolean = check.isFinished;

  const providerSaid: (
    sentThrough: string | null,
    reason: string | null,
  ) => void = (sentThrough: string | null, reason: string | null): void => {
    if (reason) {
      checked.push({
        template: SERVER_SETUP_CHECKED_WORDS.providerSaid,
        values: {
          sentThrough: sentThrough || (translateText("The provider") as string),
          reason: reason,
        },
      });
    }
  };

  /*
   * When a channel's credentials were last checked, without sending
   * (#12949): taken, or why the check could not tell. A refusal is said by
   * the status line, and what the provider said under it. SMS and calls
   * share their Twilio account, and so one check: said once.
   */
  const credentialsChecked: (
    channel: ServerSetupCheckResult["channels"][number],
  ) => void = (channel: ServerSetupCheckResult["channels"][number]): void => {
    if (
      !channel.credentialsCheckedAt ||
      channel.isCredentialsRefused ||
      channel.state === ServerSendingState.NotSetUp
    ) {
      return;
    }

    const checkedAt: string = data.formatTime(channel.credentialsCheckedAt);
    const line: ServerSetupRow["checked"][number] = channel.credentialsUnchecked
      ? {
          template: SERVER_SETUP_CREDENTIALS_WORDS.unchecked,
          values: { time: checkedAt, reason: channel.credentialsUnchecked },
        }
      : {
          template: SERVER_SETUP_CREDENTIALS_WORDS.accepted,
          values: {
            sentThrough:
              channel.sentThrough || (translateText("The provider") as string),
            time: checkedAt,
          },
        };

    const isSaid: boolean = checked.some(
      (said: ServerSetupRow["checked"][number]): boolean => {
        return (
          said.template === line.template &&
          JSON.stringify(said.values) === JSON.stringify(line.values)
        );
      },
    );

    if (!isSaid) {
      checked.push(line);
    }
  };

  switch (check.id) {
    case ServerSetupCheckId.Email:
      if (check.status === ServerSetupStatus.Done && check.time) {
        checked.push({
          template: SERVER_SETUP_CHECKED_WORDS.emailAccepted,
          values: {
            sentThrough:
              check.sentThrough || (translateText("The mail server") as string),
            time: time,
          },
        });
      } else if (check.status === ServerSetupStatus.Failing) {
        providerSaid(check.sentThrough, check.reason);
      } else if (check.status === ServerSetupStatus.NotSetUp && check.reason) {
        /*
         * What the settings are missing, in words the reader's language has
         * (#9437); from an older server, or an environment variable's
         * problem, the English sentence as it came.
         */
        checked.push(
          check.reasonWords
            ? {
                template: check.reasonWords.template,
                values: ServerSetUpProblem.toValues(check.reasonWords),
              }
            : { template: check.reason, values: {} },
        );
      }

      for (const channel of check.channels) {
        credentialsChecked(channel);
      }

      if (check.status === ServerSetupStatus.NotSetUp) {
        // Lands in the mail server's form, not on the page around it (#7460).
        actions.push({
          kind: "route",
          title: SERVER_SETUP_COPY.actions.setUpEmail,
          route: route(PageMap.SETTINGS_SMTP).addQueryParams({
            [SERVER_SETUP_SET_UP_EMAIL_QUERY.name]:
              SERVER_SETUP_SET_UP_EMAIL_QUERY.value,
          }),
        });
      } else if (!check.isFinished) {
        actions.push({
          kind: "test",
          title: "",
          channel: ServerSendingChannel.Email,
        });
        actions.push({
          kind: "route",
          title: SERVER_SETUP_COPY.actions.openSettings,
          route: route(PageMap.SETTINGS_SMTP),
          isSecondary: true,
        });
      }
      break;

    case ServerSetupCheckId.Https: {
      const isOnlyBeforeOneUptime: boolean = isHttpsOnlyBeforeOneUptime(
        data.page.httpProtocol,
        data.page.pageProtocol,
      );
      const isThisVisitLeft: boolean =
        check.status === ServerSetupStatus.Done &&
        isOpenedOverHttpWhileSetToHttps(
          data.page.httpProtocol,
          data.page.pageProtocol,
        );

      if (isThisVisitLeft) {
        isFinished = false;
        status = {
          template: SERVER_SETUP_COPY.https.openedOverHttp,
          values: {},
        };
        actions.push({
          kind: "address",
          title: SERVER_SETUP_COPY.https.openOverHttps,
          url: data.page.httpsAddress,
        });
      } else if (!check.isFinished) {
        if (isOnlyBeforeOneUptime) {
          status = {
            template: SERVER_SETUP_COPY.https.onlyBeforeOneUptime,
            values: {},
          };
        }

        actions.push({
          kind: "guide",
          title: SERVER_SETUP_COPY.https.action,
          url: SERVER_SETUP_GUIDES.https,
        });
      }
      break;
    }

    case ServerSetupCheckId.Signups:
      if (check.status === ServerSetupStatus.NotSetUp) {
        actions.push({
          kind: "route",
          title: SERVER_SETUP_COPY.actions.chooseWhoCanSignUp,
          route: route(PageMap.SETTINGS_AUTHENTICATION),
        });
      }
      break;

    // Who has it off, by email, and where each turns it on (#12782).
    case ServerSetupCheckId.MasterAdminTwoFactor:
      if (
        check.status === ServerSetupStatus.NotSetUp &&
        check.masterAdminsWithoutTwoFactor &&
        check.masterAdminsWithoutTwoFactor.length > 0
      ) {
        checked.push({
          template: SERVER_SETUP_MASTER_ADMINS_WITHOUT_TWO_FACTOR_WORDS,
          values: { emails: check.masterAdminsWithoutTwoFactor.join(", ") },
        });
      }

      if (check.status === ServerSetupStatus.NotSetUp) {
        actions.push({
          kind: "guide",
          title: SERVER_SETUP_COPY.actions.turnOnTwoFactor,
          url: MASTER_ADMIN_TWO_FACTOR_PROFILE_PATH,
        });
        // Settings > Authentication, where the server requires it (#13125).
        actions.push({
          kind: "route",
          title: SERVER_SETUP_COPY.actions.requireTwoFactorOfMasterAdmins,
          route: route(PageMap.SETTINGS_AUTHENTICATION),
        });
      }
      break;

    case ServerSetupCheckId.SmsAndCalls:
      for (const channel of check.channels) {
        if (
          channel.state === ServerSendingState.Working &&
          channel.lastWorkedAt
        ) {
          checked.push({
            template:
              channel.channel === ServerSendingChannel.Call
                ? SERVER_SETUP_CHECKED_WORDS.callAccepted
                : SERVER_SETUP_CHECKED_WORDS.smsAccepted,
            values: {
              sentThrough: channel.sentThrough || "Twilio",
              time: data.formatTime(channel.lastWorkedAt),
            },
          });
        }
      }

      if (check.status === ServerSetupStatus.Failing) {
        providerSaid(check.sentThrough, check.reason);
      }

      for (const channel of check.channels) {
        credentialsChecked(channel);
      }

      /*
       * What else the server says of them, as it wrote it, by the
       * variable's name: a voice GLOBAL_TWILIO_CALL_VOICE names that
       * OneUptime does not offer (#11064), which leaves calls in the
       * account's default voice, and a GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_
       * CALL_VOICE that is neither true nor false (#11462), which leaves
       * every project on the server's voice.
       */
      for (const note of check.notes || []) {
        checked.push({ template: note, values: {} });
      }

      if (check.status === ServerSetupStatus.NotSetUp) {
        actions.push({
          kind: "route",
          title: SERVER_SETUP_COPY.actions.setUpSmsAndCalls,
          route: route(PageMap.SETTINGS_CALL_AND_SMS),
        });
      } else if (!check.isFinished) {
        for (const channel of check.tests) {
          actions.push({ kind: "test", title: "", channel: channel });
        }

        actions.push({
          kind: "route",
          title: SERVER_SETUP_COPY.actions.openSettings,
          route: route(PageMap.SETTINGS_CALL_AND_SMS),
          isSecondary: true,
        });
      }
      break;

    case ServerSetupCheckId.Probes:
      if (!check.isFinished) {
        actions.push({
          kind: "route",
          title: SERVER_SETUP_COPY.actions.seeGlobalProbes,
          route: route(PageMap.SETTINGS_PROBES),
        });
      }
      break;

    // Listed only while there is a global Runner (#12963).
    case ServerSetupCheckId.GlobalRunners:
      if (!check.isFinished) {
        actions.push({
          kind: "route",
          title: SERVER_SETUP_COPY.actions.seeGlobalRunners,
          route: route(PageMap.SETTINGS_GLOBAL_RUNNERS),
        });
      }
      break;

    case ServerSetupCheckId.Backups:
      // Backups made on time that no restore check proved say when, as done ones do (#12907).
      if (
        (check.status === ServerSetupStatus.Done || check.isRestoreUnproven) &&
        check.time
      ) {
        checked.push({
          template: SERVER_SETUP_CHECKED_WORDS.lastBackup,
          values: { time: time },
        });

        // When the schedule makes the next one (#12900).
        if (check.nextBackupAt) {
          checked.push({
            template: SERVER_SETUP_BACKUP_SCHEDULE_WORDS.nextBackup,
            values: { time: data.formatTime(check.nextBackupAt) },
          });
        }

        // Kept on this server only: where to copy it (#12899).
        if (check.backupOffsite === BackupScriptOffsiteOutcome.Skipped) {
          checked.push({
            template: SERVER_SETUP_BACKUP_SCRIPT_WORDS.hereOnly,
            values: {},
          });
        }

        // Copied, but its native ClickHouse backup stays where ClickHouse wrote it (#13028).
        if (
          check.backupOffsite === BackupScriptOffsiteOutcome.ClickhouseNotCopied
        ) {
          checked.push({
            template: SERVER_SETUP_BACKUP_SCRIPT_WORDS.clickhouseNotCopied,
            values: {},
          });
        }
      } else if (check.status === ServerSetupStatus.Failing && check.reason) {
        checked.push({ template: check.reason, values: {} });
      }

      // The command its backups need to report since 18.8.0 (#18753).
      if (check.isBackupCommandChanged) {
        checked.push({
          template: SERVER_SETUP_KUBERNETES_BACKUP_WORDS.commandChanged,
          values: {},
        });
      }

      // When a restore drill or `npm run backup -- --verify` last restored a backup, and how long it took (#12907).
      if (check.restoreChecks) {
        checked.push(
          ...getServerSetupRestoreCheckLines({
            checks: check.restoreChecks,
            formatTime: data.formatTime,
          }),
        );
      }

      if (
        check.status === ServerSetupStatus.NotSetUp ||
        check.status === ServerSetupStatus.Failing ||
        check.status === ServerSetupStatus.Stale
      ) {
        /*
         * Scheduled backups are the Enterprise Edition's page, linked only
         * when it is loaded: its address is Common's, never this page's own.
         */
        if (check.hasScheduledBackups) {
          actions.push({
            kind: "route",
            title: SERVER_SETUP_COPY.actions.setUpBackups,
            route: new Route(
              data.definition.adminPath || SERVER_SETUP_ADMIN_PATHS.backups,
            ),
          });
        } else {
          /*
           * Steps this install can run (#9378): `npm run backup` on Docker
           * Compose, the Helm chart's on Kubernetes - and both, each named,
           * while the server cannot tell which it is.
           */
          const guides: Array<ServerSetupBackupGuide> =
            getServerSetupBackupGuides(check.installKind);

          for (const guide of guides) {
            actions.push({
              kind: "guide",
              title:
                guides.length === 1
                  ? SERVER_SETUP_COPY.actions.howToBackUp
                  : guide.installKind === ServerInstallKind.Kubernetes
                    ? SERVER_SETUP_COPY.actions.howToBackUpOnKubernetes
                    : SERVER_SETUP_COPY.actions.howToBackUpWithDockerCompose,
              url: guide.path,
            });
          }
        }
      }
      break;

    // Who is told when email stops (#12787): set, and tested, on a page of its own.
    case ServerSetupCheckId.OutageNotifications:
      if (!check.isFinished) {
        actions.push({
          kind: "route",
          title: SERVER_SETUP_COPY.actions.setUpOutageNotifications,
          route: route(PageMap.HEALTH_OUTAGE_NOTIFICATIONS),
        });
      }
      break;

    case ServerSetupCheckId.UpdateChecks:
      if (check.status === ServerSetupStatus.Done && check.time) {
        checked.push({
          template: SERVER_SETUP_CHECKED_WORDS.lastUpdateCheck,
          values: { time: time },
        });
      }

      if (!check.isFinished) {
        actions.push({
          kind: "guide",
          title: SERVER_SETUP_COPY.actions.readTheGuide,
          url: SERVER_SETUP_GUIDES.updateChecks,
        });
      }
      break;

    case ServerSetupCheckId.BrowserPush:
      // The server's own pushes fail (#6881): what the push service or relay said.
      if (check.status === ServerSetupStatus.Failing) {
        providerSaid(check.sentThrough, check.reason);
      }

      if (!check.isFinished) {
        actions.push({
          kind: "guide",
          title: SERVER_SETUP_COPY.actions.readTheGuide,
          url: SERVER_SETUP_GUIDES.browserPush,
        });
      }

      /*
       * A test push to this admin's own phones and browsers (#7028), done
       * or not: browsers set up says nothing of phones, and a push that
       * goes out shows the server's pushes work again (#6881).
       */
      for (const channel of check.tests) {
        actions.push({ kind: "test", title: "", channel: channel });
      }
      break;

    case ServerSetupCheckId.SlackAndMicrosoftTeams: {
      /*
       * Each app the server runs with (#12944), under the row: why it
       * fails, in OneUptime Health's words, when it last worked, or why it
       * is not checked yet - and the guide to each that needs one.
       */
      const apps: Array<WorkspaceAppStatus> = check.workspaceApps || [];

      for (const app of apps) {
        for (const line of WorkspaceAppHealthUtil.getSetupLines(app)) {
          checked.push(getWorkspaceAppLine(line, data.formatTime));
        }
      }

      if (check.status === ServerSetupStatus.NotSetUp) {
        actions.push({
          kind: "guide",
          title: SERVER_SETUP_COPY.actions.howToSetUpSlack,
          url: WORKSPACE_APP_GUIDES[WorkspaceApp.Slack].setUp,
        });
        actions.push({
          kind: "guide",
          title: SERVER_SETUP_COPY.actions.howToSetUpMicrosoftTeams,
          url: WORKSPACE_APP_GUIDES[WorkspaceApp.MicrosoftTeams].setUp,
        });
      } else {
        for (const app of apps) {
          if (!needsWorkspaceAppGuide(app)) {
            continue;
          }

          actions.push({
            kind: "guide",
            title:
              app.app === WorkspaceApp.Slack
                ? SERVER_SETUP_COPY.actions.howToFixSlack
                : SERVER_SETUP_COPY.actions.howToFixMicrosoftTeams,
            url: WorkspaceAppHealthUtil.getSetupGuide(app),
          });
        }
      }
      break;
    }

    case ServerSetupCheckId.AiProvider:
      if (!check.isFinished) {
        actions.push({
          kind: "route",
          title: SERVER_SETUP_COPY.actions.addLlmProvider,
          route: route(PageMap.SETTINGS_LLM_PROVIDERS),
        });
      }
      break;

    case ServerSetupCheckId.SingleSignOn:
      if (!check.isFinished) {
        actions.push({
          kind: "route",
          title: SERVER_SETUP_COPY.actions.setUpSingleSignOn,
          route: route(PageMap.SETTINGS_SSO),
        });
      }
      break;
  }

  // Who chose, and when; and the choice itself, or its undo.
  if (check.choice) {
    checked.push(
      check.choice.byName
        ? {
            template: SERVER_SETUP_CHECKED_WORDS.chosenBy,
            values: {
              name: check.choice.byName,
              time: data.formatTime(check.choice.at),
            },
          }
        : {
            template: SERVER_SETUP_CHECKED_WORDS.chosenOn,
            values: { time: data.formatTime(check.choice.at) },
          },
    );
    actions.push({
      kind: "undo",
      title: SERVER_SETUP_COPY.actions.undo,
      isSecondary: true,
    });
  } else if (check.canChoose && !check.isFinished) {
    actions.push({
      kind: "choose",
      title: getChoiceTitle(check.id),
      choice: check.canChoose,
      isSecondary: true,
    });
  }

  return {
    id: check.id,
    tier: check.tier,
    title: data.definition.title,
    isFinished: isFinished,
    isFailing: check.status === ServerSetupStatus.Failing,
    status: status,
    checked: checked,
    actions: actions,
  };
};

// A date as this page writes it, in the reader's language.
export const formatServerSetupTime: FormatTime = (
  iso: string | null,
): string => {
  if (!iso) {
    return "";
  }

  return OneUptimeDate.getDateAsLocalFormattedString(
    OneUptimeDate.fromString(iso),
  );
};

/*
 * Where a check stands, at a glance: a green tick, a red cross, an amber
 * "!" - or a grey dash for an optional one still open - with its word for
 * a screen reader. The checklist's rows and the settings pages' test cards
 * (ServerTestCard) draw the same one, so a check looks the same wherever it
 * is said.
 */
export const ServerSetupStatusIcon: FunctionComponent<{
  row: Pick<ServerSetupRow, "tier" | "isFinished" | "isFailing">;
  dataTestId?: string | undefined;
}> = (props: {
  row: Pick<ServerSetupRow, "tier" | "isFinished" | "isFailing">;
  dataTestId?: string | undefined;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const row: Pick<ServerSetupRow, "tier" | "isFinished" | "isFailing"> =
    props.row;
  const isOptionalOpen: boolean =
    row.tier === ServerSetupCheckTier.Optional && !row.isFinished;

  return (
    <span
      data-testid={props.dataTestId}
      className={`mt-0.5 flex h-6 w-6 flex-none items-center justify-center rounded-full ${
        row.isFinished
          ? "bg-green-50 text-green-600"
          : row.isFailing
            ? "bg-red-50 text-red-600"
            : isOptionalOpen
              ? "bg-gray-50 text-gray-400"
              : "bg-amber-50 text-amber-600"
      }`}
    >
      <Icon
        icon={
          row.isFinished
            ? IconProp.CheckCircle
            : row.isFailing
              ? IconProp.XCircle
              : isOptionalOpen
                ? IconProp.MinusCircle
                : IconProp.ExclaimationCircle
        }
        className="h-4 w-4"
      />
      <span className="sr-only">
        {translator.translateText(
          row.isFinished
            ? SERVER_SETUP_COPY.doneLabel
            : row.isFailing
              ? SERVER_SETUP_COPY.failingLabel
              : SERVER_SETUP_COPY.openLabel,
        )}
      </span>
    </span>
  );
};

export interface ComponentProps {
  answer: ServerSetupChecklistAnswer;
  // A new answer from the server: after a choice, an undo or a test send.
  onAnswer: (answer: ServerSetupChecklistAnswer | null) => void;
  // For tests: the protocol this page came over (window.location.protocol).
  pageProtocol?: string | undefined;
}

const ServerSetupChecklist: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isShowingOptional, setIsShowingOptional] = useState<boolean>(false);
  const [busyCheck, setBusyCheck] = useState<ServerSetupCheckId | null>(null);
  const [error, setError] = useState<string>("");

  const rows: Array<ServerSetupRow> = getServerSetupRows({
    answer: props.answer,
    page: {
      httpProtocol: HTTP_PROTOCOL,
      pageProtocol: props.pageProtocol || window.location.protocol,
      httpsAddress: getHttpsAddress({ host: HOST, location: window.location }),
    },
    formatTime: formatServerSetupTime,
  });

  const words: (sentence: {
    template: string;
    values: TemplateValues;
  }) => string = (sentence: {
    template: string;
    values: TemplateValues;
  }): string => {
    return translator.translateTemplate(sentence.template, sentence.values);
  };

  const choose: (
    id: ServerSetupCheckId,
    kind: ServerSetupChoiceKind | null,
  ) => Promise<void> = async (
    id: ServerSetupCheckId,
    kind: ServerSetupChoiceKind | null,
  ): Promise<void> => {
    setBusyCheck(id);
    setError("");

    try {
      props.onAnswer(await ServerSetupChecklistLoader.choose(id, kind));
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setBusyCheck(null);
    }
  };

  const onTested: (answer: ServerTestSendAnswer) => void = (): void => {
    // How the test went changes the row: read the checklist again.
    ServerSetupChecklistLoader.clear();
    ServerSetupChecklistLoader.load()
      .then((answer: ServerSetupChecklistAnswer | null): void => {
        if (answer) {
          props.onAnswer(answer);
        }
      })
      .catch((): void => {
        // load() never rejects.
      });
  };

  const drawAction: (
    row: ServerSetupRow,
    action: ServerSetupAction,
    index: number,
  ) => ReactElement = (
    row: ServerSetupRow,
    action: ServerSetupAction,
    index: number,
  ): ReactElement => {
    const key: string = `${row.id}-${action.kind}-${index}`;
    const isOneOfItsKind: boolean =
      row.actions.filter((other: ServerSetupAction): boolean => {
        return other.kind === action.kind;
      }).length === 1;
    // A second guide of a row (both ways to back up) is told apart by its place.
    const testId: string = isOneOfItsKind
      ? `server-setup-${row.id}-${action.kind}`
      : `server-setup-${row.id}-${action.kind}-${index}`;
    /*
     * Never wider than its row: on a phone, "How to back up with Docker
     * Compose" ran 9px past the card's edge. Its words wrap instead.
     */
    const buttonClassName: string =
      "inline-flex max-w-full items-center rounded-md bg-white px-3 py-1.5 text-start text-sm font-medium text-gray-700 shadow-sm ring-1 ring-inset ring-gray-300 hover:bg-gray-50";

    switch (action.kind) {
      case "test":
        return (
          <ServerTestSendButton
            key={key}
            channel={action.channel!}
            onAnswer={onTested}
            dataTestId={`server-setup-${row.id}-test-${action.channel}`}
          />
        );
      case "choose":
      case "undo":
        // The admin's own choice, and its Undo: quiet beside the fix (#7030).
        return (
          <Button
            key={key}
            title={action.title}
            buttonStyle={ButtonStyleType.SECONDARY_LINK}
            buttonSize={ButtonSize.ExtraSmall}
            className={SERVER_SETUP_QUIET_ACTION_CLASS_NAME}
            isLoading={busyCheck === row.id}
            disabled={busyCheck !== null}
            onClick={() => {
              void choose(
                row.id,
                action.kind === "undo" ? null : action.choice || null,
              );
            }}
            dataTestId={testId}
          />
        );
      default: {
        const isGuide: boolean = action.kind === "guide";

        return (
          <Link
            key={key}
            to={
              action.route ||
              (action.kind === "address"
                ? URL.fromString(action.url!)
                : URL.fromString(
                    getServerSetupGuideUrl({
                      guide: action.url!,
                      origin: window.location.origin,
                    }),
                  ))
            }
            openInNewTab={isGuide}
            dataTestId={testId}
            className={
              action.isSecondary
                ? SERVER_SETUP_QUIET_ACTION_CLASS_NAME
                : buttonClassName
            }
          >
            {translator.translateText(action.title)}
            {/* A guide opens in a tab of its own, and says so. */}
            {isGuide ? (
              <>
                <Icon
                  icon={IconProp.ExternalLink}
                  className="ms-1.5 h-3.5 w-3.5 flex-none text-gray-400"
                  data-testid={`${testId}-new-tab`}
                />
                <span className="sr-only">
                  {` (${translator.translateText(
                    SERVER_SETUP_COPY.opensInNewTab,
                  )})`}
                </span>
              </>
            ) : (
              <></>
            )}
          </Link>
        );
      }
    }
  };

  const drawRow: (row: ServerSetupRow) => ReactElement = (
    row: ServerSetupRow,
  ): ReactElement => {
    return (
      <li
        key={row.id}
        data-testid={`server-setup-${row.id}`}
        data-done={row.isFinished ? "true" : "false"}
        className="flex flex-col gap-3 py-4 sm:flex-row sm:items-start"
      >
        <div className="flex min-w-0 flex-1 items-start gap-3">
          <ServerSetupStatusIcon row={row} />
          <div className="min-w-0">
            <p className="text-sm font-medium text-gray-900">
              {translator.translateText(row.title)}
            </p>
            <p
              className="mt-0.5 text-sm text-gray-500 text-pretty"
              data-testid={`server-setup-${row.id}-status`}
            >
              {words(row.status)}
            </p>
            {row.checked.map(
              (
                sentence: { template: string; values: TemplateValues },
                index: number,
              ): ReactElement => {
                return (
                  <p
                    key={index}
                    className="mt-1 break-words text-xs text-gray-500"
                    data-testid={`server-setup-${row.id}-checked`}
                  >
                    {words(sentence)}
                  </p>
                );
              },
            )}
          </div>
        </div>
        {row.actions.length > 0 ? (
          <div className="ms-9 flex flex-wrap items-center gap-x-3 gap-y-2 sm:ms-0 sm:justify-end">
            {row.actions.map(
              (action: ServerSetupAction, index: number): ReactElement => {
                return drawAction(row, action, index);
              },
            )}
          </div>
        ) : (
          <></>
        )}
      </li>
    );
  };

  const drawSection: (
    tier: ServerSetupCheckTier,
    title: string,
  ) => ReactElement = (
    tier: ServerSetupCheckTier,
    title: string,
  ): ReactElement => {
    const sectionRows: Array<ServerSetupRow> = rows.filter(
      (row: ServerSetupRow): boolean => {
        return row.tier === tier;
      },
    );

    if (sectionRows.length === 0) {
      return <></>;
    }

    const done: number = sectionRows.filter((row: ServerSetupRow): boolean => {
      return row.isFinished;
    }).length;
    const isFolded: boolean =
      tier === ServerSetupCheckTier.Optional && !isShowingOptional;

    const heading: ReactElement = (
      <>
        <span className="text-xs font-semibold uppercase tracking-wide text-gray-500">
          {translator.translateText(title)}
        </span>
        <span
          className="text-xs text-gray-500"
          data-testid={`server-setup-${tier}-progress`}
        >
          {/*
           * In the digits the reader's language writes, as its dates are:
           * Persian's own, where "0 of 3" read in Latin digits.
           */}
          {translator.translateTemplate(SERVER_SETUP_COPY.progress, {
            done: translator.formatNumber(done),
            total: translator.formatNumber(sectionRows.length),
          })}
        </span>
      </>
    );

    return (
      <section
        key={tier}
        data-testid={`server-setup-${tier}`}
        className="border-t border-gray-100 pt-4 first:border-t-0 first:pt-0"
      >
        {tier === ServerSetupCheckTier.Optional ? (
          <button
            type="button"
            className="flex w-full items-center justify-between gap-3 text-start"
            aria-expanded={!isFolded}
            onClick={() => {
              setIsShowingOptional(!isShowingOptional);
            }}
            data-testid="server-setup-optional-toggle"
          >
            <span className="flex items-center gap-2">
              <Icon
                icon={isFolded ? IconProp.ChevronRight : IconProp.ChevronDown}
                className="h-3.5 w-3.5 text-gray-400"
              />
              {heading}
            </span>
          </button>
        ) : (
          <div className="flex items-center justify-between gap-3">
            {heading}
          </div>
        )}
        {isFolded ? (
          <></>
        ) : (
          <ul className="divide-y divide-gray-100">
            {sectionRows.map(drawRow)}
          </ul>
        )}
      </section>
    );
  };

  const isAllDone: boolean = rows
    .filter((row: ServerSetupRow): boolean => {
      return row.tier !== ServerSetupCheckTier.Optional;
    })
    .every((row: ServerSetupRow): boolean => {
      return row.isFinished;
    });

  return (
    <div data-testid="server-setup-checklist">
      <Card
        title={SERVER_SETUP_COPY.title}
        description={SERVER_SETUP_COPY.description}
      >
        <div className="space-y-4">
          {isAllDone ? (
            <Alert
              type={AlertType.SUCCESS}
              title={
                translator.translateText(SERVER_SETUP_COPY.allDone) ||
                SERVER_SETUP_COPY.allDone
              }
              dataTestId="server-setup-all-done"
            />
          ) : (
            <></>
          )}
          {error ? (
            <Alert
              type={AlertType.DANGER}
              title={error}
              dataTestId="server-setup-error"
            />
          ) : (
            <></>
          )}
          {drawSection(
            ServerSetupCheckTier.Required,
            SERVER_SETUP_COPY.required,
          )}
          {drawSection(
            ServerSetupCheckTier.Recommended,
            SERVER_SETUP_COPY.recommended,
          )}
          {drawSection(
            ServerSetupCheckTier.Optional,
            SERVER_SETUP_COPY.optional,
          )}
        </div>
      </Card>
    </div>
  );
};

export default ServerSetupChecklist;
