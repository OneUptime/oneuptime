import SeedGlobalLlmProviderFromEnv from "./SeedGlobalLlmProviderFromEnv";
import SeedBundledGlobalRunner from "./SeedBundledGlobalRunner";
import SeedHelpAndSupportFromConfiguration from "./SeedHelpAndSupportFromConfiguration";
import CreateFirstAdminFromConfiguration from "./CreateFirstAdminFromConfiguration";
import StartupMigrationBase from "./StartupMigrationBase";

/*
 * Startup migrations run on EVERY boot, in order (see
 * Utils/StartupMigration.ts). Keep them idempotent and fast.
 *
 * None reads the queues' schedules (#12164): the cleanups that looked on
 * every boot for crons a release had retired read the Worker queue's whole
 * schedule set to find nothing. A schedule no running server claims is
 * retired by its own next run instead (UnknownWorkerJob).
 */
const StartupMigrations: Array<StartupMigrationBase> = [
  new SeedGlobalLlmProviderFromEnv(),
  new SeedBundledGlobalRunner(),
  new SeedHelpAndSupportFromConfiguration(),
  new CreateFirstAdminFromConfiguration(),
];

export default StartupMigrations;
