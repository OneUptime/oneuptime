import OwnerTableRegistry, {
  OwnerTablePair,
} from "../../../../../Server/Types/Database/Permissions/OwnerTableRegistry";
import PrivateRecordPermission, {
  ALSO_PART_OF,
  PRIVATE_RECORD_KINDS,
  PrivateRecordColumn,
  PrivateRecordKind,
} from "../../../../../Server/Types/Database/Permissions/PrivateRecordPermission";
import AllModelTypes from "../../../../../Models/DatabaseModels/Index";
import UserPermissionUtil from "../../../../../Server/Utils/UserPermission/UserPermission";
import { PRIVATE_RECORD_BYPASS_PERMISSIONS } from "../../../../../Server/Utils/PrivacyFilterUtil";
import SharedPrivateRecordParts, {
  ALSO_PART_OF as SHARED_ALSO_PART_OF,
  PRIVATE_RECORD_TABLES,
} from "../../../../../Types/PrivateRecord/PrivateRecordParts";
import PrivateRecordHeld from "../../../../../Types/PrivateRecord/PrivateRecordHeld";
import { ColumnAccessControl } from "../../../../../Types/BaseDatabase/AccessControl";
import Dictionary from "../../../../../Types/Dictionary";
import Permission from "../../../../../Types/Permission";
import BaseModel from "../../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { TableColumnMetadata } from "../../../../../Types/Database/TableColumn";
import TableColumnType from "../../../../../Types/Database/TableColumnType";
import { describe, expect, test } from "@jest/globals";
import * as fs from "fs";
import * as path from "path";
import { getMetadataArgsStorage } from "typeorm";
import { JoinTableMetadataArgs } from "typeorm/metadata-args/JoinTableMetadataArgs";
import { RelationMetadataArgs } from "typeorm/metadata-args/RelationMetadataArgs";

/*
 * EVERY KIND OF PRIVATE RECORD, AND EVERY PART OF ONE, IS HELD TO THE RULE.
 *
 * A private incident, alert or episode is seen only by its owners, and
 * changed only with the permissions of the teams that own it and of the
 * people named as its owners (PrivateRecordPermission). The rule names the
 * kinds' tables itself, as the privacy filters do, and reaches a part of
 * one - a note, an owner, a state change, a role - through the key the part
 * names it by. So here:
 *
 *   - the kinds are exactly the models that can be marked private, and each
 *     names the tables its model keeps its owners and labels in;
 *   - every part of a private record - every model read through one
 *     (@CanAccessIfCanReadOn) - is listed, names it by a key column, and is
 *     read only through the record's privacy filter: a part added to a kind
 *     is a part added here, and its service filters what it reads.
 */

const SERVICES_DIRECTORY: string = path.join(
  __dirname,
  "../../../../../Server/Services",
);

const modelName: (modelType: { new (): BaseModel }) => string = (modelType: {
  new (): BaseModel;
}): string => {
  return (modelType as unknown as { name: string }).name;
};

const modelOfTable: (tableName: string) => { new (): BaseModel } = (
  tableName: string,
): { new (): BaseModel } => {
  const found: { new (): BaseModel } | undefined = AllModelTypes.find(
    (modelType: { new (): BaseModel }): boolean => {
      return new modelType().tableName === tableName;
    },
  );

  if (!found) {
    throw new Error(`No model has the table ${tableName}.`);
  }

  return found;
};

/*
 * Every part of a private record, by model, with the key that names it. A
 * new one belongs here once its service reads it through the record's
 * privacy filter (checked below) - every write of it is held to the rule
 * already, by that key.
 */
