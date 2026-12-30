import NetworkDevice from "./NetworkDevice";
import NetworkSite from "./NetworkSite";
import Project from "./Project";
import User from "./User";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import Route from "../../Types/API/Route";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import OwnedThrough from "../../Types/Database/AccessControl/OwnedThrough";
import CrudApiEndpoint from "../../Types/Database/CrudApiEndpoint";
import EnableDocumentation from "../../Types/Database/EnableDocumentation";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import ServerOwned from "../../Types/Database/ServerOwned";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import UniqueColumnBy from "../../Types/Database/UniqueColumnBy";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";
import Permission from "../../Types/Permission";

@EnableDocumentation()
@OwnedThrough("attachedNetworkDeviceId", NetworkDevice)
@TenantColumn("projectId")
@TableAccessControl({
  create: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.CreateNetworkEndpoint,
  ],
  read: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.SettingsViewer,
    Permission.ReadNetworkEndpoint,
  ],
  delete: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.DeleteNetworkEndpoint,
  ],
  update: [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.SettingsAdmin,
    Permission.SettingsMember,
    Permission.EditNetworkEndpoint,
  ],
})
@CrudApiEndpoint(new Route("/network-endpoint"))
/*
 * A MAC address is unique per project, but only among live rows - soft-deleted
 * endpoints must not block re-discovery of the same MAC.
 */
/*
 * A project's live endpoints by when they were last seen, to the day: what
 * the job that removes devices no longer seen (DiscoveredDeviceAgeOut, issue
 * #6389) reads - whether a project has any due, the oldest first, and the
 * devices that saw anything lately - without reading every row of the
 * project. It holds coarseLastSeenAt, not lastSeenAt, so the walk's refresh
 * of lastSeenAt changes no indexed column and can be a HOT update.
 */
