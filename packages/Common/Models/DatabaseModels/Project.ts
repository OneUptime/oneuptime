import MetricDownsamplingRetentionDays from "../../Types/Metrics/MetricDownsamplingRetentionDays";
import TelemetryRetentionConfig from "../../Types/Telemetry/TelemetryRetentionConfig";
import AlertSeverity from "./AlertSeverity";
import IncidentSeverity from "./IncidentSeverity";
import Reseller from "./Reseller";
import ResellerPlan from "./ResellerPlan";
import User from "./User";
import TenantModel from "../../Models/DatabaseModels/DatabaseBaseModel/TenantModel";
import Route from "../../Types/API/Route";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import SubscriptionStatus from "../../Types/Billing/SubscriptionStatus";
import AllowAccessIfSubscriptionIsUnpaid from "../../Types/Database/AccessControl/AllowAccessIfSubscriptionIsUnpaid";
import { ColumnAccessControl as BaseColumnAccessControl } from "../../Types/BaseDatabase/AccessControl";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import ColumnBillingAccessControl from "../../Types/Database/AccessControl/ColumnBillingAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import { CALL_VOICE_VALUES } from "../../Types/Call/CallVoice";
import ColumnType from "../../Types/Database/ColumnType";
import { getDecimalDatabaseTransformer } from "../../Types/Database/DecimalColumnTransformer";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import MultiTenentQueryAllowed from "../../Types/Database/MultiTenentQueryAllowed";
import SlugifyColumn from "../../Types/Database/SlugifyColumn";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import ServerOwned from "../../Types/Database/ServerOwned";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import Email from "../../Types/Email";
import IconProp from "../../Types/Icon/IconProp";
import { JSONArray, JSONObject } from "../../Types/JSON";
import CloudMarketplace from "../../Types/Marketplace/CloudMarketplace";
import Name from "../../Types/Name";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import Phone from "../../Types/Phone";
import PositiveNumber from "../../Types/PositiveNumber";
import { DEFAULT_DISCOVERED_DEVICE_RETENTION_IN_DAYS } from "../../Types/NetworkDevice/DiscoveredDeviceRetention";
import {
  DEFAULT_KEEP_INCIDENTS_WITH_COMPLETED_POSTMORTEM,
  DEFAULT_RESOLVED_RECORD_RETENTION_IN_DAYS,
} from "../../Types/Retention/ResolvedRecordRetention";
import { NETWORK_TOPOLOGY_LAYOUTS } from "../../Types/NetworkDevice/NetworkTopologyLayout";
import { SECURITY_CASE_NUMBER_PREFIX } from "../../Types/SecurityCase/SecurityCaseNumber";
/*
 * The modes alone (SecurityCaseAiMode), not SecurityCaseAi: every page that
 * draws a project would load its blocks and verdicts with them. The same
 * for how long OneUptime AI holds a case's alerts (SecurityCaseAiHoldMinutes).
 */
import { SecurityCaseAiMode } from "../../Types/SecurityCase/SecurityCaseAiMode";
import { SECURITY_CASE_AI_HOLD_MINUTES_DEFAULT } from "../../Types/SecurityCase/SecurityCaseAiHoldMinutes";
import { Column, Entity, Index, JoinColumn, ManyToOne } from "typeorm";

/*
 * Who reads and writes a project's telemetry ingestion budgets: its members
 * and its telemetry roles read them (the Usage page shows them); only a
 * master admin writes them, so a project cannot raise the budget the
 * instance admin set for it.
 */
const TELEMETRY_INGESTION_BUDGET_COLUMN_ACCESS: BaseColumnAccessControl = {
  create: [],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.ReadProject,
    Permission.ProjectApiKey,
    Permission.ProjectUser,
    Permission.TelemetryAdmin,
    Permission.TelemetryMember,
    Permission.TelemetryViewer,
  ],
  update: [],
};

/*
 * Signal shares set by a project's own Owners and Admins to split the
 * project's total (or admin-set) daily budget by signal (issue #11838).
 * Never exceeds the project's total or admin per-signal budget.
 */
const PROJECT_SIGNAL_INGESTION_BUDGET_COLUMN_ACCESS: BaseColumnAccessControl = {
  create: [],
  read: TELEMETRY_INGESTION_BUDGET_COLUMN_ACCESS.read,
  update: [Permission.ProjectOwner, Permission.ProjectAdmin],
};

