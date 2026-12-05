import { env } from "../Config";
import {
  SERVER_INSTALL_KIND_ENVIRONMENT_KEY,
  readServerInstallKind,
} from "../../Types/InstallationHealth/InstallKindWords";
import { ServerInstallKind } from "../../Types/ServerSetup/ServerSetupChecklist";

/*
 * How the server that served this page was installed, as its env.js says
 * (FrontendEnvironment, #12793): Docker Compose, Kubernetes, or Unknown
 * when the server cannot tell. Undefined when env.js does not say - on
 * OneUptime Cloud, which never shows where to look on the server.
 */
export const getPageServerInstallKind: () =>
  | ServerInstallKind
  | undefined = (): ServerInstallKind | undefined => {
  return readServerInstallKind(env(SERVER_INSTALL_KIND_ENVIRONMENT_KEY));
};
