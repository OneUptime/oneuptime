import Link from "../Link/Link";
import TopAlert, { TopAlertType } from "../TopAlert/TopAlert";
import { useServerSendingStatus } from "../../Utils/ServerSending";
import {
  PluralTemplate,
  translationKey,
  Translator,
} from "../../Utils/TranslateTemplate";
import useTranslator from "../../Utils/UseTranslator";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import OneUptimeDate from "../../../Types/Date";
import ServerSendingStatusUtil, {
  ServerChannelStatus,
  ServerHealthFindingCounts,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../../Types/ServerSending/ServerSendingStatus";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * THE ONE BANNER THAT SAYS THIS SERVER CANNOT SEND.
 *
 * A master admin sees it at the top of every page of the Dashboard and the
 * Admin Dashboard while something the server needs does not work:
 *
 *   - email is not set up, so invitations, password resets and incident
 *     emails are not sent - a fresh self-hosted server, until its admin sets
 *     email up;
 *   - email was set up and its sends now fail, since when and why - a
 *     failure of the settings, the way to the mail service or the sender,
 *     never one recipient's (#9217): an address that does not exist, or one
 *     an Amazon SES sandbox has not verified, is said on that email's log
 *     row and in Settings > Emails, and every other email still goes out.
 *     It goes once an email goes out through the same settings again - a
 *     real one, or a test, which takes the same way to the mail service;
 *   - the server's own SMS, calls or push fail (#12938), since when and
 *     what the provider said: every on-call page by that channel fails,
 *     the channels that wake people at night. Never one recipient's
 *     refusal (#12941), and never while the channel is not set up;
 *   - the server's global probes have all stopped reporting, so monitors
 *     that run on them are not checked;
 *   - OneUptime Health finds something to fix (#12790): an expired
 *     certificate, a failed migration, ClickHouse refusing inserts - how
 *     many, and the first of them, from the Workers' latest check. Only
 *     where the page names OneUptime Health's address, so not on OneUptime
 *     Health itself.
 *
 * Each says what is not happening and opens the place that fixes it. It is
 * one of the few things a banner is for (NoAlwaysOnInfoBannersGuard lists
 * it): an exception the reader must act on, drawn only while it lasts, and
 * gone by itself once email is set up and sends, or a probe reports. Email
 * comes first, then SMS, calls and push, then the global probes, then
 * OneUptime Health: one banner at a time.
 *
 * Nobody else sees it (GET /global-config/sending-status answers master
 * admins only): a project's owners read why an email was not sent in their
 * Notification Logs, and anybody signed out reads only that the server
 * cannot send email yet, on the pages that would have emailed them.
 */

export enum ServerSendingAlertKind {
  EmailNotSetUp = "email-not-set-up",
  EmailFailing = "email-failing",
  // The server's own SMS, calls or push, set up and failing (#12938).
  SmsFailing = "sms-failing",
  CallFailing = "call-failing",
  PushFailing = "push-failing",
  GlobalProbesSilent = "global-probes-silent",
  // OneUptime Health finds something to fix (#12790).
  HealthNeedsFixing = "health-needs-fixing",
}

export interface ServerSendingAlert {
  kind: ServerSendingAlertKind;
  // A channel failing: since when, and why, as the server words it.
  failingSince?: string | null | undefined;
  lastFailure?: string | null | undefined;
  // What it sent was not delivered (#12936), rather than not sent.
  isUndelivered?: boolean | undefined;
  // What OneUptime Health finds to fix (#12790): how many, and the first.
  fixCount?: number | undefined;
  worstTitle?: string | null | undefined;
}

export const SERVER_SENDING_ALERT_COPY: {
  emailNotSetUpTitle: string;
  emailNotSetUpDescription: string;
  setUpEmail: string;
  emailFailingTitle: string;
  emailFailingDescription: string;
  emailFailingWithReasonDescription: string;
  checkEmailSettings: string;
  seeEmailLogs: string;
  probesSilentTitle: string;
  probesSilentDescription: string;
  seeGlobalProbes: string;
  smsFailingTitle: string;
  smsFailingDescription: string;
  smsFailingWithReasonDescription: string;
  smsUndeliveredDescription: string;
  smsUndeliveredWithReasonDescription: string;
  callFailingTitle: string;
  callFailingDescription: string;
  callFailingWithReasonDescription: string;
  callUndeliveredDescription: string;
  callUndeliveredWithReasonDescription: string;
  pushFailingTitle: string;
  pushFailingDescription: string;
  pushFailingWithReasonDescription: string;
  pushUndeliveredDescription: string;
  pushUndeliveredWithReasonDescription: string;
  checkCallAndSmsSettings: string;
  checkPushSettings: string;
  healthNeedsFixingTitle: PluralTemplate;
  healthNeedsFixingFirstDescription: string;
  healthNeedsFixingFirstAndMoreDescription: PluralTemplate;
  openHealth: string;
} = {
  emailNotSetUpTitle: translationKey("Email is not set up"),
  emailNotSetUpDescription: translationKey(
    "Invitations, password resets and incident emails are not sent.",
  ),
  setUpEmail: translationKey("Set up email"),
  emailFailingTitle: translationKey("Email is failing"),
  emailFailingDescription: translationKey(
    "No email has gone out through this server's email settings since {{time}}.",
  ),
  emailFailingWithReasonDescription: translationKey(
    "No email has gone out through this server's email settings since {{time}}. The mail server said: {{reason}}",
  ),
  checkEmailSettings: translationKey("Check email settings"),
  seeEmailLogs: translationKey("See email logs"),
  probesSilentTitle: translationKey("No global probe is reporting"),
  probesSilentDescription: translationKey(
    "Monitors that run on global probes are not being checked.",
  ),
  seeGlobalProbes: translationKey("See global probes"),
  smsFailingTitle: translationKey("SMS is failing"),
  smsFailingDescription: translationKey(
    "No SMS has gone out from this server since {{time}}.",
  ),
  /*
   * With what the provider said, one sentence each, as email's (Docs/ux/README.md#errors). It is
   * Twilio, another provider or a gateway of one's own, so none is named.
   */
  smsFailingWithReasonDescription: translationKey(
    "No SMS has gone out from this server since {{time}}. The SMS provider said: {{reason}}",
  ),
  smsUndeliveredDescription: translationKey(
    "SMS this server sent have not been delivered since {{time}}.",
  ),
  smsUndeliveredWithReasonDescription: translationKey(
    "SMS this server sent have not been delivered since {{time}}. The SMS provider said: {{reason}}",
  ),
  callFailingTitle: translationKey("Phone calls are failing"),
  callFailingDescription: translationKey(
    "No phone call has gone out from this server since {{time}}.",
  ),
  callFailingWithReasonDescription: translationKey(
    "No phone call has gone out from this server since {{time}}. The call provider said: {{reason}}",
  ),
  callUndeliveredDescription: translationKey(
    "Phone calls this server made have not reached anyone since {{time}}.",
  ),
  callUndeliveredWithReasonDescription: translationKey(
    "Phone calls this server made have not reached anyone since {{time}}. The call provider said: {{reason}}",
  ),
  pushFailingTitle: translationKey("Push notifications are failing"),
  pushFailingDescription: translationKey(
    "No push notification has gone out from this server since {{time}}.",
  ),
  pushFailingWithReasonDescription: translationKey(
    "No push notification has gone out from this server since {{time}}. The push service said: {{reason}}",
  ),
  pushUndeliveredDescription: translationKey(
    "Push notifications this server sent have not been delivered since {{time}}.",
  ),
  pushUndeliveredWithReasonDescription: translationKey(
    "Push notifications this server sent have not been delivered since {{time}}. The push service said: {{reason}}",
  ),
  checkCallAndSmsSettings: translationKey("Check call and SMS settings"),
  checkPushSettings: translationKey("Check push notification settings"),
  // OneUptime Health finds something to fix (#12790): how many, then the first.
  healthNeedsFixingTitle: {
    one: "OneUptime Health: {{count}} thing needs fixing",
    other: "OneUptime Health: {{count}} things need fixing",
  },
  healthNeedsFixingFirstDescription: translationKey("{{title}}."),
  healthNeedsFixingFirstAndMoreDescription: {
    one: "{{title}} and {{count}} other.",
    other: "{{title}} and {{count}} others.",
  },
  openHealth: translationKey("Open OneUptime Health"),
};

// The server's own channels that page people, in the order the banner says them (#12938).
const PAGING_CHANNEL_ALERTS: ReadonlyArray<{
  channel: ServerSendingChannel;
  kind: ServerSendingAlertKind;
}> = [
  {
    channel: ServerSendingChannel.SMS,
    kind: ServerSendingAlertKind.SmsFailing,
  },
  {
    channel: ServerSendingChannel.Call,
    kind: ServerSendingAlertKind.CallFailing,
  },
  {
    channel: ServerSendingChannel.Push,
    kind: ServerSendingAlertKind.PushFailing,
  },
];

/*
 * What the banner says for an answer, or null when it says nothing: email
 * first (not set up, then failing), then SMS, calls and push failing
 * (#12938), then the global probes.
 */
export const getServerSendingAlert: (
  answer: ServerSendingStatusAnswer | null,
) => ServerSendingAlert | null = (
  answer: ServerSendingStatusAnswer | null,
): ServerSendingAlert | null => {
  if (!answer) {
    return null;
  }

  const email: ServerChannelStatus | null = ServerSendingStatusUtil.getChannel(
    answer,
    ServerSendingChannel.Email,
  );

  if (email && email.state === ServerSendingState.NotSetUp) {
    return { kind: ServerSendingAlertKind.EmailNotSetUp };
  }

  if (email && email.state === ServerSendingState.Failing) {
    return {
      kind: ServerSendingAlertKind.EmailFailing,
      failingSince: email.failingSince,
      lastFailure: email.lastFailure,
    };
  }

  for (const paging of PAGING_CHANNEL_ALERTS) {
    const status: ServerChannelStatus | null =
      ServerSendingStatusUtil.getChannel(answer, paging.channel);

    if (status && status.state === ServerSendingState.Failing) {
      return {
        kind: paging.kind,
        failingSince: status.failingSince,
        lastFailure: status.lastFailure,
        ...(status.isUndelivered ? { isUndelivered: true } : {}),
      };
    }
  }

  if (ServerSendingStatusUtil.areGlobalProbesSilent(answer.globalProbes)) {
    return { kind: ServerSendingAlertKind.GlobalProbesSilent };
  }

  // Last: what OneUptime Health finds to fix, while it lasts (#12790).
  const health: ServerHealthFindingCounts | null =
    ServerSendingStatusUtil.getHealthToFix(answer);

  if (health) {
    return {
      kind: ServerSendingAlertKind.HealthNeedsFixing,
      fixCount: health.fixCount,
      worstTitle: health.worstTitle,
    };
  }

  return null;
};

export interface ComponentProps {
  // Where email is set up: the Admin Dashboard's Settings > Emails.
  emailSettingsLink: Route | URL;
  // Where the global probes are listed: the Admin Dashboard's Settings > Probes.
  globalProbesLink: Route | URL;
  /*
   * Where SMS and calls, and push, are set up: the Admin Dashboard's
   * Settings > Call and SMS and Settings > Push Notifications (#12938).
   * Left out, their banners name no link.
   */
  callAndSmsSettingsLink?: Route | URL | undefined;
  pushSettingsLink?: Route | URL | undefined;
  /*
   * OneUptime Health, in the Admin Dashboard (#12790). Left out - as on
   * OneUptime Health itself - what it finds to fix draws no banner.
   */
  healthLink?: Route | URL | undefined;
  /*
   * Where the emails that failed are listed, when the page has such a
   * list: the project's Notification Logs, in the Dashboard.
   */
  emailLogsLink?: Route | URL | undefined;
  /*
   * Open the settings links in a new tab: from the Dashboard, they are
   * another app. The email logs are in this one.
   */
  openLinksInNewTab?: boolean | undefined;
  // For tests: the answer to draw, instead of reading it.
  answer?: ServerSendingStatusAnswer | null | undefined;
}

const ServerSendingTopAlert: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const loaded: ServerSendingStatusAnswer | null = useServerSendingStatus();
  const answer: ServerSendingStatusAnswer | null =
    props.answer !== undefined ? props.answer : loaded;

  const alert: ServerSendingAlert | null = getServerSendingAlert(answer);

  if (
    !alert ||
    (alert.kind === ServerSendingAlertKind.HealthNeedsFixing &&
      !props.healthLink)
  ) {
    return <></>;
  }

  const link: (
    to: Route | URL,
    text: string,
    testId: string,
    isInThisApp?: boolean,
  ) => ReactElement = (
    to: Route | URL,
    text: string,
    testId: string,
    isInThisApp?: boolean,
  ): ReactElement => {
    return (
      <Link
        to={to}
        openInNewTab={isInThisApp ? false : props.openLinksInNewTab}
        className="font-semibold underline"
        dataTestId={testId}
      >
        {translator.translateText(text)}
      </Link>
    );
  };

  let title: string = SERVER_SENDING_ALERT_COPY.emailNotSetUpTitle;
  let description: string = "";
  let action: ReactElement = <></>;

  switch (alert.kind) {
    case ServerSendingAlertKind.EmailNotSetUp:
      title = SERVER_SENDING_ALERT_COPY.emailNotSetUpTitle;
      description =
        translator.translateText(
          SERVER_SENDING_ALERT_COPY.emailNotSetUpDescription,
        ) || SERVER_SENDING_ALERT_COPY.emailNotSetUpDescription;
      action = link(
        props.emailSettingsLink,
        SERVER_SENDING_ALERT_COPY.setUpEmail,
        "server-sending-alert-action",
      );
      break;
    case ServerSendingAlertKind.EmailFailing: {
      const since: string = alert.failingSince
        ? OneUptimeDate.getDateAsLocalFormattedString(
            OneUptimeDate.fromString(alert.failingSince),
          )
        : "";

      title = SERVER_SENDING_ALERT_COPY.emailFailingTitle;
      description = alert.lastFailure
        ? translator.translateTemplate(
            SERVER_SENDING_ALERT_COPY.emailFailingWithReasonDescription,
            { time: since, reason: alert.lastFailure },
          )
        : translator.translateTemplate(
            SERVER_SENDING_ALERT_COPY.emailFailingDescription,
            { time: since },
          );
      action = (
        <>
          {link(
            props.emailSettingsLink,
            SERVER_SENDING_ALERT_COPY.checkEmailSettings,
            "server-sending-alert-action",
          )}
          {props.emailLogsLink ? (
            <span className="ms-3 inline-block">
              {link(
                props.emailLogsLink,
                SERVER_SENDING_ALERT_COPY.seeEmailLogs,
                "server-sending-alert-logs",
                true,
              )}
            </span>
          ) : (
            <></>
          )}
        </>
      );
      break;
    }
    case ServerSendingAlertKind.SmsFailing:
    case ServerSendingAlertKind.CallFailing:
    case ServerSendingAlertKind.PushFailing: {
      const since: string = alert.failingSince
        ? OneUptimeDate.getDateAsLocalFormattedString(
            OneUptimeDate.fromString(alert.failingSince),
          )
        : "";
      const isPush: boolean = alert.kind === ServerSendingAlertKind.PushFailing;
      const isSms: boolean = alert.kind === ServerSendingAlertKind.SmsFailing;

      title = isPush
        ? SERVER_SENDING_ALERT_COPY.pushFailingTitle
        : isSms
          ? SERVER_SENDING_ALERT_COPY.smsFailingTitle
          : SERVER_SENDING_ALERT_COPY.callFailingTitle;

      const what: string = isPush
        ? alert.isUndelivered
          ? SERVER_SENDING_ALERT_COPY.pushUndeliveredDescription
          : SERVER_SENDING_ALERT_COPY.pushFailingDescription
        : isSms
          ? alert.isUndelivered
            ? SERVER_SENDING_ALERT_COPY.smsUndeliveredDescription
            : SERVER_SENDING_ALERT_COPY.smsFailingDescription
          : alert.isUndelivered
            ? SERVER_SENDING_ALERT_COPY.callUndeliveredDescription
            : SERVER_SENDING_ALERT_COPY.callFailingDescription;

      // With what the provider said, after OneUptime's words (Docs/ux/README.md#errors).
      const whatWithReason: string = isPush
        ? alert.isUndelivered
          ? SERVER_SENDING_ALERT_COPY.pushUndeliveredWithReasonDescription
          : SERVER_SENDING_ALERT_COPY.pushFailingWithReasonDescription
        : isSms
          ? alert.isUndelivered
            ? SERVER_SENDING_ALERT_COPY.smsUndeliveredWithReasonDescription
            : SERVER_SENDING_ALERT_COPY.smsFailingWithReasonDescription
          : alert.isUndelivered
            ? SERVER_SENDING_ALERT_COPY.callUndeliveredWithReasonDescription
            : SERVER_SENDING_ALERT_COPY.callFailingWithReasonDescription;

      description = alert.lastFailure
        ? translator.translateTemplate(whatWithReason, {
            time: since,
            reason: alert.lastFailure,
          })
        : translator.translateTemplate(what, { time: since });

      const settingsLink: Route | URL | undefined = isPush
        ? props.pushSettingsLink
        : props.callAndSmsSettingsLink;

      action = settingsLink ? (
        link(
          settingsLink,
          isPush
            ? SERVER_SENDING_ALERT_COPY.checkPushSettings
            : SERVER_SENDING_ALERT_COPY.checkCallAndSmsSettings,
          "server-sending-alert-action",
        )
      ) : (
        <></>
      );
      break;
    }
    case ServerSendingAlertKind.GlobalProbesSilent:
      title = SERVER_SENDING_ALERT_COPY.probesSilentTitle;
      description =
        translator.translateText(
          SERVER_SENDING_ALERT_COPY.probesSilentDescription,
        ) || SERVER_SENDING_ALERT_COPY.probesSilentDescription;
      action = link(
        props.globalProbesLink,
        SERVER_SENDING_ALERT_COPY.seeGlobalProbes,
        "server-sending-alert-action",
      );
      break;
    case ServerSendingAlertKind.HealthNeedsFixing: {
      const fixCount: number = alert.fixCount || 0;
      // OneUptime Health's titles are in English, and its pages' keys.
      const first: string = alert.worstTitle
        ? translator.translateText(alert.worstTitle) || alert.worstTitle
        : "";

      title = translator.translatePlural(
        SERVER_SENDING_ALERT_COPY.healthNeedsFixingTitle,
        fixCount,
      );
      description = !first
        ? ""
        : fixCount > 1
          ? translator.translatePlural(
              SERVER_SENDING_ALERT_COPY.healthNeedsFixingFirstAndMoreDescription,
              fixCount - 1,
              { title: first },
            )
          : translator.translateTemplate(
              SERVER_SENDING_ALERT_COPY.healthNeedsFixingFirstDescription,
              { title: first },
            );
      action = props.healthLink ? (
        link(
          props.healthLink,
          SERVER_SENDING_ALERT_COPY.openHealth,
          "server-sending-alert-action",
        )
      ) : (
        <></>
      );
      break;
    }
  }

  return (
    <div data-testid="server-sending-alert" data-kind={alert.kind}>
      <TopAlert
        alertType={TopAlertType.WARNING}
        title={title}
        description={
          <span>
            {description} {action}
          </span>
        }
      />
    </div>
  );
};

export default ServerSendingTopAlert;
