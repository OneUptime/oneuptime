import EnterpriseFeature from "./EnterpriseFeature";
import {
  ENTERPRISE_LICENSE_TRIAL_PERIOD_IN_DAYS,
  EnterpriseLicenseSnapshot,
  EnterpriseLicenseSnapshotUtil,
  SeatUsage,
} from "./EnterpriseLicenseSnapshot";
import EnterpriseServerModule, {
  AuditLogRecorder,
  ProjectBillingHooks,
} from "./EnterpriseServerModule";
import type BillingProvider from "../Types/Billing/BillingProvider";
/*
 * EnvironmentConfig never imports anything under Server/Enterprise, so this
 * import cannot form a cycle. IsBillingEnabled is only ever read inside a
 * function body: the compiled CommonJS reads the live module binding at call
 * time, which is what lets a test pin billing by mocking EnvironmentConfig.
 */
import { IsBillingEnabled } from "../EnvironmentConfig";
import logger from "../Utils/Logger";
import type { DatabaseBaseModelType } from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import PaymentRequiredException from "../../Types/Exception/PaymentRequiredException";
import ProductBrandingUtil, {
  ProductBranding,
} from "../../Types/Branding/ProductBranding";
import {
  HelpAndSupportSettings,
  getDefaultHelpAndSupportSettings,
  readHelpAndSupportSettings,
} from "../../Types/HelpAndSupport/HelpAndSupport";
import {
  hasSessionLimits,
  sanitizeSessionLengths,
  SessionLengths,
} from "../../Types/UserSession/SessionLength";

/*
 * Which enterprise feature each enterprise configuration model belongs to,
 * keyed by table name. Kept here so the model files themselves stay unchanged;
 * a model marked requiresEnterprise that is missing from this map is caught by
 * the facade's test.
 */
const ENTERPRISE_FEATURE_BY_TABLE_NAME: ReadonlyMap<string, EnterpriseFeature> =
  new Map<string, EnterpriseFeature>([
    ["ProjectSCIM", EnterpriseFeature.SCIM],
    ["StatusPageSCIM", EnterpriseFeature.SCIM],
    ["TeamComplianceSetting", EnterpriseFeature.TeamCompliance],
    /*
     * A custom role, the permissions in it, and the teams and API keys it
     * is given to. What a team or a key already holds through a role is
     * its own TeamPermission or ApiKeyPermission rows (CustomRoleSync), so
     * it keeps applying in every edition.
     */
    ["CustomRole", EnterpriseFeature.CustomRoles],
    ["CustomRolePermission", EnterpriseFeature.CustomRoles],
    ["TeamCustomRole", EnterpriseFeature.CustomRoles],
    ["ApiKeyCustomRole", EnterpriseFeature.CustomRoles],
    /*
     * Where the audit log is exported: part of audit logs, so a license that
     * includes audit logs includes their export.
     */
    ["AuditLogExport", EnterpriseFeature.AuditLogs],
    // The instance's backups: where they go, and each backup and restore.
    ["BackupSetting", EnterpriseFeature.Backups],
    ["BackupRun", EnterpriseFeature.Backups],
    // The server's custom notification channels.
    ["CustomNotificationChannel", EnterpriseFeature.CustomNotificationChannels],
  ]);

/*
 * The resource tables whose telemetry retention can be overridden: every
 * table with both a retainTelemetryDataForDays and a telemetryRetentionConfig
 * column (a guard test keeps this list complete).
 */
export const TELEMETRY_RETENTION_RESOURCE_TABLE_NAMES: ReadonlyArray<string> = [
  "Service",
  "Host",
  "DockerHost",
  "PodmanHost",
  "DockerSwarmCluster",
  "KubernetesCluster",
  "ProxmoxCluster",
  "OpenStackCloud",
  "CephCluster",
  "StorageArray",
  "VMwareVCenter",
  "XcpNgPool",
  "IoTFleet",
  "CloudResource",
  "ServerlessFunction",
  "DatabaseServer",
  "RumApplication",
];

/*
 * The tables with an IP allow-list (ipWhitelist): a private status page, a
 * public dashboard and a form. Setting or changing one needs
 * EnterpriseFeature.IpAllowlists; a list already set is enforced in every
 * edition, because dropping it would open what its owners restricted.
 */
export const IP_ALLOWLIST_TABLE_NAMES: ReadonlyArray<string> = [
  "StatusPage",
  "Dashboard",
  "Form",
];

