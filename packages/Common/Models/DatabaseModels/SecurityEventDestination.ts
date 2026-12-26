import UniqueNameWhenRequired from "../../Types/Database/UniqueNameWhenRequired";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableBillingAccessControl from "../../Types/Database/AccessControl/TableBillingAccessControl";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";
import { JSONObject } from "../../Types/JSON";
import { PlanType } from "../../Types/Billing/SubscriptionPlan";
import SecurityEventDestinationProvider from "../../Types/SecurityEvent/Destinations/SecurityEventDestinationProvider";
import SecurityEventDestinationScope from "../../Types/SecurityEvent/Destinations/SecurityEventDestinationScope";

/*
 * Sending a project's security events out of OneUptime, with a credential
 * that writes into someone's SIEM, is the same decision as connecting a
 * source: the Admin tiers plus SecurityAdmin. Every Security tier can see
 * where events go and whether they get there; the credential is write-only.
 */
const adminPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
];

const readPermissions: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.SecurityAdmin,
  Permission.SecurityMember,
  Permission.SecurityViewer,
];

/*
 * A SIEM OneUptime sends the project's security events to - Google SecOps
 * first (SecurityEventDestinationProvider). A Workers job sends every
 * enabled destination what arrived since its cursor, a window at a time:
 * the project's detections, or all its security events (sendScope),
 * converted to what the SIEM reads (UDM for Google SecOps). Events imported
 * from the same product are never sent back to it.
 *
 * The provider decides which keys `config` and `secrets` carry
 * (SecurityEventDestinationCatalog); the server checks them on save, so a
 * destination that stores is one the job can send to.
 */
@EnableDocumentation()
@TableBillingAccessControl({
  create: PlanType.Free,
  read: PlanType.Free,
  update: PlanType.Free,
  delete: PlanType.Free,
})
@TenantColumn("projectId")
@CrudApiEndpoint(new Route("/security-event-destination"))
/*
 * Serves the lookup of a name the project requires to be one of its kind
 * (RequiredUniqueNames, #10761): the project and the name as it reads, an
 * expression index built by migration 1809187640010-AddUniqueNameIndexes
 * that @Index() cannot express. Declared here only so the schema builder
 * leaves it alone (UNSYNCHRONIZED_INDEX).
 */
@TableMetadata({
  tableName: "SecurityEventDestination",
  singularName: "Security Event Destination",
  pluralName: "Security Event Destinations",
  icon: IconProp.PaperAirplane,
  tableDescription:
    "SIEMs such as Google SecOps that receive the project's detections, or all its security events, from OneUptime.",
})
@TableAccessControl({
  create: adminPermissions,
  read: readPermissions,
  delete: adminPermissions,
  update: adminPermissions,
})
export default class SecurityEventDestination extends BaseModel {
  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to the project whose events are sent.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project whose events are sent.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: adminPermissions,
  })
  @UniqueNameWhenRequired()
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Name",
    description: "Friendly name for this destination.",
  })
  public name?: string = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: adminPermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Description",
    description: "What this destination is for.",
  })
  public description?: string = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityEventDestinationProvider),
    canReadOnRelationQuery: true,
    title: "Provider",
    description:
      "Which SIEM this destination sends to, e.g. 'google-secops'. Fixed once created.",
  })
  public provider?: SecurityEventDestinationProvider = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: adminPermissions,
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Configuration",
    description:
      "Provider-specific settings that are not secret, such as the region and the instance. Keys are defined by the provider catalog.",
  })
  public config?: JSONObject = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: [],
    update: adminPermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.VeryLongText,
    encrypted: true,
    title: "Credentials",
    description:
      "Provider-specific secrets, such as a service account key, as a JSON object. Encrypted at rest and never returned by the API.",
  })
  public secrets?: string = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: adminPermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Boolean,
    canReadOnRelationQuery: true,
    title: "Enabled",
    description:
      "Whether events are sent to this destination. Events that arrive while it is turned off are not sent later.",
    defaultValue: true,
    isDefaultValueColumn: true,
  })
  public isEnabled?: boolean = undefined;

  @ColumnAccessControl({
    create: adminPermissions,
    read: readPermissions,
    update: adminPermissions,
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: Object.values(SecurityEventDestinationScope),
    canReadOnRelationQuery: true,
    title: "What to Send",
    description:
      "'detections' sends what OneUptime found (its detection rules' and threat intel's matches and imported alerts); 'all-events' sends every security event.",
    defaultValue: SecurityEventDestinationScope.Detections,
    isDefaultValueColumn: true,
  })
  public sendScope?: SecurityEventDestinationScope = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    title: "Cursor",
    required: false,
    type: TableColumnType.LongText,
    description:
      "The time up to which events have been sent, as an ISO string: the end of the last window delivered.",
  })
  public cursor?: string = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: false,
    title: "Last Attempt At",
    description: "When OneUptime last tried to send to this destination.",
    canReadOnRelationQuery: true,
  })
  public lastAttemptAt?: Date = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    volatile: true,
    type: TableColumnType.Date,
    required: false,
    title: "Last Sent At",
    description: "When events were last delivered to this destination.",
    canReadOnRelationQuery: true,
  })
  public lastSentAt?: Date = undefined;

  @ColumnAccessControl({ create: [], read: readPermissions, update: [] })
  @TableColumn({
    volatile: true,
    type: TableColumnType.JSON,
    required: false,
    title: "Last Send Result",
    description:
      "What the last attempt sent, and the window it came from: events delivered, and events the SIEM refused, which OneUptime sends again. Also when the destination was turned off, which the next attempt leaves out.",
  })
  public lastSendResult?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    volatile: true,
    title: "Last Error",
    required: false,
    type: TableColumnType.VeryLongText,
    canReadOnRelationQuery: true,
    description:
      "Why the last attempt failed, and which events the SIEM did not get, with credentials redacted. Empty when it got every event.",
  })
  public lastError?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created By User",
    description: "Relation to the user who created this destination.",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [],
    read: readPermissions,
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created By User ID",
    description: "ID of the user who created this destination.",
  })
  public createdByUserId?: ObjectID = undefined;
}