const PARTS: Record<string, { kind: string; key: string }> = {
  AlertEpisodeFeed: { kind: "AlertEpisode", key: "alertEpisodeId" },
  AlertEpisodeInternalNote: { kind: "AlertEpisode", key: "alertEpisodeId" },
  AlertEpisodeMember: { kind: "Alert", key: "alertId" },
  AlertEpisodeOwnerTeam: { kind: "AlertEpisode", key: "alertEpisodeId" },
  AlertEpisodeOwnerUser: { kind: "AlertEpisode", key: "alertEpisodeId" },
  AlertEpisodeStateTimeline: { kind: "AlertEpisode", key: "alertEpisodeId" },
  AlertFeed: { kind: "Alert", key: "alertId" },
  AlertInternalNote: { kind: "Alert", key: "alertId" },
  AlertMeasurementValue: { kind: "Alert", key: "alertId" },
  AlertOwnerTeam: { kind: "Alert", key: "alertId" },
  AlertOwnerUser: { kind: "Alert", key: "alertId" },
  AlertStateTimeline: { kind: "Alert", key: "alertId" },
  AlertVideoCall: { kind: "Alert", key: "alertId" },
  IncidentAlert: { kind: "Incident", key: "incidentId" },
  IncidentEpisodeFeed: { kind: "IncidentEpisode", key: "incidentEpisodeId" },
  IncidentEpisodeInternalNote: {
    kind: "IncidentEpisode",
    key: "incidentEpisodeId",
  },
  IncidentEpisodeMember: { kind: "Incident", key: "incidentId" },
  IncidentEpisodeOwnerTeam: {
    kind: "IncidentEpisode",
    key: "incidentEpisodeId",
  },
  IncidentEpisodeOwnerUser: {
    kind: "IncidentEpisode",
    key: "incidentEpisodeId",
  },
  IncidentEpisodePublicNote: {
    kind: "IncidentEpisode",
    key: "incidentEpisodeId",
  },
  IncidentEpisodeRoleMember: {
    kind: "IncidentEpisode",
    key: "incidentEpisodeId",
  },
  IncidentEpisodeStateTimeline: {
    kind: "IncidentEpisode",
    key: "incidentEpisodeId",
  },
  IncidentFeed: { kind: "Incident", key: "incidentId" },
  IncidentInternalNote: { kind: "Incident", key: "incidentId" },
  IncidentMeasurementValue: { kind: "Incident", key: "incidentId" },
  IncidentMember: { kind: "Incident", key: "incidentId" },
  IncidentOwnerTeam: { kind: "Incident", key: "incidentId" },
  IncidentOwnerUser: { kind: "Incident", key: "incidentId" },
  IncidentPostmortemActionItem: { kind: "Incident", key: "incidentId" },
  // A postmortem's comments, versions and live document (#12070).
  IncidentPostmortemComment: { kind: "Incident", key: "incidentId" },
  IncidentPostmortemVersion: { kind: "Incident", key: "incidentId" },
  IncidentPublicNote: { kind: "Incident", key: "incidentId" },
  IncidentSla: { kind: "Incident", key: "incidentId" },
  IncidentStateTimeline: { kind: "Incident", key: "incidentId" },
  IncidentVideoCall: { kind: "Incident", key: "incidentId" },
};

describe("the kinds of private record", () => {
  test("are exactly the models that can be marked private", () => {
    const privateModels: Array<string> = AllModelTypes.filter(
      (modelType: { new (): BaseModel }): boolean => {
        return Boolean(new modelType().getTableColumnMetadata("isPrivate"));
      },
    )
      .map((modelType: { new (): BaseModel }): string => {
        return new modelType().tableName || "";
      })
      .sort();

    expect(
      PRIVATE_RECORD_KINDS.map((kind: PrivateRecordKind): string => {
        return kind.tableName;
      }).sort(),
    ).toEqual(privateModels);
  });

  test.each([...PRIVATE_RECORD_KINDS])(
    "$tableName names the tables its model keeps its owners in",
    (kind: PrivateRecordKind) => {
      const pair: OwnerTablePair | undefined = OwnerTableRegistry.get(
        modelName(modelOfTable(kind.tableName)),
      );

      expect(pair).toBeDefined();
      expect(pair!.fkColumn).toBe(kind.ownerKey);
      expect(new pair!.ownerUserService.modelType().tableName).toBe(
        kind.ownerUserTable,
      );
      expect(new pair!.ownerTeamService.modelType().tableName).toBe(
        kind.ownerTeamTable,
      );

      // The owner rows name a person, and a team, by these columns.
      expect(
        new pair!.ownerUserService.modelType().getTableColumnMetadata("userId"),
      ).toBeDefined();
      expect(
        new pair!.ownerTeamService.modelType().getTableColumnMetadata("teamId"),
      ).toBeDefined();
    },
  );

  test.each([...PRIVATE_RECORD_KINDS])(
    "$tableName names the table its model keeps its labels in",
    (kind: PrivateRecordKind) => {
      const modelType: { new (): BaseModel } = modelOfTable(kind.tableName);
      const labelsColumn: string | null =
        new modelType().getAccessControlColumn();

      expect(labelsColumn).toBe("labels");

      const joinTable: JoinTableMetadataArgs | undefined =
        getMetadataArgsStorage().joinTables.find(
          (candidate: JoinTableMetadataArgs): boolean => {
            return (
              candidate.target === modelType &&
              candidate.propertyName === labelsColumn
            );
          },
        );

      expect(joinTable?.name).toBe(kind.labelTable);
      expect(joinTable?.joinColumns?.[0]?.name).toBe(kind.labelRecordKey);
      expect(joinTable?.inverseJoinColumns?.[0]?.name).toBe(kind.labelKey);
    },
  );
});