/*
 * Enterprise configuration kept in COLUMNS of core models rather than in a
 * model of its own, keyed by table name and then column. Writing a value to
 * one of these columns needs the column's feature, exactly as creating or
 * updating an enterprise model does (see EditionPermissions); clearing it
 * does not.
 *
 *   Project.telemetryRetentionConfig       retention by telemetry type,
 *                                          project-wide. The project's
 *                                          default retention
 *                                          (defaultTelemetryRetentionInDays)
 *                                          is not listed: every edition has it.
 *   <resource>.retainTelemetryDataForDays  per-service and per-resource
 *   <resource>.telemetryRetentionConfig    retention, and their retention by
 *                                          telemetry type.
 *   StatusPage, Dashboard, Form            the IP allow-list.
 *     .ipWhitelist
 *   StatusPage                             removing "Powered by OneUptime".
 *     .hidePoweredByOneUptimeBranding
 *   StatusPage                             the access controls: how long
 *     .privateUserSessionLengthInHours     private users stay signed in, only
 *     .limitSubscribersToPrivateUsers      private users can subscribe, and
 *     .allowedSubscriberEmailDomains       subscribers' email domains.
 *   UserNotificationRule                   an on-call rule that pages
 *     .customNotificationChannelId         through a custom channel.
 *   UserNotificationSetting                a person's notifications through
 *     .alertByCustomChannel                the custom channels.
 *   GlobalConfig                           how long sign-ins last: the
 *     .sessionLengthInMinutes              session length and the idle
 *     .sessionIdleTimeoutInMinutes         timeout of every sign-in, and
 *     .useSeparateSsoSessionLengths        SSO sign-ins' own when they have
 *     .ssoSessionLengthInMinutes           them.
 *     .ssoSessionIdleTimeoutInMinutes
 */
const ENTERPRISE_FEATURE_BY_TABLE_COLUMN: ReadonlyMap<
  string,
  Readonly<Record<string, EnterpriseFeature>>
> = new Map<string, Readonly<Record<string, EnterpriseFeature>>>([
  [
    "Project",
    { telemetryRetentionConfig: EnterpriseFeature.TelemetryRetention },
  ],
  ...TELEMETRY_RETENTION_RESOURCE_TABLE_NAMES.map(
    (
      tableName: string,
    ): [string, Readonly<Record<string, EnterpriseFeature>>] => {
      return [
        tableName,
        {
          retainTelemetryDataForDays: EnterpriseFeature.TelemetryRetention,
          telemetryRetentionConfig: EnterpriseFeature.TelemetryRetention,
        },
      ];
    },
  ),
  [
    "StatusPage",
    {
      ipWhitelist: EnterpriseFeature.IpAllowlists,
      hidePoweredByOneUptimeBranding: EnterpriseFeature.StatusPageBranding,
      privateUserSessionLengthInHours:
        EnterpriseFeature.StatusPageAccessControls,
      limitSubscribersToPrivateUsers:
        EnterpriseFeature.StatusPageAccessControls,
      allowedSubscriberEmailDomains: EnterpriseFeature.StatusPageAccessControls,
    },
  ],
  ["Dashboard", { ipWhitelist: EnterpriseFeature.IpAllowlists }],
  ["Form", { ipWhitelist: EnterpriseFeature.IpAllowlists }],
  [
    "UserNotificationRule",
    {
      customNotificationChannelId: EnterpriseFeature.CustomNotificationChannels,
    },
  ],
  [
    "UserNotificationSetting",
    { alertByCustomChannel: EnterpriseFeature.CustomNotificationChannels },
  ],
  [
    "GlobalConfig",
    {
      sessionLengthInMinutes: EnterpriseFeature.SessionLength,
      sessionIdleTimeoutInMinutes: EnterpriseFeature.SessionLength,
      useSeparateSsoSessionLengths: EnterpriseFeature.SessionLength,
      ssoSessionLengthInMinutes: EnterpriseFeature.SessionLength,
      ssoSessionIdleTimeoutInMinutes: EnterpriseFeature.SessionLength,
    },
  ],
]);

/*
 * The features whose RUNTIME behaviour stops when a self-hosted license
 * lapses (see isFeatureActive), in the order the lapse log names them.
 */
export const RUNTIME_ENTERPRISE_FEATURES: ReadonlyArray<EnterpriseFeature> = [
  EnterpriseFeature.SCIM,
  EnterpriseFeature.AuditLogs,
  EnterpriseFeature.TelemetryRetention,
  EnterpriseFeature.StatusPageBranding,
  EnterpriseFeature.CustomNotificationChannels,
  EnterpriseFeature.HelpAndSupport,
];

// How the lapse log names each feature.
const FEATURE_NAMES: ReadonlyMap<EnterpriseFeature, string> = new Map<
  EnterpriseFeature,
  string
