import Models from "../../../Models/DatabaseModels/Index";
import Alert from "../../../Models/DatabaseModels/Alert";
import { AlertFeedEventType } from "../../../Models/DatabaseModels/AlertFeed";
import AlertReminderRule from "../../../Models/DatabaseModels/AlertReminderRule";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentAlert from "../../../Models/DatabaseModels/IncidentAlert";
import { IncidentFeedEventType } from "../../../Models/DatabaseModels/IncidentFeed";
import Project from "../../../Models/DatabaseModels/Project";
import User from "../../../Models/DatabaseModels/User";
import ModelPermission from "../../../Server/Types/Database/Permissions/Index";
import ReadPermission from "../../../Server/Types/Database/Permissions/ReadPermission";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { OwnedThroughMetadata } from "../../../Types/Database/AccessControl/OwnedThrough";
import { RECORD_ACTOR_COLUMNS } from "../../../Types/Database/RecordActor";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import { UniqueColumnsTogetherMetadata } from "../../../Types/Database/UniqueColumnsTogether";
import { INCIDENT_ALERT_ALREADY_LINKED_MESSAGE } from "../../../Types/Incident/IncidentAlertLink";
import ObjectID from "../../../Types/ObjectID";
import ReminderStopState from "../../../Types/Reminder/ReminderStopState";
import Permission, {
  PermissionGroup,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import PermissionDescriptions, {
  DescribedPermissionProps,
} from "../../../Types/PermissionDescriptions";
import UserType from "../../../Types/UserType";
import UserAttribution from "../../../Types/Database/UserAttribution";
import { getFeedEventTypeLabel } from "../../../UI/Components/Feed/FeedOptions";
import { describe, expect, test } from "@jest/globals";
import { getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import type { RelationMetadataArgs } from "typeorm/metadata-args/RelationMetadataArgs";

/*
 * IncidentAlert: an alert linked to an incident, at the schema and
 * permission level.
 *
 * The service tests pass just as happily against a link table the wrong role
 * can write, whose pair is not unique, that forgets the incident's label
 * scope, or that an edit can re-point at another alert. The dashboard pages,
 * the migration and the docs all name what is pinned here, so a change to
 * the model fails here first.
 */

type ModelType = { new (): BaseModel };

const MODEL_TYPES: Array<ModelType> = Models as Array<ModelType>;
const PERMISSION_PROPS: Array<DescribedPermissionProps> =
  PermissionDescriptions.getAllPermissionProps();

const PROJECT_ID: ObjectID = new ObjectID(
  "0194d4ba-0000-4000-8000-000000000001",
);

const WRITERS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.IncidentAdmin,
  Permission.IncidentMember,
  Permission.AlertAdmin,
  Permission.AlertMember,
];

const READERS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.ProjectMember,
  Permission.Viewer,
  Permission.IncidentAdmin,
  Permission.IncidentMember,
  Permission.IncidentViewer,
  Permission.AlertAdmin,
  Permission.AlertMember,
  Permission.AlertViewer,
  Permission.ReadIncidentAlert,
];

const GRANULAR_PERMISSIONS: Array<Permission> = [
  Permission.CreateIncidentAlert,
  Permission.DeleteIncidentAlert,
  Permission.EditIncidentAlert,
  Permission.ReadIncidentAlert,
];

function model(): IncidentAlert {
  return new IncidentAlert();
}

function propsWith(permission: Permission): DatabaseCommonInteractionProps {
  const tenantPermission: UserTenantAccessPermission = {
    projectId: PROJECT_ID,
    _type: "UserTenantAccessPermission",
    permissions: [
      {
        _type: "UserPermission",
        permission: permission,
        labelIds: [],
        isBlockPermission: false,
      },
    ],
  };

  return {
    tenantId: PROJECT_ID,
    userId: ObjectID.generate(),
    userType: UserType.User,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: tenantPermission,
    },
  };
}

function linkPayload(): IncidentAlert {
  const link: IncidentAlert = new IncidentAlert();
  link.projectId = PROJECT_ID;
  link.incidentId = ObjectID.generate();
  link.alertId = ObjectID.generate();
  return link;
}

