import {
  ENTERPRISE_LICENSE_PAGE_TOKEN_PATTERN,
  EnterpriseLicensePageDetails,
  EnterpriseLicensePageInstallation,
  EnterpriseLicensePageOfflineInstallation,
  EnterpriseLicensePageOfflineToken,
} from "Common/Types/EnterpriseLicense/EnterpriseLicensePage";
import { JSONObject } from "Common/Types/JSON";

/*
 * What the Enterprise license page (Pages/EnterpriseLicense, #13779) works
 * out without React: the token it opens with, what the license server
 * answered, where the license stands, and the snippets its steps show.
 */

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

// A license this close to its expiry says how many days it has left.
export const EXPIRING_SOON_DAYS: number = 30;

// What the downloads are called.
export const LICENSE_KEY_FILE_NAME: string =
  "oneuptime-enterprise-license-key.txt";

// The name the docs give the token file (Kubernetes' --from-file).
export const LICENSE_TOKEN_FILE_NAME: string =
  "oneuptime-enterprise-license.txt";

export enum LicenseStanding {
  Active = "active",
  ExpiringSoon = "expiring-soon",
  // Expired, and enterprise features keep working until the grace period ends.
  InGracePeriod = "in-grace-period",
  Expired = "expired",
}

export interface LicenseStandingNow {
  standing: LicenseStanding;
  // Whole days to the expiry, for ExpiringSoon.
  daysLeft: number;
}

/*
 * The page's token, as the address bar's bootstrap stashed it - or "" when
 * what is there is not a license page token: the stash is shared with the
 * other links that carry one, and a reset password link's is not ours.
 */
export const readLicensePageToken: (stashed: string) => string = (
  stashed: string,
): string => {
  const token: string = (stashed || "").trim().toLowerCase();

  return ENTERPRISE_LICENSE_PAGE_TOKEN_PATTERN.test(token) ? token : "";
};

const isString: (value: unknown) => value is string = (
  value: unknown,
): value is string => {
  return typeof value === "string";
};

const isDateString: (value: unknown) => value is string = (
  value: unknown,
): value is string => {
  return isString(value) && !isNaN(new Date(value).getTime());
};

const asCount: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? Math.floor(value)
    : null;
};

const asOptionalString: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return isString(value) && value.trim() ? value : null;
};

// What the server answered, or null when it is not a license page's details.
export const parseLicensePageDetails: (
  data: JSONObject | null | undefined,
) => EnterpriseLicensePageDetails | null = (
  data: JSONObject | null | undefined,
): EnterpriseLicensePageDetails | null => {
  if (
    !data ||
    !isString(data["companyName"]) ||
    !isString(data["maskedLicenseKey"]) ||
    !isDateString(data["expiresAt"]) ||
    !isDateString(data["graceEndsAt"]) ||
    !isString(data["viewerEmail"]) ||
    !isDateString(data["linkExpiresAt"])
  ) {
    return null;
  }

  const installations: Array<EnterpriseLicensePageInstallation> = (
    Array.isArray(data["installations"]) ? data["installations"] : []
  )
    .filter((item: unknown): item is JSONObject => {
      return typeof item === "object" && item !== null;
    })
    .map((item: JSONObject): EnterpriseLicensePageInstallation => {
      return {
        host: asOptionalString(item["host"]),
        version: asOptionalString(item["version"]),
        userCount: asCount(item["userCount"]),
        lastReportedAt: isDateString(item["lastReportedAt"])
          ? item["lastReportedAt"]
          : null,
      };
    });

  const offlineInstallations: Array<EnterpriseLicensePageOfflineInstallation> =
    (
      Array.isArray(data["offlineInstallations"])
        ? data["offlineInstallations"]
        : []
    )
      .filter((item: unknown): item is JSONObject => {
        return (
          typeof item === "object" &&
          item !== null &&
          isString((item as JSONObject)["instanceId"])
        );
      })
      .map((item: JSONObject): EnterpriseLicensePageOfflineInstallation => {
        return {
          instanceId: item["instanceId"] as string,
          lastIssuedAt: isDateString(item["lastIssuedAt"])
            ? item["lastIssuedAt"]
            : "",
        };
      });

  return {
    companyName: data["companyName"],
    maskedLicenseKey: data["maskedLicenseKey"],
    expiresAt: data["expiresAt"],
    graceEndsAt: data["graceEndsAt"],
    isEvaluation: data["isEvaluation"] === true,
    canBeWhiteLabelled: data["canBeWhiteLabelled"] === true,
    userLimit: asCount(data["userLimit"]) || null,
    userCount: asCount(data["userCount"]),
    installations,
    canIssueOfflineTokens: data["canIssueOfflineTokens"] === true,
    offlineInstallations,
    offlineInstallationsLeft: asCount(data["offlineInstallationsLeft"]) ?? 0,
    viewerEmail: data["viewerEmail"],
    linkExpiresAt: data["linkExpiresAt"],
  };
};

