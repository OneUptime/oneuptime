import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * Shared tab-query contracts for consolidated Status Page View pages:
 *   - Appearance (Visual Branding + HTML, CSS & JavaScript)
 *   - Access & Security (Access + Private Users + Single Sign-On + SCIM)
 *   - Sharing & Reports (Reports + Embedded Status + MCP)
 *
 * Kept free of React so StatusPagesRoutes.tsx, unit tests, and page views
 * can share the exact query parameter names and values without circular or
 * mock-breaking imports.
 */

export const STATUS_PAGE_APPEARANCE_TAB_QUERY_PARAM: string = "tab";

export enum StatusPageAppearanceTab {
  VisualBranding = "visual-branding",
  CustomCode = "custom-code",
}

export const STATUS_PAGE_APPEARANCE_TAB_NAMES: Record<
  StatusPageAppearanceTab,
  string
> = {
  [StatusPageAppearanceTab.VisualBranding]: translationKey("Visual Branding"),
  [StatusPageAppearanceTab.CustomCode]: translationKey(
    "HTML, CSS & JavaScript",
  ),
};

export function readStatusPageAppearanceTab(
  raw: string | null | undefined,
): StatusPageAppearanceTab {
  if (raw === StatusPageAppearanceTab.CustomCode || raw === "custom-html-css") {
    return StatusPageAppearanceTab.CustomCode;
  }

  return StatusPageAppearanceTab.VisualBranding;
}

export const STATUS_PAGE_ACCESS_SECURITY_TAB_QUERY_PARAM: string = "tab";

export enum StatusPageAccessSecurityTab {
  Access = "access",
  PrivateUsers = "private-users",
  SingleSignOn = "sso",
  Scim = "scim",
}

export const STATUS_PAGE_ACCESS_SECURITY_TAB_NAMES: Record<
  StatusPageAccessSecurityTab,
  string
> = {
  [StatusPageAccessSecurityTab.Access]: translationKey("Access"),
  [StatusPageAccessSecurityTab.PrivateUsers]: translationKey("Private Users"),
  [StatusPageAccessSecurityTab.SingleSignOn]: translationKey("Single Sign-On"),
  [StatusPageAccessSecurityTab.Scim]: translationKey("SCIM"),
};

export function readStatusPageAccessSecurityTab(
  raw: string | null | undefined,
): StatusPageAccessSecurityTab {
  if (raw === StatusPageAccessSecurityTab.PrivateUsers) {
    return StatusPageAccessSecurityTab.PrivateUsers;
  }

  if (raw === StatusPageAccessSecurityTab.SingleSignOn || raw === "oidc") {
    return StatusPageAccessSecurityTab.SingleSignOn;
  }

  if (raw === StatusPageAccessSecurityTab.Scim) {
    return StatusPageAccessSecurityTab.Scim;
  }

  return StatusPageAccessSecurityTab.Access;
}

export const STATUS_PAGE_SHARING_REPORTS_TAB_QUERY_PARAM: string = "tab";

export enum StatusPageSharingReportsTab {
  Reports = "reports",
  Embedded = "embedded",
  Mcp = "mcp",
}

export const STATUS_PAGE_SHARING_REPORTS_TAB_NAMES: Record<
  StatusPageSharingReportsTab,
  string
> = {
  [StatusPageSharingReportsTab.Reports]: translationKey("Reports"),
  [StatusPageSharingReportsTab.Embedded]: translationKey("Embedded Status"),
  [StatusPageSharingReportsTab.Mcp]: translationKey("MCP"),
};

export function readStatusPageSharingReportsTab(
  raw: string | null | undefined,
): StatusPageSharingReportsTab {
  if (raw === StatusPageSharingReportsTab.Embedded) {
    return StatusPageSharingReportsTab.Embedded;
  }

  if (raw === StatusPageSharingReportsTab.Mcp) {
    return StatusPageSharingReportsTab.Mcp;
  }

  return StatusPageSharingReportsTab.Reports;
}