describe("IncidentAlert registration", () => {
  test("is a registered database model", () => {
    expect(MODEL_TYPES).toContain(IncidentAlert);
  });

  test("owns its table name and CRUD route", () => {
    expect(model().tableName).toBe("IncidentAlert");
    expect(model().getCrudApiPath()?.toString()).toBe("/incident-alert");

    const routeClaimants: Array<string> = MODEL_TYPES.filter(
      (modelType: ModelType) => {
        return (
          new modelType().getCrudApiPath()?.toString() === "/incident-alert"
        );
      },
    ).map((modelType: ModelType) => {
      return modelType.name;
    });
    const tableClaimants: Array<string> = MODEL_TYPES.filter(
      (modelType: ModelType) => {
        return new modelType().tableName === "IncidentAlert";
      },
    ).map((modelType: ModelType) => {
      return modelType.name;
    });

    // A duplicate route silently shadows another model's API.
    expect(routeClaimants).toEqual(["IncidentAlert"]);
    expect(tableClaimants).toEqual(["IncidentAlert"]);
  });

  test("is named and documented for the API reference", () => {
    expect(model().singularName).toBe("Incident Alert");
    expect(model().pluralName).toBe("Incident Alerts");
    expect(model().tableDescription?.length).toBeGreaterThan(0);
  });

  test("is scoped to a project through projectId", () => {
    expect(model().getTenantColumn()).toBe("projectId");
  });

  test("is documented, exposed to MCP, and offered to workflows", () => {
    expect(model().enableDocumentation).toBe(true);
    expect(model().enableMCP).toBe(true);
    expect(model().enableWorkflowOn).toEqual({
      create: true,
      delete: true,
      update: true,
      read: true,
    });
  });
});

describe("IncidentAlert table permissions", () => {
  test("create, delete and update: the incident and alert writers", () => {
    expect(model().getCreatePermissions()).toEqual([
      ...WRITERS,
      Permission.CreateIncidentAlert,
    ]);
    expect(model().getDeletePermissions()).toEqual([
      ...WRITERS,
      Permission.DeleteIncidentAlert,
    ]);
    expect(model().getUpdatePermissions()).toEqual([
      ...WRITERS,
      Permission.EditIncidentAlert,
    ]);
  });

  test("read: the incident and alert readers", () => {
    expect(model().getReadPermissions()).toEqual(READERS);
  });

  test("no list names ProjectUser", () => {
    for (const list of [
      model().getCreatePermissions(),
      model().getReadPermissions(),
      model().getUpdatePermissions(),
      model().getDeletePermissions(),
    ]) {
      expect(list).not.toContain(Permission.ProjectUser);
    }
  });

  test.each(GRANULAR_PERMISSIONS)(
    "%s is a tenant-assignable Incident permission, not a label permission",
    (permission: Permission) => {
      const props: DescribedPermissionProps | undefined = PERMISSION_PROPS.find(
        (candidate: DescribedPermissionProps) => {
          return candidate.permission === permission;
        },
      );

      expect(props).toBeDefined();
      expect(props!.group).toBe(PermissionGroup.Incident);
      expect(props!.isAssignableToTenant).toBe(true);
      expect(props!.isAccessControlPermission).toBe(false);
      expect(props!.title.length).toBeGreaterThan(0);
      expect(props!.description.length).toBeGreaterThan(0);
    },
  );

  test("every permission the model names is in the permission catalogue", () => {
    const named: Set<Permission> = new Set([
      ...model().getCreatePermissions(),
      ...model().getReadPermissions(),
      ...model().getUpdatePermissions(),
      ...model().getDeletePermissions(),
    ]);

    for (const access of Object.values(
      model().getColumnAccessControlForAllColumns(),
    )) {
      for (const permission of [
        ...access.create,
        ...access.read,
        ...access.update,
      ]) {
        named.add(permission);
      }
    }

    for (const permission of named) {
      expect({
        permission,
        catalogued: PERMISSION_PROPS.some(
          (candidate: DescribedPermissionProps) => {
            return candidate.permission === permission;
          },
        ),
      }).toEqual({ permission, catalogued: true });
    }
  });

  test.each([
    Permission.ProjectMember,
    Permission.IncidentMember,
    Permission.AlertMember,
    Permission.ProjectAdmin,
    Permission.CreateIncidentAlert,
  ])("%s may create a link", (permission: Permission) => {
    expect(() => {
      ModelPermission.checkCreatePermissions(
        IncidentAlert,
        linkPayload(),
        propsWith(permission),
      );
    }).not.toThrow();
  });

  test.each([
    Permission.Viewer,
    Permission.IncidentViewer,
    Permission.AlertViewer,
    Permission.ReadIncidentAlert,
  ])("%s may not create a link", (permission: Permission) => {
    expect(() => {
      ModelPermission.checkCreatePermissions(
        IncidentAlert,
        linkPayload(),
        propsWith(permission),
      );
    }).toThrow();
  });

  /*
   * Who linked a link is OneUptime's to say (UserAttribution): no request
   * may write it, DatabaseService takes it out of every write it does not
   * make itself, and the column check skips it as computed, so a client
   * that still sends one is not refused for it. Who deleted a link is no
   * column at all: a link is deleted outright (#10469).
   */
  test.each(["createdByUser", "createdByUserId"])(
    "nobody can set %s",
    (column: string) => {
      const model: IncidentAlert = new IncidentAlert();

      expect(model.getColumnAccessControlFor(column)?.create).toEqual([]);
      expect(model.getColumnAccessControlFor(column)?.update).toEqual([]);
      expect(model.getTableColumnMetadata(column).computed).toBe(true);
      expect(UserAttribution.getColumns(model)).toContain(column);
    },
  );
});

