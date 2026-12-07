import RunCron from "../../Utils/Cron";
import {
  INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
  INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
  runWithInstanceHealthLease,
} from "./InstanceHealthLock";
import { getErrorMessage } from "./InstanceHealthNotification";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import { Host, IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import { readInstallationHealthHistory } from "Common/Server/Utils/InstanceHealth/InstallationHealthHistory";
import { getInstanceCapacityAnswer } from "Common/Server/Utils/InstanceHealth/InstanceCapacityReader";
import logger from "Common/Server/Utils/Logger";
import MasterAdminRecipients, {
  MasterAdminRecipient,
} from "Common/Server/Utils/ServerAlerts/MasterAdminRecipients";
import ServerAlertLinks from "Common/Server/Utils/ServerAlerts/ServerAlertLinks";
import ServerAlertSending from "Common/Server/Utils/ServerAlerts/ServerAlertSending";
import OneUptimeDate from "Common/Types/Date";
import Email from "Common/Types/Email";
import { InstallationHealthHistoryAnswer } from "Common/Types/InstallationHealth/InstallationHealthHistory";
import WeeklyHealthDigestUtil, {
  isWeeklyHealthDigestOn,
  WEEKLY_HEALTH_DIGEST_DAYS,
  WeeklyHealthDigest,
  WeeklyHealthDigestEvent,
  WeeklyHealthDigestForecast,
} from "Common/Types/InstallationHealth/WeeklyHealthDigest";
import { InstanceCapacityAnswer } from "Common/Types/InstanceCapacity/InstanceCapacity";
import ObjectID from "Common/Types/ObjectID";
import { EVERY_MONDAY_MORNING } from "Common/Utils/CronTime";

/*
 * THE WEEK OF ONEUPTIME HEALTH, ON MONDAY MORNINGS (#12801,
 * Types/InstallationHealth/WeeklyHealthDigest).
 *
 * On Mondays in the hour from 08:00 server time (RunCron gives the job a
 * minute of that hour of its own), under the instance-health lease, the
 * Workers read the week from OneUptime Health's record (#12786) - each
 * day's score, what was open and what opened and cleared - and what runs
 * out at its rate (#12799), and email it to every master admin and the
 * Admin Notification Email: one email each, through the email outage
 * notifications go through (ServerAlertSending). It decides nothing an
 * outage notification decides: those are told as they happen, once, by
 * TellMasterAdmins.
 *
 * Only when there is something to say, and never once a master admin
 * turned it off on the Outage Notifications card (GlobalConfig.
 * isWeeklyHealthDigestOn). Off until turned on, on OneUptime Cloud.
 */

export const WEEKLY_HEALTH_DIGEST_JOB_NAME: string =
  "InstanceHealth:WeeklyHealthDigest";

const LEASE_KEY: string = "oneuptime:instance-health:weekly-health-digest";

// How the digest is sent; the job's tests stand in for it.
export interface WeeklyHealthDigestSenders {
  email: (data: { to: Email; title: string; body: string }) => Promise<boolean>;
}

export const WEEKLY_HEALTH_DIGEST_SENDERS: WeeklyHealthDigestSenders = {
  email: async (data: {
    to: Email;
    title: string;
    body: string;
  }): Promise<boolean> => {
    return (await ServerAlertSending.email(data)).took;
  },
};

export interface WeeklyHealthDigestRun {
  // Why nothing was sent, when nothing was.
  skipped: "turned-off" | "nothing-to-say" | "nobody-to-tell" | null;
  // How many took it.
  sentTo: number;
}

// What runs out soon; none when it cannot be read.
const readForecasts: () => Promise<
  Array<WeeklyHealthDigestForecast>
> = async (): Promise<Array<WeeklyHealthDigestForecast>> => {
  try {
    const answer: InstanceCapacityAnswer = await getInstanceCapacityAnswer();

    return WeeklyHealthDigestUtil.getForecasts(answer.results);
  } catch (error) {
    logger.warn(
      `${WEEKLY_HEALTH_DIGEST_JOB_NAME}: what runs out could not be read, so the digest leaves it out: ${getErrorMessage(error)}`,
    );
    return [];
  }
};

// Every master admin and the Admin Notification Email, each address once.
const readRecipients: (
  config: GlobalConfig | null,
) => Promise<Array<Email>> = async (
  config: GlobalConfig | null,
): Promise<Array<Email>> => {
  const recipients: Map<string, Email> = new Map();
  const admins: Array<MasterAdminRecipient> =
    await MasterAdminRecipients.readMasterAdmins();

  for (const admin of admins) {
    if (admin.email) {
      recipients.set(admin.email.toString().toLowerCase(), admin.email);
    }
  }

  const adminNotificationEmail: Email | undefined =
    config?.adminNotificationEmail;

  if (adminNotificationEmail) {
    recipients.set(
      adminNotificationEmail.toString().toLowerCase(),
      adminNotificationEmail,
    );
  }

  return Array.from(recipients.values());
};

export const sendWeeklyHealthDigest: (options?: {
  now?: Date | undefined;
  senders?: WeeklyHealthDigestSenders | undefined;
}) => Promise<WeeklyHealthDigestRun> = async (options?: {
  now?: Date | undefined;
  senders?: WeeklyHealthDigestSenders | undefined;
}): Promise<WeeklyHealthDigestRun> => {
  const now: Date = options?.now || OneUptimeDate.getCurrentDate();
  const senders: WeeklyHealthDigestSenders =
    options?.senders || WEEKLY_HEALTH_DIGEST_SENDERS;

  const config: GlobalConfig | null = await GlobalConfigService.findOneById({
    id: ObjectID.getZeroObjectID(),
    select: {
      isWeeklyHealthDigestOn: true,
      adminNotificationEmail: true,
    },
    props: { isRoot: true },
  });

  if (
    !isWeeklyHealthDigestOn(config?.isWeeklyHealthDigestOn, IsBillingEnabled)
  ) {
    return { skipped: "turned-off", sentTo: 0 };
  }

  // The week's seven whole days, and today's, in UTC.
  const history: InstallationHealthHistoryAnswer =
    await readInstallationHealthHistory({
      days: WEEKLY_HEALTH_DIGEST_DAYS + 1,
      timezone: "UTC",
      now: now,
      withActorNames: false,
    });

  const digest: WeeklyHealthDigest | null = WeeklyHealthDigestUtil.getDigest({
    periods: history.periods,
    days: history.days,
    forecasts: await readForecasts(),
    now: now,
  });

  if (!digest) {
    return { skipped: "nothing-to-say", sentTo: 0 };
  }

  const recipients: Array<Email> = await readRecipients(config);

  if (recipients.length === 0) {
    logger.warn(
      `${WEEKLY_HEALTH_DIGEST_JOB_NAME}: no master admin has an email address and no Admin Notification Email is set, so the weekly health digest reached nobody.`,
    );
    return { skipped: "nobody-to-tell", sentTo: 0 };
  }

  const text: { title: string; body: string } = WeeklyHealthDigestUtil.getText(
    digest,
    {
      serverName: Host || "OneUptime",
      healthUrl: ServerAlertLinks.getHealthUrl(),
      getEventUrl: (event: WeeklyHealthDigestEvent): string => {
        return ServerAlertLinks.getUrl(ServerAlertLinks.getFindingPath(event));
      },
      now: now,
    },
  );

  let sentTo: number = 0;

  for (const to of recipients) {
    try {
      if (await senders.email({ to: to, title: text.title, body: text.body })) {
        sentTo++;
      }
    } catch (error) {
      logger.warn(
        `${WEEKLY_HEALTH_DIGEST_JOB_NAME}: the weekly health digest could not be emailed: ${getErrorMessage(error)}`,
      );
    }
  }

  return { skipped: null, sentTo: sentTo };
};

export async function runWeeklyHealthDigestWithLock(): Promise<void> {
  await runWithInstanceHealthLease({
    jobName: WEEKLY_HEALTH_DIGEST_JOB_NAME,
    lockLabel: LEASE_KEY,
    leaseTtlInSeconds: INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
    run: async (): Promise<void> => {
      await sendWeeklyHealthDigest();
    },
  });
}

RunCron(
  WEEKLY_HEALTH_DIGEST_JOB_NAME,
  {
    schedule: EVERY_MONDAY_MORNING,
    runOnStartup: false,
    timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(
      INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
    ),
  },
  async (): Promise<void> => {
    try {
      await runWeeklyHealthDigestWithLock();
    } catch (error) {
      logger.error(
        `${WEEKLY_HEALTH_DIGEST_JOB_NAME}: ${getErrorMessage(error)}`,
      );
      throw error;
    }
  },
);
