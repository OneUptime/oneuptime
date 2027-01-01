import TableColumnType from "../Database/TableColumnType";

/*
 * A RECORD'S PARTS, AS THE LABEL RULE AND THE OWNED SCOPE WEIGH THEM
 * (#11435).
 *
 * A part of a record is a model that carries no labels of its own and is
 * read through the record (@CanAccessIfCanReadOn): a monitor's owners
 * (MonitorOwnerUser, MonitorOwnerTeam), its probes (MonitorProbe), its
 * status timeline. Its rows carry the labels of the records they name, so
 * the server weighs a part's create, change and delete against those
 * records' labels (Server/Types/Database/Permissions/ReadPermission
 * .getGrantedLabelsCondition, CreateScopePermission), and against their
 * owners where the part takes its owners from them (OwnedScopePermission
 * .getOwnedThrough). On a record's page, a part's rows are the record's:
 * they name it by the part's key, and the page's own labels and owners say
 * what they carry.
 *
 * Except where a part's rows name other labelled records too - a monitor's
 * probe names its probe, which carries labels of its own; an announcement
 * is on several status pages. A grant limited to labels may reach such a
 * row through the other record, so the record's labels decide only the
 * blocks on it (a block takes a row away through any record it names).
 * Those parts are listed here, worked out from the models by the server's
 * own reading of them (ReadPermission.getLabelledReferences) and written
 * down because the Dashboard carries no server code: RecordPartsGuard.test
 * .ts (Tests/Server/Types/Database/Permissions) fails, naming each part to
 * add or remove, whenever a model changes what its rows name. In
 * alphabetical order.
 */
export const PARTS_NAMING_OTHER_LABELLED_RECORDS: ReadonlyArray<string> = [
  "AlertEpisodeMember",
  "IncidentAlert",
  "IncidentEpisodeMember",
  "IncidentPostmortemActionItem",
  "MonitorGroupResource",
  "MonitorProbe",
  "MonitorTest",
  "OnCallDutyPolicyEscalationRuleSchedule",
  "OnCallDutyPolicyExecutionLog",
  "OnCallDutyPolicyExecutionLogTimeline",
  "StatusPageAnnouncement",
  "StatusPageAnnouncementTemplate",
  "StatusPageResource",
  "UserOnCallLog",
  "UserOnCallLogTimeline",
  "WorkspaceUserGroup",
];

const NAMING_OTHERS: ReadonlySet<string> = new Set<string>(
  PARTS_NAMING_OTHER_LABELLED_RECORDS,
);

/*
 * THE RELATIONS A PART'S ROWS NAME THEIR OTHER LABELLED RECORDS THROUGH
 * (#11510), of the parts above whose every such record is named by one: a
 * monitor's probe by `probe`, a status page resource by `monitor` and
 * `monitorGroup`, an announcement by `statusPages` - every status page it
 * is on, the page's own among them. The Dashboard reads those records'
 * labels for the rows on screen, and weighs each row by the labels of every
 * record it names, as the server does (ReadPermission
 * .getGrantedLabelsCondition): a grant limited to labels reaches a row
 * through any record of it carrying one, and a block with labels takes it
 * away through any of them.
 *
 * A part whose rows also name a labelled record by an id no relation
 * follows - an on-call execution log's triggering workflow - is left out:
 * its rows' locks stay a lower bound, the record's blocks and owners, and
 * the server decides the rest. RecordPartsGuard.test.ts holds this list to
 * the server's reading of the models. In alphabetical order.
 */
export const OTHER_LABELLED_RECORDS_OF_PARTS: Readonly<
  Record<string, ReadonlyArray<string>>
> = {
  AlertEpisodeMember: ["alertEpisode"],
  IncidentAlert: ["alert"],
  IncidentEpisodeMember: ["incidentEpisode"],
  IncidentPostmortemActionItem: ["monitor"],
  MonitorGroupResource: ["monitor"],
  MonitorProbe: ["probe"],
  MonitorTest: ["probe"],
  OnCallDutyPolicyEscalationRuleSchedule: ["onCallDutyPolicySchedule"],
  OnCallDutyPolicyExecutionLogTimeline: [
    "onCallDutySchedule",
    "triggeredByAlert",
    "triggeredByAlertEpisode",
    "triggeredByIncident",
    "triggeredByIncidentEpisode",
  ],
  StatusPageAnnouncement: ["statusPages"],
  StatusPageAnnouncementTemplate: ["statusPages"],
  StatusPageResource: ["monitor", "monitorGroup"],
  UserOnCallLog: [
    "onCallDutySchedule",
    "triggeredByAlert",
    "triggeredByAlertEpisode",
    "triggeredByIncident",
    "triggeredByIncidentEpisode",
  ],
  UserOnCallLogTimeline: [
    "triggeredByAlert",
    "triggeredByAlertEpisode",
    "triggeredByIncident",
    "triggeredByIncidentEpisode",
  ],
  WorkspaceUserGroup: ["onCallDutyPolicySchedules"],
};