@TableMetadata({
  tableName: "NetworkEndpoint",
  singularName: "Network Endpoint",
  pluralName: "Network Endpoints",
  icon: IconProp.Bolt,
  tableDescription:
    "LAN endpoints (POS terminals, kiosks, cameras, printers) discovered via ARP and FDB walks of Network Devices, and from a network controller's client list. Rows are upserted by the server; users can classify them.",
  displayNameColumn: "ipAddress",
})
export default class NetworkEndpoint extends BaseModel {
  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkEndpoint,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "Relation to Project Resource in which this object belongs",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkEndpoint,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of your OneUptime Project in which this object belongs",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkEndpoint,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "MAC Address",
    description:
      "MAC address of this endpoint, colon-separated hex. One row per MAC per project.",
    example: "aa:bb:cc:dd:ee:ff",
  })
  @UniqueColumnBy("projectId")
  public macAddress?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkEndpoint,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "IP Address",
    description:
      "Last IP address seen for this endpoint in ARP tables. Managed by the server.",
    example: "10.42.7.31",
    serverOwned: ServerOwned.Always,
  })
  public ipAddress?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Hostname",
    description:
      "What a network controller calls this endpoint, such as the name in its Meraki client list. Managed by the server.",
    example: "kitchen-display-04",
  })
  public hostname?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "Attachment Source",
    description:
      "The network controller that reported where this endpoint is attached, such as meraki. Empty when a walk of a switch or router found it. Managed by the server.",
    example: "meraki",
  })
  public attachmentSource?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.EditNetworkEndpoint,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Vendor",
    description:
      "Hardware vendor derived from the MAC OUI prefix. Managed by the server.",
    example: "Ingenico",
  })
  public vendor?: string = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkEndpoint,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkEndpoint,
    ],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Classification",
    description:
      "User-editable classification of this endpoint (POS, Kiosk, Camera, Printer, ...)",
    example: "POS",
  })
  public classification?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "attachedNetworkDeviceId",
    type: TableColumnType.Entity,
    modelType: NetworkDevice,
    title: "Attached Network Device",
    description:
      "Relation to the Network Device this endpoint was last seen attached to",
  })
  public attachedNetworkDevice?: NetworkDevice = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Attached Network Device ID",
    description:
      "ID of the Network Device this endpoint was last seen attached to",
  })
  public attachedNetworkDeviceId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    title: "Attached Interface Index",
    description:
      "SNMP ifIndex of the switch port this endpoint was last seen on. Managed by the server.",
    example: "12",
  })
  public attachedInterfaceIndex?: number = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    canReadOnRelationQuery: true,
    title: "Attached Port Name",
    description:
      "Name of the switch port this endpoint was last seen on. Managed by the server.",
    example: "GigabitEthernet0/12",
  })
  public attachedPortName?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Number,
    canReadOnRelationQuery: true,
    title: "VLAN ID",
    description:
      "VLAN this endpoint was last seen on, from the FDB walk. Managed by the server.",
    example: "42",
  })
  public vlanId?: number = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkEndpoint,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkEndpoint,
    ],
  })
  @TableColumn({
    manyToOneRelationColumn: "siteId",
    type: TableColumnType.Entity,
    modelType: NetworkSite,
    title: "Network Site",
    description: "Relation to the Network Site this endpoint belongs to",
  })
  public site?: NetworkSite = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkEndpoint,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.EditNetworkEndpoint,
    ],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: false,
    canReadOnRelationQuery: true,
    title: "Network Site ID",
    description: "ID of the Network Site this endpoint belongs to",
    serverOwned: ServerOwned.Shared,
  })
  public siteId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "First Seen At",
    description: "When this endpoint was first discovered on the network",
  })
  public firstSeenAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [],
  })
  @TableColumn({
    volatile: true,
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "Last Seen At",
    description:
      "When this endpoint was last seen in an ARP or FDB walk, or in a network controller's client list. While a walk keeps seeing it unchanged, this is refreshed every 15 minutes, so it is accurate to within 15 minutes and one poll.",
  })
  public lastSeenAt?: Date = undefined;

  /*
   * lastSeenAt, a day at a time: it takes lastSeenAt's value only once
   * lastSeenAt is a day or more past it (NetworkEndpointService), so it is
   * never later than lastSeenAt and never a day behind it. The age-out
   * (DiscoveredDeviceAgeOut) finds its candidates by this column's index and
   * checks lastSeenAt on the row. lastSeenAt itself is in no index, so the
   * walk's refresh of it changes no indexed column and can be a HOT update;
   * this column changes about once a day an endpoint.
   *
   * The server's alone: nobody reads or writes it through the API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Coarse Last Seen At",
    description:
      "When this endpoint was last seen, to within a day. Managed by the server, for removing devices no longer seen.",
    hideColumnInDocumentation: true,
  })
  public coarseLastSeenAt?: Date = undefined;

  /*
   * When the device the endpoint is attached to last saw it there: the
   * receipt time of the walk that wrote the attachment, or when a network
   * controller saw the client (OneUptime issue #7541). Written with the
   * attachment, by every write that sets it (NetworkEndpointService).
   *
   * lastSeenAt cannot answer this, because many sources share it - the
   * forwarding tables of the access switch and of every uplink, a router's
   * ARP table, a controller's client list. A walk of the attached switch
   * older than this time, processed after a newer one, writes nothing to the
   * endpoint (EndpointAttachmentUtil.decideUpsert): the switch has said
   * since where the endpoint is, so the older walk no longer moves it back
   * to the port it left. Another source's sighting keeps the precedence
   * rules it always had, whatever its time. NULL - a row written before
   * this column - reads as no time, and the next write that sets the
   * attachment sets it.
   *
   * The server's alone: nobody reads or writes it through the API.
   */
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    title: "Attachment Seen At",
    description:
      "When the device this endpoint is attached to last saw it there. Managed by the server, so an older walk of that device never moves the endpoint back to a port it left.",
    hideColumnInDocumentation: true,
  })
  public attachmentSeenAt?: Date = undefined;

  /*
   * When a person last added this device or changed its vendor, address or
   * site - through the Dashboard, the API, Terraform or a workflow, never the
   * server's own walks (NetworkEndpointService stamps it). A device a person
   * changed stays on the Discovered Devices list however long it is not
   * seen (issue #6389, Types/NetworkDevice/DiscoveredDeviceRetention); a
   * classification keeps a device for as long as it has one, so it does not
   * stamp this.
   */
  @ColumnAccessControl({
    create: [],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.Date,
    canReadOnRelationQuery: true,
    title: "Edited At",
    description:
      "When a person last added this endpoint or changed its vendor, IP address or site. Managed by the server.",
  })
  public editedAt?: Date = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkEndpoint,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "createdByUserId",
    type: TableColumnType.Entity,
    modelType: User,
    title: "Created by User",
    description:
      "Relation to User who created this object (if this object was created by a User)",
  })
  public createdByUser?: User = undefined;

  @ColumnAccessControl({
    create: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.CreateNetworkEndpoint,
    ],
    read: [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.ProjectMember,
      Permission.Viewer,
      Permission.SettingsAdmin,
      Permission.SettingsMember,
      Permission.SettingsViewer,
      Permission.ReadNetworkEndpoint,
    ],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    title: "Created by User ID",
    description:
      "User ID who created this object (if this object was created by a User)",
  })
  public createdByUserId?: ObjectID = undefined;
}