describe("every part of a private record", () => {
  const parts: Array<{
    modelType: { new (): BaseModel };
    column: PrivateRecordColumn;
  }> = AllModelTypes.map((modelType: { new (): BaseModel }) => {
    return {
      modelType: modelType,
      column: PrivateRecordPermission.getPrivateRecordColumn(modelType),
    };
  })
    .filter(
      (entry: {
        modelType: { new (): BaseModel };
        column: PrivateRecordColumn | null;
      }): boolean => {
        return Boolean(entry.column && !entry.column.isRecord);
      },
    )
    .map(
      (entry: {
        modelType: { new (): BaseModel };
        column: PrivateRecordColumn | null;
      }) => {
        return {
          modelType: entry.modelType,
          column: entry.column!,
        };
      },
    );

  test("is listed, with the kind and the key it is a part of one by", () => {
    const found: Record<string, { kind: string; key: string }> = {};

    for (const part of parts) {
      found[modelName(part.modelType)] = {
        kind: part.column.kind.tableName,
        key: part.column.column,
      };
    }

    expect(found).toEqual(PARTS);
  });

  test.each(
    Object.keys(PARTS).map((name: string) => {
      return [name];
    }),
  )(
    "%s is read through its record by a key column of its own",
    (name: string) => {
      const modelType: { new (): BaseModel } = AllModelTypes.find(
        (candidate: { new (): BaseModel }): boolean => {
          return modelName(candidate) === name;
        },
      )!;
      const model: BaseModel = new modelType();
      const relation: TableColumnMetadata = model.getTableColumnMetadata(
        model.canAccessIfCanReadOn!,
      );

      expect(relation.type).toBe(TableColumnType.Entity);
      expect(relation.manyToOneRelationColumn).toBe(PARTS[name]!.key);
      expect(model.getTableColumnMetadata(PARTS[name]!.key)).toBeDefined();
    },
  );

  test.each(
    Object.keys(PARTS).map((name: string) => {
      return [name];
    }),
  )(
    "%s's service reads it only through its record's privacy filter",
    (name: string) => {
      const kind: string = PARTS[name]!.kind;
      const servicePath: string = path.join(
        SERVICES_DIRECTORY,
        `${name}Service.ts`,
      );

      expect(fs.existsSync(servicePath)).toBe(true);

      const source: string = fs.readFileSync(servicePath, "utf8");
      const filter: string = `apply${kind}RelatedRecordPrivacyFilter`;

      // A read, a count, and the filter of the record it is a part of.
      expect(source).toContain(filter);
      expect(source).toContain("onBeforeFind(");
      expect(source).toContain("countBy(");

      const findHook: string = source.slice(
        source.indexOf("onBeforeFind("),
        source.indexOf("onBeforeFind(") + 600,
      );
      const countHook: string = source.slice(
        source.indexOf("countBy("),
        source.indexOf("countBy(") + 600,
      );

      // Directly, or through a helper of the service's that applies it.
      for (const hook of [findHook, countHook]) {
        expect(
          hook.includes(filter) || hook.includes("applyPrivacyFilters("),
        ).toBe(true);
      }
    },
  );
});

/*
 * A part that names a second private record beside the one it is read
 * through - an episode's member row its episode, an incident's link to an
 * alert the alert - is as much a part of that one: its writes are held to
 * both (ALSO_PART_OF), and its service reads it through both privacy
 * filters.
 *
 * So is what is done ABOUT a private record, though it is read through
 * something that is not private (#8913): a page of an on-call policy and its
 * steps, about the incident, alert or episode they name; a runbook run
 * linked to an incident or an alert; a fix OneUptime AI proposed for one.
 * Their writes are held to the records they name, and their services read
 * them only where the reader sees every record they name.
 */
