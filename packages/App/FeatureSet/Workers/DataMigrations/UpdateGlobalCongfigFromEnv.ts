import DataMigrationBase from "./DataMigrationBase";
import Hostname from "Common/Types/API/Hostname";
import ObjectID from "Common/Types/ObjectID";
import Port from "Common/Types/Port";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import { EmailServerType } from "Common/Models/DatabaseModels/GlobalConfig";
import EnterpriseEdition from "Common/Server/Enterprise/EnterpriseEdition";
import logger from "Common/Server/Utils/Logger";
import {
  ClickhouseCapacitySeed,
  getClickhouseCapacitySeedVariables,
  readClickhouseCapacitySeed,
} from "Common/Types/InstanceCapacity/ClickhouseCapacitySeed";
import { parseBooleanEnvVar } from "Common/Server/Utils/EnvParse";

const WHOLE_NUMBER: RegExp = /^\d+$/;

/*
 * A new server's ClickHouse capacity settings, from its configuration
 * (clickhouseCapacity in the Helm chart, CLICKHOUSE_CAPACITY_* and
 * CLICKHOUSE_DATA_PRUNING_* in config.env, #12783): whether ClickHouse's
 * disk tells the master admins it is filling, and whether the oldest
 * telemetry is pruned to make room. Each value checked as the ClickHouse
 * page checks it (Types/InstanceCapacity/ClickhouseCapacitySeed); one that
 * would be refused is left out, and the log says so. Never throws: a new
 * server's other settings are never held up by these.
 */
export const seedClickhouseCapacitySettings: (
  env: Readonly<Record<string, string | undefined>>,
) => Promise<void> = async (
  env: Readonly<Record<string, string | undefined>>,
): Promise<void> => {
  const seed: ClickhouseCapacitySeed = readClickhouseCapacitySeed(env);

  for (const problem of seed.problems) {
    logger.warn(
      `${problem.variable}=${problem.value} in this server's configuration was not used for the ClickHouse page of OneUptime Health: ${problem.problem}`,
    );
  }

  const variables: Array<string> = getClickhouseCapacitySeedVariables(seed);

  if (variables.length === 0) {
    return;
  }

  try {
    await GlobalConfigService.updateOneById({
      id: ObjectID.getZeroObjectID(),
      data: seed.values,
      props: {
        isRoot: true,
      },
    });

    logger.info(
      `The ClickHouse page of OneUptime Health was set from this server's configuration: ${variables.join(", ")}. Changes made on that page are kept from now on.`,
    );
  } catch (err) {
    logger.error(
      `Could not set the ClickHouse page of OneUptime Health from this server's configuration (${variables.join(", ")}); set them on that page instead.`,
    );
    logger.error(err);
  }
};

/*
 * The SMTP port a new installation's settings start with: SMTP_PORT, when
 * it is a port a mail server can listen on (a whole number from 1 to
 * 65535), and none otherwise (#7458). This seeded 25 when SMTP_PORT was not
 * set, and a fresh server then showed "SMTP Port 25" on Settings > Emails,
 * opened Edit SMTP Config on 25 while its help said "usually 587", and read
 * as half set up: the port was the one thing filled in, so the Test email
 * card named the From Email as missing, as if the rest were done. With no
 * port, Edit SMTP Config starts on 587 (#6875).
 *
 * The migration runs once, when an installation is new: a server seeded
 * with 25 before keeps it, as one that chose 25 would.
 */
export const getSeededSmtpPort: (value: string | undefined) => Port | null = (
  value: string | undefined,
): Port | null => {
  const text: string = (value || "").trim();

  if (!WHOLE_NUMBER.test(text)) {
    return null;
  }

  const port: number = Number(text);

  if (port < 1 || port > 65535) {
    return null;
  }

  return new Port(port);
};

export default class UpdateGlobalConfigFromEnv extends DataMigrationBase {
  public constructor() {
    super("UpdateGlobalConfigFromEnv");
  }

  public override async migrate(): Promise<void> {
    let emailServerType: EmailServerType = EmailServerType.CustomSMTP;

    if (process.env["SENDGRID_API_KEY"]) {
      emailServerType = EmailServerType.Sendgrid;
    }

    const smtpHost: string = (process.env["SMTP_HOST"] || "").trim();
    const smtpPort: Port | null = getSeededSmtpPort(process.env["SMTP_PORT"]);

    await GlobalConfigService.updateOneById({
      id: ObjectID.getZeroObjectID(),
      data: {
        // Update Twilio

        twilioAccountSID: process.env["TWILIO_ACCOUNT_SID"] || "",
        twilioAuthToken: process.env["TWILIO_AUTH_TOKEN"] || "",
        twilioPrimaryPhoneNumber: process.env["TWILIO_PHONE_NUMBER"] || "",

        // Update SMTP
        smtpUsername: process.env["SMTP_USERNAME"] || "",
        smtpPassword: process.env["SMTP_PASSWORD"] || "",
        /*
         * No host and no port are written unless they are given: an empty
         * host was written as a Hostname of nothing, and the port as 25
         * (getSeededSmtpPort).
         */
        ...(smtpHost ? { smtpHost: Hostname.fromString(smtpHost) } : {}),
        ...(smtpPort ? { smtpPort: smtpPort } : {}),
        isSMTPSecure: parseBooleanEnvVar("SMTP_IS_SECURE", false),
        smtpFromEmail:
          process.env["SMTP_FROM_EMAIL"] || process.env["SMTP_EMAIL"] || "",
        smtpFromName: process.env["SMTP_FROM_NAME"] || "",

        emailServerType: emailServerType,

        // diable signup
        disableSignup: parseBooleanEnvVar("DISABLE_SIGNUP", false),

        sendgridApiKey: process.env["SENDGRID_API_KEY"] || "",
      },
      props: {
        isRoot: true,
      },
    });

    /*
     * Where a new server sends its people for help, from its configuration
     * (helpAndSupport in the Helm chart, HELP_AND_SUPPORT_* in config.env,
     * #10938), the moment its settings row is made: its first start may run
     * the startup migration that seeds it (SeedHelpAndSupportFromConfiguration)
     * before the row exists. Help and Support customisation is an Enterprise
     * Edition feature (ee/Server/HelpAndSupport), so this is a no-op on the
     * Community Edition. Written only while nothing is saved, like that
     * one, so the two never undo each other.
     */
    await EnterpriseEdition.seedHelpAndSupportFromConfiguration();

    await seedClickhouseCapacitySettings(process.env);
  }

  public override async rollback(): Promise<void> {
    return;
  }
}