>([
  [EnterpriseFeature.SCIM, "SCIM provisioning"],
  [EnterpriseFeature.AuditLogs, "audit logging"],
  [EnterpriseFeature.TeamCompliance, "team compliance"],
  [EnterpriseFeature.InstanceHealth, "the OneUptime Health dashboards"],
  [EnterpriseFeature.TelemetryRetention, "retention overrides"],
  [EnterpriseFeature.CustomRoles, "custom roles"],
  [EnterpriseFeature.IpAllowlists, "IP allow-lists"],
  [
    EnterpriseFeature.StatusPageBranding,
    "removing Powered by OneUptime from status pages",
  ],
  [EnterpriseFeature.StatusPageAccessControls, "status page access controls"],
  [EnterpriseFeature.Backups, "backups"],
  [
    EnterpriseFeature.CustomNotificationChannels,
    "custom notification channels",
  ],
  [EnterpriseFeature.SessionLength, "session lengths"],
  [EnterpriseFeature.HelpAndSupport, "help and support settings"],
]);

/*
 * One change in which enterprise features are active, as isFeatureActive
 * observed it. Reported once per change, to the log and to every listener
 * registered with EnterpriseEdition.onFeatureStateChange.
 */
export interface EnterpriseFeatureStateChange {
  // Features that were active and have stopped.
  stopped: Array<EnterpriseFeature>;
  // Features that were stopped and are active again.
  resumed: Array<EnterpriseFeature>;
  // The license snapshot the change was decided on.
  snapshot: EnterpriseLicenseSnapshot;
}

export type EnterpriseFeatureStateListener = (
  change: EnterpriseFeatureStateChange,
) => void;

/*
 * The one place core asks "which edition is this, and what may it do?".
 *
 * Three questions, on purpose:
 *
 *   isLoaded()            the ee code is present in this process, whatever the
 *                         license says. Decides which enterprise routers and
 *                         jobs exist and which edition operators are told they
 *                         run.
 *   isFeatureActive()     the ee code is present AND the feature is licensed
 *                         right now. Governs RUNTIME behaviour: SCIM
 *                         provisioning and its team locks, audit-log
 *                         recording, retention overrides, status pages
 *                         without "Powered by OneUptime" and what goes to
 *                         custom notification channels. When a self-hosted
 *                         license lapses these
 *                         stop, exactly as on the Community Edition, and they
 *                         resume without a restart when a license is
 *                         activated. An UNKNOWN license state counts as
 *                         active (see isFeatureActive).
 *   isFeatureAvailable()  the license, failing closed. Governs creating and
 *                         updating enterprise configuration, the enterprise
 *                         admin Health dashboards and the query console.
 *
 * "Lapsed" means what isFeatureAvailableSync treats as unavailable with
 * billing off: no license after the trial
 * (ENTERPRISE_LICENSE_TRIAL_PERIOD_IN_DAYS, counted from
 * GlobalConfig.enterpriseEditionFirstSeenAt), a license that expired more
 * than the grace period (ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS, counted
 * from its expiry) ago, an invalid license, or a license whose
 * feature list leaves the feature out. During the trial and the grace period
 * nothing stops. With billing on (OneUptime Cloud) both license questions
 * answer yes whenever ee is loaded: plan tiers gate the features there.
 */
export default class EnterpriseEdition {
  public static readonly COMMUNITY_EDITION_MESSAGE: string =
    "This is a OneUptime Enterprise Edition feature and is not available in the Community Edition. " +
    "Run the OneUptime Enterprise Edition image to use it. " +
    "See https://oneuptime.com/enterprise/overview for details.";

  public static readonly LICENSE_REQUIRED_MESSAGE: string =
    "This OneUptime Enterprise feature needs a valid Enterprise license that includes it. " +
    "Enterprise configuration you already have is kept and can still be viewed or deleted, " +
    "but it cannot be created or changed until a master admin adds or renews the license " +
    "on Settings > License in the Admin Dashboard.";

  private static module: EnterpriseServerModule | null = null;

  /*
   * The last active/stopped answer isFeatureActive gave per feature, from a
   * KNOWN license state. A feature never seen here counts as active: that is
   * how the process starts (an unknown license state is active), so a license
   * that is already lapsed at boot is reported like any other lapse.
   */
  private static lastKnownFeatureState: Map<EnterpriseFeature, boolean> =
    new Map<EnterpriseFeature, boolean>();

  private static hasWarnedAboutUnreadLicense: boolean = false;

  private static hasWarnedAboutUnreadableLicense: boolean = false;

  private static hasWarnedAboutUnknownTrialStart: boolean = false;

  private static hasWarnedAboutUnreadableBranding: boolean = false;

  private static hasWarnedAboutUnreadableBrandingLogo: boolean = false;

  private static hasWarnedAboutUnreadableHelpAndSupport: boolean = false;

  private static featureStateListeners: Array<EnterpriseFeatureStateListener> =
    [];

  public static register(enterpriseModule: EnterpriseServerModule): void {
    if (!enterpriseModule) {
      throw new Error("EnterpriseEdition.register needs a module.");
    }

    if (EnterpriseEdition.module) {
      throw new Error(
        "An enterprise module is already registered. The enterprise module is loaded once per process.",
      );
    }

    EnterpriseEdition.module = enterpriseModule;
  }

