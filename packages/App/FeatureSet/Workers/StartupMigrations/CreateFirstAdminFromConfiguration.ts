import StartupMigrationBase from "./StartupMigrationBase";
import FirstAdminFromConfiguration from "Common/Server/Utils/FirstAdmin/FirstAdminFromConfiguration";

/*
 * The first admin account of a self-hosted server, from its configuration
 * (#1358, #12837): ONEUPTIME_FIRST_ADMIN_EMAIL and
 * ONEUPTIME_FIRST_ADMIN_PASSWORD in config.env, or firstAdmin in the Helm
 * chart. A startup migration, so the migrate Job creates it on Kubernetes
 * before the app starts, and the app creates it on Docker Compose, which has
 * no migrate Job. Without them, it writes the link that creates the account
 * to the log, while the server has no account.
 *
 * Safe on every replica at once: the account is created under the first
 * admin election's mutex, only while the server has none
 * (UserService.createFirstAdmin), so one creates it and the rest find it
 * there. Once the server has an account it does nothing.
 */
export default class CreateFirstAdminFromConfiguration extends StartupMigrationBase {
  public constructor() {
    super("CreateFirstAdminFromConfiguration");
  }

  public override async migrate(): Promise<void> {
    await FirstAdminFromConfiguration.run();
  }
}