const PAGE_KEYS: Array<{ kind: string; key: string }> = [
  { kind: "Incident", key: "triggeredByIncidentId" },
  { kind: "Alert", key: "triggeredByAlertId" },
  { kind: "IncidentEpisode", key: "triggeredByIncidentEpisodeId" },
  { kind: "AlertEpisode", key: "triggeredByAlertEpisodeId" },
];

const INCIDENT_AND_ALERT_KEYS: Array<{ kind: string; key: string }> = [
  { kind: "Incident", key: "incidentId" },
  { kind: "Alert", key: "alertId" },
];

const ALSO_PARTS: Record<string, Array<{ kind: string; key: string }>> = {
  AlertEpisodeMember: [{ kind: "AlertEpisode", key: "alertEpisodeId" }],
  IncidentEpisodeMember: [
    { kind: "IncidentEpisode", key: "incidentEpisodeId" },
  ],
  IncidentAlert: [{ kind: "Alert", key: "alertId" }],
  OnCallDutyPolicyExecutionLog: PAGE_KEYS,
  OnCallDutyPolicyExecutionLogTimeline: PAGE_KEYS,
  RunbookExecution: [
    { kind: "Incident", key: "incidentId" },
    { kind: "Alert", key: "alertId" },
  ],
  AutoRemediationSuggestion: [
    { kind: "Incident", key: "incidentId" },
    { kind: "Alert", key: "alertId" },
  ],
  /*
   * What OneUptime sent about a record, whose text quotes it: read only by
   * those who see the record. Only OneUptime writes them.
   */
  CallLog: INCIDENT_AND_ALERT_KEYS,
  EmailLog: INCIDENT_AND_ALERT_KEYS,
  LlmLog: INCIDENT_AND_ALERT_KEYS,
  PushNotificationLog: INCIDENT_AND_ALERT_KEYS,
  SmsLog: INCIDENT_AND_ALERT_KEYS,
  TelegramLog: INCIDENT_AND_ALERT_KEYS,
  WebhookLog: INCIDENT_AND_ALERT_KEYS,
  WhatsAppLog: INCIDENT_AND_ALERT_KEYS,
  WorkspaceNotificationLog: [
    { kind: "Incident", key: "incidentId" },
    { kind: "Alert", key: "alertId" },
    { kind: "IncidentEpisode", key: "incidentEpisodeId" },
    { kind: "AlertEpisode", key: "alertEpisodeId" },
  ],
};

/*
 * Every other model that names a private record, and why it is no part of
 * one: what OneUptime writes about a record (a log of a notification sent,
 * a page, an AI run), a record of another product that points at one, or a
 * record that is itself private-capable. A new model naming a private record
 * is classified here - a part, a second part, or none - before it ships.
 * One that is none still reads the record through its relation only where
 * its reader sees it (PrivateRecordReadFilter.getRelations, #9102;
 * PrivateRecordRelations.test lists every such relation).
 */
const NAMES_BUT_IS_NO_PART: Record<string, string> = {
  AIConversation: "a person's own conversation with OneUptime AI about it",
  Alert: "a private kind itself; its episode is OneUptime's to write",
  AutoRemediationDecision: "OneUptime AI's own decision, written by OneUptime",
  DataAlert:
    "what a data monitor's alert is about, written by OneUptime and read through its alerts' privacy filters",
  DataSecurityIssue: "a Data Security issue, which may point at one",
  FormSubmission: "a form's answer, which may have declared one",
  Incident: "a private kind itself; its episode is OneUptime's to write",
  IncidentPostmortemDocument:
    "the live document of an incident's postmortem, read and written only by OneUptime, for whoever reads the incident (#12071)",
  IncidentPostmortemDocumentEdit:
    "an edit of that live document, kept until it is folded into it, read and written only by OneUptime (#12174)",
  RumSessionPin: "a session replay pinned to it, a record of RUM",
  RumSessionReplayView: "a session replay's view, a record of RUM",
  SecurityCase: "a security case, which may point at one",
  UserOnCallLog:
    "a person's page, read only by that person, who was paged about the record",
  UserOnCallLogTimeline:
    "a step of a person's page, read only by that person, who was paged about the record",
};