// What the rule reads of a model to tell whether it is a part, and of what.
export interface RecordPartModel {
  tableName?: string | null | undefined;
  canAccessIfCanReadOn?: string | null | undefined;
  getAccessControlColumn?: (() => string | null) | undefined;
  getTableColumns?: (() => { columns: Array<string> }) | undefined;
  getTableColumnMetadata?:
    | ((column: string) =>
        | {
            type?: unknown;
            modelType?: unknown;
            manyToOneRelationColumn?: string | undefined;
          }
        | undefined)
    | undefined;
}

// The record a part is read through.
export interface RecordOfPart {
  // The record's table: "Monitor".
  tableName: string;
  // The part's column naming it: "monitorId". Empty for a list of records.
  key: string;
  // The part names several records of the kind, through a join table.
  isList: boolean;
}

export default class RecordParts {
  /*
   * The record `part` is read through, when it is a part at all: a model
   * that carries no labels of its own and names, by @CanAccessIfCanReadOn,
   * one record (a relation and its key) or several (a list). Null for any
   * other model.
   */
  public static getRecordOf(
    part: RecordPartModel | null | undefined,
  ): RecordOfPart | null {
    if (!part || !part.canAccessIfCanReadOn || !part.getTableColumnMetadata) {
      return null;
    }

    if (part.getAccessControlColumn?.()) {
      return null;
    }

    const column:
      | {
          type?: unknown;
          modelType?: unknown;
          manyToOneRelationColumn?: string | undefined;
        }
      | undefined = part.getTableColumnMetadata(part.canAccessIfCanReadOn);

    if (!column || typeof column.modelType !== "function") {
      return null;
    }

    let tableName: string = "";

    try {
      tableName =
        new (column.modelType as { new (): { tableName?: string | null } })()
          .tableName || "";
    } catch {
      return null;
    }

    if (!tableName) {
      return null;
    }

    if (column.type === TableColumnType.EntityArray) {
      return { tableName: tableName, key: "", isList: true };
    }

    if (
      column.type !== TableColumnType.Entity ||
      !column.manyToOneRelationColumn
    ) {
      return null;
    }

    return {
      tableName: tableName,
      key: column.manyToOneRelationColumn,
      isList: false,
    };
  }

  /*
   * Whether labels limit which of a model's records are read: its records
   * carry labels of their own, or a relation names a record that does - a
   * subscriber its status page, a discovery scan its probe. An id no
   * relation follows may name one too: the server knows, and has the last
   * word.
   */
  public static isNarrowedByLabels(model: RecordPartModel): boolean {
    if (model.getAccessControlColumn?.()) {
      return true;
    }

    return (model.getTableColumns?.().columns || []).some(
      (column: string): boolean => {
        const metadata:
          | {
              modelType?: unknown;
              manyToOneRelationColumn?: string | undefined;
            }
          | undefined = model.getTableColumnMetadata?.(column);

        if (
          !metadata?.manyToOneRelationColumn ||
          typeof metadata.modelType !== "function"
        ) {
          return false;
        }

        const named: RecordPartModel = new (metadata.modelType as {
          new (): RecordPartModel;
        })();

        return Boolean(named.getAccessControlColumn?.());
      },
    );
  }

  // Whether `part` is a part of the records of `recordTableName`.
  public static isPartOf(
    part: RecordPartModel | null | undefined,
    recordTableName: string | null | undefined,
  ): boolean {
    const record: RecordOfPart | null = RecordParts.getRecordOf(part);

    return Boolean(
      record && recordTableName && record.tableName === recordTableName,
    );
  }

  /*
   * The relations `part`'s rows name their other labelled records through
   * (OTHER_LABELLED_RECORDS_OF_PARTS), or null for a part whose rows name
   * none, or one no relation follows.
   */
  public static getOtherRecordRelations(
    part: RecordPartModel | null | undefined,
  ): ReadonlyArray<string> | null {
    if (!part?.tableName) {
      return null;
    }

    return OTHER_LABELLED_RECORDS_OF_PARTS[part.tableName] || null;
  }

  /*
   * Whether a part's rows name no labelled record but the one they are read
   * through, by its key: the record's labels are then every label they
   * carry, and decide its grants as well as its blocks.
   */
  public static namesOnlyItsRecord(
    part: RecordPartModel | null | undefined,
  ): boolean {
    const record: RecordOfPart | null = RecordParts.getRecordOf(part);

    return Boolean(
      record &&
        !record.isList &&
        part?.tableName &&
        !NAMING_OTHERS.has(part.tableName),
    );
  }
}