  public static isLoaded(): boolean {
    return EnterpriseEdition.module !== null;
  }

  public static getModule(): EnterpriseServerModule | null {
    return EnterpriseEdition.module;
  }

  /*
   * Test suites only: forget the registered module, the feature states seen so
   * far, the one-time warnings and the listeners, so the next test starts on
   * a fresh Community Edition process.
   */
  public static resetForTests(): void {
    EnterpriseEdition.module = null;
    EnterpriseEdition.lastKnownFeatureState.clear();
    EnterpriseEdition.hasWarnedAboutUnreadLicense = false;
    EnterpriseEdition.hasWarnedAboutUnreadableLicense = false;
    EnterpriseEdition.hasWarnedAboutUnknownTrialStart = false;
    EnterpriseEdition.hasWarnedAboutUnreadableBranding = false;
    EnterpriseEdition.hasWarnedAboutUnreadableBrandingLogo = false;
    EnterpriseEdition.hasWarnedAboutUnreadableHelpAndSupport = false;
    EnterpriseEdition.featureStateListeners = [];
  }

  /*
   * Whether the feature's runtime behaviour runs right now: SCIM provisioning
   * and its team locks (SCIM), audit-log recording (AuditLogs), retention
   * overrides at ingest (TelemetryRetention) and status pages served without
   * "Powered by OneUptime" (StatusPageBranding). Synchronous,
   * because it is asked on every request that could need it; the license
   * changes at runtime and routers are mounted once, so callers ask per
   * request.
   *
   *   no enterprise module        false (the Community Edition)
   *   billing on                  true (OneUptime Cloud: plan tiers gate)
   *   license state UNKNOWN       true: the first snapshot has not loaded yet,
   *                               reading the cached one threw, or it says no
   *                               license is installed but not when the trial
   *                               started (the first-run stamp could not be
   *                               read or written yet, so whether the trial
   *                               is over is not known; see
   *                               EnterpriseLicenseSnapshotUtil.isTrialStartUnknown).
   *                               An unknown state must never stop SCIM
   *                               provisioning or audit logging. The loader
   *                               waits (bounded) for the first snapshot
   *                               before any router is mounted, so the window
   *                               is small. Warned about once per process.
   *   otherwise                   the license entitles the feature (valid or
   *                               grace, feature included)
   *
   * A change of answer from a known state is logged once per change (a
   * warning when features stop, info when they resume) and reported to the
   * onFeatureStateChange listeners.
   */
  public static isFeatureActive(feature: EnterpriseFeature): boolean {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (!enterpriseModule) {
      return false;
    }

    if (IsBillingEnabled) {
      return true;
    }

    let snapshot: EnterpriseLicenseSnapshot | null = null;

    try {
      snapshot = enterpriseModule.licensing.getCachedSnapshot();
    } catch (err) {
      if (!EnterpriseEdition.hasWarnedAboutUnreadableLicense) {
        EnterpriseEdition.hasWarnedAboutUnreadableLicense = true;
        logger.warn(
          "EnterpriseEdition: could not read the cached license snapshot. Until it can be read, SCIM and audit logging keep running as if licensed. This warning is logged once per process.",
        );
        logger.warn(err);
      }

      return true;
    }

    if (!snapshot) {
      if (!EnterpriseEdition.hasWarnedAboutUnreadLicense) {
        EnterpriseEdition.hasWarnedAboutUnreadLicense = true;
        logger.warn(
          "EnterpriseEdition: the license has not been read yet. Until it is, SCIM and audit logging keep running as if licensed. This warning is logged once per process.",
        );
      }

      return true;
    }

    if (EnterpriseLicenseSnapshotUtil.isTrialStartUnknown(snapshot)) {
      if (!EnterpriseEdition.hasWarnedAboutUnknownTrialStart) {
        EnterpriseEdition.hasWarnedAboutUnknownTrialStart = true;
        logger.warn(
          /*
           * Reachable both with no license at all and WITH one installed: a
           * license whose expiry was never recorded falls back to this same
           * trial (LicenseToken's classifyUnverifiedWithoutExpiry), so this
           * must not assert that nothing is installed.
           */
          `EnterpriseEdition: there is no license this installation can date, and the start of the ${ENTERPRISE_LICENSE_TRIAL_PERIOD_IN_DAYS}-day trial has not been recorded yet, so it is not known whether the trial is over. Until it is recorded, SCIM and audit logging keep running as if licensed. This warning is logged once per process.`,
        );
      }

      return true;
    }

    const isActive: boolean = EnterpriseLicenseSnapshotUtil.entitles(
      snapshot,
      feature,
    );

    if (EnterpriseEdition.getLastKnownFeatureState(feature) !== isActive) {
      EnterpriseEdition.recordFeatureStateChange(snapshot, feature);
    }

    return isActive;
  }

