import EnterpriseServerModule, {
  AuditLogRecorder,
  ENTERPRISE_SERVER_MODULE_NAME,
  ProjectBillingHooks,
} from "Common/Server/Enterprise/EnterpriseServerModule";
import type BillingProvider from "Common/Server/Types/Billing/BillingProvider";
import type { ExpressRouter } from "Common/Server/Utils/Express";
import { ProductBranding } from "Common/Types/Branding/ProductBranding";
import { HelpAndSupportSettings } from "Common/Types/HelpAndSupport/HelpAndSupport";
import { SessionLengths } from "Common/Types/UserSession/SessionLength";
import EnterpriseArea from "./Types/EnterpriseArea";
import AdminHealthArea, { getAdminHealthRouter } from "./AdminHealth/Index";
import AuditLogArea, { getAuditLogRecorder } from "./AuditLog/Index";
import AuditLogExportArea from "./AuditLogExport/Index";
import BackupArea from "./Backup/Index";
import BillingArea, { getBillingProvider } from "./Billing/Index";
import CustomNotificationChannelsArea from "./CustomNotificationChannels/Index";
import CloudMarketplaceArea, {
  getProjectBillingHooks,
} from "./CloudMarketplace/Index";
import HelpAndSupportArea, {
  forgetHelpAndSupportSettings,
  getHelpAndSupportSettings,
  seedHelpAndSupportFromConfiguration,
} from "./HelpAndSupport/Index";
import IdentityArea from "./Identity/Index";
import LicenseArea, { licensing } from "./License/Index";
import LicenseServerArea from "./LicenseServer/Index";
import MarketplaceArea from "./Marketplace/Index";
import SessionLengthArea, {
  forgetUserSessionLengths,
  getUserSessionLengths,
} from "./SessionLength/Index";
import TeamComplianceArea from "./TeamCompliance/Index";
import WhiteLabelArea, {
  getProductBranding,
  getProductBrandingLogo,
} from "./WhiteLabel/Index";
import WorkersArea from "./Workers/Index";
import packageJson from "../package.json";

/*
 * The OneUptime Enterprise Edition server module. packages/App/Utils/
 * EnterpriseLoader.ts require()s this file at boot, checks the default export
 * against EnterpriseServerModule and registers it with EnterpriseEdition.
 *
 * It is assembled from one module per area so each area is owned and edited
 * on its own; this file only decides the order they run in.
 */

/*
 * License first: its init loads the license snapshot the other areas' checks
 * read. This order is also the router mount order.
 */
export const ENTERPRISE_AREAS: ReadonlyArray<EnterpriseArea> = [
  LicenseArea,
  IdentityArea,
  TeamComplianceArea,
  AuditLogArea,
  LicenseServerArea,
  AdminHealthArea,
  WorkersArea,
  WhiteLabelArea,
  MarketplaceArea,
  AuditLogExportArea,
  BackupArea,
  CustomNotificationChannelsArea,
  SessionLengthArea,
  HelpAndSupportArea,
  // OneUptime Cloud's billing areas stay last: their routers mount after every other area's.
  BillingArea,
  CloudMarketplaceArea,
];

type RouterHook = (area: EnterpriseArea) => Array<ExpressRouter> | undefined;

type AsyncHook = (area: EnterpriseArea) => Promise<void> | undefined;

const collectRouters: (hook: RouterHook) => Array<ExpressRouter> = (
  hook: RouterHook,
): Array<ExpressRouter> => {
  const routers: Array<ExpressRouter> = [];

  for (const area of ENTERPRISE_AREAS) {
    routers.push(...(hook(area) || []));
  }

  return routers;
};

/*
 * Runs one async hook of every area, in order. One area failing does not stop
 * the others; the failures are reported together afterwards, and the loader
 * logs them without stopping the boot.
 */
const runForEveryArea: (
  hookName: string,
  hook: AsyncHook,
) => Promise<void> = async (
  hookName: string,
  hook: AsyncHook,
): Promise<void> => {
  const failures: Array<string> = [];

  for (const area of ENTERPRISE_AREAS) {
    try {
      await hook(area);
    } catch (err) {
      failures.push(
        `${area.name}: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  }

  if (failures.length > 0) {
    throw new Error(
      `Enterprise ${hookName} failed in ${failures.length} area(s): ${failures.join("; ")}`,
    );
  }
};

const EnterpriseModule: EnterpriseServerModule = {
  name: ENTERPRISE_SERVER_MODULE_NAME,
  version: packageJson.version,
  init: async (): Promise<void> => {
    await runForEveryArea("init", (area: EnterpriseArea) => {
      return area.init?.();
    });
  },
  licensing,
  getIdentityRouters: (): Array<ExpressRouter> => {
    return collectRouters((area: EnterpriseArea) => {
      return area.getIdentityRouters?.();
    });
  },
  getApiRouters: (): Array<ExpressRouter> => {
    return collectRouters((area: EnterpriseArea) => {
      return area.getApiRouters?.();
    });
  },
  getAdminHealthRouter: (): ExpressRouter | null => {
    return getAdminHealthRouter();
  },
  registerWorkerJobs: async (): Promise<void> => {
    await runForEveryArea("worker job registration", (area: EnterpriseArea) => {
      return area.registerWorkerJobs?.();
    });
  },
  getAuditLogRecorder: (): AuditLogRecorder | null => {
    return getAuditLogRecorder();
  },
  getProductBranding: (): ProductBranding | null => {
    return getProductBranding();
  },
  getProductBrandingLogo: (): Buffer | null => {
    return getProductBrandingLogo();
  },
  getBillingProvider: (): BillingProvider | null => {
    return getBillingProvider();
  },
  getProjectBillingHooks: (): ProjectBillingHooks | null => {
    return getProjectBillingHooks();
  },
  getUserSessionLengths: (): Promise<SessionLengths> => {
    return getUserSessionLengths();
  },
  forgetUserSessionLengths: (): void => {
    forgetUserSessionLengths();
  },
  getHelpAndSupportSettings: (): Promise<HelpAndSupportSettings> => {
    return getHelpAndSupportSettings();
  },
  forgetHelpAndSupportSettings: (): void => {
    forgetHelpAndSupportSettings();
  },
  seedHelpAndSupportFromConfiguration: (): Promise<void> => {
    return seedHelpAndSupportFromConfiguration();
  },
};

export default EnterpriseModule;