describe("IncidentAlert columns", () => {
  const COLUMNS: Array<string> = [
    "project",
    "projectId",
    "incident",
    "incidentId",
    "alert",
    "alertId",
    "createdByUser",
    "createdByUserId",
  ];

  test("has exactly the columns the migrations leave", () => {
    const baseColumns: Array<string> = [
      "_id",
      "createdAt",
      "updatedAt",
      "deletedAt",
      "version",
      // What created each record and who last modified it (#10290).
      ...RECORD_ACTOR_COLUMNS,
    ];

    expect([...model().getTableColumns().columns].sort()).toEqual(
      [...baseColumns, ...COLUMNS].sort(),
    );
  });

  test.each(COLUMNS)(
    "%s cannot be edited: a link is created or removed, never changed",
    (column: string) => {
      const access: ColumnAccessControl | null =
        model().getColumnAccessControlFor(column);

      expect(access).not.toBeNull();
      expect(access!.update).toEqual([]);
    },
  );

  test.each(["projectId", "incidentId", "alertId"])(
    "%s is a required id that relation queries may read",
    (column: string) => {
      const metadata: TableColumnMetadata =
        model().getTableColumnMetadata(column);

      expect(metadata.type).toBe(TableColumnType.ObjectID);
      expect(metadata.required).toBe(true);
      expect(metadata.canReadOnRelationQuery).toBe(true);
    },
  );

  test.each(["createdByUserId"])("%s is optional", (column: string) => {
    expect(Boolean(model().getTableColumnMetadata(column).required)).toBe(
      false,
    );
  });

  interface RelationCase {
    relation: string;
    idColumn: string;
    modelType: ModelType;
    onDelete: string;
  }

  test.each([
    {
      relation: "project",
      idColumn: "projectId",
      modelType: Project,
      onDelete: "CASCADE",
    },
    {
      relation: "incident",
      idColumn: "incidentId",
      modelType: Incident,
      onDelete: "CASCADE",
    },
    {
      relation: "alert",
      idColumn: "alertId",
      modelType: Alert,
      onDelete: "CASCADE",
    },
  ] as Array<RelationCase>)(
    "$relation points at its model through $idColumn, and is $onDelete on delete",
    ({ relation, idColumn, modelType, onDelete }: RelationCase) => {
      const metadata: TableColumnMetadata =
        model().getTableColumnMetadata(relation);

      expect(metadata.type).toBe(TableColumnType.Entity);
      expect(metadata.modelType).toBe(modelType);
      expect(metadata.manyToOneRelationColumn).toBe(idColumn);

      const relationArgs: RelationMetadataArgs | undefined =
        getMetadataArgsStorage().relations.find(
          (candidate: RelationMetadataArgs) => {
            return (
              candidate.target === IncidentAlert &&
              candidate.propertyName === relation
            );
          },
        );

      expect(relationArgs?.relationType).toBe("many-to-one");
      expect(relationArgs?.options.onDelete).toBe(onDelete);
    },
  );

  test("createdByUser points at the user through createdByUserId, and keeps no key: the link keeps naming them when their account goes (#12212)", () => {
    const metadata: TableColumnMetadata =
      model().getTableColumnMetadata("createdByUser");

    expect(metadata.type).toBe(TableColumnType.Entity);
    expect(metadata.modelType).toBe(User);
    expect(metadata.manyToOneRelationColumn).toBe("createdByUserId");

    const relationArgs: RelationMetadataArgs | undefined =
      getMetadataArgsStorage().relations.find(
        (candidate: RelationMetadataArgs) => {
          return (
            candidate.target === IncidentAlert &&
            candidate.propertyName === "createdByUser"
          );
        },
      );

    expect(relationArgs?.relationType).toBe("many-to-one");
    expect(relationArgs?.options.createForeignKeyConstraints).toBe(false);
    expect(relationArgs?.options.onDelete).toBeUndefined();
  });

  test("says nothing of who deleted a link: it is deleted outright", () => {
    expect(model().hasColumn("deletedByUser")).toBe(false);
    expect(model().hasColumn("deletedByUserId")).toBe(false);
  });
});