  /*
   * Registers a listener for changes in which features are active (see
   * isFeatureActive). Called synchronously, from inside isFeatureActive, once
   * per change; a listener that throws is logged and never breaks the caller.
   * Returns a function that removes the listener.
   */
  public static onFeatureStateChange(
    listener: EnterpriseFeatureStateListener,
  ): () => void {
    EnterpriseEdition.featureStateListeners.push(listener);

    return (): void => {
      EnterpriseEdition.featureStateListeners =
        EnterpriseEdition.featureStateListeners.filter(
          (registered: EnterpriseFeatureStateListener): boolean => {
            return registered !== listener;
          },
        );
    };
  }

  /*
   * Synchronous availability, for synchronous permission checks. Reads the
   * module's cached snapshot; no snapshot yet, or any error, means false (fail
   * closed: an enterprise configuration write is refused, never allowed by
   * accident).
   */
  public static isFeatureAvailableSync(feature: EnterpriseFeature): boolean {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (!enterpriseModule) {
      return false;
    }

    if (IsBillingEnabled) {
      return true;
    }

    let snapshot: EnterpriseLicenseSnapshot | null = null;

    try {
      snapshot = enterpriseModule.licensing.getCachedSnapshot();
    } catch (err) {
      logger.warn(
        "EnterpriseEdition: could not read the cached license snapshot; treating the feature as unavailable.",
      );
      logger.warn(err);
      return false;
    }

    return EnterpriseLicenseSnapshotUtil.entitles(snapshot, feature);
  }

  public static async isFeatureAvailable(
    feature: EnterpriseFeature,
  ): Promise<boolean> {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (!enterpriseModule) {
      return false;
    }

    if (IsBillingEnabled) {
      return true;
    }

    const snapshot: EnterpriseLicenseSnapshot | null =
      await EnterpriseEdition.getLicenseSnapshot();

    return EnterpriseLicenseSnapshotUtil.entitles(snapshot, feature);
  }

  public static assertFeatureAvailableSync(feature: EnterpriseFeature): void {
    if (EnterpriseEdition.isFeatureAvailableSync(feature)) {
      return;
    }

    throw EnterpriseEdition.createUnavailableException();
  }

  public static async assertFeatureAvailable(
    feature: EnterpriseFeature,
  ): Promise<void> {
    if (await EnterpriseEdition.isFeatureAvailable(feature)) {
      return;
    }

    throw EnterpriseEdition.createUnavailableException();
  }

  /*
   * The license snapshot, or null on the Community Edition. A failed read falls
   * back to the cached snapshot (the provider's last good one), then to null.
   */
  public static async getLicenseSnapshot(): Promise<EnterpriseLicenseSnapshot | null> {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (!enterpriseModule) {
      return null;
    }

    try {
      return await enterpriseModule.licensing.getSnapshot();
    } catch (err) {
      logger.warn(
        "EnterpriseEdition: could not load the license snapshot; falling back to the cached one.",
      );
      logger.warn(err);
    }

    try {
      return enterpriseModule.licensing.getCachedSnapshot();
    } catch (err) {
      logger.warn(err);
      return null;
    }
  }

  // Seat usage for display, or null on the Community Edition or on error.
  public static async getSeatUsage(): Promise<SeatUsage | null> {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (!enterpriseModule) {
      return null;
    }

    try {
      return await enterpriseModule.licensing.getSeatUsage();
    } catch (err) {
      logger.warn("EnterpriseEdition: could not compute seat usage.");
      logger.warn(err);
      return null;
    }
  }

  /*
   * Throws when the license has no seat left for one more user. The Community
   * Edition has no seat limit, so this is a no-op there. Errors from the
   * provider propagate: refusing the new user IS the provider's answer.
   */
  public static async assertSeatAvailableForNewUser(): Promise<void> {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (!enterpriseModule) {
      return;
    }

    await enterpriseModule.licensing.assertSeatAvailableForNewUser();
  }

  /*
   * The ee audit-log recorder, or null when there is none (CE). Handed out
   * whatever the license says: the recorder itself asks
   * isFeatureActive(AuditLogs) before recording each entry, so recording
   * stops while the license is lapsed and resumes when it is renewed.
   */
  public static getAuditLogRecorder(): AuditLogRecorder | null {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (!enterpriseModule) {
      return null;
    }

    try {
      return enterpriseModule.getAuditLogRecorder();
    } catch (err) {
      logger.error(
        "EnterpriseEdition: the enterprise module failed to provide its audit log recorder.",
      );
      logger.error(err);
      return null;
    }
  }