describe("a part that names a second private record", () => {
  test("is listed with that record's kind and key", () => {
    const listed: Record<string, Array<{ kind: string; key: string }>> = {};

    for (const [table, keys] of Object.entries(ALSO_PART_OF)) {
      const modelType: { new (): BaseModel } = modelOfTable(table);

      listed[modelName(modelType)] = keys.map(
        (key: string): { kind: string; key: string } => {
          const column: PrivateRecordColumn | undefined =
            PrivateRecordPermission.getPrivateRecordColumns(modelType).find(
              (candidate: PrivateRecordColumn): boolean => {
                return candidate.column === key;
              },
            );

          return { kind: column?.kind.tableName || "", key: key };
        },
      );
    }

    expect(listed).toEqual(ALSO_PARTS);
  });

  test.each(
    Object.keys(ALSO_PARTS)
      .filter((name: string): boolean => {
        return Boolean(PARTS[name]);
      })
      .map((name: string) => {
        return [name];
      }),
  )(
    "%s's service reads it through both records' privacy filters",
    (name: string) => {
      const source: string = fs.readFileSync(
        path.join(SERVICES_DIRECTORY, `${name}Service.ts`),
        "utf8",
      );

      for (const kind of [
        PARTS[name]!.kind,
        ...ALSO_PARTS[name]!.map((part: { kind: string }): string => {
          return part.kind;
        }),
      ]) {
        expect(source).toContain(`apply${kind}RelatedRecordPrivacyFilter`);
      }
    },
  );

  /*
   * One read through no private record names records that may be private
   * by keys that may be empty (a page is about an incident OR an alert): its
   * service reads it, and counts it, only where the reader sees each of
   * them - every key at once (PrivateRecordReadFilter), or each kind's own
   * filter that lets an empty key through.
   */
  test.each(
    Object.keys(ALSO_PARTS)
      .filter((name: string): boolean => {
        return !PARTS[name];
      })
      .map((name: string) => {
        return [name];
      }),
  )(
    "%s's service reads it only where the reader sees every record it names",
    (name: string) => {
      const source: string = fs.readFileSync(
        path.join(SERVICES_DIRECTORY, `${name}Service.ts`),
        "utf8",
      );

      expect(source).toContain("onBeforeFind(");
      expect(source).toContain("countBy(");

      const findHook: string = source.slice(
        source.indexOf("onBeforeFind("),
        source.indexOf("onBeforeFind(") + 600,
      );
      const countHook: string = source.slice(
        source.indexOf("countBy("),
        source.indexOf("countBy(") + 600,
      );

      for (const hook of [findHook, countHook]) {
        const readsEveryKey: boolean = hook.includes(
          "PrivateRecordReadFilter.apply(",
        );
        const readsEachKind: boolean = ALSO_PARTS[name]!.every(
          (part: { kind: string }): boolean => {
            return hook.includes(
              `applyOptional${part.kind}RelatedRecordPrivacyFilter`,
            );
          },
        );

        expect({ name, reads: readsEveryKey || readsEachKind }).toEqual({
          name,
          reads: true,
        });
      }
    },
  );

  test("each one's writes are held to every record it is a part of", () => {
    for (const name of Object.keys(ALSO_PARTS)) {
      const modelType: { new (): BaseModel } = AllModelTypes.find(
        (candidate: { new (): BaseModel }): boolean => {
          return modelName(candidate) === name;
        },
      )!;

      expect(
        PrivateRecordPermission.getPrivateRecordColumns(modelType)
          .map((column: PrivateRecordColumn): string => {
            return `${column.kind.tableName}:${column.column}`;
          })
          .sort(),
      ).toEqual(
        [
          ...(PARTS[name] ? [`${PARTS[name]!.kind}:${PARTS[name]!.key}`] : []),
          ...ALSO_PARTS[name]!.map(
            (part: { kind: string; key: string }): string => {
              return `${part.kind}:${part.key}`;
            },
          ),
        ].sort(),
      );
    }
  });

  /*
   * A key of a second record is a key a create names it by: one that names
   * a private record is checked on every create
   * (DatabaseService.checkNamedPrivateRecords), and it is never a list - a
   * write cannot be held to the private ones of a list.
   */
  test("each key of a second record is a relation to one record of a private kind", () => {
    for (const [name, parts] of Object.entries(ALSO_PARTS)) {
      const modelType: { new (): BaseModel } = AllModelTypes.find(
        (candidate: { new (): BaseModel }): boolean => {
          return modelName(candidate) === name;
        },
      )!;
      const model: BaseModel = new modelType();

      for (const part of parts) {
        const relation: string | undefined = model
          .getTableColumns()
          .columns.find((column: string): boolean => {
            return (
              model.getTableColumnMetadata(column)?.manyToOneRelationColumn ===
              part.key
            );
          });

        expect({ name, key: part.key, relation: Boolean(relation) }).toEqual({
          name,
          key: part.key,
          relation: true,
        });

        const metadata: TableColumnMetadata = model.getTableColumnMetadata(
          relation!,
        );

        expect(metadata.type).toBe(TableColumnType.Entity);
        expect(new metadata.modelType!().tableName).toBe(part.kind);
      }
    }
  });
});