describe("IncidentAlert uniqueness and scope", () => {
  test("a pair can only be linked once: a unique index backs the service check", () => {
    const indexes: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
        return index.target === IncidentAlert && Array.isArray(index.columns);
      });

    const unique: Array<IndexMetadataArgs> = indexes.filter(
      (index: IndexMetadataArgs) => {
        return index.unique === true;
      },
    );

    expect(unique).toHaveLength(1);
    expect(unique[0]!.columns).toEqual(["incidentId", "alertId", "projectId"]);

    const constraints: Array<UniqueColumnsTogetherMetadata> =
      model().getUniqueColumnsTogether();

    expect(constraints).toEqual([
      {
        columnNames: ["incidentId", "alertId", "projectId"],
        errorMessage: "This alert is already linked to this incident.",
      },
    ]);
  });

  test("the unique-together check and the service's unique-index answer share one message", () => {
    /*
     * IncidentAlertService.getException answers a unique-index violation
     * with INCIDENT_ALERT_ALREADY_LINKED_MESSAGE, and the dashboard counts a
     * link as done by that message, so the pre-check must use it too.
     */
    expect(model().getUniqueColumnsTogether()[0]!.errorMessage).toBe(
      INCIDENT_ALERT_ALREADY_LINKED_MESSAGE,
    );
  });

  /*
   * A link is read through its incident - a caller who may read incidents
   * reads the links of the incidents they may read - but reading the
   * incident is optional: an alert responder who may read no incident still
   * sees which incidents their alerts are linked to. A grant or a block
   * limited to labels also follows the labels of both records it names.
   */
  test("reads follow the incident's labels, and alert responders read without incidents", () => {
    expect(model().canAccessIfCanReadOn).toBe("incident");
    expect(model().isParentReadOptional).toBe(true);

    const keys: Array<string> = ReadPermission.getLabelledReferences(
      IncidentAlert,
    ).keys.map((key: { column: string }): string => {
      return key.column;
    });

    expect(keys).toEqual(expect.arrayContaining(["incidentId", "alertId"]));
  });

  test("owners see the links of the incidents they own", () => {
    const ownedThrough: OwnedThroughMetadata | null = model().ownedThrough;

    expect(ownedThrough?.fkColumn).toBe("incidentId");
    expect(ownedThrough?.parentModels).toEqual([Incident]);
    expect(ownedThrough?.includeProjectScope).toBe(false);
  });
});