  /*
   * The payment provider OneUptime Cloud bills cards through, or null: on the
   * Community Edition, when the module has no say in it, when it answers null
   * (billing off) and when it fails. Never throws - BillingService asks on
   * every payment-provider call, and without a provider it answers as a
   * server without billing does.
   */
  public static getBillingProvider(): BillingProvider | null {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (!enterpriseModule || !enterpriseModule.getBillingProvider) {
      return null;
    }

    try {
      return enterpriseModule.getBillingProvider() || null;
    } catch (err) {
      logger.error(
        "EnterpriseEdition: the enterprise module failed to provide its billing provider.",
      );
      logger.error(err);
      return null;
    }
  }

  /*
   * What OneUptime Cloud's marketplace billing does when a project is deleted
   * or changes plan, or null: on the Community Edition, when the module has
   * no say in it, when it answers null (billing off) and when it fails.
   * Never throws.
   */
  public static getProjectBillingHooks(): ProjectBillingHooks | null {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (!enterpriseModule || !enterpriseModule.getProjectBillingHooks) {
      return null;
    }

    try {
      return enterpriseModule.getProjectBillingHooks() || null;
    } catch (err) {
      logger.error(
        "EnterpriseEdition: the enterprise module failed to provide its project billing hooks.",
      );
      logger.error(err);
      return null;
    }
  }

  /*
   * How this installation names and shows itself, or null for OneUptime's own
   * name and logo: on the Community Edition, when the module has no say in it,
   * and when the module answers null. Synchronous - it is asked while env.js,
   * an index page or an email is rendered - and it never throws: a module
   * that fails here costs a page OneUptime's branding, never the page. The
   * answer is sanitized (ProductBrandingUtil.sanitize), so a module can hand
   * core nothing but a usable name, an http(s) website and image paths on
   * this host.
   */
  public static getProductBranding(): ProductBranding | null {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (!enterpriseModule || !enterpriseModule.getProductBranding) {
      return null;
    }

    try {
      const branding: ProductBranding | null =
        enterpriseModule.getProductBranding();

      return branding ? ProductBrandingUtil.sanitize(branding) : null;
    } catch (err) {
      if (!EnterpriseEdition.hasWarnedAboutUnreadableBranding) {
        EnterpriseEdition.hasWarnedAboutUnreadableBranding = true;
        logger.warn(
          "EnterpriseEdition: the enterprise module could not say how this installation is branded; showing OneUptime's branding. This warning is logged once per process.",
        );
        logger.warn(err);
      }

      return null;
    }
  }

  /*
   * The bytes of the installation's own logo for light backgrounds - the
   * image getProductBranding's logoUrl shows - or null: on the Community
   * Edition, when the module has no say in it, when there is no such logo,
   * and when the module fails. An email that shows the logo carries these
   * bytes inside itself rather than load them from logoUrl
   * (Utils/Mail/EmailCarriedLogos.ts), so core only ever asks for the logo
   * getProductBranding already names. Synchronous, as getProductBranding
   * is, and it never throws: a module that fails here costs an email its
   * carried logo, which then loads from logoUrl as before.
   */
  public static getProductBrandingLogo(): Buffer | null {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (!enterpriseModule || !enterpriseModule.getProductBrandingLogo) {
      return null;
    }

    try {
      const bytes: unknown = enterpriseModule.getProductBrandingLogo();

      return Buffer.isBuffer(bytes) && bytes.length > 0 ? bytes : null;
    } catch (err) {
      if (!EnterpriseEdition.hasWarnedAboutUnreadableBrandingLogo) {
        EnterpriseEdition.hasWarnedAboutUnreadableBrandingLogo = true;
        logger.warn(
          "EnterpriseEdition: the enterprise module could not hand over this installation's logo; emails load it from its address instead. This warning is logged once per process.",
        );
        logger.warn(err);
      }

      return null;
    }
  }

  /*
   * How long sign-ins last on this server (Types/UserSession/
   * SessionLength.ts), or null when nothing shortens them: on the Community
   * Edition, when the module has no say in it, and when none is set. What
   * the module answers is read again value by value
   * (sanitizeSessionLengths), so it can hand core nothing a GlobalConfig
   * column could not hold. A module that cannot say - it has never read
   * them - throws, and so does this: every caller is a session check, and a
   * session check that does not know the lengths refuses (an error, never
   * "no limit").
   */
  public static async getUserSessionLengths(): Promise<SessionLengths | null> {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (!enterpriseModule || !enterpriseModule.getUserSessionLengths) {
      return null;
    }

    const lengths: SessionLengths | null =
      await enterpriseModule.getUserSessionLengths();

    if (!lengths) {
      return null;
    }

    const sanitized: SessionLengths = sanitizeSessionLengths(lengths);

    return hasSessionLimits(sanitized) ? sanitized : null;
  }