/*
 * A PART GOES WITH ITS RECORD (#9103). What is read through a private
 * record, and what is done or sent about one, is read only where its reader
 * sees the record it names - and a row naming no record is read by
 * everyone. So no part may outlive its record naming none: every key that
 * names a private record deletes the part with the record (ON DELETE
 * CASCADE), never clears itself (SET NULL) - however the record is deleted,
 * since Postgres does it. A runbook run and a fix cleared theirs until
 * CascadeRunsAndFixesWithTheirRecord; PrivateRecordDeletionPostgres deletes
 * records every way they can go and reads what is left.
 */
describe("every key naming a private record, in every part of one", () => {
  const keysOf: (modelType: {
    new (): BaseModel;
  }) => Array<{ key: string; onDelete: unknown }> = (modelType: {
    new (): BaseModel;
  }): Array<{ key: string; onDelete: unknown }> => {
    return PrivateRecordPermission.getPrivateRecordColumns(modelType)
      .filter((column: PrivateRecordColumn): boolean => {
        return !column.isRecord;
      })
      .map((column: PrivateRecordColumn) => {
        const model: BaseModel = new modelType();
        const relation: string | undefined = model
          .getTableColumns()
          .columns.find((candidate: string): boolean => {
            return (
              model.getTableColumnMetadata(candidate)
                ?.manyToOneRelationColumn === column.column
            );
          });

        const onDelete: unknown = getMetadataArgsStorage().relations.find(
          (args: RelationMetadataArgs): boolean => {
            return (
              args.propertyName === relation &&
              (args.target === modelType ||
                (typeof args.target === "function" &&
                  modelType.prototype instanceof args.target))
            );
          },
        )?.options?.onDelete;

        return { key: column.column, onDelete: onDelete };
      });
  };

  test("deletes the part with the record", () => {
    const parts: Array<string> = Array.from(
      new Set<string>([...Object.keys(PARTS), ...Object.keys(ALSO_PARTS)]),
    ).sort();

    const notCascading: Array<string> = [];

    for (const name of parts) {
      const modelType: { new (): BaseModel } = AllModelTypes.find(
        (candidate: { new (): BaseModel }): boolean => {
          return modelName(candidate) === name;
        },
      )!;

      for (const { key, onDelete } of keysOf(modelType)) {
        if (onDelete !== "CASCADE") {
          notCascading.push(`${name}.${key}: ${String(onDelete)}`);
        }
      }
    }

    expect(notCascading).toEqual([]);
  });

  test("of a runbook run and a fix: their incident and their alert", () => {
    expect(keysOf(modelOfTable("RunbookExecution"))).toEqual([
      { key: "incidentId", onDelete: "CASCADE" },
      { key: "alertId", onDelete: "CASCADE" },
    ]);
    expect(keysOf(modelOfTable("AutoRemediationSuggestion"))).toEqual([
      { key: "incidentId", onDelete: "CASCADE" },
      { key: "alertId", onDelete: "CASCADE" },
    ]);
  });
});

describe("every model that names a private record", () => {
  test("is a part of it, a second part, or listed with why it is none", () => {
    const kinds: Set<string> = new Set<string>(
      PRIVATE_RECORD_KINDS.map((kind: PrivateRecordKind): string => {
        return kind.tableName;
      }),
    );

    const unclassified: Array<string> = [];

    for (const modelType of AllModelTypes) {
      const model: BaseModel = new modelType();
      const name: string = modelName(modelType);

      const namesOne: boolean = model
        .getTableColumns()
        .columns.some((column: string): boolean => {
          const metadata: TableColumnMetadata | undefined =
            model.getTableColumnMetadata(column);

          return Boolean(
            metadata &&
              metadata.type === TableColumnType.Entity &&
              metadata.modelType &&
              kinds.has(new metadata.modelType().tableName || ""),
          );
        });

      if (
        namesOne &&
        !PARTS[name] &&
        !ALSO_PARTS[name] &&
        !NAMES_BUT_IS_NO_PART[name]
      ) {
        unclassified.push(name);
      }
    }

    expect(unclassified).toEqual([]);
  });

  test("the list of those that are none names only models that name one", () => {
    for (const name of Object.keys(NAMES_BUT_IS_NO_PART)) {
      expect(
        AllModelTypes.some((candidate: { new (): BaseModel }): boolean => {
          return modelName(candidate) === name;
        }),
      ).toBe(true);
      expect(PARTS[name]).toBeUndefined();
    }
  });
});

