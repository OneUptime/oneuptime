import { SERVER_ALERT_SEE_WHY } from "./ServerAlertSeeWhy";
import {
  WORKSPACE_APP_TITLES,
  WorkspaceApp,
  WorkspaceAppFailure,
  WorkspaceAppProblem,
  WorkspaceAppState,
  WorkspaceAppStatus,
} from "../Workspace/WorkspaceAppHealth";

/*
 * TELLING MASTER ADMINS WHEN THE SERVER'S OWN SLACK OR MICROSOFT TEAMS APP
 * STOPS WORKING (#13056).
 *
 * Two of the Outage Notifications' subjects (Types/ServerSending/
 * ServerAlerts), one an app: the server's Slack app and its Microsoft
 * Teams app, as the server keeps how they fare (GlobalConfig.slackAppHealth,
 * microsoftTeamsAppHealth; Types/Workspace/WorkspaceAppHealth). Every
 * project uses the one app: when Entra refuses the Teams app's client
 * secret, every project's Teams posts fail at once, and the Teams messages
 * people get as an on-call method with them; when Slack's requests stop
 * matching the signing secret, every project's Slack buttons, commands and
 * events are refused. Only the master admins can put it right, and
 * OneUptime Health said it to whoever opened it alone.
 *
 * Failing while an app that worked with its settings fails - Entra or
 * Slack refusing it, the Bot Framework refusing its bot, its bot refusing
 * what Teams sends it - and working again once it works. Nothing to say,
 * so what was last told stands, while an app is not set up, set up in
 * part, not checked yet, or failing without ever having worked with these
 * settings: those are OneUptime Health's findings and Server Setup's lines,
 * said to whoever sets the app up, not an outage.
 *
 * The words name the app and what OneUptime Health found, never a
 * provider's answer or a setting's value: the message also goes to a
 * number and an address that are nobody's in particular.
 *
 * Kept apart from ServerAlerts, which reads it, so neither imports the
 * other's rules. Pure.
 */

// The subjects of this file, as ServerAlertSubject spells them.
export enum WorkspaceAppAlertSubject {
  SlackApp = "slackApp",
  MicrosoftTeamsApp = "microsoftTeamsApp",
}

// The app each subject is about.
const APP_OF: Readonly<Record<WorkspaceAppAlertSubject, WorkspaceApp>> = {
  [WorkspaceAppAlertSubject.SlackApp]: WorkspaceApp.Slack,
  [WorkspaceAppAlertSubject.MicrosoftTeamsApp]: WorkspaceApp.MicrosoftTeams,
};

/*
 * Where the server's Slack and Microsoft Teams apps stand, as
 * WorkspaceAppHealthStatus reads them. Null or left out when they could
 * not be read.
 */
export interface ServerAlertWorkspaceAppsSignal {
  statuses: Array<WorkspaceAppStatus>;
}

// What a message says has gone wrong, short enough for an SMS.
const PROBLEM_WORDS: Readonly<Partial<Record<WorkspaceAppProblem, string>>> = {
  [WorkspaceAppProblem.SigningSecretRefused]:
    "Slack's requests do not match its signing secret",
  [WorkspaceAppProblem.ClientCredentialsRefused]:
    "Slack refuses its client ID or secret",
  [WorkspaceAppProblem.SecretExpired]: "its client secret expired",
  [WorkspaceAppProblem.SecretInvalid]: "Microsoft Entra ID refuses its sign-in",
  [WorkspaceAppProblem.AppNotFound]: "Microsoft Entra ID refuses its sign-in",
  [WorkspaceAppProblem.TenantNotFound]:
    "Microsoft Entra ID refuses its sign-in",
  [WorkspaceAppProblem.AppDisabled]: "Microsoft Entra ID refuses its sign-in",
  [WorkspaceAppProblem.SignInRefused]: "Microsoft Entra ID refuses its sign-in",
  [WorkspaceAppProblem.BotRefused]: "the Bot Framework refuses its bot",
  [WorkspaceAppProblem.BotAppIdMismatch]:
    "Teams' messages are for another app ID",
  [WorkspaceAppProblem.BotCloudMismatch]:
    "Teams' messages come from another Azure cloud",
};

export default class WorkspaceAppAlerts {
  // The app a subject is about, or null for any other subject.
  public static getApp(subject: string): WorkspaceApp | null {
    return Object.values(WorkspaceAppAlertSubject).includes(
      subject as WorkspaceAppAlertSubject,
    )
      ? APP_OF[subject as WorkspaceAppAlertSubject]
      : null;
  }

  // Where an app stands, or null when it was not read.
  public static getStatus(
    app: WorkspaceApp,
    signal: ServerAlertWorkspaceAppsSignal | null | undefined,
  ): WorkspaceAppStatus | null {
    return (
      (signal?.statuses || []).find((status: WorkspaceAppStatus): boolean => {
        return status.app === app;
      }) || null
    );
  }

  // Failing (true), working (false), or nothing to say (null).
  public static isFailing(
    app: WorkspaceApp,
    signal: ServerAlertWorkspaceAppsSignal | null | undefined,
  ): boolean | null {
    const status: WorkspaceAppStatus | null = WorkspaceAppAlerts.getStatus(
      app,
      signal,
    );

    if (!status) {
      return null;
    }

    if (status.state === WorkspaceAppState.Working) {
      return false;
    }

    // Not set up, or not checked yet: nothing known to tell.
    if (status.state !== WorkspaceAppState.Failing) {
      return null;
    }

    // Set up in part, or never worked with these settings: a finding, not an outage.
    if (!WorkspaceAppAlerts.getOutageFailure(status) || !status.lastWorkedAt) {
      return null;
    }

    return true;
  }

  // The message's words: a title and a sentence, short enough for an SMS.
  public static getText(data: {
    app: WorkspaceApp;
    isFailing: boolean;
    server: string;
    signal: ServerAlertWorkspaceAppsSignal | null | undefined;
  }): { title: string; body: string } {
    const app: string = `The ${WORKSPACE_APP_TITLES[data.app]} app of ${data.server}`;

    if (!data.isFailing) {
      return {
        title: `${app} works again`,
        body: `${app} works again.`,
      };
    }

    const status: WorkspaceAppStatus | null = WorkspaceAppAlerts.getStatus(
      data.app,
      data.signal,
    );
    const failure: WorkspaceAppFailure | null = status
      ? WorkspaceAppAlerts.getOutageFailure(status)
      : null;
    const words: string | undefined = failure
      ? PROBLEM_WORDS[failure.problem]
      : undefined;

    return {
      title: `${app} stopped working`,
      body: words
        ? `${app} stopped working: ${words}. ${SERVER_ALERT_SEE_WHY}`
        : `${app} stopped working. ${SERVER_ALERT_SEE_WHY}`,
    };
  }

  // The first of an app's failures that is no setting left unset.
  private static getOutageFailure(
    status: WorkspaceAppStatus,
  ): WorkspaceAppFailure | null {
    return (
      status.failures.find((failure: WorkspaceAppFailure): boolean => {
        return failure.problem !== WorkspaceAppProblem.SettingMissing;
      }) || null
    );
  }
}
