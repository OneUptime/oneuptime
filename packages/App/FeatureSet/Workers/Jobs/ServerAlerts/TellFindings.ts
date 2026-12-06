import CapacityEmailCoverage from "Common/Server/Utils/ServerAlerts/CapacityEmailCoverage";
import FindingAlertsReader from "Common/Server/Utils/ServerAlerts/FindingAlertsReader";
import logger, { OPERATOR_NOTICE } from "Common/Server/Utils/Logger";
import { InstallationHealthHistoryPeriod } from "Common/Types/InstallationHealth/InstallationHealthHistory";
import FindingAlertsUtil, {
  FindingAlertChange,
  FindingAlertItem,
  FindingAlertMessage,
  FindingAlertPlan,
  FindingAlertState,
} from "Common/Types/ServerSending/FindingAlerts";
import {
  ServerAlertChannel,
  ServerAlertMessage,
  ServerAlertSettings,
} from "Common/Types/ServerSending/ServerAlerts";
import { ServerSendingStatusAnswer } from "Common/Types/ServerSending/ServerSendingStatus";
import { linkServerAlertSeeWhy } from "Common/Types/ServerSending/ServerAlertSeeWhy";

/*
 * TELLING MASTER ADMINS WHAT ONEUPTIME HEALTH FINDS TO FIX (#12788).
 *
 * The part of the job (TellMasterAdmins) that reads the findings' record
 * (FindingAlertsReader) and tells what FindingAlerts says to, through the
 * job's own channels and by its rules: each master admin's own email only
 * when nothing else took a message, and not at all while an email of the
 * Workers' own already said every finding in it (CapacityEmailCoverage).
 * A record that cannot be read tells nothing this time, and what was told
 * is kept as it was. Never throws.
 */

export interface FindingsTold {
  // What was told of each finding, to keep (serverAlertState's findings).
  state: FindingAlertState;
  hasStateChanged: boolean;
}

export type SendFindingMessage = (data: {
  channel: ServerAlertChannel;
  message: ServerAlertMessage;
  text: { title: string; body: string };
  // The findings it tells, each an event of the alert destinations' (#12789).
  findings: FindingAlertMessage;
}) => Promise<boolean>;

export const tellFindings: (data: {
  // What serverAlertState keeps under FINDING_ALERTS_STATE_KEY.
  storedState: unknown;
  answer: ServerSendingStatusAnswer;
  settings: ServerAlertSettings;
  serverName: string;
  // OneUptime Health's address, for the words to give (#12790).
  healthUrl?: string | undefined;
  now: Date;
  // Through one channel, as the job sends every message.
  send: SendFindingMessage;
}) => Promise<FindingsTold> = async (data: {
  storedState: unknown;
  answer: ServerSendingStatusAnswer;
  settings: ServerAlertSettings;
  serverName: string;
  healthUrl?: string | undefined;
  now: Date;
  send: SendFindingMessage;
}): Promise<FindingsTold> => {
  const stored: FindingAlertState = FindingAlertsUtil.readState(
    data.storedState,
  );
  let plan: FindingAlertPlan;

  try {
    const periods: Array<InstallationHealthHistoryPeriod> =
      await FindingAlertsReader.readPeriods(data.now);

    plan = FindingAlertsUtil.plan({
      periods: periods,
      state: stored,
      answer: data.answer,
      settings: data.settings,
      now: data.now,
    });
  } catch (err) {
    logger.warn(
      "Could not read what OneUptime Health finds; master admins are told nothing of it this time.",
    );
    logger.warn(err);
    return { state: stored, hasStateChanged: false };
  }

  let state: FindingAlertState = plan.state;
  let hasStateChanged: boolean = plan.hasStateChanged;

  for (const findingMessage of plan.messages) {
    const message: ServerAlertMessage =
      FindingAlertsUtil.toServerAlertMessage(findingMessage);
    const text: { title: string; body: string } = linkServerAlertSeeWhy(
      FindingAlertsUtil.getText({
        message: findingMessage,
        serverName: data.serverName,
        now: data.now,
      }),
      data.healthUrl,
    );
    const sentThrough: Array<ServerAlertChannel> = [];

    for (const channel of message.channels) {
      if (channel === ServerAlertChannel.MasterAdmins) {
        // Each master admin's own email only when nothing else took it (#12787).
        if (sentThrough.length > 0) {
          continue;
        }

        /*
         * An email of the Workers' own said it to them already: told. Not
         * a reminder, which no such email says (#12788).
         */
        if (
          findingMessage.change !== FindingAlertChange.StillOpen &&
          (await CapacityEmailCoverage.areFindingsToldByEmail({
            kinds: findingMessage.items.map(
              (item: FindingAlertItem): string => {
                return item.kind;
              },
            ),
            condition: message.condition,
            now: data.now,
          }))
        ) {
          sentThrough.push(channel);
          continue;
        }
      }

      try {
        if (
          await data.send({ channel, message, text, findings: findingMessage })
        ) {
          sentThrough.push(channel);
        }
      } catch (err) {
        logger.warn(
          `Could not tell master admins by ${channel} of what OneUptime Health finds (${findingMessage.change}).`,
        );
        logger.warn(err);
      }
    }

    // As the job says of every message no channel took (#12762).
    if (sentThrough.length === 0) {
      logger.warn(
        `Master admins could not be told of what OneUptime Health finds (${findingMessage.change}): no channel took the message. It is tried again within the hour.`,
        OPERATOR_NOTICE,
      );
    }

    state = FindingAlertsUtil.afterSending({
      state: state,
      message: findingMessage,
      sentThrough: sentThrough,
      now: data.now,
    });
    hasStateChanged = true;
  }

  return { state, hasStateChanged };
};
