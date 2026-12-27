import Dashboard from "Common/Models/DatabaseModels/Dashboard";
import {
  DuplicatePlan,
  getCopyNameField,
} from "Common/UI/Components/DuplicateModel/DuplicatePlan";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

const DashboardDuplicatePlan: DuplicatePlan<Dashboard> = {
  modelType: Dashboard,
  description: translationKey(
    "The copy has this dashboard's widgets, variables, description and labels. Branding, domains, owners and public sharing stay with the original.",
  ),
  fields: [getCopyNameField<Dashboard>(translationKey("New Dashboard Name"))],
  leftOut: [
    // Public sharing: nobody but the project sees the copy until it is shared.
    "isPublicDashboard",
    "enableMasterPassword",
    "masterPassword",
    "ipWhitelist",
    "requireSignIn",
    "requireSsoForLogin",
    // Branding, which is what the public page wears.
    "pageTitle",
    "pageDescription",
    "logoFileId",
    "darkThemeLogoFileId",
    "faviconFileId",
    "theme",
  ],
  parts: [],
};

export default DashboardDuplicatePlan;
