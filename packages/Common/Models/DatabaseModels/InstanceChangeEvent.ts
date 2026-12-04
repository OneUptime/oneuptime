import BaseModel from "./DatabaseBaseModel/DatabaseBaseModel";
import ColumnAccessControl from "../../Types/Database/AccessControl/ColumnAccessControl";
import TableAccessControl from "../../Types/Database/AccessControl/TableAccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import ColumnType from "../../Types/Database/ColumnType";
import TableColumn from "../../Types/Database/TableColumn";
import TableColumnType from "../../Types/Database/TableColumnType";
import TableMetadata from "../../Types/Database/TableMetadata";
import TimeOrderedIds from "../../Types/Database/TimeOrderedIds";
import IconProp from "../../Types/Icon/IconProp";
import { JSONObject } from "../../Types/JSON";
import ObjectID from "../../Types/ObjectID";
import { Column, Entity, Index } from "typeorm";

/*
 * A change's kind (InstanceChangeKind), written out so that every page that
 * loads this model does not load OneUptime Health's types too.
 */
export const INSTANCE_CHANGE_EVENT_KINDS: ReadonlyArray<string> = [
  "process-started",
  "version-changed",
  "settings-changed",
  "migrations-ran",
];

/*
 * ONE CHANGE TO THIS ONEUPTIME SERVER (#12800).
 *
 * What changed, for when something starts needing attention: a process
 * started, with its role, host and version; the version changed; a master
 * admin saved server settings - the names of the fields that changed and
 * who saved them, never their values; schema migrations ran. OneUptime
 * Health draws them on its History and names those of the 2 hours before a
 * finding began beside it (InstanceChanges).
 *
 * Written once and never changed. A change that more than one process may
 * write - the first process of a new version to start - carries a key no
 * other row may carry (IDX_instance_change_event_dedupe_key), so it is
 * written once however many start at once.
 *
 * Instance-wide (no project) and internal, kept 90 days: the server writes
 * it, master admins read it through GET /admin/health/findings-history and
 * the support bundle, and it has no CRUD API.
 */
@TableAccessControl({
  create: [],
  read: [],
  delete: [],
  update: [],
})
@TableMetadata({
  tableName: "InstanceChangeEvent",
  singularName: "Instance Change Event",
  pluralName: "Instance Change Events",
  icon: IconProp.Heartbeat,
  tableDescription:
    "Internal record of changes to this OneUptime server: process starts, version changes, server settings saved and schema migrations run.",
})
@TimeOrderedIds()
@Entity({
  name: "InstanceChangeEvent",
})
@Index("IDX_instance_change_event_dedupe_key", ["dedupeKey"], {
  unique: true,
  where: '"dedupeKey" IS NOT NULL',
})
export default class InstanceChangeEvent extends BaseModel {
  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.ShortText,
    allowedValues: [...INSTANCE_CHANGE_EVENT_KINDS],
    title: "Kind",
    description:
      "What changed: process-started, version-changed, settings-changed or migrations-ran.",
  })
  @Column({
    nullable: false,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public kind?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.Date,
    title: "Occurred At",
    description: "When it changed.",
  })
  @Index()
  @Column({
    nullable: false,
    type: ColumnType.Date,
  })
  public occurredAt?: Date = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ShortText,
    title: "App Version",
    description:
      "The OneUptime version that ran when it changed; for a version change, the new one.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ShortText,
    length: ColumnLength.ShortText,
  })
  public appVersion?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.ObjectID,
    title: "Actor User ID",
    description:
      "Who made the change, for settings saved: the master admin, or the one the master API key acts as. Empty for a change no person made.",
  })
  @Column({
    nullable: true,
    type: ColumnType.ObjectID,
    transformer: ObjectID.getDatabaseTransformer(),
  })
  public actorUserId?: ObjectID = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: true,
    type: TableColumnType.LongText,
    title: "Summary",
    description:
      "The change in a sentence, in English, for the support bundle: never a setting's value.",
  })
  @Column({
    nullable: false,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public summary?: string = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.JSON,
    title: "Metadata",
    description:
      "What else is known of it: a process's role and host, the version before, the names of the settings saved, the migrations run. Never a setting's value.",
  })
  @Column({
    nullable: true,
    type: ColumnType.JSON,
  })
  public metadata?: JSONObject = undefined;

  @ColumnAccessControl({
    create: [],
    read: [],
    update: [],
  })
  @TableColumn({
    required: false,
    type: TableColumnType.LongText,
    title: "Dedupe Key",
    description:
      "For a change more than one process may write, what makes it one: a second row with the same key is not written.",
  })
  @Column({
    nullable: true,
    type: ColumnType.LongText,
    length: ColumnLength.LongText,
  })
  public dedupeKey?: string = undefined;
}
