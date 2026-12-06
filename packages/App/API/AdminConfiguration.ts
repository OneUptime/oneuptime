import {
  ConfigurationInput,
  ProcessSettingsView,
  getConfigurationAnswer,
} from "Common/Server/Config/ConfigurationPage";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import ProcessRegistry from "Common/Server/Utils/InstanceHealth/ProcessRegistry";
import Response from "Common/Server/Utils/Response";
import { getServerInstallKind } from "Common/Server/Utils/ServerSetup/ServerInstallKind";
import {
  ProcessFleet,
  ProcessRunning,
} from "Common/Types/InstallationHealth/ProcessHealth";
import { JSONObject } from "Common/Types/JSON";

/*
 * EVERY SETTING AND THE VALUE IT RUNS WITH (#12880): Admin Dashboard >
 * Settings > Configuration, for master admins.
 *
 *   GET /api/admin/configuration
 *
 * Each setting of OneUptime's own (packages/Common/Server/Config/Settings.ts)
 * with its value, where it comes from (its default, the environment, or a
 * page of the Admin Dashboard), whether OneUptime could read it, what a
 * change needs, and the exact line that changes it on this server; where
 * OneUptime's processes do not all run with the same value, the value in
 * each role. A secret is only set, a placeholder or unset: its value is
 * never in the answer (Common/Server/Config/ConfigurationPage.ts).
 */

const router: ExpressRouter = Express.getRouter();

// What each process runs with, as it last said; [] when Valkey cannot be read.
const readProcessViews: () => Promise<
  Array<ProcessSettingsView>
> = async (): Promise<Array<ProcessSettingsView>> => {
  const fleet: ProcessFleet | null = await ProcessRegistry.read();

  return (fleet ? fleet.running : []).map(
    (view: ProcessRunning): ProcessSettingsView => {
      return {
        role: view.role,
        hostname: view.hostname,
        settings: view.config?.settings || null,
      };
    },
  );
};

router.get(
  "/",
  MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const input: ConfigurationInput = {
        env: process.env,
        installKind: getServerInstallKind(process.env).toString(),
        views: await readProcessViews(),
      };

      return Response.sendJsonObjectResponse(
        req,
        res,
        getConfigurationAnswer(input) as unknown as JSONObject,
      );
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