/*
 * THE DASHBOARD READS THE SAME RULE. On a private incident's, alert's or
 * episode's page, every gate that asks about the record or a part of it
 * asks with what the reader holds on the record (PrivateRecordScope): the
 * shared PrivateRecordParts says which models are parts of which kind, and
 * PrivateRecordHeld what a reader holds on one. Both must say what the
 * server's rule says, model by model - or a page offers a change the server
 * refuses, or locks one it allows.
 */
describe("the dashboard's reading of the rule", () => {
  test("names the kinds the rule names, in its order", () => {
    expect([...PRIVATE_RECORD_TABLES]).toEqual(
      PRIVATE_RECORD_KINDS.map((kind: PrivateRecordKind): string => {
        return kind.tableName;
      }),
    );
  });

  test("is the rule's own list of second parts", () => {
    expect(SHARED_ALSO_PART_OF).toBe(ALSO_PART_OF);
  });

  test("finds every model a part of exactly the kinds the rule holds its writes to", () => {
    const disagreeing: Array<string> = [];

    for (const modelType of AllModelTypes) {
      const server: Array<string> = Array.from(
        new Set<string>(
          PrivateRecordPermission.getPrivateRecordColumns(modelType).map(
            (column: PrivateRecordColumn): string => {
              return column.kind.tableName;
            },
          ),
        ),
      ).sort();
      const dashboard: Array<string> = SharedPrivateRecordParts.getKindsOf(
        new modelType(),
      ).sort();

      if (server.join(",") !== dashboard.join(",")) {
        disagreeing.push(
          `${modelName(modelType)}: server [${server.join(", ")}], dashboard [${dashboard.join(", ")}]`,
        );
      }
    }

    expect(disagreeing).toEqual([]);
  });

  test("lets act on every private record exactly the roles the server lets see them all", () => {
    expect([...PrivateRecordHeld.ACTING_ON_EVERY_PRIVATE_RECORD]).toEqual([
      ...PRIVATE_RECORD_BYPASS_PERMISSIONS,
    ]);
  });

  /*
   * What a reader holds on a private record keeps the rows no team grants -
   * the defaults every member holds (UserPermissionUtil
   * .TEAMLESS_PERMISSIONS) and every signed-in user's global permissions -
   * which the server's reach leaves out: harmless only while none of them
   * writes anything of a private record, at its table or at a column.
   */
  test("keeps only rows no team grants that write nothing of a private record", () => {
    const teamless: Set<string> = new Set<string>(
      [
        ...UserPermissionUtil.TEAMLESS_PERMISSIONS,
        Permission.Public,
        Permission.User,
        Permission.CurrentUser,
      ].map(String),
    );
    const writes: Array<string> = [];

    for (const modelType of AllModelTypes) {
      if (
        PrivateRecordPermission.getPrivateRecordColumns(modelType).length === 0
      ) {
        continue;
      }

      const model: BaseModel = new modelType();
      const tableWrites: Array<[string, Array<Permission>]> = [
        ["create", model.createRecordPermissions || []],
        ["update", model.updateRecordPermissions || []],
        ["delete", model.deleteRecordPermissions || []],
      ];

      for (const [operation, permissions] of tableWrites) {
        for (const permission of permissions) {
          if (teamless.has(String(permission))) {
            writes.push(`${modelName(modelType)} ${operation}: ${permission}`);
          }
        }
      }

      const columns: Dictionary<ColumnAccessControl> =
        model.getColumnAccessControlForAllColumns();

      for (const [column, access] of Object.entries(columns)) {
        for (const operation of ["create", "update"] as const) {
          for (const permission of access[operation] || []) {
            if (teamless.has(String(permission))) {
              writes.push(
                `${modelName(modelType)}.${column} ${operation}: ${permission}`,
              );
            }
          }
        }
      }
    }

    expect(writes).toEqual([]);
  });
});
