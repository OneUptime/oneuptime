import type { ExpressRouter } from "Common/Server/Utils/Express";
import { HelpAndSupportSettings } from "Common/Types/HelpAndSupport/HelpAndSupport";
import EnterpriseArea from "../Types/EnterpriseArea";
import { createHelpAndSupportRouter } from "./API/HelpAndSupportAPI";
import helpAndSupportProvider from "./HelpAndSupportProvider";
import helpAndSupportSeeding from "./HelpAndSupportSeeding";

/*
 * Help and Support customisation: where the server sends its people for help
 * (Admin Dashboard > Settings > Help and Support,
 * Common/Types/HelpAndSupport/HelpAndSupport.ts). See ee/README.md.
 *
 *   init           warms the settings cache at boot (never throws: a failed
 *                  read is logged and retried on the next ask)
 *   getApiRouters  GET /global-config/help-and-support/links,
 *                  GET /global-config/help-and-support,
 *                  POST /global-config/help-and-support (API/HelpAndSupportAPI.ts)
 *
 * and the module's getHelpAndSupportSettings / forgetHelpAndSupportSettings /
 * seedHelpAndSupportFromConfiguration (../Index.ts) answer core from the
 * helpers below. On the Community Edition, or when an Enterprise license has
 * lapsed, every touchpoint uses OneUptime's defaults.
 */

export const getHelpAndSupportSettings: () => Promise<HelpAndSupportSettings> =
  async (): Promise<HelpAndSupportSettings> => {
    return await helpAndSupportProvider.getSettings();
  };

export const forgetHelpAndSupportSettings: () => void = (): void => {
  helpAndSupportProvider.forget();
};

export const seedHelpAndSupportFromConfiguration: () => Promise<void> =
  async (): Promise<void> => {
    await helpAndSupportSeeding.seed();
  };

const HelpAndSupportArea: EnterpriseArea = {
  name: "HelpAndSupport",
  init: async (): Promise<void> => {
    // Never throws: a failed read is logged and retried on the next ask.
    await helpAndSupportProvider.refresh();
  },
  getApiRouters: (): Array<ExpressRouter> => {
    return [createHelpAndSupportRouter()];
  },
};

export default HelpAndSupportArea;