  /*
   * Tells the module the session lengths have just changed, so its next
   * answer reads them again. Never throws: forgetting is never what fails
   * the write that changed them.
   */
  public static forgetUserSessionLengths(): void {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (!enterpriseModule || !enterpriseModule.forgetUserSessionLengths) {
      return;
    }

    try {
      enterpriseModule.forgetUserSessionLengths();
    } catch (err) {
      logger.error(
        "EnterpriseEdition: the enterprise module failed to forget the session lengths; it reads them again when its copy runs out.",
      );
      logger.error(err);
    }
  }

  /*
   * Where this server sends its people for help (Types/HelpAndSupport/
   * HelpAndSupport.ts). Returns OneUptime's defaults on the Community Edition,
   * when HelpAndSupport is not active (lapsed license or license without it),
   * when the module has no such hook or returns null, or when reading fails.
   * Never throws: a read failure shows OneUptime's defaults rather than
   * breaking env.js, sign-in screens or account emails. Every answer is
   * sanitized through readHelpAndSupportSettings.
   */
  public static async getHelpAndSupportSettings(): Promise<HelpAndSupportSettings> {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (
      !enterpriseModule ||
      !enterpriseModule.getHelpAndSupportSettings ||
      !EnterpriseEdition.isFeatureActive(EnterpriseFeature.HelpAndSupport)
    ) {
      return getDefaultHelpAndSupportSettings();
    }

    try {
      const settings: HelpAndSupportSettings | null =
        await enterpriseModule.getHelpAndSupportSettings();

      return settings
        ? readHelpAndSupportSettings(settings)
        : getDefaultHelpAndSupportSettings();
    } catch (err) {
      if (!EnterpriseEdition.hasWarnedAboutUnreadableHelpAndSupport) {
        EnterpriseEdition.hasWarnedAboutUnreadableHelpAndSupport = true;
        logger.warn(
          "EnterpriseEdition: the enterprise module could not read help and support settings; using OneUptime's defaults. This warning is logged once per process.",
        );
        logger.warn(err);
      }

      return getDefaultHelpAndSupportSettings();
    }
  }

  /*
   * Drops the enterprise module's cached copy of help and support settings.
   * No-op on the Community Edition; never throws.
   */
  public static forgetHelpAndSupportSettings(): void {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (!enterpriseModule || !enterpriseModule.forgetHelpAndSupportSettings) {
      return;
    }

    try {
      enterpriseModule.forgetHelpAndSupportSettings();
    } catch (err) {
      logger.error(
        "EnterpriseEdition: the enterprise module failed to forget help and support settings; it reads them again when its copy runs out.",
      );
      logger.error(err);
    }
  }

  /*
   * Seeds Admin Dashboard > Settings > Help and Support from the server's
   * configuration (HELP_AND_SUPPORT_* / Helm helpAndSupport.*) on an
   * Enterprise installation when the feature is active. A no-op on the
   * Community Edition or when the license has lapsed; never throws.
   */
  public static async seedHelpAndSupportFromConfiguration(): Promise<void> {
    const enterpriseModule: EnterpriseServerModule | null =
      EnterpriseEdition.module;

    if (
      !enterpriseModule ||
      !enterpriseModule.seedHelpAndSupportFromConfiguration ||
      !EnterpriseEdition.isFeatureActive(EnterpriseFeature.HelpAndSupport)
    ) {
      return;
    }

    try {
      await enterpriseModule.seedHelpAndSupportFromConfiguration();
    } catch (err) {
      logger.error(
        "EnterpriseEdition: seeding help and support settings from configuration failed.",
      );
      logger.error(err);
    }
  }

  public static getModelFeature(
    modelType: DatabaseBaseModelType,
  ): EnterpriseFeature | null {
    let tableName: string | null = null;

    try {
      tableName = new modelType().tableName;
    } catch (err) {
      logger.warn(err);
      return null;
    }

    return EnterpriseEdition.getFeatureForTableName(tableName);
  }

  public static getFeatureForTableName(
    tableName: string | null | undefined,
  ): EnterpriseFeature | null {
    if (!tableName) {
      return null;
    }

    return ENTERPRISE_FEATURE_BY_TABLE_NAME.get(tableName) || null;
  }

  /*
   * The enterprise columns of a table, as column -> feature, or null when
   * the table has none (see ENTERPRISE_FEATURE_BY_TABLE_COLUMN).
   */
  public static getEnterpriseColumnsForTableName(
    tableName: string | null | undefined,
  ): Readonly<Record<string, EnterpriseFeature>> | null {
    if (!tableName) {
      return null;
    }

    return ENTERPRISE_FEATURE_BY_TABLE_COLUMN.get(tableName) || null;
  }

  // Every table with enterprise columns (for guard tests).
  public static getTableNamesWithEnterpriseColumns(): Array<string> {
    return Array.from(ENTERPRISE_FEATURE_BY_TABLE_COLUMN.keys());
  }