describe("the project switches for linked alerts", () => {
  const SWITCHES: Array<string> = [
    "acknowledgeLinkedAlertsWhenIncidentAcknowledged",
    "resolveLinkedAlertsWhenIncidentResolved",
  ];

  // The @Column a switch is stored with: what the database itself defaults to.
  function storedColumn(column: string): ColumnMetadataArgs | undefined {
    return getMetadataArgsStorage().columns.find(
      (candidate: ColumnMetadataArgs) => {
        return (
          candidate.target === Project && candidate.propertyName === column
        );
      },
    );
  }

  /*
   * On by default: a new project's linked alerts follow their incident. The
   * API reference, the Terraform provider and the database all read this
   * default, so the model's two declarations must agree.
   */
  test.each(SWITCHES)(
    "%s is an on-by-default boolean only owners and admins may change",
    (column: string) => {
      const project: Project = new Project();
      const metadata: TableColumnMetadata =
        project.getTableColumnMetadata(column);
      const access: ColumnAccessControl | null =
        project.getColumnAccessControlFor(column);

      expect(metadata.type).toBe(TableColumnType.Boolean);
      expect(metadata.required).toBe(true);
      expect(metadata.defaultValue).toBe(true);
      expect(project.isDefaultValueColumn(column)).toBe(true);
      expect(access!.create).toEqual([]);
      expect(access!.update).toEqual([
        Permission.ProjectOwner,
        Permission.ProjectAdmin,
      ]);
      expect(access!.read).toContain(Permission.ProjectMember);
    },
  );

  test.each(SWITCHES)(
    "%s defaults to true in the database too, and is never null",
    (column: string) => {
      const stored: ColumnMetadataArgs | undefined = storedColumn(column);

      expect(stored).toBeDefined();
      expect(stored!.options.default).toBe(true);
      expect(stored!.options.nullable).toBe(false);
      expect(stored!.options.default).toBe(
        new Project().getTableColumnMetadata(column).defaultValue,
      );
    },
  );

  /*
   * Nobody may set a switch on create (create: []), and a new model leaves
   * both unset, so every project - from the dashboard, the API or a test
   * fixture - starts from the database default rather than an explicit
   * false some create path happened to send.
   */
  test.each(SWITCHES)(
    "%s is never written on create, so a new project gets the default",
    (column: string) => {
      const project: Project = new Project();

      expect((project as unknown as Record<string, unknown>)[column]).toBe(
        undefined,
      );
      expect(project.getColumnAccessControlFor(column)!.create).toEqual([]);
    },
  );

  /*
   * The description is published in the API reference and the Terraform
   * docs, where "default: true" alone would suggest an upgrade switches
   * every project on. It does not: the migration only changes the column
   * default.
   */
  test.each(SWITCHES)(
    "%s tells API readers existing projects keep their setting",
    (column: string) => {
      const description: string =
        new Project().getTableColumnMetadata(column).description || "";

      expect(description).toContain(
        "On for new projects created in OneUptime; projects that existed before keep their setting.",
      );
      expect(description).not.toMatch(/off by default/i);
      expect(description).not.toMatch(/opt[- ]in/i);
    },
  );

  /*
   * Acknowledging an alert always stops its on-call escalation, but its
   * reminders stop on Acknowledged only when its reminder rule says so - and
   * a reminder rule stops on Resolved unless it is changed. The description
   * is published in the API reference, so it must not promise more.
   */
  test("the acknowledge switch promises reminders stop only when the reminder rule stops on Acknowledged", () => {
    const description: string =
      new Project().getTableColumnMetadata(
        "acknowledgeLinkedAlertsWhenIncidentAcknowledged",
      ).description || "";

    expect(description).toBe(
      "When enabled, acknowledging an incident also acknowledges every alert linked to it. This stops those alerts' on-call escalations, and their reminders only when the alert reminder rule is set to stop on Acknowledged. Alerts linked to an incident that is already acknowledged are acknowledged as they are linked. On for new projects created in OneUptime; projects that existed before keep their setting.",
    );
    expect(description).not.toContain("escalations and reminders");

    expect(
      new AlertReminderRule().getTableColumnMetadata("stopRemindersOnState")
        .defaultValue,
    ).toBe(ReminderStopState.Resolved);
  });
});

describe("the feed events a link writes", () => {
  test.each([
    [
      AlertFeedEventType.LinkedToIncident,
      "LinkedToIncident",
      "Linked to Incident",
    ],
    [
      AlertFeedEventType.UnlinkedFromIncident,
      "UnlinkedFromIncident",
      "Unlinked from Incident",
    ],
    [IncidentFeedEventType.AlertLinked, "AlertLinked", "Alert Linked"],
    [IncidentFeedEventType.AlertUnlinked, "AlertUnlinked", "Alert Unlinked"],
  ])(
    "%s is stored as %s and labelled %s",
    (eventType: string, stored: string, label: string) => {
      expect(eventType).toBe(stored);
      expect(getFeedEventTypeLabel(eventType)).toBe(label);
    },
  );
});