@EnableDocumentation({
  isMasterAdminApiDocs: true,
})
@AllowAccessIfSubscriptionIsUnpaid()
@MultiTenentQueryAllowed(true)
@TableAccessControl({
  create: [Permission.User],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.ReadProject,
    /*
     * A session that has not signed in with the SSO the project requires
     * still finds it in its project list, across projects (#11653): by its
     * id, name and slug, and its sign-in rules, the only columns whose own
     * lists name this too (UnAuthorizedSsoUserReadsGuard).
     */
    Permission.UnAuthorizedSsoUser,
    Permission.ProjectUser,
    /*
     * The billing roles read the project's billing record - the columns
     * Common/Utils/Project/ProjectBilling lists - and no other column, each
     * column's own read list deciding.
     */
    Permission.BillingAdmin,
    Permission.BillingMember,
    Permission.BillingViewer,
    /*
     * Security Admin reads the hourly limit of automatic blocks it sets
     * (securityAutomaticResponseMaxBlocksPerHour, #10746): an update reaches
     * only the records its caller may read, so without this its one change
     * of the project would change nothing. Each column's own read list
     * decides the rest.
     */
    Permission.SecurityAdmin,
  ],
  delete: [Permission.ProjectOwner, Permission.DeleteProject],
  /*
   * Billing Member and Billing Admin are here for the billing contact
   * details (businessDetails, businessDetailsCountry, financeAccountingEmail,
   * sendInvoicesByEmail), and Billing Admin for the four notification
   * channel switches as well (enableSmsNotifications,
   * enableCallNotifications, enableWhatsAppNotifications,
   * enableTelegramNotifications), and nothing else: every other column's own
   * update list leaves them out, and the server checks both lists on every
   * update. Edit Incoming Request Secret is here for one column alone,
   * requireIncomingRequestSecret (issue #8502), the same way, and so is
   * Security Admin, for the hourly limit of automatic blocks
   * (securityAutomaticResponseMaxBlocksPerHour, #10746) and Security
   * Events' Trusted Proxies: the list (securityTrustedProxies, #11049),
   * whether the project's own load balancers are trusted
   * (securityTrustOwnLoadBalancers, #10546), whether private addresses are
   * (securityTrustPrivateAddresses, #11389) - and the notice that says it
   * still does, put away (securityPrivateAddressesNoticeDismissedAt,
   * #11499) - whether its access logs end with X-Forwarded-For
   * (securityReadAccessLogForwardedFor, #10548) and the format they are
   * written in (securityAccessLogFormat, #11048).
   */
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.BillingAdmin,
    Permission.BillingMember,
    Permission.ManageProjectBilling,
    Permission.EditProject,
    Permission.EditIncomingRequestSecret,
    Permission.SecurityAdmin,
  ],
})
@TableMetadata({
  tableName: "Project",
  singularName: "Project",
  pluralName: "Projects",
  icon: IconProp.Folder,
  tableDescription: "OneUptime Project, and everything happens inside it",
})
@CrudApiEndpoint(new Route("/project"))
@SlugifyColumn("name", "slug")
@Entity({
  name: "Project",
})
@TenantColumn("_id")
export default class Project extends TenantModel {
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      // In the project list before the SSO sign-in the project requires (UnAuthorizedSsoUserReadsGuard).
      Permission.UnAuthorizedSsoUser,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ManageProjectBilling,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    title: "Name",
    description: "Any friendly name of this object",
    canReadOnRelationQuery: true,
    example: "My Awesome Project",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      // In the project list before the SSO sign-in the project requires (UnAuthorizedSsoUserReadsGuard).
      Permission.UnAuthorizedSsoUser,
      Permission.ProjectUser,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    unique: true,
    type: TableColumnType.Slug,
    title: "Slug",
    description: "Friendly globally unique name for your object",
    computed: true,
  })
  @Column({
    nullable: false,
    type: ColumnType.Slug,
    length: ColumnLength.Slug,
    unique: true,
  })
  public slug?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({ type: TableColumnType.ShortText })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: false,
  })
  public paymentProviderPlanId?: string = undefined;

  /*
   * Indexed: Stripe's webhook names a subscription, and the project that
   * holds it is looked up by it (SubscriptionStatusSync, the marketing
   * events), as is each page of the daily reconciliation of subscription
   * statuses (#12352).
   */
  @Index()
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({ type: TableColumnType.ShortText })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: false,
  })
  public paymentProviderSubscriptionId?: string = undefined;

  // Indexed for the same lookups as paymentProviderSubscriptionId.
  @Index()
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({ type: TableColumnType.ShortText })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: false,
  })
  public paymentProviderMeteredSubscriptionId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({ type: TableColumnType.Number })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    unique: false,
  })
  public paymentProviderSubscriptionSeats?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({ type: TableColumnType.Date })
  @Column({
    type: ColumnType.Date,
    nullable: true,
    unique: false,
  })
  public trialEndsAt?: Date = undefined;

  /*
   * Indexed: an invoice's webhook names the customer, and the project is
   * looked up by it - to email the invoice, report a first payment, and
   * bring the subscription statuses up to date (#12352).
   */
  @Index()
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({ type: TableColumnType.ShortText })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: false,
  })
  public paymentProviderCustomerId?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.ProjectOwner, Permission.ManageProjectBilling],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
    ],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    title: "Business Details / Billing Address",
    description:
      "Business legal name, address and any tax information to appear on invoices.",
    example:
      "Acme Corporation\n123 Main Street\nSan Francisco, CA 94102\nTax ID: 12-3456789",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public businessDetails?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.ProjectOwner, Permission.ManageProjectBilling],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
    ],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    title: "Business Country (ISO Alpha-2)",
    description:
      "Two-letter ISO country code for billing address (e.g., US, GB, DE).",
    example: "US",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: false,
  })
  public businessDetailsCountry?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.ProjectOwner, Permission.ManageProjectBilling],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
    ],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    title: "Finance / Accounting Email",
    description:
      "Invoices, receipts and billing related notifications will be sent to these emails in addition to Project Owner. Separate multiple emails with a comma.",
    example: "accounting@example.com, finance@example.com",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public financeAccountingEmail?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SubscriptionStatus),
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: false,
  })
  public paymentProviderSubscriptionStatus?: SubscriptionStatus = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SubscriptionStatus),
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: false,
  })
  public paymentProviderMeteredSubscriptionStatus?: SubscriptionStatus =
    undefined;

  /*
   * When the project's first authorized telemetry billing pass ran: its
   * usage is billed from the next UTC day on. Written once on the payment
   * provider's customer (BillingService.getMeteredBillingStartDate), and kept
   * here once read, so the daily usage report reads it from this row and not
   * from the provider (PayAsYouGoBillingService.getTelemetryBillingStartDate,
   * #12351). Internal, like the owner notice flags: no one reads or writes it
   * through the API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    hideColumnInDocumentation: true,
    type: TableColumnType.Date,
    title: "Metered Billing Starts At",
    description:
      "Internal: when the project's first authorized telemetry billing pass ran, as its payment provider's customer records it. Its telemetry is billed from the next UTC day on.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public meteredBillingStartsAt?: Date = undefined;

  /*
   * Whether the project's payment provider customer has a payment method on
   * file, as the provider last answered, and when that read started
   * (paymentProviderPaymentMethodReadAt). The telemetry admission check
   * answers a Free project from it, rather than every server asking the
   * provider again every minute (PayAsYouGoBillingService, #12353). Kept by
   * every read of the provider's: the billing page's, the live checks before
   * usage is charged, and Stripe's payment method webhooks - a read that
   * started earlier never overwrites one that started later. Null until the
   * first read. Internal: no one reads or writes it through the API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    hideColumnInDocumentation: true,
    type: TableColumnType.Boolean,
    title: "Payment Provider Has Payment Method",
    description:
      "Internal: whether the project's payment provider customer had a payment method on file when it was last read.",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    unique: false,
  })
  public paymentProviderHasPaymentMethod?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    hideColumnInDocumentation: true,
    type: TableColumnType.Date,
    title: "Payment Provider Payment Method Read At",
    description:
      "Internal: when the read of the payment provider that paymentProviderHasPaymentMethod holds started.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public paymentProviderPaymentMethodReadAt?: Date = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    description:
      "The promotion code the project's subscription was started with.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: false,
  })
  public paymentProviderPromoCode?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    // Lazy: User imports Project back (User.sampleProject; see modelTypeThunk).
    modelTypeThunk: () => {
      return User;
    },
    title: "Created by User",
    description:
      "Relation to User who created this object (if this object was created by a User)",
  })
  @ManyToOne(
    () => {
      return User;
    },
    {
      eager: false,
      nullable: true,
      createForeignKeyConstraints: false,
    },
  )
  @JoinColumn({ name: "createdByUserId" })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [Permission.CurrentUser],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public createdByUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    isDefaultValueColumn: true,
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  public isBlocked?: boolean = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ManageProjectBilling,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Boolean,
    isDefaultValueColumn: true,
    title: "Is Feature Flag Monitor Groups Enabled",
    description: "Is Feature Flag Monitor Groups Enabled",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    unique: false,
    default: false,
  })
  public isFeatureFlagMonitorGroupsEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({ type: TableColumnType.SmallPositiveNumber, computed: true })
  @Column({
    type: ColumnType.SmallPositiveNumber,
    nullable: true,
    unique: false,
  })
  public unpaidSubscriptionNotificationCount?: PositiveNumber = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({ type: TableColumnType.Date })
  @Column({
    type: ColumnType.Date,
    nullable: true,
    unique: false,
  })
  public paymentFailedDate?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({ type: TableColumnType.Date })
  @Column({
    type: ColumnType.Date,
    nullable: true,
    unique: false,
  })
  public paymentSuccessDate?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
      // Read by exactly who reads the project (PermissionCatalogueCoverage).
      Permission.SecurityAdmin,
    ],
    update: [],
  })
  @TableColumn({ type: TableColumnType.Number })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    unique: false,
  })
  public workflowRunsInLast30Days?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      // One of the project's sign-in rules, read before the SSO sign-in it requires (UnAuthorizedSsoUserReadsGuard).
      Permission.UnAuthorizedSsoUser,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    isDefaultValueColumn: true,
    defaultValue: false,
    description:
      "When on, the project's members sign in to it with the project's SSO only.",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  @ColumnBillingAccessControl({
    read: PlanType.Free,
    update: PlanType.Scale,
    create: PlanType.Scale,
  })
  public requireSsoForLogin?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      // One of the project's sign-in rules, read before the SSO sign-in it requires (UnAuthorizedSsoUserReadsGuard).
      Permission.UnAuthorizedSsoUser,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ObjectID,
    title: "Require SSO with specific provider",
    description:
      "If set, SSO-enforced login for this project is only satisfied by an SSO token issued by this specific provider id (a Project SSO/OIDC or a Global SSO/OIDC). When null, any trusted SSO provider satisfies enforcement.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public requireSsoWithSsoProviderId?: ObjectID = undefined;

  /*
   * Whether the project manages its people's sign-in with SSO (#9763,
   * Types/SSO/SsoManagedSignIn): while it requires SSO, someone whose every
   * project requires SSO and has this on - master admins aside - sets no
   * password, passkey, security key, authenticator app, backup codes or
   * two-factor authentication in OneUptime. Changed by whoever may require
   * SSO for the project, on the plans that may.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      // One of the project's sign-in rules, read before the SSO sign-in it requires (UnAuthorizedSsoUserReadsGuard).
      Permission.UnAuthorizedSsoUser,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    isDefaultValueColumn: true,
    defaultValue: false,
    title: "Manage Sign-In with SSO",
    description:
      "When on, while the project requires SSO, people whose every project requires SSO and has this on set no password, passkeys or two-factor authentication in OneUptime.",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  @ColumnBillingAccessControl({
    read: PlanType.Free,
    update: PlanType.Scale,
    create: PlanType.Scale,
  })
  public manageSignInWithSso?: boolean = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    description:
      "The most monitors the project may have active, from a plan bought from a reseller. Empty means the plan's own limit.",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    unique: false,
  })
  public activeMonitorsLimit?: number = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    description:
      "The most members the project may have, from a plan bought from a reseller. Empty or 0 means no limit.",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    unique: false,
  })
  public seatLimit?: number = undefined; // this is used for stopping customers from adding more users than their plan allows. For ex: Some enterprise customers have a limit of 100 users. This is used to enforce that limit.

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    hideColumnInDocumentation: true,
    computed: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    unique: false,
  })
  public currentActiveMonitorsCount?: number = undefined;

  /*
   * The active monitor count last written to the project's payment provider
   * (ActiveMonitoringMeteredPlan), kept when it changed. The daily usage
   * report visits a project the provider may still bill monitors for: one
   * whose last monitor went is visited to write 0, if the write made as it
   * went failed (ee MeteredReportVisits, #12340). Null until the first write.
   * Internal: no one reads or writes it through the API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    hideColumnInDocumentation: true,
    type: TableColumnType.Number,
    title: "Payment Provider Active Monitors Count",
    description:
      "Internal: the active monitor count last written to the project's payment provider.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    unique: false,
  })
  public paymentProviderActiveMonitorsCount?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    hideColumnInDocumentation: true,
    computed: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
    unique: false,
  })
  public currentWatchedTablesCount?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    isDefaultValueColumn: true,
    required: true,
    hideColumnInDocumentation: true,
    computed: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 0,
  })
  public incidentCounter?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    isDefaultValueColumn: true,
    required: true,
    hideColumnInDocumentation: true,
    computed: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 0,
  })
  public alertCounter?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    isDefaultValueColumn: true,
    required: true,
    hideColumnInDocumentation: true,
    computed: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 0,
  })
  public scheduledMaintenanceCounter?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    isDefaultValueColumn: true,
    required: true,
    hideColumnInDocumentation: true,
    computed: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 0,
  })
  public incidentEpisodeCounter?: number = undefined;

  /*
   * Numbers AI code-fix tasks only. Chat and investigation runs share the
   * AIRun table but are not tasks, so they never draw from this counter —
   * see AIRunService.onBeforeCreate.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    isDefaultValueColumn: true,
    required: true,
    hideColumnInDocumentation: true,
    computed: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 0,
  })
  public aiRunCounter?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    isDefaultValueColumn: true,
    required: true,
    hideColumnInDocumentation: true,
    computed: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 0,
  })
  public alertEpisodeCounter?: number = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Incident Number Prefix",
    description:
      "Custom prefix for incident numbers (e.g., 'INC-'). If empty, '#' is used. Up to 20 letters, numbers or - _ . / : #, not ending in a digit. Changing it does not renumber incidents that already exist.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public incidentNumberPrefix?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Alert Number Prefix",
    description:
      "Custom prefix for alert numbers (e.g., 'ALT-'). If empty, '#' is used. Up to 20 letters, numbers or - _ . / : #, not ending in a digit. Changing it does not renumber alerts that already exist.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public alertNumberPrefix?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Scheduled Maintenance Number Prefix",
    description:
      "Custom prefix for scheduled maintenance numbers (e.g., 'SM-'). If empty, '#' is used. Up to 20 letters, numbers or - _ . / : #, not ending in a digit. Changing it does not renumber maintenance events that already exist.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public scheduledMaintenanceNumberPrefix?: string = undefined;

  /*
   * The text in front of security case numbers (Utils/Project/NumberPrefix).
   * Cases were numbered CASE-1, CASE-2, ... in every project before a project
   * could choose, so the column starts at CASE- - its database default - for
   * the projects from before it too, and no case's number changes until
   * someone changes the prefix. Cleared, a case number reads #42, as the
   * other kinds' do.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Security Case Number Prefix",
    description:
      "Custom prefix for security case numbers (e.g., 'CASE-', the default). If empty, '#' is used. Up to 20 letters, numbers or - _ . / : #, not ending in a digit. Changing it does not renumber security cases that already exist.",
    defaultValue: SECURITY_CASE_NUMBER_PREFIX,
    example: "SOC-",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    default: SECURITY_CASE_NUMBER_PREFIX,
  })
  public securityCaseNumberPrefix?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Incident Episode Number Prefix",
    description:
      "Custom prefix for incident episode numbers (e.g., 'IE-'). If empty, '#' is used. Up to 20 letters, numbers or - _ . / : #, not ending in a digit. Changing it does not renumber incident episodes that already exist.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public incidentEpisodeNumberPrefix?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    required: false,
    title: "Alert Episode Number Prefix",
    description:
      "Custom prefix for alert episode numbers (e.g., 'AE-'). If empty, '#' is used. Up to 20 letters, numbers or - _ . / : #, not ending in a digit. Changing it does not renumber alert episodes that already exist.",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
  })
  public alertEpisodeNumberPrefix?: string = undefined;

  /*
   * Where incident numbers start (Utils/Project/NextNumber): the next incident
   * gets the higher of this and the one after the highest number given out
   * (incidentCounter), so it moves the numbers on only while no incident has
   * reached it. Set from the Numbering page's Next Number card, the API or
   * Terraform.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    title: "Incident Numbers Start At",
    description:
      "Where incident numbers start: the next incident gets this number if no incident has reached it yet, and later ones count up from it. Use it to carry on from another tool's numbers. A new value must be higher than every incident number used so far, so a number is never used twice. Empty: numbers carry on from the highest one used. Existing incidents keep their numbers.",
    example: 1000,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public incidentNumbersStartAt?: number = undefined;

  /*
   * Where incident episode numbers start (Utils/Project/NextNumber): the next incident episode
   * gets the higher of this and the one after the highest number given out
   * (incidentEpisodeCounter), so it moves the numbers on only while no incident episode has
   * reached it. Set from the Numbering page's Next Number card, the API or
   * Terraform.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    title: "Incident Episode Numbers Start At",
    description:
      "Where incident episode numbers start: the next incident episode gets this number if no incident episode has reached it yet, and later ones count up from it. Use it to carry on from another tool's numbers. A new value must be higher than every incident episode number used so far, so a number is never used twice. Empty: numbers carry on from the highest one used. Existing incident episodes keep their numbers.",
    example: 1000,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public incidentEpisodeNumbersStartAt?: number = undefined;

  /*
   * Where alert numbers start (Utils/Project/NextNumber): the next alert
   * gets the higher of this and the one after the highest number given out
   * (alertCounter), so it moves the numbers on only while no alert has
   * reached it. Set from the Numbering page's Next Number card, the API or
   * Terraform.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    title: "Alert Numbers Start At",
    description:
      "Where alert numbers start: the next alert gets this number if no alert has reached it yet, and later ones count up from it. Use it to carry on from another tool's numbers. A new value must be higher than every alert number used so far, so a number is never used twice. Empty: numbers carry on from the highest one used. Existing alerts keep their numbers.",
    example: 1000,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public alertNumbersStartAt?: number = undefined;

  /*
   * Where alert episode numbers start (Utils/Project/NextNumber): the next alert episode
   * gets the higher of this and the one after the highest number given out
   * (alertEpisodeCounter), so it moves the numbers on only while no alert episode has
   * reached it. Set from the Numbering page's Next Number card, the API or
   * Terraform.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    title: "Alert Episode Numbers Start At",
    description:
      "Where alert episode numbers start: the next alert episode gets this number if no alert episode has reached it yet, and later ones count up from it. Use it to carry on from another tool's numbers. A new value must be higher than every alert episode number used so far, so a number is never used twice. Empty: numbers carry on from the highest one used. Existing alert episodes keep their numbers.",
    example: 1000,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public alertEpisodeNumbersStartAt?: number = undefined;

  /*
   * Where scheduled maintenance event numbers start (Utils/Project/NextNumber): the next scheduled maintenance event
   * gets the higher of this and the one after the highest number given out
   * (scheduledMaintenanceCounter), so it moves the numbers on only while no scheduled maintenance event has
   * reached it. Set from the Numbering page's Next Number card, the API or
   * Terraform.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    title: "Scheduled Maintenance Numbers Start At",
    description:
      "Where maintenance event numbers start: the next maintenance event gets this number if no maintenance event has reached it yet, and later ones count up from it. Use it to carry on from another tool's numbers. A new value must be higher than every maintenance event number used so far, so a number is never used twice. Empty: numbers carry on from the highest one used. Existing maintenance events keep their numbers.",
    example: 1000,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public scheduledMaintenanceNumbersStartAt?: number = undefined;

  /*
   * Where security case numbers start (Utils/Project/NextNumber): the next
   * security case gets the higher of this and the one after the highest
   * number given out (securityCaseCounter), so it moves the numbers on only
   * while no security case has reached it. Set from Security Events >
   * Settings > Numbering's Next Number card, the API or Terraform - a team
   * moving from another SOAR carries on from its case numbers.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    title: "Security Case Numbers Start At",
    description:
      "Where security case numbers start: the next security case gets this number if no security case has reached it yet, and later ones count up from it. Use it to carry on from another tool's numbers. A new value must be higher than every security case number used so far, so a number is never used twice. Empty: numbers carry on from the highest one used. Existing security cases keep their numbers.",
    example: 1000,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public securityCaseNumbersStartAt?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    isDefaultValueColumn: true,
    required: true,
    hideColumnInDocumentation: true,
    computed: true,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 0,
  })
  public securityCaseCounter?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    isDefaultValueColumn: true,
    required: true,
    title: "SMS, Call, and WhatsApp Current Balance",
    description: "Balance in USD for SMS, Call, and WhatsApp",
    defaultValue: 0,
    example: 2500,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 0,
  })
  public smsOrCallCurrentBalanceInUSDCents?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({
    type: TableColumnType.Number,
    isDefaultValueColumn: true,
    required: true,
    title: "Auto Recharge Amount",
    description: "Auto recharge amount in USD for SMS, Call, and WhatsApp",
    defaultValue: 20,
    example: 20,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 20,
  })
  public autoRechargeSmsOrCallByBalanceInUSD?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({
    type: TableColumnType.Number,
    isDefaultValueColumn: true,
    required: true,
    title: "Auto Recharge when current balance falls to",
    description:
      "Auto recharge is triggered when current balance falls to this amount in USD for SMS, Call, and WhatsApp",
    defaultValue: 10,
    example: 10,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 10,
  })
  public autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD?: number = undefined;

  /*
   * The four notification channel switches - SMS, WhatsApp, Telegram and
   * phone calls - are turned on and off by a project owner, a Billing Admin
   * or someone with Manage Billing: every message they send costs money, so
   * switching them is billing. Not a project admin, whose role leaves billing
   * out. Common/Utils/Project/NotificationChannels words who can, and a test
   * holds its list to these four update lists.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.BillingAdmin,
      Permission.ManageProjectBilling,
    ],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable SMS Notifications",
    description: "Enable SMS notifications for this project.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableSmsNotifications?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.BillingAdmin,
      Permission.ManageProjectBilling,
    ],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable WhatsApp Notifications",
    description: "Enable WhatsApp notifications for this project.",
    defaultValue: false,
    example: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableWhatsAppNotifications?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.BillingAdmin,
      Permission.ManageProjectBilling,
    ],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Telegram Notifications",
    description: "Enable Telegram notifications for this project.",
    defaultValue: false,
    example: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableTelegramNotifications?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.BillingAdmin,
      Permission.ManageProjectBilling,
    ],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Call Notifications",
    description: "Enable call notifications for this project.",
    defaultValue: false,
    example: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableCallNotifications?: boolean = undefined;

  /*
   * When an on-call responder has no notification rule matching the rule type and
   * severity of the page being routed to them, OneUptime falls back to whatever
   * verified notification method they do have rather than delivering nothing. Turning
   * this on restores the older behaviour: the execution is marked Error and no
   * notification is attempted.
   *
   * The setting exists for projects that would rather see a loud configuration failure
   * than an unexpected channel being used, and for projects whose responders express
   * deliberate silence some other way. It is off by default because the behaviour it
   * disables is the one that stops pages from being lost. Note that an explicit opt-out
   * rule (UserNotificationRule.isOptOut) already suppresses the fallback for the exact
   * rule type and severity the user asked to be left alone for, so this flag is only
   * needed to opt out project-wide.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Disable On-Call Notification Fallback",
    description:
      "When enabled, a page routed to a responder with no matching notification rule fails instead of falling back to their verified notification methods.",
    defaultValue: false,
    example: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public disableOnCallNotificationFallback?: boolean = undefined;

  /*
   * THE PROJECT'S DEFAULT LADDER (#7449, Types/NotificationRule/
   * PagingLadderDefault): how a member is paged once they verify a way to
   * be reached, by channel - "push and SMS at once, then a call after 5
   * minutes" - instead of every verified method at once. A method of a
   * channel it names gets its rules at its waits in every card; a channel
   * it leaves out gets no on-call rules. Applied as members verify methods
   * and join, it rewrites nobody's rules; an admin applies it to members
   * they pick from On-Call > Readiness (#7450). Empty: every verified
   * method pages at once, as it always did. Refused by ProjectService
   * unless it reads as a default (getPagingLadderDefaultProblem), stored
   * tidied. Read by everyone in the project, as the ladder it is; set by
   * its owners and admins.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Default Paging Ladder",
    description:
      "How a member is paged once they verify a way to be reached: steps of a channel and a wait in minutes. A channel it leaves out gets no on-call rules. It changes nobody's existing rules. Empty: every verified method pages at once.",
    example:
      '[{"channel": "Push", "notifyAfterMinutes": 0}, {"channel": "SMS", "notifyAfterMinutes": 0}, {"channel": "Call", "notifyAfterMinutes": 5}]',
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
    unique: false,
  })
  public defaultPagingLadder?: JSONArray = undefined;

  /*
   * PEOPLE ON CALL NEED A PHONE METHOD (#7449, #1809): when on, On-Call
   * Readiness names every responder with no verified SMS, phone call or
   * WhatsApp number (isMissingRequiredPhoneMethod), Setup health lists
   * them, and a setup reminder asks them to add one. Nobody is locked out
   * and no page is held back: it is a finding, not a gate.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Require Phone Method for On-Call",
    description:
      "When on, On-Call Readiness and Setup health name everyone on an on-call policy who has no verified SMS, phone call or WhatsApp number, and a setup reminder asks them to add one. Nobody is locked out.",
    defaultValue: false,
    example: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    unique: false,
    default: false,
  })
  public requirePhoneMethodForOnCall?: boolean = undefined;

  /*
   * VOICEMAIL ON ON-CALL CALLS (#6594): when on - every project starts so -
   * each on-call call the project's members get through Twilio asks Twilio
   * whether a person or voicemail answered it (answering machine
   * detection, in the background, so a person who answers hears the page at
   * once). A call that voicemail answered counts as not answered, so the
   * page goes on as it does for a missed call, and leaves a short message
   * once the greeting ends. Twilio charges for each answered call it
   * checks, on the account that places it: the project's own Twilio
   * config's, or the OneUptime server's. Off, a call voicemail answers
   * counts as answered, as it always did. Read as on while it is empty.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Detect Voicemail on On-Call Calls",
    description:
      "When on, Twilio checks whether a person or voicemail answered each on-call call. A call voicemail answered counts as not answered, and leaves a short message. Twilio charges for each answered call it checks.",
    defaultValue: true,
    example: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: true,
    unique: false,
    default: true,
  })
  public detectVoicemailOnCalls?: boolean = undefined;

  /*
   * THE VOICE THE PROJECT'S CALLS SPEAK WITH THROUGH THE SERVER'S TWILIO
   * ACCOUNT (#11065, Types/Call/ProjectCallVoice): one of OneUptime's neural
   * voices (Types/Call/CallVoice), read only while the server's master admin
   * lets projects choose (GlobalConfig.letProjectsChooseCallVoice) - never
   * on OneUptime Cloud. Empty, as every project starts, the calls speak with
   * the server's voice. A Twilio config of the project's own has a voice of
   * its own (ProjectCallSMSConfig.twilioCallVoice). ProjectService refuses a
   * voice the list does not hold, and one the server does not offer.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Call Voice",
    description:
      "The voice the project's calls speak with through this server's Twilio account, when the server lets projects choose: a neural Amazon Polly or Google voice. Leave it empty for the server's voice.",
    allowedValues: CALL_VOICE_VALUES,
    example: "Polly.Joanna-Neural",
  })
  @Column({
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
    nullable: true,
    unique: false,
  })
  public callVoice?: string = undefined;

  /*
   * THE PROJECT'S OWN CALL MESSAGE (#12547, Utils/Call/OnCallPageCallMessage):
   * what every on-call page's call says about its incident, alert or
   * episode where it said the title - after the keys, and again with them -
   * filled in from the record: {{title}}, {{severity}},
   * {{resourcesAffected}}, {{state}}, {{number}} and {{description}}. Who
   * calls, the headline, the keys and every answer stay OneUptime's, so a
   * message never moves the keys. Empty, as every project starts, a call
   * says the title. ProjectService refuses a variable no call can say and a
   * message longer than CALL_MESSAGE_TEMPLATE_MAX_LENGTH, and stores a
   * blank one as none.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Call Message",
    description:
      "What on-call calls say about the incident or alert after the keys, in place of its title, with its title, severity, resources affected, state, number and description filled in. Leave it empty to say the title.",
    example: "{{severity}} on {{resourcesAffected}}. {{title}}.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public callMessageTemplate?: string = undefined;

  /*
   * Throttle flag for the owner notification sent when the fallback above is used or
   * when a responder turns out to be unreachable. An incident storm must not turn into a
   * mail storm, so the owners are told once and the flag is cleared on the usual
   * schedule.
   *
   * This is deliberately a new column rather than a reuse of
   * lowCallAndSMSBalanceNotificationSentToOwners: that flag is shared by the SMS, Call
   * and WhatsApp low-balance paths, and setting it here would silently suppress the
   * billing warnings those paths depend on.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    hideColumnInDocumentation: true,
    type: TableColumnType.Boolean,
    title: "On-Call Notification Fallback Used Notification Sent to Owners",
    description:
      "On-Call Notification Fallback Used Notification Sent to Owners",
    defaultValue: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public onCallFallbackUsedNotificationSentToOwners?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable auto recharge for SMS, Call, and WhatsApp balance",
    description:
      "Enable auto recharge for SMS, Call, and WhatsApp balance for this project.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAutoRechargeSmsOrCallBalance?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    hideColumnInDocumentation: true,
    type: TableColumnType.Boolean,
    title: "Low SMS, Call, and WhatsApp Balance Notification Sent to Owners",
    description:
      "Low SMS, Call, and WhatsApp Balance Notification Sent to Owners",
    defaultValue: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public lowCallAndSMSBalanceNotificationSentToOwners?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    hideColumnInDocumentation: true,
    title:
      "Failed SMS, Call, and WhatsApp Balance Charge Notification Sent to Owners",
    description:
      "Failed SMS, Call, and WhatsApp Balance Charge Notification Sent to Owners",
    defaultValue: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public failedCallAndSMSBalanceChargeNotificationSentToOwners?: boolean =
    undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    hideColumnInDocumentation: true,
    type: TableColumnType.Boolean,
    title: "Not Enabled SMS, Call, or WhatsApp Notification Sent to Owners",
    description:
      "Not Enabled SMS, Call, or WhatsApp Notification Sent to Owners",
    defaultValue: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public notEnabledSmsOrCallNotificationSentToOwners?: boolean = undefined;

  // AI Billing Fields

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    isDefaultValueColumn: true,
    required: true,
    title: "AI Current Balance",
    description: "Balance in USD for AI services",
    defaultValue: 0,
    example: 2500,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 0,
  })
  public aiCurrentBalanceInUSDCents?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({
    type: TableColumnType.Number,
    isDefaultValueColumn: true,
    required: true,
    title: "AI Auto Recharge Amount",
    description: "Auto recharge amount in USD for AI services",
    defaultValue: 20,
    example: 20,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 20,
  })
  public autoAiRechargeByBalanceInUSD?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({
    type: TableColumnType.Number,
    isDefaultValueColumn: true,
    required: true,
    title: "AI Auto Recharge when current balance falls to",
    description:
      "Auto recharge is triggered when current balance falls to this amount in USD for AI services",
    defaultValue: 10,
    example: 10,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 10,
  })
  public autoRechargeAiWhenCurrentBalanceFallsInUSD?: number = undefined;

  /*
   * The project's one AI switch. It used to have two companions, "Enable
   * auto-remediation" and "Enable AI command execution"; both were folded
   * into it, so auto-remediation and AI commands on Runners are on exactly
   * when this is. Read with `=== false`: the column is NOT NULL DEFAULT
   * true, so undefined means "not selected", never "off".
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable AI",
    description:
      "Master switch for AI in this project. When disabled, every AI feature stops: Ask AI, investigations, postmortem drafts, auto-remediation and AI commands on Runners.",
    defaultValue: true,
    example: true,
  })
  @Column({
    nullable: false,
    default: true,
    type: ColumnType.Boolean,
  })
  public enableAi?: boolean = undefined;

  /*
   * What the project's team wants OneUptime AI to know about its systems
   * (issue #5198): how they fit together, which service owns which symptom,
   * where the logs are, the words the team uses. Markdown, read first in the
   * system prompt of everything OneUptime AI does for the team - an
   * investigation, a fix, a postmortem draft, a security case's triage, Ask
   * AI - and recorded on each run as what it read (Types/AI/AiContext). At
   * most PROJECT_AI_CONTEXT_MAX_CHARACTERS (ProjectService refuses more).
   *
   * Written by a Project Owner or Project Admin, as the project's other AI
   * settings are. Read by everyone in the project who can see its
   * settings: a run shows what it read to everyone who can see the run,
   * so it is the team's reference material, never a place for secrets.
   * Empty until someone writes it, and a run reads nothing more than it
   * always did.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Markdown,
    title: "AI Context",
    description:
      "Notes for OneUptime AI about your systems: what depends on what, who owns which symptom, where the logs are. Markdown, at most 20,000 characters.",
    example:
      "## Services\n- checkout-api owns the checkout page and depends on payments-db.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Markdown,
  })
  public aiContext?: string = undefined;

  /*
   * The project's own daily limits on OneUptime AI, a ceiling above the
   * incident and alert limits: see Types/AI/ProjectAiDailyLimits. Both are
   * unset (no limit) until someone sets one, and only the people who may
   * turn AI on or off may set them - a project owner, or someone with
   * Manage Billing - since they decide what AI may cost the project. A
   * project is never created with one: new projects have no limits, like
   * every other AI limit.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Daily AI Token Limit",
    description:
      "The most tokens OneUptime AI may use in this project each UTC day, across every AI feature: Ask AI, investigations, postmortem drafts, fix pull requests, insight triage, workflows, runbooks and Slack or Microsoft Teams questions. Once it is reached, new AI work is refused until midnight UTC. The incident and alert daily limits still apply under it. Unset means no limit; a limit is a whole number of at least 1 (to turn AI off, use Enable AI).",
    example: 200000,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public aiDailyTokenLimit?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Daily AI Spend Limit (USD)",
    description:
      "OneUptime Cloud: the most AI credits, in whole US dollars, OneUptime AI may spend in this project each UTC day. Only calls billed to the project's AI credits count, so it never stops AI that runs on the project's own LLM provider. Once it is reached, billed AI work is refused until midnight UTC. Ignored where AI is not billed (self-hosted). Unset means no limit; a limit is at least 1 (to turn AI off, use Enable AI).",
    example: 25,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public aiDailySpendLimitInUSD?: number = undefined;

  /*
   * The project's own limits on each OneUptime AI run (issue #6440): see
   * Types/AI/ProjectAiRunLimits. One setting for every kind of run. All four
   * are unset until someone sets one: no cap on model calls, tool calls or
   * tokens, and the default time limit (Types/AI/AIAgentRunLimits). Like the
   * daily limits, only a project owner or someone with Manage Billing may
   * set them, since they decide what a run may cost.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Model Calls per AI Run",
    description:
      "The most model (LLM) calls one OneUptime AI run may make: an investigation, an Ask AI answer, a Slack or Microsoft Teams answer, a triage, a remediation or a code task. The run answers with what it found when it gets there. Unset means no limit.",
    example: 50,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public aiRunMaxModelCalls?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Tool Calls per AI Run",
    description:
      "The most tool calls (queries, commands, file reads and edits) one OneUptime AI run may make. The run answers with what it found when it gets there. Unset means no limit.",
    example: 200,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public aiRunMaxToolCalls?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Tokens per AI Run",
    description:
      "The most tokens one OneUptime AI run may use, counted as the AI Logs count them. The run stops when it gets there and says so. Unset means no limit.",
    example: 500000,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public aiRunMaxTokens?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "AI Run Time Limit (Minutes)",
    description:
      "How long one OneUptime AI run may take before it answers with what it found. An incident or alert investigation uses its own lane's time limit when that is set. Unset means the default, 120 minutes.",
    example: 60,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public aiRunTimeLimitInMinutes?: number = undefined;

  /*
   * How long one command of a code task may run on a Runner of the
   * project's own (issue #6532): the install, build or test suite the code
   * agent runs to check its change. Unset means the default, 10 minutes
   * (Types/AI/AIAgentRunLimits), at most 120; a command never runs past the
   * run's own time limit either. Beside the run's time limit on the Limits
   * per run card, and changed by the same people.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "AI Command Time Limit (Minutes)",
    description:
      "How long one command a code task runs on a Runner of the project's own may take, such as a slow install, build or test suite: at most 120 minutes, and never past the run's time limit. Unset means the default, 10 minutes.",
    example: 30,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public aiRunCommandTimeLimitInMinutes?: number = undefined;

  /*
   * When each of the two limits above last stopped OneUptime AI: the first
   * time it did on the latest UTC day it did (Types/AI/ProjectAiDailyLimits,
   * PROJECT_AI_DAILY_LIMIT_REACHED_AT_COLUMNS). The conditional UPDATE that
   * writes one, once a day, is what decides the project's owners are emailed
   * (Server/Utils/AI/ProjectAiDailyLimitOwnerNotice), and the investigation
   * catch-up reads them to find the projects whose skipped incidents and
   * alerts may be waiting for the reset. Internal, like the owner notice
   * flags below: no one reads or writes them through the API.
   *
   * Each is indexed where it is set (#12214): every five minutes the
   * catch-up reads the projects one stopped lately, across every project,
   * and with no index that was a read of the whole table. A project no
   * limit ever stopped costs no entry, and a column written once a day at
   * most costs its index next to nothing.
   */
  @Index({ where: '"aiDailyTokenLimitReachedAt" IS NOT NULL' })
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    hideColumnInDocumentation: true,
    type: TableColumnType.Date,
    title: "Daily AI Token Limit Reached At",
    description:
      "Internal: when the project's daily AI token limit last stopped OneUptime AI - the first time on that UTC day. Project Owners are emailed then, once a day.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public aiDailyTokenLimitReachedAt?: Date = undefined;

  @Index({ where: '"aiDailySpendLimitReachedAt" IS NOT NULL' })
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    hideColumnInDocumentation: true,
    type: TableColumnType.Date,
    title: "Daily AI Spend Limit Reached At",
    description:
      "Internal: when the project's daily AI spend limit last stopped OneUptime AI - the first time on that UTC day. Project Owners are emailed then, once a day.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public aiDailySpendLimitReachedAt?: Date = undefined;

  /*
   * When the project's owners were last emailed that its plan stops its API
   * keys or limits its SCIM connections (Server/Utils/Billing/
   * PlanDowngradeOwnerNotice): written when a plan change tells them, and
   * claimed - one conditional UPDATE, only while it is still empty - by the
   * one-time notice to projects that were already below those plans when
   * the cut-off shipped (data migration NotifyOwnersOfStoppedApiKeysAndScim),
   * so no project's owners hear it twice, however often or however many
   * workers run it. Internal, like the owner notice flags above: no one
   * reads or writes it through the API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    hideColumnInDocumentation: true,
    type: TableColumnType.Date,
    title: "Plan Cut-off Notice Sent At",
    description:
      "Internal: when the Project Owners were last emailed that its plan stops its API keys or limits its SCIM connections.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public planCutoffNoticeSentAt?: Date = undefined;

  /*
   * The per-feature AI switches below (this one down to
   * autoArchiveNonActionableExceptions) are ON for projects created from
   * now on, and their column default stays OFF on purpose. ProjectService's
   * onBeforeCreate turns each one on when the create request leaves it
   * unset (every project created in the dashboard), which is why a creator
   * may set them (create ACL): a create that says false keeps false. The
   * column default and defaultValue stay false so existing projects are not
   * switched on (that would start spending their AI budget), and so the
   * generated Terraform provider's static default does not flip existing
   * Terraform-managed projects on their next apply.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Automatic Incident Investigation",
    description:
      "When enabled, OneUptime's AI SRE automatically investigates every new incident and posts a cited root cause analysis to the incident timeline; any auto-remediation for the incident waits until that investigation settles. On for new projects created in OneUptime; projects that existed before keep their setting. Drafting a postmortem when an incident resolves is a separate setting (Enable Automatic Postmortem Draft). Requires AI to be enabled and an LLM provider to be configured.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAutomaticIncidentInvestigation?: boolean = undefined;

  // On for new projects; see enableAutomaticIncidentInvestigation above.
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Automatic Alert Investigation",
    description:
      "When enabled, OneUptime's AI SRE automatically investigates every new alert and posts a cited root cause analysis to the alert timeline. On for new projects created in OneUptime; projects that existed before keep their setting. Requires AI to be enabled and an LLM provider to be configured.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAutomaticAlertInvestigation?: boolean = undefined;

  /*
   * Triaging new security cases: OneUptime AI reads each case a detection
   * opens - its detections and events, threat intel, how unusual its
   * entities' activity is, the OneUptime hosts they are and who owns them -
   * and posts what happened, how likely it is to be real, the priority it
   * deserves and the playbook that fits, to the case's timeline. Read-only:
   * a person still decides the verdict and the priority, and runs the
   * playbook. On for new projects, like investigating new incidents (see
   * enableAutomaticIncidentInvestigation above); a project that existed
   * before keeps it off, so an upgrade spends no AI credits unasked.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Automatic Security Case Triage",
    description:
      "When enabled, OneUptime AI triages every new security case a detection opens: it posts what happened, how likely it is to be real, the priority it deserves and the playbook that fits to the case's timeline. It changes nothing: a person decides the verdict and priority and runs the playbook. On for new projects created in OneUptime; projects that existed before keep their setting. Requires AI to be enabled and an LLM provider to be configured.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAutomaticSecurityCaseTriage?: boolean = undefined;

  /*
   * OneUptime AI working a security case end to end (#10352): after a
   * triage reads a case as Likely Malicious, or when a person presses
   * Respond with AI on it, OneUptime AI takes the case and works its
   * Response Plan within the limits below (securityCaseAi*Mode) - blocks,
   * containment, the code fix, the check that each holds, and the close
   * with a report - through the playbook engine, as a person would
   * (Types/SecurityCase/SecurityCaseAi). On for new projects, like triaging
   * new cases above; a project that existed before keeps it off until an
   * owner turns it on, so an upgrade never lets OneUptime AI change
   * anything unasked.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Automatic Security Case Response",
    description:
      "When enabled, OneUptime AI works each case its triage reads as Likely Malicious, and any case a person asks it to: it takes the case, contains it, checks that each step holds, asks for the fix and closes the case with a report, within what the project's Security Case AI settings allow. Everything it does is on the case's timeline as OneUptime AI's, and can be undone. On for new projects created in OneUptime; projects that existed before keep it off until someone turns it on. Requires AI to be enabled and an LLM provider to be configured.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAutomaticSecurityCaseResponse?: boolean = undefined;

  /*
   * What OneUptime AI may do on a case, one kind of action a column, each
   * Off, Ask or On its own (Types/SecurityCase/SecurityCaseAi's
   * SecurityCaseAiMode). Their database defaults are the recommended ones:
   * they take effect only once enableAutomaticSecurityCaseResponse is on.
   * Setting Edge, Accounts or Hosts to On its own takes a Security Admin's
   * authority (ProjectService stamps who did, securityCaseAiOnItsOwnStamps),
   * and Edge counts as On its own only once stamped.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityCaseAiMode),
    title: "Security Case AI: Case",
    description:
      "What OneUptime AI may do to the case itself - take it, set its priority, mark steps done with their evidence, and move it to Contained once every containment step is verified: Off, Ask or OnItsOwn.",
    defaultValue: SecurityCaseAiMode.OnItsOwn,
    example: SecurityCaseAiMode.OnItsOwn,
  })
  @Column({
    nullable: false,
    default: SecurityCaseAiMode.OnItsOwn,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public securityCaseAiCaseMode?: SecurityCaseAiMode = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityCaseAiMode),
    title: "Security Case AI: Edge",
    description:
      "Whether OneUptime AI may block a case's address at the edge, for at most 24 hours: Off, Ask or OnItsOwn. OnItsOwn takes effect only once a Security Admin confirms it; until then OneUptime AI asks.",
    defaultValue: SecurityCaseAiMode.Ask,
    example: SecurityCaseAiMode.Ask,
  })
  @Column({
    nullable: false,
    default: SecurityCaseAiMode.Ask,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public securityCaseAiEdgeMode?: SecurityCaseAiMode = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityCaseAiMode),
    title: "Security Case AI: Accounts",
    description:
      "Whether OneUptime AI may suspend a case's user or end their sessions, through the project's identity provider connection: Off, Ask or OnItsOwn.",
    defaultValue: SecurityCaseAiMode.Ask,
    example: SecurityCaseAiMode.Ask,
  })
  @Column({
    nullable: false,
    default: SecurityCaseAiMode.Ask,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public securityCaseAiAccountsMode?: SecurityCaseAiMode = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityCaseAiMode),
    title: "Security Case AI: Hosts",
    description:
      "Whether OneUptime AI may contain or isolate a case's host, through the project's EDR connection: Off, Ask or OnItsOwn.",
    defaultValue: SecurityCaseAiMode.Ask,
    example: SecurityCaseAiMode.Ask,
  })
  @Column({
    nullable: false,
    default: SecurityCaseAiMode.Ask,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public securityCaseAiHostsMode?: SecurityCaseAiMode = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityCaseAiMode),
    title: "Security Case AI: Code",
    description:
      "Whether OneUptime AI may ask Fix With AI for a pull request that fixes the route a case's attack reached: Off, Ask or OnItsOwn. A person always merges the pull request.",
    defaultValue: SecurityCaseAiMode.OnItsOwn,
    example: SecurityCaseAiMode.OnItsOwn,
  })
  @Column({
    nullable: false,
    default: SecurityCaseAiMode.OnItsOwn,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public securityCaseAiCodeMode?: SecurityCaseAiMode = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityCaseAiMode),
    title: "Security Case AI: Close",
    description:
      "Whether OneUptime AI may close a case with a verdict and a closing report once every step is done and its detection has been quiet for 24 hours: Off, Ask or OnItsOwn.",
    defaultValue: SecurityCaseAiMode.Ask,
    example: SecurityCaseAiMode.Ask,
  })
  @Column({
    nullable: false,
    default: SecurityCaseAiMode.Ask,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public securityCaseAiCloseMode?: SecurityCaseAiMode = undefined;

  /*
   * Who let each containment kind of OneUptime AI's actions run on its own,
   * and when (Types/SecurityCase/SecurityCaseAi's
   * SecurityCaseAiOnItsOwnStamps): stamped by ProjectService when an owner
   * sets Edge, Accounts or Hosts to On its own, taken away when they set it
   * back. Each containment step OneUptime AI runs without asking carries
   * its kind's stamp, as a playbook step saved with Needs Approval off
   * does. Only OneUptime writes it.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Security Case AI On Its Own Confirmations",
    description:
      "Who set each kind of containment OneUptime AI does on security cases (Edge, Accounts, Hosts) to On its own, and when. Written by OneUptime.",
    serverOwned: ServerOwned.Always,
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public securityCaseAiOnItsOwnStamps?: JSONObject = undefined;

  /*
   * Letting OneUptime AI respond first to a security case (#10353,
   * Types/SecurityCase/SecurityCaseAiHold): a case a detection opens below
   * securityCaseAiHoldBelowPriorityId waits, for at most
   * securityCaseAiHoldMinutes, before anyone is alerted, while OneUptime AI
   * works it (enableAutomaticSecurityCaseResponse). If it contains the case,
   * nobody is alerted and the case's channels get one summary; if it needs a
   * person, everyone is alerted at once, with why and what it did. Off for
   * every project, new ones too: it changes who hears about a case, so a
   * project turns it on.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Let Security Case AI Respond First",
    description:
      "When enabled, a security case a detection opens below the priority in securityCaseAiHoldBelowPriorityId waits, for at most securityCaseAiHoldMinutes, before anyone is alerted, while OneUptime AI works it. If it contains the case, nobody is alerted and the case's Slack and Microsoft Teams rules get one summary; if it needs a person, everyone is alerted at once with why. Takes effect only while OneUptime AI triages new cases and works them end to end.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableSecurityCaseAiRespondsFirst?: boolean = undefined;

  /*
   * The priority OneUptime AI responds first below: a case at it or above
   * alerts people at once. Empty for the project's built-in High priority
   * (SecurityCaseAiHoldPriorities), which a priority that is archived or
   * gone falls back to as well. One of the project's own priorities, which
   * ProjectService checks.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ObjectID,
    title: "Security Case AI Hold Below Priority ID",
    description:
      "The security case priority OneUptime AI responds first below: cases at it or above alert people at once. Empty for the project's built-in High priority.",
    example: "a1b2c3d4-e5f6-7890-abcd-ef1234567890",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public securityCaseAiHoldBelowPriorityId?: ObjectID = undefined;

  /*
   * How long a case OneUptime AI responds first to waits before people are
   * alerted anyway: 10 minutes unless changed, from 1 to 30
   * (getSecurityCaseAiHoldMinutes), which ProjectService checks.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Number,
    title: "Security Case AI Hold Minutes",
    description:
      "How many minutes a security case OneUptime AI responds first to waits at most before people are alerted: a whole number from 1 to 30, 10 unless changed.",
    defaultValue: SECURITY_CASE_AI_HOLD_MINUTES_DEFAULT,
    example: 10,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: SECURITY_CASE_AI_HOLD_MINUTES_DEFAULT,
  })
  public securityCaseAiHoldMinutes?: number = undefined;

  /*
   * Working on new Data Security issues (#10364): when a check opens an
   * issue, or opens one again, OneUptime AI works on it the way the
   * project's Data Security AI rules say - or, with none, analyzes it when
   * it is Critical or High and proposes the rest for one-click approval
   * (Types/DataSecurity/DataSecurityAi). Off, nothing runs on its own; the
   * buttons a person presses (Explain with AI, Fix with AI, Scrub It) still
   * work. On for new projects, like triaging new security cases above; a
   * project that existed before keeps it off, so an upgrade spends no AI
   * credits unasked.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Automatic Data Security AI",
    description:
      "When enabled, OneUptime AI works on every new and reopened Data Security issue the way the project's Data Security AI rules say: with no rule, it analyzes Critical and High issues and proposes the rest for one-click approval. Everything it does is on the issue's timeline and can be undone. Off, nothing runs on its own, and Explain with AI, Fix with AI and Scrub It still work. On for new projects created in OneUptime; projects that existed before keep their setting. Requires AI to be enabled and an LLM provider to be configured.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAutomaticDataSecurityAi?: boolean = undefined;

  /*
   * Opening security cases from entity risk: when what the project's
   * detection rules, threat intel and connected products found about one
   * user, host or address in the last week adds up to
   * securityRiskCaseThreshold, a case opens about it - or the open case
   * about it takes the risk in (Types/SecurityCase/SecurityEntityRisk). On
   * for new projects (ProjectService.applyNewProjectSecurityDefaults); a
   * project that existed before keeps it off until someone turns it on under
   * Security Events > Settings > Risk Scoring, so an upgrade opens no case
   * nobody asked for. Risk scores are kept either way.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Open Security Cases From Entity Risk",
    description:
      "When on, a security case opens about a user, host or IP address whose risk reaches the threshold. On for new projects.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableSecurityRiskCases?: boolean = undefined;

  /*
   * The risk at which an entity's case opens (and its level reads High):
   * 100 by default - two different High findings, or a High and two Medium,
   * about the same entity within a week. A whole number from 10 to 10000;
   * the server refuses anything else.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Number,
    title: "Security Risk Case Threshold",
    description:
      "The risk score at which a case opens about a user, host or IP address: a whole number from 10 to 10000, 100 unless changed.",
    defaultValue: 100,
    example: 100,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 100,
  })
  public securityRiskCaseThreshold?: number = undefined;

  /*
   * Moving a security case to Contained once OneUptime has verified every
   * step that contains it (#10340): the account read back as suspended in
   * the identity provider, the host as isolated in the EDR - a step that
   * only looks done, or a person's tick, never moves the case on its own.
   * The time to contain is recorded and the case's timeline says why. On
   * for every project, those from before it too: nothing moves on less than
   * evidence OneUptime can show.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Mark Security Cases Contained When Verified",
    description:
      "When on, a security case moves to Contained once OneUptime has verified every step that contains it, and its time to contain is recorded. On unless changed.",
    defaultValue: true,
    example: true,
  })
  @Column({
    nullable: false,
    default: true,
    type: ColumnType.Boolean,
  })
  public markSecurityCaseContainedWhenVerified?: boolean = undefined;

  /*
   * The proxies the project's apps sit behind (#10416): a CDN's edge, a
   * load balancer's public addresses (Security Events > Connections, under
   * More settings). Security Events reads the client address one of them
   * forwards in X-Forwarded-For as verified, and blames an attack on it; an
   * address the request only claims is never blamed
   * (Utils/SecurityEvent/ClientAddressTrust). Private, loopback and
   * link-local addresses are trusted without being listed. One address or
   * range a line, at most MAX_TRUSTED_PROXIES, none wider than a proxy's
   * (MIN_TRUSTED_PROXY_PREFIX_LENGTH); the server refuses anything else,
   * and keeps each written one way (NetworkAddressBlock).
   *
   * A Security Admin edits it, as a Project Owner or Admin does (#11049),
   * as they flip the two switches beside it: they run Security Events, and
   * may already block any address or stop protecting one, so the list
   * hands them nothing they could not do. Every change is in the audit log.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.SecurityAdmin,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    title: "Security Trusted Proxies",
    description:
      "The proxies your apps sit behind, such as a CDN or a load balancer: Security Events trusts the client address they forward in X-Forwarded-For. One IP address or range a line. Private addresses are trusted without being listed.",
    example: "203.0.113.0/24",
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public securityTrustedProxies?: string = undefined;

  /*
   * Whether Security Events trusts the public addresses of the project's
   * own application load balancers as proxies (#10546), as it does its
   * Trusted Proxies: an AWS Application or Classic (HTTP) Load Balancer, a
   * Google Cloud Application Load Balancer and an Azure Application Gateway
   * its connected cloud accounts list, each of which adds the client it
   * forwards to X-Forwarded-For. On unless turned off
   * (Server/Utils/SecurityEvent/SecurityOwnLoadBalancers). Never its hosts,
   * nodes or probes, which forward nobody: trusted, whatever ran on them
   * could name any client. A Security Admin may turn it off and on, as a
   * Project Owner or Admin may - which is why the table's update list
   * names them too.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.SecurityAdmin,
    ],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Trust Your Load Balancers",
    description:
      "Whether Security Events trusts the client address your own application load balancers forward. On unless turned off.",
    defaultValue: true,
    example: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: true,
  })
  public securityTrustOwnLoadBalancers?: boolean = undefined;

  /*
   * Whether Security Events trusts an address that is nobody's on the
   * internet - private, loopback, link-local - as a proxy without its being
   * listed (#11389). A proxy that works at the TCP level (HAProxy in mode
   * tcp, nginx's stream module, a Kubernetes Service with
   * externalTrafficPolicy: Cluster) passes on the X-Forwarded-For a client
   * wrote, and at a private address it was trusted, so a client could
   * choose the address an attack is blamed on. Off, a private address is
   * trusted only when it is listed under Trusted Proxies or is one of the
   * project's own load balancers'.
   *
   * Off for a new project, the safe start: ProjectService.onBeforeCreate
   * turns it off when the create request leaves it unset
   * (applyNewProjectSecurityDefaults). The column's own default stays on,
   * so every project from before the switch keeps trusting private
   * addresses as it did - none names its HTTP proxies as attackers
   * overnight - and the generated Terraform provider's static default never
   * flips a Terraform-managed project on its next apply. An address
   * forwarded through a private address nothing vouches for is never
   * blocked automatically, either way
   * (Utils/SecurityEvent/ClientAddressTrust.readUnvouchedForwarding). Set
   * as the switches beside it are, by a Project Owner, a Project Admin or a
   * Security Admin.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.SecurityAdmin,
    ],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Trust Private Addresses",
    description:
      "Whether Security Events trusts private, loopback and link-local addresses as proxies without your listing them. Off for a new project.",
    defaultValue: true,
    example: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: true,
  })
  public securityTrustPrivateAddresses?: boolean = undefined;

  /*
   * When someone put away the notice that the project still trusts every
   * private address as a proxy (#11499). A project from before #11389
   * keeps Private Addresses on, and Security Events' Overview tells the
   * ones who may change it what that risks, once, with one click to
   * Trusted Automatically - until it is off, or someone who may change it
   * dismisses the notice, for the project: it never comes back. Unset while
   * nobody has. Read as the switch is, and written by whom may flip it.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.SecurityAdmin,
    ],
  })
  @TableColumn({
    required: false,
    hideColumnInDocumentation: true,
    type: TableColumnType.Date,
    title: "Private Addresses Notice Dismissed At",
    description:
      "When someone dismissed the notice that Security Events trusts every private address as a proxy. Unset while nobody has.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Date,
  })
  public securityPrivateAddressesNoticeDismissedAt?: Date = undefined;

  /*
   * Whether the project's web servers' access logs end with the
   * X-Forwarded-For header, as nginx's main format does (#10548): Security
   * Events then reads a combined log line's last quoted field as the one
   * its trusted proxy forwarded (Utils/SecurityEvent/LogParsers/
   * WebAttackLogParser). Off unless turned on: a line cannot say what its
   * fields are, and a server that does not escape quotes lets a request's
   * user agent add a field to a plain combined line. Set as the switch
   * beside it is.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.SecurityAdmin,
    ],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Access Logs End With X-Forwarded-For",
    description:
      "Whether your access logs end with X-Forwarded-For, as nginx's main format does, so the client a trusted proxy forwarded is read. Off unless turned on.",
    defaultValue: false,
    example: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public securityReadAccessLogForwardedFor?: boolean = undefined;

  /*
   * The format the project's web servers write their access logs in, when
   * it gives it (#11048): an nginx log_format, as nginx.conf writes it -
   * the directive, or its strings - or a known one it picked on Access
   * Logs (nginx's main, ingress-nginx's upstreaminfo). Security Events then
   * reads each line in that format field by field, X-Forwarded-For from
   * wherever $http_x_forwarded_for is, only behind a proxy the project
   * trusts; a line not in it is read as before
   * (Utils/SecurityEvent/LogParsers/AccessLogFormat). Kept as given, at most
   * MAX_ACCESS_LOG_FORMAT_LENGTH; the server refuses one it cannot read a
   * line by, with why. Set as the switch beside it is, by a Project Owner,
   * a Project Admin or a Security Admin.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.SecurityAdmin,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.VeryLongText,
    title: "Access Log Format",
    description:
      "The nginx log_format your web servers write their access logs in, so Security Events reads X-Forwarded-For wherever the format puts it. Empty unless given.",
    example:
      'log_format main \'$remote_addr - $remote_user [$time_local] "$request" $status $body_bytes_sent "$http_referer" "$http_user_agent" "$http_x_forwarded_for" $request_time\';',
  })
  @Column({
    type: ColumnType.VeryLongText,
    nullable: true,
  })
  public securityAccessLogFormat?: string = undefined;

  /*
   * The most automatic blocks the project's automatic response policies
   * make in an hour (#10746, Security Events > Playbooks > Automatic
   * Response, under More settings): past it they stop blocking and page the
   * project's security owners. 50 unless changed, a whole number from 1 to
   * 500 (Types/SecurityAutomaticResponse/SecurityAutomaticResponsePolicy);
   * the server refuses anything else. A Security Admin sets it, as they turn
   * the policies on - the one Project column they may change, which is why
   * the table's update list names them too.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.SecurityAdmin,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.SecurityAdmin,
    ],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Number,
    title: "Automatic Response Hourly Limit",
    description:
      "The most automatic blocks the project's automatic response policies make in an hour: a whole number from 1 to 500, 50 unless changed. Past it, they stop blocking and page the project's security owners.",
    defaultValue: 50,
    example: 50,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 50,
  })
  public securityAutomaticResponseMaxBlocksPerHour?: number = undefined;

  /*
   * Fixing new incidents and alerts automatically (auto-remediation): the
   * master switches, one per kind of signal, as investigation has. OFF for
   * every project, new ones included, and on purpose not among the switches
   * a new project starts with on (ProjectService NEW_PROJECT_AI_DEFAULT_COLUMNS):
   * investigating only reads, while a fix changes production systems, so
   * nothing is fixed until someone turns this on. With it on, OneUptime AI
   * fixes each new signal on the Kubernetes clusters and infrastructure it
   * is linked to (as each one's AI agent page allows), and Auto Remediation
   * Rules - when there are any - narrow which signals are fixed and how.
   *
   * A pull request is one of the ways OneUptime AI fixes - a fix in the
   * code, or the telemetry an investigation lacked - so it opens only while
   * this is on, and each auto remediation rule says whether it opens them
   * (AutoRemediationRule.openCodeFixPullRequests and
   * openTelemetryPullRequests, both on by default; on too with no rule -
   * Types/AI/AutomaticFixPullRequests). They were two switches of the
   * project's, under this one, until they moved into the rules.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Automatic Incident Remediation",
    description:
      "When enabled, OneUptime fixes new incidents automatically: OneUptime AI fixes each one on the Kubernetes clusters and infrastructure it is linked to, the way each one's AI agent page allows, and AI rules - when there are any - choose which incidents are fixed, which runbooks run and whether a person approves first. Off by default, for new projects too. Any AI investigation of the incident settles first. Requires AI to be enabled. Fix and telemetry pull requests open only while this is on, as each AI Rule says (openCodeFixPullRequests, openTelemetryPullRequests - on by default, and on with no rule).",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAutomaticIncidentRemediation?: boolean = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Automatic Alert Remediation",
    description:
      "When enabled, OneUptime fixes new alerts automatically: OneUptime AI fixes each one on the Kubernetes clusters and infrastructure it is linked to, the way each one's AI agent page allows, and AI rules - when there are any - choose which alerts are fixed, which runbooks run and whether a person approves first. Off by default, for new projects too. Any AI investigation of the alert settles first. Requires AI to be enabled. Fix and telemetry pull requests open only while this is on, as each AI Rule says (openCodeFixPullRequests, openTelemetryPullRequests - on by default, and on with no rule).",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAutomaticAlertRemediation?: boolean = undefined;

  /*
   * Two people approve a riskier fix (#6148's follow-up, which #5519
   * proposed): with this on, a fix OneUptime AI proposes that holds a
   * riskier change (a RiskyWrite command, on a Kubernetes cluster or on a
   * resource, a cloud account included) runs only once two different people
   * approve it - on the incident's or alert's AI card, or from the fix's
   * Slack or Microsoft Teams message. The first approval is recorded on the
   * fix (AutoRemediationSuggestion.firstApprovedBy*), and the second, by
   * someone else, runs it. RemediationApproval.approve decides it on the
   * server, so every way to approve reaches the same rule.
   *
   * Off by default, for new projects too, and never among the switches a
   * new project starts with on: a team that wants it turns it on. It is a
   * rule on who approves, not an AI feature - Enable AI stays the one
   * switch that turns OneUptime AI on and off. Project owners and admins
   * change it, as they change whether new incidents and alerts are fixed.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Require Two Approvals for Riskier Fixes",
    description:
      "When enabled, a fix OneUptime AI proposes that holds a riskier change runs only once two different people approve it. Off by default.",
    defaultValue: false,
    example: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public requireTwoApprovalsForRiskierFixes?: boolean = undefined;

  /*
   * Drafting a postmortem when an incident resolves used to ride on
   * enableAutomaticIncidentInvestigation. It is its own switch now, on for
   * new projects like the rest. The migration that added it copied each
   * existing project's investigation flag into it, so nothing changed for
   * projects that already had the behaviour.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Automatic Postmortem Draft",
    description:
      "When enabled, OneUptime's AI SRE drafts a postmortem from the incident's timeline and telemetry when an incident is resolved, for a human to review and edit. It never overwrites a postmortem that already exists. On for new projects created in OneUptime; projects that existed before keep their setting. Requires AI to be enabled and an LLM provider to be configured.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAutomaticPostmortemDraft?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Acknowledge Linked Alerts When Incident Is Acknowledged",
    description:
      "When enabled, acknowledging an incident also acknowledges every alert linked to it. This stops those alerts' on-call escalations, and their reminders only when the alert reminder rule is set to stop on Acknowledged. Alerts linked to an incident that is already acknowledged are acknowledged as they are linked. On for new projects created in OneUptime; projects that existed before keep their setting.",
    defaultValue: true,
    example: true,
  })
  /*
   * On by default (1797300000000-TurnOnLinkedAlertSwitchesByDefault): a new
   * project's alerts follow their incident. The migration only changes the
   * column default, so projects that existed before keep what they had - an
   * untouched switch and a deliberate "off" look the same in the table.
   */
  @Column({
    nullable: false,
    default: true,
    type: ColumnType.Boolean,
  })
  public acknowledgeLinkedAlertsWhenIncidentAcknowledged?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Resolve Linked Alerts When Incident Is Resolved",
    description:
      "When enabled, resolving an incident also resolves every alert linked to it, except alerts that are still linked to another incident that is not resolved yet. Alerts linked to an incident that is already resolved are resolved as they are linked. On for new projects created in OneUptime; projects that existed before keep their setting.",
    defaultValue: true,
    example: true,
  })
  // On by default, like the acknowledge switch above.
  @Column({
    nullable: false,
    default: true,
    type: ColumnType.Boolean,
  })
  public resolveLinkedAlertsWhenIncidentResolved?: boolean = undefined;

  /*
   * Opt-in reverse sync (Incidents -> Settings -> Linked Alerts): when on,
   * once every alert linked to an open incident has reached the project's
   * Resolved alert state (triggered as a linked alert resolves, never on
   * unlink or delete), the incident is resolved automatically. Off by
   * default so customer-facing incidents on status pages are never resolved
   * unexpectedly by a flapping monitor.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Resolve Incident When All Linked Alerts Are Resolved",
    description:
      "When enabled, an open incident with linked alerts is resolved automatically once every alert linked to it is resolved. Off by default, because resolving an incident can also update status pages and notify subscribers.",
    defaultValue: false,
    example: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public resolveIncidentWhenAllLinkedAlertsResolved?: boolean = undefined;

  /*
   * Whether an incident can be in only one incident episode (Incidents ->
   * Settings -> Episode Membership). Off by default: an incident can be in
   * several, as it always could. On, every way an incident joins an episode refuses one
   * that is in another episode already - an episode's Add Incidents, the
   * lists' Add to Existing / New Episode, the API, workflows, Terraform and
   * the grouping rules (Common/Types/Episode/EpisodeSingleMembership). It
   * removes nobody from an episode: an incident that was in several before
   * stays in them.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Limit Incidents to One Episode",
    description:
      "When enabled, an incident can be in only one incident episode: adding an incident that is already in an episode to another one is refused, by hand, through the API, workflows and grouping rules alike. Remove it from its episode first to move it. Incidents that are already in several episodes stay in them. Off by default.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public limitIncidentsToOneEpisode?: boolean = undefined;

  /*
   * The same for alerts and alert episodes (Alerts -> Settings -> Episode
   * Membership).
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Limit Alerts to One Episode",
    description:
      "When enabled, an alert can be in only one alert episode: adding an alert that is already in an episode to another one is refused, by hand, through the API, workflows and grouping rules alike. Remove it from its episode first to move it. Alerts that are already in several episodes stay in them. Off by default.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public limitAlertsToOneEpisode?: boolean = undefined;

  /*
   * Whether "Notify Status Page Subscribers" starts ticked when someone
   * declares an incident (Incidents -> Settings -> Subscriber Notifications,
   * issue #7606; Common/Types/StatusPage/NewIncidentSubscriberNotificationDefault).
   * On for every project, existing and new, as the box always started, so
   * nothing changes until an owner or admin turns it off. It moves only
   * where the Declare New Incident box starts: the incident records what the
   * person declaring leaves it at. Incidents people declare where no box
   * asks - from Slack or Microsoft Teams, or through OneUptime AI - follow
   * it as the box would have started; incidents created by monitors, the
   * API or workflows keep their own value.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Notify Status Page Subscribers of New Incidents by Default",
    description:
      "Whether the Notify Status Page Subscribers box starts ticked when someone declares an incident in the dashboard, Slack or Microsoft Teams. When enabled, status page subscribers are notified of a new incident unless the person declaring it unticks the box. When disabled, the box starts unticked and subscribers are notified only if it is ticked. Incidents declared by OneUptime AI, where nothing asks, follow it too: while it is disabled they are declared without notifying. Incidents created by monitors, the API and workflows are not affected: each keeps its own Notify Status Page Subscribers value. On by default.",
    defaultValue: true,
    example: false,
  })
  @Column({
    nullable: false,
    default: true,
    type: ColumnType.Boolean,
  })
  public notifyStatusPageSubscribersOfNewIncidentsByDefault?: boolean =
    undefined;

  /*
   * Whether an incident someone declares by hand starts acknowledged
   * (Incidents -> Settings -> Incident State, issue #11137;
   * Common/Types/Incident/IncidentDeclaredByHandStart). Off for every
   * project, existing and new, so nothing pages any less until an owner or
   * admin turns it on. On, an incident declared in the dashboard, Slack or
   * Microsoft Teams starts in the project's acknowledged state when no state
   * is picked for it, by the person or its template, and it pages no on-call
   * policy: whoever declares it is on it. One that pages a policy starts in
   * the created state, so the policy pages. Incidents created by monitors,
   * rules, the API and workflows are not affected.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Start Incidents Declared by Hand Acknowledged",
    description:
      "Whether an incident someone declares in the dashboard, Slack or Microsoft Teams starts acknowledged, since whoever declares it is already on it. When enabled, such an incident starts in the project's acknowledged state, so no one is paged, unless a state is picked for it (by the person or its template) or it pages an on-call policy: then it starts as it always did. On-call rules do not page an incident that starts acknowledged. Incidents created by monitors, rules, the API and workflows are not affected. Off by default.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public startIncidentsDeclaredByHandAcknowledged?: boolean = undefined;

  /*
   * Whether an open incident someone declares by hand must pick at least one
   * on-call policy (Incidents -> Settings -> Fields & Workflow -> On-Call
   * Policy, issue #11488; Common/Types/Incident/IncidentOnCallPolicyRequirement).
   * Off for every project, existing and new, so nothing blocks existing flows
   * until an owner or admin turns it on. Turning it on needs at least one
   * active (unarchived) on-call policy in the project. On, an incident
   * declared in the dashboard, Slack or Microsoft Teams that starts open
   * (pages on-call) must select at least one on-call policy (or use a
   * template that sets one); recording an already acknowledged or resolved
   * incident leaves it optional, and incidents created by monitors, rules,
   * the API and workflows are not affected.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Require On-Call Policy When Declaring Incident",
    description:
      "Whether anyone declaring an open incident in the dashboard, Slack or Microsoft Teams must select at least one on-call policy. When enabled, open incidents declared by hand are refused unless at least one on-call policy is picked (or set by the template). Incidents that start acknowledged or resolved, and incidents created by monitors, rules, the API and workflows, are not affected. Off by default. Turning it on needs at least one active on-call policy.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public requireOnCallPolicyWhenDeclaringIncident?: boolean = undefined;

  /*
   * The layout every network topology map in the project opens on (issue
   * #5378): one of the ids in Types/NetworkDevice/NetworkTopologyLayout. A
   * Project Owner or Admin sets it from the map itself (Map options ->
   * Arrange the map -> Make default for everyone); anyone may still switch
   * layouts while they look, and the map opens on this one again next time.
   * Empty: each map opens on its own default, as it always did - Automatic
   * for every device, By network layer for one site. Free text, refused by
   * ProjectService unless it names a layout, and read through
   * NetworkTopologyLayoutUtil.parse.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: NETWORK_TOPOLOGY_LAYOUTS,
    title: "Default Network Topology Layout",
    description:
      "The layout network topology maps open on: force, tiered, radial, star or parentChild. Empty: Automatic for all devices, By network layer for a site.",
    example: "parentChild",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public defaultNetworkTopologyLayout?: string = undefined;

  /*
   * How long a device the project's switches, routers and network
   * controllers saw stays on the Discovered Devices list once nothing sees
   * it any more (issue #6389, Types/NetworkDevice/DiscoveredDeviceRetention):
   * in days, one of the choices that module lists, or 0 to keep every
   * device. A monitored device, a classified one and one a person added or
   * changed always stay. A Project Owner or Admin sets it on Network ->
   * Topology -> Discovered Devices, under More settings; refused by
   * ProjectService unless it is one of the choices or 0. A project made
   * before it existed starts at the default, as a new one does.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Number,
    title: "Discovered Device Retention (Days)",
    description:
      "Days a discovered device stays once no longer seen: 7, 14, 30, 60, 90, 180 or 365, or 0 to keep all. Monitored and classified devices always stay.",
    defaultValue: DEFAULT_DISCOVERED_DEVICE_RETENTION_IN_DAYS,
    example: 30,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: DEFAULT_DISCOVERED_DEVICE_RETENTION_IN_DAYS,
  })
  public discoveredDeviceRetentionInDays?: number = undefined;

  /*
   * How long a resolved incident stays (issue #6903,
   * Types/Retention/ResolvedRecordRetention): in days, one of the choices
   * that module lists, or 0 to keep every incident - where every project
   * starts, so an upgrade deletes nothing. Once an incident has been
   * resolved for longer, the Workers job Incident:DeleteResolvedIncidents
   * deletes it with everything it carries (Server/Utils/Retention/
   * ResolvedRecordRetention says what stays however old it is), and its
   * episode once none of the episode's incidents are left. A Project Owner
   * or Admin sets it on Incidents -> Settings -> Data Retention; refused by
   * ProjectService unless it is one of the choices or 0.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Number,
    title: "Incident Retention (Days)",
    description:
      "Days a resolved incident is kept once resolved: 30, 60, 90, 180, 365, 730 or 1095, or 0 to keep every incident (the default). Incidents that are not resolved are never deleted.",
    defaultValue: DEFAULT_RESOLVED_RECORD_RETENTION_IN_DAYS,
    example: 365,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: DEFAULT_RESOLVED_RECORD_RETENTION_IN_DAYS,
  })
  public incidentRetentionInDays?: number = undefined;

  /*
   * Whether an incident whose postmortem is completed - in the project's
   * Completed postmortem status - stays however long ago it was resolved,
   * whatever incidentRetentionInDays says (issue #6903). On by default. A
   * postmortem that is only drafted, by a person or by OneUptime AI, does
   * not keep its incident: with AI drafting one for every resolved incident,
   * that would keep them all.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Keep Incidents With a Completed Postmortem",
    description:
      "When on (the default), an incident whose postmortem is completed is never deleted by the incident retention, however long ago it was resolved.",
    defaultValue: DEFAULT_KEEP_INCIDENTS_WITH_COMPLETED_POSTMORTEM,
    example: true,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: DEFAULT_KEEP_INCIDENTS_WITH_COMPLETED_POSTMORTEM,
  })
  public keepIncidentsWithCompletedPostmortem?: boolean = undefined;

  /*
   * Which postmortem statuses keep an incident while
   * keepIncidentsWithCompletedPostmortem is on (issue #6945): their ids,
   * or empty - where every project starts - for the project's Completed
   * status, as before. A Project Owner or Admin adds the project's own
   * statuses (a "Published" below Completed) on Incidents -> Settings ->
   * Data Retention. Chosen, not worked out from where a status sits: the
   * statuses at and below Completed all count as done, and "Not Needed" is
   * one of them (Types/Retention/ResolvedRecordRetention says why).
   * ProjectService refuses an empty list, and any id that is not one of
   * the project's postmortem statuses.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Postmortem Statuses That Keep an Incident",
    description:
      "The ids of the postmortem statuses whose incidents the incident retention never deletes while Keep Incidents With a Completed Postmortem is on. Empty (the default) is the project's Completed status.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public keepIncidentsInPostmortemStatusIds?: Array<string> = undefined;

  /*
   * How long a resolved alert stays (issue #6903), as
   * incidentRetentionInDays is for incidents: one of the choices, or 0 to
   * keep every alert - the default. Deleted by the Workers job
   * Alert:DeleteResolvedAlerts; an alert linked to an incident stays as long
   * as the incident does. A Project Owner or Admin sets it on Alerts ->
   * Settings -> Data Retention.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Number,
    title: "Alert Retention (Days)",
    description:
      "Days a resolved alert is kept once resolved: 30, 60, 90, 180, 365, 730 or 1095, or 0 to keep every alert (the default). Alerts that are not resolved are never deleted.",
    defaultValue: DEFAULT_RESOLVED_RECORD_RETENTION_IN_DAYS,
    example: 90,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: DEFAULT_RESOLVED_RECORD_RETENTION_IN_DAYS,
  })
  public alertRetentionInDays?: number = undefined;

  /*
   * The columns each of the project's lists shows, and their order, for
   * everyone who has not chosen columns of their own for it: a list's key
   * (a ModelTable's userPreferencesKey) to { order, hidden } column ids
   * (Types/Table/DefaultTableColumns). A Project Owner or Admin sets a
   * list's from its Customize Columns ("Show these columns to everyone in
   * this project"); a person's own choice wins over it, and Reset to
   * default brings them back to it. Empty: every list shows its own
   * columns, as it always did. Refused by ProjectService unless it reads as
   * layouts, and read through DefaultTableColumnsUtil.parse. It comes with
   * the project list the Dashboard reads as it starts, so a list draws the
   * project's columns from its first paint.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Default Table Columns",
    description:
      "The columns each list shows, and their order, for everyone in the project who has not chosen their own: a list's key to its column ids in order and the ones hidden. Empty: every list shows its own columns.",
    example:
      '{"incidents-table": {"order": ["incidentNumber", "title", "currentIncidentState"], "hidden": ["labels"]}}',
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
    unique: false,
  })
  public defaultTableColumns?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable AI Insights",
    description:
      "When enabled, OneUptime AI continuously watches this project's telemetry with deterministic statistical sensors (error-log spikes, exception novelty and spikes, trace-latency regressions, week-over-week metric drift) and files quiet Insights — never pages, never opens incidents. Each new insight also gets a budgeted, read-only AI triage analysis when an LLM provider is configured. On for new projects created in OneUptime; projects that existed before keep their setting.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAiInsights?: boolean = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Insight Fix Tasks",
    description:
      "When enabled, insights whose deterministic evidence points at code (new or spiking exceptions with a resolvable repository, trace-latency regressions with span-tree findings) automatically queue an AI agent task that opens a pull request with a proposed fix, ready for review. Honors any open-PR cap set on the repository. Pull requests are always human-reviewed — nothing merges automatically. Off by default for new projects so opening pull requests stays opt-in; projects that already turned it on keep it on.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableInsightFixTasks?: boolean = undefined;

  /*
   * Profiles → AI → Settings: "Find slow code". On by default for every
   * project (existing and new): once an hour OneUptime reads each service's
   * profiles for functions of its own code that take a large or growing
   * share of its time and files each as an insight in Profiles → AI →
   * Insights (read-only — changes no code). When AI is enabled, OneUptime AI
   * also looks into each finding. Opening pull requests automatically is
   * controlled separately by enableAutomaticProfileRemediation (off by
   * default).
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Profile Insights",
    description:
      "When enabled, OneUptime reads each service's profiles once an hour for functions of its own code that take a large or growing share of its time and files each as an insight in Profiles → AI → Insights. Read-only — never changes code or opens pull requests. When AI is enabled, OneUptime AI also looks into each finding as your Profile AI rules say. On by default.",
    defaultValue: true,
    example: true,
  })
  @Column({
    nullable: false,
    default: true,
    type: ColumnType.Boolean,
  })
  public enableProfileInsights?: boolean = undefined;

  /*
   * Profiles → AI → Settings: "Fix slow code with pull requests". While both
   * this and enableProfileInsights are on, OneUptime AI opens a pull request
   * that makes each slow function it found faster - in a connected
   * repository, on the Runner that repository picks, never merged. Profile
   * AI rules (AutoRemediationRule with triggerEntityType Profile), when
   * there are any, narrow which services' slow code is fixed and how
   * (Types/AI/TelemetryAi). Off by default (for new projects too) so opening
   * pull requests stays opt-in; projects that already turned it on keep it
   * on. Enable AI turns it off with everything else.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Automatic Profile Remediation",
    description:
      "When enabled alongside Enable Profile Insights, OneUptime AI opens pull requests to make slow functions found in your profiles faster, in a repository connected in Code. Pull requests are never merged automatically, and honor the repository's open pull request cap. Profile AI rules, when there are any, choose which services' slow code is worked on, whether a person approves the pull request first, and which repositories and LLM provider are used. Off by default for new projects so opening pull requests stays opt-in; projects that already turned it on keep it on. Requires AI to be enabled.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAutomaticProfileRemediation?: boolean = undefined;

  /*
   * Traces → AI → Settings: "Find slow and failing operations". On by
   * default for every project (existing and new): once an hour OneUptime
   * reads each service's traces for slow operations, failing operations and
   * missing tracing (Utils/Traces/TraceInsight) and files each as an insight
   * in Traces → AI → Insights (read-only — changes no code). When AI is
   * enabled, OneUptime AI also looks into each finding. Opening pull
   * requests automatically is controlled separately by
   * enableAutomaticTraceRemediation (off by default).
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Trace Insights",
    description:
      "When enabled, OneUptime reads each service's traces once an hour for operations that are slow, operations that fail, and operations or services whose traces cannot say why, and files each as an insight in Traces → AI → Insights. Read-only — never changes code or opens pull requests. When AI is enabled, OneUptime AI also looks into each finding as your Trace AI rules say. On by default.",
    defaultValue: true,
    example: true,
  })
  @Column({
    nullable: false,
    default: true,
    type: ColumnType.Boolean,
  })
  public enableTraceInsights?: boolean = undefined;

  /*
   * Traces → AI → Settings: "Fix slow and failing operations with pull
   * requests". While both this and enableTraceInsights are on, OneUptime AI
   * opens a pull request that fixes the code or adds the tracing it lacks -
   * in a connected repository, on the Runner that repository picks, never
   * merged. A failing operation's pull request opens on its own only once
   * the investigation found the code at fault. Trace AI rules
   * (AutoRemediationRule with triggerEntityType Trace), when there are any,
   * narrow which services' problems are fixed and how (Types/AI/TelemetryAi).
   * Off by default (for new projects too) so opening pull requests stays
   * opt-in; projects that already turned it on keep it on. Enable AI turns
   * it off with everything else.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Automatic Trace Remediation",
    description:
      "When enabled alongside Enable Trace Insights, OneUptime AI opens pull requests that fix slow or failing operations or add missing tracing, in a repository connected in Code. A failing operation's pull request opens on its own only once the investigation finds the code at fault. Pull requests are never merged automatically, and honor the repository's open pull request cap. Trace AI rules, when there are any, choose which services' problems are worked on, whether a person approves the pull request first, and which repositories and LLM provider are used. Off by default for new projects so opening pull requests stays opt-in; projects that already turned it on keep it on. Requires AI to be enabled.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAutomaticTraceRemediation?: boolean = undefined;

  /*
   * Exceptions → AI → Settings: "Find new and rising exceptions". On by
   * default for every project (existing and new): every 15 minutes OneUptime
   * looks for new exceptions, rising exceptions, and services whose
   * exceptions carry no stack trace (Utils/Exceptions/ExceptionInsight) and
   * files each as an insight in Exceptions → AI → Insights (read-only —
   * changes no code). When AI is enabled, OneUptime AI also looks into each
   * finding. Opening pull requests automatically is controlled separately by
   * enableAutomaticExceptionRemediation (off by default).
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Exception Insights",
    description:
      "When enabled, OneUptime looks every 15 minutes for new exceptions, exceptions that suddenly happen far more often than usual, and services whose exceptions carry no stack trace, and files each as an insight in Exceptions → AI → Insights. Read-only — never changes code or opens pull requests. When AI is enabled, OneUptime AI also looks into each finding as your Exception AI rules say. While this is off, new and spiking exceptions are left to AI Insights' own settings. On by default.",
    defaultValue: true,
    example: true,
  })
  @Column({
    nullable: false,
    default: true,
    type: ColumnType.Boolean,
  })
  public enableExceptionInsights?: boolean = undefined;

  /*
   * Exceptions → AI → Settings: "Fix new and rising exceptions with pull
   * requests". While both this and enableExceptionInsights are on, OneUptime
   * AI opens a pull request in a connected repository, on the Runner that
   * repository picks, never merged: one that fixes the code when the
   * investigation finds the code at fault, one that improves how the code
   * handles an expected error, or one that makes a service record stack
   * traces (Utils/Exceptions/ExceptionInsight). Exception AI rules
   * (AutoRemediationRule with triggerEntityType Exception), when there are
   * any, narrow which services' exceptions are fixed and how
   * (Types/AI/TelemetryAi). Off by default (for new projects too) so opening
   * pull requests stays opt-in; projects that already turned it on keep it
   * on. Enable AI turns it off with everything else.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Automatic Exception Remediation",
    description:
      "When enabled alongside Enable Exception Insights, OneUptime AI opens pull requests in a repository connected in Code: one that fixes the code when the investigation finds the code at fault, one that improves how the code handles an expected error such as invalid input, or one that makes the service record stack traces. An exception's pull request opens only for an exception raised in your own code. Pull requests are never merged automatically, and honor the repository's open pull request cap. Exception AI rules, when there are any, choose which services' exceptions are worked on, whether a person approves the pull request first, and which repositories and LLM provider are used. Off by default for new projects so opening pull requests stays opt-in; projects that already turned it on keep it on. Requires AI to be enabled.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAutomaticExceptionRemediation?: boolean = undefined;

  /*
   * Metrics → AI → Settings: "Find metric problems and missing metrics". On
   * by default for every project (existing and new): once an hour OneUptime
   * reads each hour's metrics for attributes that take too many values,
   * histograms whose buckets do not fit their values, and busy services that
   * send no metrics for their requests (Utils/Metrics/MetricInsight) and
   * files each as an insight in Metrics → AI → Insights (read-only — changes
   * no code). When AI is enabled, OneUptime AI also looks into each finding.
   * Opening pull requests automatically is controlled separately by
   * enableAutomaticMetricRemediation (off by default).
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Metric Insights",
    description:
      "When enabled, OneUptime reads each hour's metrics for attributes that take too many values (and metric names with IDs in them), for histograms whose buckets do not fit their values, and for busy services that send traces but no metrics for their requests, and files each as an insight in Metrics → AI → Insights. Read-only — never changes code or opens pull requests. When AI is enabled, OneUptime AI also looks into each finding as your Metric AI rules say. On by default.",
    defaultValue: true,
    example: true,
  })
  @Column({
    nullable: false,
    default: true,
    type: ColumnType.Boolean,
  })
  public enableMetricInsights?: boolean = undefined;

  /*
   * Metrics → AI → Settings: "Improve metrics and add missing ones with pull
   * requests". While both this and enableMetricInsights are on, OneUptime AI
   * opens a pull request that improves the metric or adds the missing ones -
   * in a connected repository, on the Runner that repository picks, never
   * merged. Metric AI rules (AutoRemediationRule with triggerEntityType
   * Metric), when there are any, narrow which services' problems are fixed
   * and how (Types/AI/TelemetryAi). Off by default (for new projects too) so
   * opening pull requests stays opt-in; projects that already turned it on
   * keep it on. Enable AI turns it off with everything else.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Automatic Metric Remediation",
    description:
      "When enabled alongside Enable Metric Insights, OneUptime AI opens pull requests that improve metrics or add missing ones, in a repository connected in Code. Pull requests are never merged automatically, and honor the repository's open pull request cap. Metric AI rules, when there are any, choose which services' problems are worked on, whether a person approves the pull request first, and which repositories and LLM provider are used. Off by default for new projects so opening pull requests stays opt-in; projects that already turned it on keep it on. Requires AI to be enabled.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAutomaticMetricRemediation?: boolean = undefined;

  /*
   * Logs → AI → Settings: "Find error, missing and noisy logs". On by
   * default for every project (existing and new): once an hour OneUptime
   * reads each service's logs for repeated errors, unlogged failures, logs
   * with no trace context, and noisy lines (Utils/Logs/LogInsight) and files
   * each as an insight in Logs → AI → Insights (read-only — changes no
   * code). When AI is enabled, OneUptime AI also looks into each finding.
   * Opening pull requests automatically is controlled separately by
   * enableAutomaticLogRemediation (off by default).
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Log Insights",
    description:
      "When enabled, OneUptime reads each service's logs once an hour for repeated errors (without an exception), requests that fail without writing a log line, logs that carry no trace context, and noisy lines that flood them, and files each as an insight in Logs → AI → Insights. Read-only — never changes code or opens pull requests. When AI is enabled, OneUptime AI also looks into each finding as your Log AI rules say. On by default.",
    defaultValue: true,
    example: true,
  })
  @Column({
    nullable: false,
    default: true,
    type: ColumnType.Boolean,
  })
  public enableLogInsights?: boolean = undefined;

  /*
   * Logs → AI → Settings: "Fix error, missing and noisy logs with pull
   * requests". While both this and enableLogInsights are on, OneUptime AI
   * opens a pull request that fixes the code behind the error, logs what is
   * not logged, or logs the noisy line less - in a connected repository, on
   * the Runner that repository picks, never merged. An error log's pull
   * request opens on its own only once the investigation found the code at
   * fault. Log AI rules (AutoRemediationRule with triggerEntityType Log),
   * when there are any, narrow which services' problems are fixed and how
   * (Types/AI/TelemetryAi). Off by default (for new projects too) so opening
   * pull requests stays opt-in; projects that already turned it on keep it
   * on. Enable AI turns it off with everything else.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable Automatic Log Remediation",
    description:
      "When enabled alongside Enable Log Insights, OneUptime AI opens pull requests that fix the code behind repeated error logs, add missing logging, or turn down noisy log lines, in a repository connected in Code. An error log's pull request opens on its own only once the investigation finds the code at fault. Pull requests never copy log lines, are never merged automatically, and honor the repository's open pull request cap. Log AI rules, when there are any, choose which services' problems are worked on, whether a person approves the pull request first, and which repositories and LLM provider are used. Off by default for new projects so opening pull requests stays opt-in; projects that already turned it on keep it on. Requires AI to be enabled.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAutomaticLogRemediation?: boolean = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Auto Archive Non-Actionable Exceptions",
    description:
      "When enabled, exception groups the AI triage classifies as expected denials (auth failures, plan/paywall rejections, scanner probes tripping intentional validation) are automatically archived so they stop surfacing in the unresolved list and never queue AI fix tasks. Groups classified as user errors or infrastructure conditions are NOT auto-archived — only clear expected denials are. Archiving is reversible from the Archived tab. On for new projects created in OneUptime; projects that existed before keep their setting.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public autoArchiveNonActionableExceptions?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    manyToOneRelationColumn: "alertInvestigationMinimumSeverityId",
    type: TableColumnType.Entity,
    // Lazy: AlertSeverity imports Project back (see modelTypeThunk).
    modelTypeThunk: () => {
      return AlertSeverity;
    },
    title: "Alert Investigation Minimum Severity",
    description:
      "Only alerts at or above this severity are investigated automatically by AI. Unset means every alert is investigated, whatever its severity.",
  })
  @ManyToOne(
    () => {
      return AlertSeverity;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "alertInvestigationMinimumSeverityId" })
  public alertInvestigationMinimumSeverity?: AlertSeverity = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Alert Investigation Minimum Severity ID",
    description:
      "ID of the minimum AlertSeverity that triggers automatic investigation.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public alertInvestigationMinimumSeverityId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Daily Autonomous AI Token Limit",
    description:
      "Legacy setting, no longer enforced: autonomous AI work that is not associated with an incident or alert has no daily token limit. Use the Daily Incident AI Token Limit and Daily Alert AI Token Limit instead.",
    example: 500000,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public aiDailyAutonomousTokenLimit?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Daily Incident AI Token Limit",
    description:
      "Maximum tokens per UTC day that autonomous incident-linked AI work may consume for this project, including investigations, remediation, and follow-up fix tasks. When the limit is reached, new incident-linked AI work is skipped until the next day — interactive AI chat is never blocked. Unset means no limit.",
    example: 500000,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public incidentAiDailyAutonomousTokenLimit?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Daily Alert AI Token Limit",
    description:
      "Maximum tokens per UTC day that autonomous alert-linked AI work may consume for this project, including investigations, remediation, and follow-up fix tasks. When the limit is reached, new alert-linked AI work is skipped until the next day — interactive AI chat is never blocked. Unset means no limit.",
    example: 500000,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public alertAiDailyAutonomousTokenLimit?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Daily AI Fix Task Limit",
    description:
      "Legacy setting, no longer enforced: AI fix tasks that are not associated with an incident or alert have no daily limit. Use the Daily Incident AI Fix Task Limit and Daily Alert AI Fix Task Limit instead.",
    example: 25,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public aiDailyFixTaskLimit?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Daily Incident AI Fix Task Limit",
    description:
      "Maximum AI fix tasks derived from incidents that may be created per UTC day for this project. Unset means no limit; 0 pauses incident AI fix tasks entirely.",
    example: 25,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public incidentAiDailyFixTaskLimit?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Daily Alert AI Fix Task Limit",
    description:
      "Maximum AI fix tasks derived from alerts that may be created per UTC day for this project. Unset means no limit; 0 pauses alert AI fix tasks entirely.",
    example: 25,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public alertAiDailyFixTaskLimit?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Alert Re-investigation Cooldown (Minutes)",
    description:
      "Repeat alerts (the same title from the same monitor) within this many minutes are not re-investigated by AI — the first analysis stands. Unset or 0 means no cooldown, so every alert is investigated; at most 1440 minutes (a day).",
    example: 30,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public alertInvestigationDedupeWindowMinutes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    manyToOneRelationColumn: "incidentInvestigationMinimumSeverityId",
    type: TableColumnType.Entity,
    // Lazy: IncidentSeverity imports Project back (see modelTypeThunk).
    modelTypeThunk: () => {
      return IncidentSeverity;
    },
    title: "Incident Investigation Minimum Severity",
    description:
      "Only incidents at or above this severity are investigated automatically by AI. Unset means every incident is investigated, whatever its severity.",
  })
  @ManyToOne(
    () => {
      return IncidentSeverity;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "SET NULL",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "incidentInvestigationMinimumSeverityId" })
  public incidentInvestigationMinimumSeverity?: IncidentSeverity = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ObjectID,
    title: "Incident Investigation Minimum Severity ID",
    description:
      "ID of the minimum incident severity that is investigated automatically by AI.",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public incidentInvestigationMinimumSeverityId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Incident Re-investigation Cooldown (Minutes)",
    description:
      "Repeat incidents (the same title on a monitor AI investigated) within this many minutes are not re-investigated — the first analysis stands. Unset or 0 means no cooldown, so every incident is investigated; at most 1440 minutes (a day).",
    example: 30,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public incidentInvestigationDedupeWindowMinutes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Max Concurrent Investigations",
    description:
      "Legacy setting, no longer enforced: AI investigations that are not associated with an incident or alert have no concurrency limit. Use the Max Concurrent Incident Investigations and Max Concurrent Alert Investigations instead.",
    example: 3,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public aiMaxConcurrentInvestigations?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Max Concurrent Incident Investigations",
    description:
      "How many incident AI investigations may run at the same time for this project. Unset means no limit — every incident investigation starts right away. Minimum 1 — pause incident investigations with the Enable Automatic Incident Investigation toggle or a daily token limit of 0 instead.",
    example: 3,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public incidentAiMaxConcurrentInvestigations?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Max Concurrent Alert Investigations",
    description:
      "How many alert AI investigations may run at the same time for this project. Unset means no limit — every alert investigation starts right away. Minimum 1 — pause alert investigations with the Enable Automatic Alert Investigation toggle or a daily token limit of 0 instead.",
    example: 3,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public alertAiMaxConcurrentInvestigations?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Incident Investigation Time Limit (Minutes)",
    description:
      "Stop an incident AI investigation after this many minutes and report what it found. Unset (the default) means no time limit — the investigation runs until it is done.",
    example: 15,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public incidentAiInvestigationTimeLimitInMinutes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Alert Investigation Time Limit (Minutes)",
    description:
      "Stop an alert AI investigation after this many minutes and report what it found. Unset (the default) means no time limit — the investigation runs until it is done.",
    example: 15,
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public alertAiInvestigationTimeLimitInMinutes?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ManageProjectBilling],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Enable auto recharge for AI balance",
    description: "Enable auto recharge for AI balance for this project.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public enableAutoRechargeAiBalance?: boolean = undefined;

  @ColumnAccessControl({
    create: [Permission.ProjectOwner, Permission.ManageProjectBilling],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ManageProjectBilling,
      Permission.BillingAdmin,
      Permission.BillingMember,
    ],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Send Invoices by Email",
    description:
      "When enabled, invoices will be automatically sent to the finance/accounting email when they are generated.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public sendInvoicesByEmail?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    hideColumnInDocumentation: true,
    type: TableColumnType.Boolean,
    title: "Low AI Balance Notification Sent to Owners",
    description: "Low AI Balance Notification Sent to Owners",
    defaultValue: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public lowAiBalanceNotificationSentToOwners?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    hideColumnInDocumentation: true,
    title: "Failed AI Balance Charge Notification Sent to Owners",
    description: "Failed AI Balance Charge Notification Sent to Owners",
    defaultValue: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public failedAiBalanceChargeNotificationSentToOwners?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    hideColumnInDocumentation: true,
    type: TableColumnType.Boolean,
    title: "Not Enabled AI Notification Sent to Owners",
    description: "Not Enabled AI Notification Sent to Owners",
    defaultValue: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public notEnabledAiNotificationSentToOwners?: boolean = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(PlanType),
    title: "Plan Name",
    description: "Name of the plan this project is subscribed to.",
    canReadOnRelationQuery: true,
    hideColumnInDocumentation: true,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public planName?: PlanType = undefined;

  /*
   * Where this project's data is meant to live, as a free-text label ("EU
   * (Frankfurt)"). Only master admins set it, from the Admin Dashboard, and
   * only on a server with billing enabled - see ProjectService, which trims
   * it, stores a blank as null, and refuses a value when billing is off.
   * Every project role can read it, because the customer's Project Settings
   * shows it once it is set.
   *
   * create and update are deliberately empty: a master admin's write never
   * reaches ColumnPermissions (UpdatePermission returns early on
   * isMasterAdmin), so an empty list means "master admin only" rather than
   * "nobody".
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Data Residency",
    description:
      "Where this project's data is hosted. Set by OneUptime staff on OneUptime Cloud.",
    hideColumnInDocumentation: true,
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public dataResidency?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],

    update: [],
  })
  @TableColumn({ type: TableColumnType.Date })
  @Column({
    type: ColumnType.Date,
    nullable: true,
    unique: false,
  })
  public lastActive?: Date = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({ type: TableColumnType.Phone, hideColumnInDocumentation: true })
  @Column({
    type: ColumnType.Phone,
    length: ColumnLength.Phone,
    nullable: true,
    unique: false,
    transformer: Phone.getDatabaseTransformer(),
  })
  public createdOwnerPhone?: Phone = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({ type: TableColumnType.Email, hideColumnInDocumentation: true })
  @Column({
    type: ColumnType.Email,
    length: ColumnLength.Email,
    nullable: true,
    unique: false,
    transformer: Email.getDatabaseTransformer(),
  })
  public createdOwnerEmail?: Email = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({ type: TableColumnType.Name, hideColumnInDocumentation: true })
  @Column({
    type: ColumnType.Name,
    length: ColumnLength.Name,
    nullable: true,
    unique: false,
    transformer: Name.getDatabaseTransformer(),
  })
  public createdOwnerName?: Name = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    hideColumnInDocumentation: true,
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public utmSource?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    hideColumnInDocumentation: true,
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public utmMedium?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    hideColumnInDocumentation: true,
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public utmCampaign?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    hideColumnInDocumentation: true,
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public utmTerm?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    description: "The utm_content of the link the project was signed up from.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public utmContent?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    hideColumnInDocumentation: true,
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public utmId?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    hideColumnInDocumentation: true,
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public utmSourcePlatform?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    hideColumnInDocumentation: true,
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public utmCreativeFormat?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    hideColumnInDocumentation: true,
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public utmMarketingTactic?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    hideColumnInDocumentation: true,
    title: "Google Ads Source",
    description:
      "gad_source copied from the user who created this project: which of Google's surfaces showed the ad they clicked.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public gadSource?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    hideColumnInDocumentation: true,
    title: "Google Ads Campaign ID",
    description:
      "gad_campaignid copied from the user who created this project: the Google Ads campaign of the ad they clicked.",
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
    nullable: true,
    unique: false,
  })
  public gadCampaignId?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    hideColumnInDocumentation: true,
  })
  @Column({
    type: ColumnType.LongText,
    length: ColumnLength.LongText,

    nullable: true,
    unique: false,
  })
  public utmUrl?: string = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    hideColumnInDocumentation: true,
    title: "Ad Click IDs",
    description:
      "Ad platform click identifiers (gclid, fbclid, msclkid, etc.) copied from the user who created this project. Used for offline conversion uploads to ad platforms.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public clickIds?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    hideColumnInDocumentation: true,
    title: "First Touch Attribution",
    description:
      "First-touch attribution (UTM parameters, click IDs, landing URL, referrer) copied from the user who created this project. The utm* columns hold last-touch values.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public firstTouchAttribution?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ShortText,
    hideColumnInDocumentation: true,
  })
  @Column({
    type: ColumnType.ShortText,

    length: ColumnLength.ShortText,
    nullable: true,
    unique: false,
  })
  public createdOwnerCompanyName?: string = undefined;

  /*
   * Where the plan was bought is read with the plan (paymentProviderPlanId):
   * the Billing page shows the reseller beside it, and asking for a column
   * one may not read refuses the whole page.
   *
   * Where it was bought is OneUptime's to say, never the project's: the
   * reseller, its plan and the license are written from the reseller's promo
   * code by ProjectService once the creator has passed every check of the
   * create (onCreatePermitted), and changed by OneUptime alone afterwards
   * (the reseller's own tier changes, ResellerPlanAPI). Their create and
   * update lists are empty, which is "OneUptime and master admins only": a
   * create or an update that names them from a project member, or from the
   * person creating the project, is refused.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "resellerId",
    type: TableColumnType.Entity,
    hideColumnInDocumentation: true,
    // Lazy: Reseller imports User, which imports Project back (see modelTypeThunk).
    modelTypeThunk: () => {
      return Reseller;
    },
    title: "Reseller",
    description: "Relation to Reseller Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return Reseller;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "resellerId" })
  public reseller?: Reseller = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    hideColumnInDocumentation: true,
    title: "Reseller ID",
    description: "ID of your OneUptime Reseller in which this object belongs",
    example: "d4e5f6a7-b8c9-0123-def0-123456789abc",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public resellerId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "resellerPlanId",
    type: TableColumnType.Entity,
    // Lazy: ResellerPlan imports User, which imports Project back (see modelTypeThunk).
    modelTypeThunk: () => {
      return ResellerPlan;
    },
    hideColumnInDocumentation: true,
    title: "ResellerPlan",
    description:
      "Relation to ResellerPlan Resource in which this object belongs",
  })
  @ManyToOne(
    () => {
      return ResellerPlan;
    },
    {
      eager: false,
      nullable: true,
      onDelete: "CASCADE",
      orphanedRowAction: "nullify",
    },
  )
  @JoinColumn({ name: "resellerPlanId" })
  public resellerPlan?: ResellerPlan = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @Index()
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    hideColumnInDocumentation: true,
    title: "Reseller Plan ID",
    description:
      "ID of your OneUptime Reseller Plan in which this object belongs",
  })
  @Column({
    type: ColumnType.ObjectID,
    nullable: true,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public resellerPlanId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  /*
   * Nobody reads it through the API, and no relation reads it either: it
   * was marked readable through a relation, so every member read it through
   * the project of any record they read - an incident's, a monitor's - which
   * the column's own read, empty, never let anyone do (#10281). OneUptime
   * reads it as itself to find the project a reseller's tier change is for
   * (ResellerPlanAPI).
   */
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "License ID",
    hideColumnInDocumentation: true,
    description: "License ID from a OneUptime Reseller",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public resellerLicenseId?: string = undefined;

  /*
   * The cloud marketplace that bills this project - AWS Marketplace,
   * Microsoft Marketplace (Azure) or Google Cloud Marketplace - or empty for a
   * project billed by a card on file. Written only by OneUptime, when the
   * buyer links a marketplace purchase to the project (MarketplaceSubscription
   * Service): from then on the project has no card subscriptions, its
   * subscription status follows the purchase, and its plan and usage are
   * reported to the marketplace. Read with the plan, by whoever reads the
   * plan, so the Billing page can say where the bill comes from.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.BillingAdmin,
      Permission.BillingMember,
      Permission.BillingViewer,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(CloudMarketplace),
    title: "Billing Marketplace",
    description:
      "The cloud marketplace that bills this project (AWS, Azure or GoogleCloud). Empty when the project is billed by a card on file.",
    canReadOnRelationQuery: true,
    hideColumnInDocumentation: true,
    example: "AWS",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public billingMarketplace?: CloudMarketplace = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Enterprise Annual Contract Value",
    hideColumnInDocumentation: true,
    description:
      "Annual contract value for this project (in USD). This field is only applicable for enterprise customers and is manually edited.",
  })
  @Column({
    nullable: true,
    type: ColumnType.Number,
  })
  public enterpriseAnnualContractValue?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Boolean,
    title: "Let Customer Support Access Project",
    hideColumnInDocumentation: true,
    description:
      "OneUptime customer support can access this project. This is used for debugging purposes.",
    defaultValue: false,
  })
  @Column({
    nullable: true,
    default: false,
    type: ColumnType.Boolean,
  })
  public letCustomerSupportAccessProject?: boolean = undefined;

  /*
   * This is an internal field. This is used for internal analytics for example: Metabase.
   * Values can be between 0 and 100.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Number,
    isDefaultValueColumn: true,
    hideColumnInDocumentation: true,
    title: "Discount Percent",
    description: "Discount percentage applied to the project billing",
    defaultValue: 0,
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 0,
  })
  public discountPercent?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Boolean,
    isDefaultValueColumn: false,
    title: "Do NOT auto-add Global Probes to new monitors",
    description:
      "If enabled, global probes will NOT be automatically added to new monitors. Enable this only if you are using ONLY custom probes to monitor your resources.",
    defaultValue: false,
    example: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  public doNotAddGlobalProbesByDefaultOnNewMonitors?: boolean = undefined;

  /*
   * Require a secret on every incoming request (issue #7526): while it is on,
   * a request to any Incoming Request monitor of the project is refused,
   * before it counts as a heartbeat or reaches the monitor's criteria, unless
   * it sends one of the project's incoming request secrets
   * (IncomingRequestSecret; Types/Monitor/IncomingMonitor/IncomingRequestSecret
   * says how). Everyone in the project reads it, so a monitor's page can say
   * its senders need a secret; those who manage the secrets change it:
   * owners, admins and a custom role given Edit Incoming Request Secret
   * (issue #8502), the one column of the project that permission opens. It
   * cannot be turned on while the project has no secret that covers a
   * monitor (ProjectService), so turning it on never refuses every sender at
   * once by mistake.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditIncomingRequestSecret,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Boolean,
    isDefaultValueColumn: false,
    title: "Require Incoming Request Secret",
    description:
      "When on, requests to this project's Incoming Request monitors are refused with 401 unless they send one of the project's incoming request secrets, in the X-OneUptime-Secret header or as a Bearer token. Needs at least one incoming request secret to turn on.",
    defaultValue: false,
    example: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  public requireIncomingRequestSecret?: boolean = undefined;

  /*
   * Require unique names (#10761): while it is on, a monitor, a template, a
   * connection or any other kind a model marks @UniqueNameWhenRequired
   * cannot take a name another record of its kind in the project has - case
   * and spacing aside - on a create or a rename, over the Dashboard, the API
   * and Terraform alike (Server/Utils/Database/RequiredUniqueNames). Names
   * the project already holds twice stay as they are until someone renames
   * them, so turning it on never fails: Project Settings > Project lists
   * them. Off, names may repeat, and the Dashboard still warns when a form
   * takes a name another record has.
   *
   * On for new projects (ProjectService.applyNewProjectNameDefaults), never
   * by this column's default, which stays off: an upgrade must not start
   * refusing the writes of API clients and Terraform configurations that
   * rely on names repeating, and a default reaches the generated Terraform
   * provider as a static default that would switch Terraform-managed
   * projects on at their next apply. Everyone in the project reads it, so a
   * form can say a name will be refused; owners and admins change it.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Require Unique Names",
    description:
      "When on, two monitors, templates or other records of one kind cannot share a name in this project, case and spacing aside. On for new projects.",
    defaultValue: false,
    example: true,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public requireUniqueNames?: boolean = undefined;

  /*
   * Use global Runners (Runbooks -> Runners): one switch for the whole
   * project, on by default, like global probes. While it is on, a step that
   * picked no Runner of its own runs on one of the Runners OneUptime runs
   * for every project, if they can run it (GlobalRunnerChoice). Turned off,
   * nothing of the project ever runs on a global Runner - not a step that
   * picked none, which then fails saying so, and not a job already waiting
   * for one (RunnerJobService.claimNextGlobalJob reads it on every claim) -
   * for a project that keeps every step on its own hosts.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    isDefaultValueColumn: true,
    defaultValue: true,
    title: "Use Global Runners",
    description:
      "When enabled, runbook steps that do not pick a Runner of their own run on OneUptime's global Runners, in a sandbox that can reach the internet but not your network. Turn it off to keep every step on the Runners you install. On by default.",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: true,
  })
  public useGlobalRunners?: boolean = undefined;

  /*
   * GitHub App Installation ID for this project.
   *
   * This column IS the authority on which GitHub App installation a project
   * owns — every path that mints a repository token re-derives the binding
   * from it (see GitHubInstallationBinding). That makes it security state, not
   * project configuration, so `update` is empty: a Project Owner who could PUT
   * an arbitrary installation ID here would simply be writing their own
   * permission slip to another tenant's repositories.
   *
   * It is written server-side only, with `isRoot`, by the GitHub App install
   * callback — and only after the OAuth user-to-server round trip has proved
   * to GitHub's satisfaction that the installer controls that installation —
   * and cleared again by the `installation.deleted` webhook.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "GitHub App Installation ID",
    description:
      "The GitHub App installation ID for this project. This is set when the GitHub App is installed on the organization.",
  })
  @Column({
    type: ColumnType.LongText,
    nullable: true,
    unique: false,
  })
  public gitHubAppInstallationId?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    title: "Default Metric Cardinality Budget",
    description:
      "Project-wide default max distinct series per metric. Services without a per-service override use this value.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 10000,
  })
  public defaultMetricCardinalityBudget?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    title: "Default Telemetry Data Retention (Days)",
    description:
      "Project-wide default number of days to retain telemetry data (logs, traces, metrics). Services without a per-service override use this value.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    default: 15,
  })
  public defaultTelemetryRetentionInDays?: number = undefined;

  /*
   * Per-project exception to the server-wide Maximum Telemetry Retention
   * (GlobalConfig.maxTelemetryRetentionInDays, issue #11838). Set only by
   * master admins (Admin Dashboard > Projects > a project). Empty inherits
   * the server-wide maximum; 0 lifts it for this project; a positive integer
   * sets this project's own maximum in days.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Number,
    required: false,
    title: "Maximum Telemetry Retention (Days)",
    description:
      "Set by the instance admin. The longest this project may keep telemetry (logs, traces, metrics, profiles and security events), in days. Empty: the server-wide maximum. 0: no limit for this project.",
    example: 90,
  })
  @Column({
    type: ColumnType.Number,
    nullable: true,
  })
  public maxTelemetryRetentionInDays?: number = undefined;

  /*
   * Whether the project's telemetry usage is published as metrics of its
   * own (issue #6355): oneuptime.telemetry.usage.bytes, every 5 minutes,
   * per signal and per service or resource, counted as the telemetry
   * arrives (TelemetryIngestAttribution, TelemetryUsageMetrics). Off by
   * default: with it off, ingest does no extra work and nothing is written.
   * The metrics are free: they are not counted as usage, nor billed.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.TelemetryAdmin,
      Permission.TelemetryMember,
      Permission.TelemetryViewer,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    type: TableColumnType.Boolean,
    isDefaultValueColumn: true,
    required: false,
    title: "Publish Usage as Metrics",
    description:
      "Publish the project's telemetry usage as the metric oneuptime.telemetry.usage.bytes every 5 minutes, per signal and per service or resource, so usage can be charted and alerted on. These metrics are not counted as usage or billed.",
    defaultValue: false,
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    default: false,
  })
  public publishTelemetryUsageMetrics?: boolean = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Telemetry Data Retention Overrides",
    description:
      "Project-wide per-pillar retention overrides for telemetry data (logs by severity, traces by status, metrics, profiles). Falls back to defaultTelemetryRetentionInDays when a pillar or bucket is not set.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  @ColumnBillingAccessControl({
    read: PlanType.Free,
    update: PlanType.Scale,
    create: PlanType.Scale,
  })
  public telemetryRetentionConfig?: TelemetryRetentionConfig = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    type: TableColumnType.JSON,
    required: false,
    title: "Default Metric Downsampling Retention (days per tier)",
    description:
      "Project-wide default retention for each downsampling tier (raw, 1m, 5m, 1h, 1d) in days.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
  })
  public defaultMetricDownsamplingRetentionDays?: MetricDownsamplingRetentionDays =
    undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    isDefaultValueColumn: true,
    defaultValue: false,
    title: "Enable Audit Logs",
    description:
      "When enabled, changes to resources in this project are recorded as audit log entries.",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  @ColumnBillingAccessControl({
    read: PlanType.Free,
    update: PlanType.Enterprise,
    create: PlanType.Enterprise,
  })
  public enableAuditLogs?: boolean = undefined;

  /*
   * Organisation-wide hard off switch for session replay, checked by both
   * the recorder config endpoint and the ingest gate. Follows the shape of
   * enableAuditLogs above, with one deliberate difference: no
   * ColumnBillingAccessControl. Being able to switch off recording of your
   * end users' screens must not depend on a plan tier, so update is not
   * gated behind Enterprise the way audit logs are.
   *
   * Off by default. Every per-application toggle is ANDed with this, so a
   * project that never opts in cannot have a recorder enabled by an
   * application-level mistake.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    isDefaultValueColumn: true,
    defaultValue: true,
    title: "Allow Session Replay",
    description:
      "When enabled, RUM applications in this project may record session replays if they are individually enabled too. On by default; switch it off here to stop session replay across the entire project in one place.",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: true,
  })
  public isSessionReplayAllowed?: boolean = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    isDefaultValueColumn: true,
    defaultValue: 7,
    title: "Audit Log Retention (days)",
    description:
      "Number of days to retain audit log entries. Minimum 7, maximum 180.",
  })
  @Column({
    type: ColumnType.Number,
    nullable: false,
    unique: false,
    default: 7,
  })
  @ColumnBillingAccessControl({
    read: PlanType.Free,
    update: PlanType.Enterprise,
    create: PlanType.Enterprise,
  })
  public auditLogsRetentionInDays?: number = undefined;

  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    isDefaultValueColumn: true,
    defaultValue: false,
    title: "Store System Events",
    description:
      "When enabled, audit logs will also include events triggered by the system. By default, only events triggered by users are recorded.",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  @ColumnBillingAccessControl({
    read: PlanType.Free,
    update: PlanType.Enterprise,
    create: PlanType.Enterprise,
  })
  public storeSystemEventsInAuditLogs?: boolean = undefined;

  /*
   * Record and transcribe incident calls (Project Settings > Workspace >
   * Video Calls): one switch for the whole project. While it is on, the
   * Zoom and Google Meet meetings OneUptime starts for incidents are
   * recorded and transcribed from the start, and OneUptime gets each one's
   * transcript once the call is over (CallTranscriptAutoFetch).
   *
   * Off by default, and nothing turns it on by itself: it records people,
   * which an organisation decides once, knowingly. Alert calls are never
   * recorded - nothing reads their transcripts.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditProject,
    ],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    isDefaultValueColumn: true,
    defaultValue: false,
    title: "Record and Transcribe Incident Calls",
    description:
      "When enabled, OneUptime asks Zoom, Google Meet and Microsoft Teams to record and transcribe every incident call it starts, and adds each call's transcript to its incident once the call is over. Slack huddles and meeting links are not recorded; their transcripts can be added by hand. Off by default.",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  public recordAndTranscribeIncidentCalls?: boolean = undefined;

  /*
   * Public Note Approval (Incidents > Settings > Public Note Approval): a
   * public note on an incident or an episode waits for the project's
   * approvers before anything outside the team sees it
   * (Types/StatusPage/PublicNoteApproval). Off by default, for new projects
   * too: a project that never turns it on posts public notes as before.
   * Project Owner or Project Admin, like the other switches of how a
   * project's incidents behave; turning it on needs an approval step that
   * names somebody (ProjectService).
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Require Approval for Incident Public Notes",
    description:
      "When enabled, a public note on an incident or an incident episode is published - shown on status pages, sent to subscribers and posted to chat channels - only once the project's incident approvers approve it (PublicNoteApprovalStep). Edits of published notes wait for approval too. Off by default. Turning it on needs at least one approval step.",
    defaultValue: false,
    example: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public requireApprovalForIncidentPublicNotes?: boolean = undefined;

  // The same, for scheduled maintenance events' public notes.
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Require Approval for Scheduled Maintenance Public Notes",
    description:
      "When enabled, a public note on a maintenance event is published - shown on status pages, sent to subscribers and posted to chat channels - only once the project's scheduled maintenance approvers approve it (PublicNoteApprovalStep). Edits of published notes wait for approval too. Off by default. Turning it on needs at least one approval step.",
    defaultValue: false,
    example: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public requireApprovalForScheduledMaintenancePublicNotes?: boolean =
    undefined;

  /*
   * Whether OneUptime may record how this project's members use the
   * Dashboard's setup pages (issue #6834), on while this is false. On
   * OneUptime Cloud only, and only for members who pressed "Accept all"
   * and did not switch it off themselves (User.disableDashboardRecording),
   * with everything typed or stored masked. An organisation that wants
   * none of it switches it off here, in Project Settings: then nobody is
   * recorded while working in the project. Every member reads it, because
   * each member's browser decides before it records; Project Owner or
   * Project Admin changes it.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [Permission.ProjectOwner, Permission.ProjectAdmin],
  })
  @TableColumn({
    required: true,
    isDefaultValueColumn: true,
    type: TableColumnType.Boolean,
    title: "Disable Dashboard Recording",
    description:
      "When true, OneUptime never records how members use the dashboard while working in this project. Recording happens only on OneUptime Cloud, only for members who accepted analytics, and only on the setup pages, with what they type or store masked.",
    defaultValue: false,
    example: false,
  })
  @Column({
    nullable: false,
    default: false,
    type: ColumnType.Boolean,
  })
  public disableDashboardRecording?: boolean = undefined;

  /*
   * Telemetry ingestion budgets for this project, across all signals combined
   * (total) and per signal (TelemetryIngestionBudget): set by the master
   * admin only (Admin Dashboard > Projects > the project > Ingestion
   * Budgets), so `create` and `update` are empty - the project's own admins
   * can see the budget they are held to but cannot raise it. Empty is the
   * instance default (GlobalConfig), 0 is no limit for this project. Read by
   * the ingest path through TelemetryIngestionBudgetSettings' one-minute
   * cache, which ProjectService clears on this server when one changes.
   */
  @ColumnAccessControl(TELEMETRY_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Total Daily Budget (GB)",
    description:
      "Set by the instance admin. The most telemetry across all signals combined this project may send in a budget day, in GB, counted decompressed as it arrives; once used up telemetry is refused until the budget resets. Empty: the instance default. 0: no limit for this project.",
    example: 50,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public totalDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl(TELEMETRY_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Total Rate Limit (MB per second)",
    description:
      "Set by the instance admin. The fastest this project may send telemetry across all signals combined, in MB per second; faster requests are answered 429 with Retry-After. Empty: the instance default. 0: no limit for this project.",
    example: 20,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public totalIngestionRateLimitInMBPerSecond?: number = undefined;

  @ColumnAccessControl(TELEMETRY_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Logs Daily Budget (GB)",
    description:
      "Set by the instance admin. The most logs this project may send in a budget day, in GB, counted decompressed as they arrive; once used up they are refused until the budget resets. Empty: the instance default. 0: no limit for this project.",
    example: 50,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public logsDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl(TELEMETRY_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Traces Daily Budget (GB)",
    description:
      "Set by the instance admin. The most traces this project may send in a budget day, in GB, counted decompressed as they arrive; once used up they are refused until the budget resets. Empty: the instance default. 0: no limit for this project.",
    example: 50,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public tracesDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl(TELEMETRY_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Metrics Daily Budget (GB)",
    description:
      "Set by the instance admin. The most metrics this project may send in a budget day, in GB, counted decompressed as they arrive; once used up they are refused until the budget resets. Empty: the instance default. 0: no limit for this project.",
    example: 50,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public metricsDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl(TELEMETRY_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Profiles Daily Budget (GB)",
    description:
      "Set by the instance admin. The most profiles this project may send in a budget day, in GB, counted decompressed as they arrive; once used up they are refused until the budget resets. Empty: the instance default. 0: no limit for this project.",
    example: 50,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public profilesDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl(TELEMETRY_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Security Events Daily Budget (GB)",
    description:
      "Set by the instance admin. The most security events this project may send in a budget day, in GB, counted decompressed as they arrive; once used up they are refused until the budget resets. Empty: the instance default. 0: no limit for this project.",
    example: 50,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public securityEventsDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl(TELEMETRY_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Logs Rate Limit (MB per second)",
    description:
      "Set by the instance admin. The fastest this project may send logs, in MB per second; faster requests are answered 429 with Retry-After. Empty: the instance default. 0: no limit for this project.",
    example: 20,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public logsIngestionRateLimitInMBPerSecond?: number = undefined;

  @ColumnAccessControl(TELEMETRY_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Traces Rate Limit (MB per second)",
    description:
      "Set by the instance admin. The fastest this project may send traces, in MB per second; faster requests are answered 429 with Retry-After. Empty: the instance default. 0: no limit for this project.",
    example: 20,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public tracesIngestionRateLimitInMBPerSecond?: number = undefined;

  @ColumnAccessControl(TELEMETRY_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Metrics Rate Limit (MB per second)",
    description:
      "Set by the instance admin. The fastest this project may send metrics, in MB per second; faster requests are answered 429 with Retry-After. Empty: the instance default. 0: no limit for this project.",
    example: 20,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public metricsIngestionRateLimitInMBPerSecond?: number = undefined;

  @ColumnAccessControl(TELEMETRY_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Profiles Rate Limit (MB per second)",
    description:
      "Set by the instance admin. The fastest this project may send profiles, in MB per second; faster requests are answered 429 with Retry-After. Empty: the instance default. 0: no limit for this project.",
    example: 20,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public profilesIngestionRateLimitInMBPerSecond?: number = undefined;

  @ColumnAccessControl(TELEMETRY_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Security Events Rate Limit (MB per second)",
    description:
      "Set by the instance admin. The fastest this project may send security events, in MB per second; faster requests are answered 429 with Retry-After. Empty: the instance default. 0: no limit for this project.",
    example: 20,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public securityEventsIngestionRateLimitInMBPerSecond?: number = undefined;

  /*
   * Per-signal daily budget shares set by Project Owners and Project Admins
   * on Project Settings > Telemetry & APM > Usage (issue #11838): subdivides
   * the project's total (and any admin per-signal) daily budget so one noisy
   * signal cannot consume the rest. Never exceeds the project's effective
   * ceiling; held to it if the instance admin lowers the ceiling later.
   * Leave empty for no signal limit of the project's own.
   */
  @ColumnAccessControl(PROJECT_SIGNAL_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Project Logs Daily Budget Share (GB)",
    description:
      "Set by Project Owners or Project Admins. The most logs this project may send in a budget day, in GB, within the project's total and admin-set logs budgets. Leave empty for no limit of its own.",
    example: 10,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public projectLogsDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl(PROJECT_SIGNAL_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Project Traces Daily Budget Share (GB)",
    description:
      "Set by Project Owners or Project Admins. The most traces this project may send in a budget day, in GB, within the project's total and admin-set traces budgets. Leave empty for no limit of its own.",
    example: 10,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public projectTracesDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl(PROJECT_SIGNAL_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Project Metrics Daily Budget Share (GB)",
    description:
      "Set by Project Owners or Project Admins. The most metrics this project may send in a budget day, in GB, within the project's total and admin-set metrics budgets. Leave empty for no limit of its own.",
    example: 5,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public projectMetricsDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl(PROJECT_SIGNAL_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Project Profiles Daily Budget Share (GB)",
    description:
      "Set by Project Owners or Project Admins. The most profiles this project may send in a budget day, in GB, within the project's total and admin-set profiles budgets. Leave empty for no limit of its own.",
    example: 5,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public projectProfilesDailyIngestionBudgetInGB?: number = undefined;

  @ColumnAccessControl(PROJECT_SIGNAL_INGESTION_BUDGET_COLUMN_ACCESS)
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    title: "Project Security Events Daily Budget Share (GB)",
    description:
      "Set by Project Owners or Project Admins. The most security events this project may send in a budget day, in GB, within the project's total and admin-set security events budgets. Leave empty for no limit of its own.",
    example: 5,
  })
  @Column({
    type: ColumnType.Decimal,
    nullable: true,
    transformer: getDecimalDatabaseTransformer(),
  })
  public projectSecurityEventsDailyIngestionBudgetInGB?: number = undefined;

  /*
   * What the project came to do (issue #6803): the goals its owner ticked
   * when Home asked "What do you want to do first?", as ProjectGoal values
   * (Types/WelcomeChecklist/ProjectGoal). Null: never answered. Empty: the
   * question was skipped. Read it with parseProjectGoals.
   *
   * Every member reads it - the Welcome checklist on Home is built from it,
   * and #6814 starts a project's products from it. Nobody writes it through
   * the API: it is chosen through POST /welcome-checklist/goals, which only
   * an Owner or Admin may call (WelcomeChecklistAPI).
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Goals",
    description:
      "What the project came to do, as its owner answered on Home: uptime, on_call, status_page, telemetry, infrastructure, import or explore. Empty: the question was skipped. Not set: never answered.",
    example: '["uptime", "status_page"]',
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
    unique: false,
  })
  public goals?: Array<string> = undefined;

  /*
   * The Welcome checklist's state, kept on the server so every member and
   * every device sees the same checklist (issue #6803,
   * Types/WelcomeChecklist/WelcomeChecklistState): when the goals were
   * chosen and by whom, when the checklist finished, and the members who
   * hid it for themselves. Null on a project from before the checklist was
   * kept here; a project created now starts with startedWithOutcomes.
   *
   * Internal: read and written only by the server (WelcomeChecklistService),
   * which answers Home with what it means for the person asking.
   */
  @ColumnAccessControl({
    create: [Permission.User],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    hideColumnInDocumentation: true,
    type: TableColumnType.JSON,
    title: "Welcome Checklist State",
    description:
      "When the project's goals were chosen, when its Welcome checklist finished, and the members who hid it. Managed by the server.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
    unique: false,
  })
  public welcomeChecklistState?: JSONObject = undefined;

  /*
   * The products the project hides (issue #6814,
   * Types/Product/ProjectProducts): left out of the products menu's
   * categories, Home and Search's list, and kept under More products. Null:
   * nothing chosen, every product shown, as for every new project. Only a
   * member hides a product; a list an older version set from the project's
   * goals reads as nothing chosen. Read it with parseProjectProductSettings.
   *
   * Every member reads it, with the project (ProjectAPI's
   * list-user-projects), so the menu draws the project's products on its
   * first paint. Nobody writes it through the API: Project Settings >
   * Products changes it through ProjectProductsAPI, which checks who may and
   * what is in use (ProjectProductsService).
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.ReadProject,
      Permission.ProjectApiKey,
      Permission.ProjectUser,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Product Settings",
    description:
      "The products a member hid from this project's menu, Home and Search's list on Project Settings > Products. A hidden product still works and is found by Search. Not set: every product is shown.",
    example:
      '{"hidden": ["kubernetes", "docker"], "keptHiddenWithData": [], "chosenBy": "member"}',
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
    unique: false,
  })
  public productSettings?: JSONObject = undefined;

  /*
   * Guided member onboarding configuration (issue #11797,
   * Types/MemberOnboarding/MemberOnboarding): whether newly joined members are
   * taken straight to guided onboarding on first entry, whether each step
   * (phone, chat workspace, test page, custom team instructions) is required,
   * optional or off, and the project's custom onboarding instructions.
   *
   * Internal: read and written through MemberOnboardingAPI, which enforces
   * project permissions and validates markdown & link schemes.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    hideColumnInDocumentation: true,
    type: TableColumnType.JSON,
    title: "Member Onboarding Config",
    description:
      "Project settings for guided member onboarding: step requirements, automatic open on join, and custom team instructions. Managed through MemberOnboardingAPI.",
  })
  @Column({
    type: ColumnType.JSON,
    nullable: true,
    unique: false,
  })
  public memberOnboardingConfig?: JSONObject = undefined;

  /*
   * KEPT FOR THE RELEASE BEFORE, AND READ BY NOTHING HERE.
   *
   * Whether this was a sample project (issue #6808), when OneUptime still
   * made them. Every one was deleted (RemoveSampleProject1809180800000), and
   * nothing sets this any more.
   *
   * The column stays until a later release drops it (expand, then
   * contract): the pods of the release before keep serving while a
   * release's migrations run, and they filter every probe's claim of its
   * monitors on it, and name it in every insert into "Project" - dropped,
   * no probe check ran until the last of them was gone.
   * KeepSampleProjectColumns1809183500000 puts it back where 15.0.0 already
   * dropped it. Read and written by nobody, hidden from the documentation.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    isDefaultValueColumn: true,
    defaultValue: false,
    title: "Is Sample Project",
    description:
      "Kept for the release before: whether this was a sample project. Always false.",
    hideColumnInDocumentation: true,
    example: "false",
  })
  @Column({
    type: ColumnType.Boolean,
    nullable: false,
    unique: false,
    default: false,
  })
  public isSampleProject?: boolean = undefined;
}