  // Every table name the facade maps to a feature (for guard tests).
  public static getMappedTableNames(): Array<string> {
    return Array.from(ENTERPRISE_FEATURE_BY_TABLE_NAME.keys());
  }

  // How the lapse log names a feature.
  public static getFeatureName(feature: EnterpriseFeature): string {
    return FEATURE_NAMES.get(feature) || feature;
  }

  /*
   * The log line for features that stopped, or null when none did. Public so
   * the wording can be tested without driving a lapse.
   */
  public static describeStoppedFeatures(
    stopped: Array<EnterpriseFeature>,
    snapshot: EnterpriseLicenseSnapshot,
  ): string | null {
    if (stopped.length === 0) {
      return null;
    }

    const names: string = EnterpriseEdition.joinFeatureNames(stopped);
    const verb: string = stopped.length === 1 ? "has" : "have";
    const isUsable: boolean = EnterpriseLicenseSnapshotUtil.isUsable(snapshot);

    const parts: Array<string> = [
      isUsable
        ? `The OneUptime Enterprise license does not include ${names}: ${stopped.length === 1 ? "it" : "they"} ${verb} stopped until a license that includes ${stopped.length === 1 ? "it" : "them"} is activated.`
        : `The OneUptime Enterprise license has lapsed (status: ${snapshot.status}): ${names} ${verb} stopped until a license is activated.`,
    ];

    if (snapshot.message) {
      parts.push(`License status: ${snapshot.message}`);
    }

    parts.push(
      "A master admin can activate or renew the license on Settings > License in the Admin Dashboard.",
    );

    return parts.join(" ");
  }

  // The log line for features that resumed, or null when none did.
  public static describeResumedFeatures(
    resumed: Array<EnterpriseFeature>,
  ): string | null {
    if (resumed.length === 0) {
      return null;
    }

    return `The OneUptime Enterprise license covers ${EnterpriseEdition.joinFeatureNames(resumed)} again: ${resumed.length === 1 ? "it has" : "they have"} resumed.`;
  }

  private static getLastKnownFeatureState(feature: EnterpriseFeature): boolean {
    const known: boolean | undefined =
      EnterpriseEdition.lastKnownFeatureState.get(feature);

    return known === undefined ? true : known;
  }

  /*
   * Called only when `trigger` changed state. Re-reads every runtime feature
   * from the same snapshot, so a lapse that stops several of them is logged
   * as one line and the others are not reported again on their next check.
   */
  private static recordFeatureStateChange(
    snapshot: EnterpriseLicenseSnapshot,
    trigger: EnterpriseFeature,
  ): void {
    const features: Array<EnterpriseFeature> = [...RUNTIME_ENTERPRISE_FEATURES];

    if (!features.includes(trigger)) {
      features.push(trigger);
    }

    const stopped: Array<EnterpriseFeature> = [];
    const resumed: Array<EnterpriseFeature> = [];

    for (const feature of features) {
      const wasActive: boolean =
        EnterpriseEdition.getLastKnownFeatureState(feature);
      const isActive: boolean = EnterpriseLicenseSnapshotUtil.entitles(
        snapshot,
        feature,
      );

      EnterpriseEdition.lastKnownFeatureState.set(feature, isActive);

      if (wasActive && !isActive) {
        stopped.push(feature);
      }

      if (!wasActive && isActive) {
        resumed.push(feature);
      }
    }

    try {
      const stoppedMessage: string | null =
        EnterpriseEdition.describeStoppedFeatures(stopped, snapshot);

      if (stoppedMessage) {
        logger.warn(stoppedMessage);
      }

      const resumedMessage: string | null =
        EnterpriseEdition.describeResumedFeatures(resumed);

      if (resumedMessage) {
        logger.info(resumedMessage);
      }
    } catch {
      // Logging must never change the answer isFeatureActive gives.
    }

    const change: EnterpriseFeatureStateChange = {
      stopped,
      resumed,
      snapshot,
    };

    for (const listener of [...EnterpriseEdition.featureStateListeners]) {
      try {
        listener(change);
      } catch (err) {
        logger.error(
          "EnterpriseEdition: a listener for enterprise feature state changes failed.",
        );
        logger.error(err);
      }
    }
  }

  private static joinFeatureNames(features: Array<EnterpriseFeature>): string {
    const names: Array<string> = features.map(
      (feature: EnterpriseFeature): string => {
        return EnterpriseEdition.getFeatureName(feature);
      },
    );

    if (names.length <= 1) {
      return names.join("");
    }

    return `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
  }

  private static createUnavailableException(): PaymentRequiredException {
    if (!EnterpriseEdition.isLoaded()) {
      return new PaymentRequiredException(
        EnterpriseEdition.COMMUNITY_EDITION_MESSAGE,
      );
    }

    return new PaymentRequiredException(
      EnterpriseEdition.LICENSE_REQUIRED_MESSAGE,
    );
  }
}