// A token the server issued, or null.
export const parseOfflineToken: (
  data: JSONObject | null | undefined,
) => EnterpriseLicensePageOfflineToken | null = (
  data: JSONObject | null | undefined,
): EnterpriseLicensePageOfflineToken | null => {
  if (
    !data ||
    !isString(data["token"]) ||
    !data["token"] ||
    !isString(data["instanceId"]) ||
    !isDateString(data["expiresAt"])
  ) {
    return null;
  }

  return {
    token: data["token"],
    instanceId: data["instanceId"],
    expiresAt: data["expiresAt"],
    environment: isString(data["environment"])
      ? data["environment"]
      : undefined,
  };
};

// Where the license stands now.
export const getLicenseStanding: (
  details: Pick<EnterpriseLicensePageDetails, "expiresAt" | "graceEndsAt">,
  now: Date,
) => LicenseStandingNow = (
  details: Pick<EnterpriseLicensePageDetails, "expiresAt" | "graceEndsAt">,
  now: Date,
): LicenseStandingNow => {
  const expiresAt: number = new Date(details.expiresAt).getTime();
  const graceEndsAt: number = new Date(details.graceEndsAt).getTime();
  const msLeft: number = expiresAt - now.getTime();

  if (msLeft <= 0) {
    return {
      standing:
        now.getTime() < graceEndsAt
          ? LicenseStanding.InGracePeriod
          : LicenseStanding.Expired,
      daysLeft: 0,
    };
  }

  const daysLeft: number = Math.ceil(msLeft / DAY_IN_MS);

  return {
    standing:
      daysLeft <= EXPIRING_SOON_DAYS
        ? LicenseStanding.ExpiringSoon
        : LicenseStanding.Active,
    daysLeft,
  };
};

/*
 * Whether a token can be created for this instance ID here: one that had a
 * token before always can (a renewal needs a new one); a new one while the
 * license has room.
 */
export const canCreateTokenFor: (
  details: Pick<
    EnterpriseLicensePageDetails,
    "offlineInstallations" | "offlineInstallationsLeft"
  >,
  instanceId: string,
) => boolean = (
  details: Pick<
    EnterpriseLicensePageDetails,
    "offlineInstallations" | "offlineInstallationsLeft"
  >,
  instanceId: string,
): boolean => {
  const normalized: string = instanceId.trim().toLowerCase();

  return (
    details.offlineInstallationsLeft > 0 ||
    details.offlineInstallations.some(
      (installation: EnterpriseLicensePageOfflineInstallation): boolean => {
        return installation.instanceId === normalized;
      },
    )
  );
};

/*
 * The snippets the steps show, as the docs write them
 * (Docs/Content/en/self-hosted/enterprise.md): commands and settings, never
 * translated.
 */
export const ActivationSnippets: {
  composeImage: string;
  composeUpdate: string;
  helmImage: string;
  helmUpgrade: string;
  kubernetesSecret: string;
  helmOfflineToken: string;
  composeTokenFile: string;
} = {
  composeImage: "APP_TAG=enterprise-release",
  composeUpdate: "npm run update",
  helmImage: ["image:", "  type: enterprise-edition"].join("\n"),
  helmUpgrade:
    "helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml",
  kubernetesSecret: [
    "kubectl create secret generic oneuptime-offline-license \\",
    "  --namespace oneuptime \\",
    `  --from-file=token=./${LICENSE_TOKEN_FILE_NAME}`,
  ].join("\n"),
  helmOfflineToken: [
    "enterpriseLicense:",
    "  offlineToken:",
    "    existingSecret:",
    "      name: oneuptime-offline-license",
    "      key: token",
  ].join("\n"),
  composeTokenFile:
    "ENTERPRISE_LICENSE_TOKEN_FILE=/run/secrets/oneuptime_license_token",
};
