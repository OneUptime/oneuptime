import Project from "./Project";
import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TenantColumn from "../../Types/Database/TenantColumn";
import IconProp from "../../Types/Icon/IconProp";
import ObjectID from "../../Types/ObjectID";

/*
 * WHEN A BLOCKLIST DESTINATION WAS LAST READ BACK (#12499).
 *
 * One row per project and destination - a Cloudflare zone, an AWS WAF web
 * ACL, a firewall's feed, as SecurityBlockEnforcement's destinationKey
 * names it: when the reconciler last read the destination back and found
 * there every block whose row it left Applied. A read-back that changes
 * nothing writes this row, not one row per block: an Applied enforcement
 * row whose own confirmation is set was confirmed at the later of its own
 * and this (getSecurityBlockEnforcementConfirmedAt), and the read-back
 * clears the own confirmation of every other Applied row of the
 * destination, so no row is confirmed by a read-back that did not find it
 * (SecurityBlockEnforcementService.confirmDestination).
 *
 * Written and read only by OneUptime: no client reads or writes a row, it
 * has no API, and it goes with its project.
 */
@TenantColumn("projectId")
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "SecurityBlockDestinationConfirmation",
  singularName: "Block Destination Confirmation",
  pluralName: "Block Destination Confirmations",
  icon: IconProp.ShieldCheck,
  tableDescription:
    "Internal record of when OneUptime last read a blocklist destination back and found there the blocks it holds.",
})
// One row per project and destination: written over in place, and read by both.
export default class SecurityBlockDestinationConfirmation extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    manyToOneRelationColumn: "projectId",
    type: TableColumnType.Entity,
    modelType: Project,
    title: "Project",
    description: "The project whose blocklist destination this is.",
  })
  public project?: Project = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.ObjectID,
    required: true,
    canReadOnRelationQuery: true,
    title: "Project ID",
    description: "ID of the project whose blocklist destination this is.",
  })
  public projectId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.LongText,
    required: true,
    title: "Destination Key",
    description:
      "Which destination this is, as its enforcement rows key it: its provider and its connection, and what in it (a zone, a web ACL) when it holds more than one.",
  })
  public destinationKey?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    type: TableColumnType.Date,
    required: true,
    title: "Last Confirmed At",
    description:
      "When OneUptime last read the destination back and found there every block it left Applied: for a feed, when its firewall last fetched it.",
  })
  public confirmedAt?: Date = undefined;
}
