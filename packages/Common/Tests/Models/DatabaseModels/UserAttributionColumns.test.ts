import AnalyticsModels from "../../../Models/AnalyticsModels/Index";
import Models from "../../../Models/DatabaseModels/Index";
import DatabaseBaseModel, {
  DatabaseBaseModelType,
} from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import OpenAPIUtil from "../../../Server/Utils/OpenAPI";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import { TableColumnMetadata } from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import UserAttribution, {
  ATTRIBUTED_SWITCHES,
} from "../../../Types/Database/UserAttribution";
import { JSONObject } from "../../../Types/JSON";
import {
  getTerraformAttributes,
  getTerraformTypeName,
  TerraformAttributeDescriptor,
  toTerraformSnakeCase,
} from "../../../Utils/DeveloperDocs/TerraformSchema";
import { ModelSchema } from "../../../Utils/Schema/ModelSchema";
import { OpenAPIParser } from "../../../../../Scripts/TerraformProvider/Core/OpenAPIParser";
import {
  TerraformAttribute,
  TerraformResource,
} from "../../../../../Scripts/TerraformProvider/Core/Types";
import { beforeAll, describe, expect, test } from "@jest/globals";

/*
 * WHO DID SOMETHING TO A RECORD IS FOR ONEUPTIME TO SAY.
 *
 * Every model records who created a record, and many record who archived,
 * acknowledged, triggered or resolved it, in columns named for the act:
 * `createdByUserId`, and the relation over it, `createdByUser`. No request
 * writes them - not a person's, not an API key's, not a workflow's -
 * DatabaseService decides each one (DatabaseServiceUserAttribution.test.ts),
 * and the column decorators close them to every write (UserAttribution).
 *
 * The rule follows the name, so it covers a new model the moment its
 * columns are declared. This holds every model to it: every column that
 * records a person doing something is one the rule covers, it is closed and
 * computed, and the API reference and the Terraform provider - which are
 * generated from that metadata - offer it for reading only.
 */

type ModelType = DatabaseBaseModelType;

interface AttributionColumn {
  table: string;
  column: string;
  modelType: ModelType;
}

// Anything that reads like "<act> by user": the rule's name, or near it.
const LOOKS_LIKE_A_PERSON_WHO_ACTED: RegExp = /By[A-Z]?\w*User/;

/*
 * The rule holds who did something to a record as one person: a user's ID,
 * or the relation to that user. Such a column named near the rule's name
 * has a name to fix, never an exception: the rule must cover it. A column
 * can also be named for a person's act and hold what the rule has no shape
 * for:
 *
 *  - who created and who deleted a project, by name and email, as text kept
 *    beside the deleted project (DeletedProject), written once by OneUptime
 *    as the project is deleted;
 *  - who mentioned each person an open editing session of a postmortem
 *    mentions, as a map from the mentioned person's ID to the ID of the
 *    person whose edit first mentioned them
 *    (IncidentPostmortemDocument.mentionedByUserIds, #13703), written by
 *    OneUptime from each edit's editor and read for the email that tells
 *    them.
 *
 * Neither is a request's to say, any more than the rule's own columns are.
 * Each is held to its own declaration instead: closed to every create and
 * update (below).
 */
function isOfTheRulesShape(
  metadata: TableColumnMetadata | null | undefined,
): boolean {
  return (
    metadata?.type === TableColumnType.ObjectID ||
    metadata?.type === TableColumnType.Entity
  );
}

function tableOf(modelType: ModelType): string {
  return new modelType().tableName || modelType.name;
}

interface ColumnOutsideTheRule {
  name: string;
  accessControl: ColumnAccessControl | null;
}

/*
 * Every column named for a person's act that the rule does not cover and
 * has no shape for, on every model.
 */
const NAMED_FOR_AN_ACT_OUTSIDE_THE_RULE: Array<ColumnOutsideTheRule> = (
  Models as Array<ModelType>
).flatMap((modelType: ModelType): Array<ColumnOutsideTheRule> => {
  const model: DatabaseBaseModel = new modelType();
  const covered: Array<string> = UserAttribution.getColumns(model);

  return model
    .getTableColumns()
    .columns.filter((column: string): boolean => {
      return (
        LOOKS_LIKE_A_PERSON_WHO_ACTED.test(column) &&
        !covered.includes(column) &&
        !isOfTheRulesShape(model.getTableColumnMetadata(column))
      );
    })
    .map((column: string): ColumnOutsideTheRule => {
      return {
        name: `${tableOf(modelType)}.${column}`,
        accessControl: model.getColumnAccessControlFor(column),
      };
    });
});

const ATTRIBUTION_COLUMNS: Array<AttributionColumn> = (
  Models as Array<ModelType>
).flatMap((modelType: ModelType): Array<AttributionColumn> => {
  const model: DatabaseBaseModel = new modelType();

  return UserAttribution.getColumns(model).map(
    (column: string): AttributionColumn => {
      return { table: tableOf(modelType), column, modelType };
    },
  );
});

function attributionIn(table: string): Array<string> {
  return ATTRIBUTION_COLUMNS.filter((entry: AttributionColumn): boolean => {
    return entry.table === table;
  }).map((entry: AttributionColumn): string => {
    return entry.column;
  });
}

describe("which columns record a person doing something", () => {
  test("the sweep sees them on every model", () => {
    expect(ATTRIBUTION_COLUMNS.length).toBeGreaterThan(1500);

    expect(attributionIn("Incident")).toEqual(
      expect.arrayContaining(["createdByUser", "createdByUserId"]),
    );
    /*
     * Who deleted a record is no column: records are deleted outright, and
     * the audit log's Delete entries say who deleted one (#10469).
     */
    expect(attributionIn("Incident")).not.toContain("deletedByUserId");
    expect(attributionIn("Monitor")).toEqual(
      expect.arrayContaining(["archivedByUser", "archivedByUserId"]),
    );
    expect(attributionIn("TelemetryException")).toEqual(
      expect.arrayContaining([
        "markedAsResolvedByUser",
        "markedAsResolvedByUserId",
        "markedAsResolvedAt",
        "markedAsArchivedByUser",
        "markedAsArchivedByUserId",
        "markedAsArchivedAt",
      ]),
    );
    expect(attributionIn("Monitor")).toContain("archivedAt");
    expect(attributionIn("OnCallDutyPolicyExecutionLog")).toEqual(
      expect.arrayContaining([
        "acknowledgedByUserId",
        "triggeredByUser",
        "triggeredByUserId",
      ]),
    );
    expect(attributionIn("IncidentEpisodeMember")).toEqual(
      expect.arrayContaining(["addedByUser", "addedByUserId"]),
    );
    expect(attributionIn("RunbookExecution")).toEqual(
      expect.arrayContaining(["triggeredByUser", "triggeredByUserId"]),
    );
  });

  test("every column named for a person doing something is one the rule covers", () => {
    const uncovered: Array<string> = [];

    for (const modelType of Models as Array<ModelType>) {
      const model: DatabaseBaseModel = new modelType();
      const covered: Array<string> = UserAttribution.getColumns(model);

      for (const column of model.getTableColumns().columns) {
        if (
          LOOKS_LIKE_A_PERSON_WHO_ACTED.test(column) &&
          !covered.includes(column) &&
          isOfTheRulesShape(model.getTableColumnMetadata(column))
        ) {
          uncovered.push(`${tableOf(modelType)}.${column}`);
        }
      }
    }

    expect(uncovered).toEqual([]);
  });

  test("one the rule has no shape for is closed to every write, by its own declaration", () => {
    const writable: Array<string> = [];

    for (const entry of NAMED_FOR_AN_ACT_OUTSIDE_THE_RULE) {
      if ((entry.accessControl?.create || []).length > 0) {
        writable.push(`${entry.name} (create)`);
      }

      if ((entry.accessControl?.update || []).length > 0) {
        writable.push(`${entry.name} (update)`);
      }
    }

    expect(writable).toEqual([]);

    // The sweep finds the columns named above.
    expect(
      NAMED_FOR_AN_ACT_OUTSIDE_THE_RULE.map(
        (entry: ColumnOutsideTheRule): string => {
          return entry.name;
        },
      ),
    ).toEqual(
      expect.arrayContaining([
        "DeletedProject.projectCreatedByUserName",
        "DeletedProject.projectCreatedByUserEmail",
        "DeletedProject.projectDeletedByUserName",
        "DeletedProject.projectDeletedByUserEmail",
        "IncidentPostmortemDocument.mentionedByUserIds",
      ]),
    );
  });

  /*
   * What decides which of the two a column is: its shape, never its name
   * alone. A user's ID or a relation named near the rule's name is still
   * the rule's to cover; text or a map of IDs is not.
   */
  test("the shape decides: a user's ID or a relation is the rule's, text and a map of IDs are not", () => {
    const shapeOf: (table: string, column: string) => boolean = (
      table: string,
      column: string,
    ): boolean => {
      const modelType: ModelType = (Models as Array<ModelType>).find(
        (candidate: ModelType): boolean => {
          return tableOf(candidate) === table;
        },
      )!;

      return isOfTheRulesShape(new modelType().getTableColumnMetadata(column));
    };

    expect(shapeOf("Incident", "createdByUserId")).toBe(true);
    expect(shapeOf("Incident", "createdByUser")).toBe(true);
    expect(shapeOf("IncidentPostmortemDocument", "lastEditedByUserId")).toBe(
      true,
    );
    expect(shapeOf("DeletedProject", "projectDeletedByUserId")).toBe(true);

    expect(shapeOf("DeletedProject", "projectDeletedByUserName")).toBe(false);
    expect(shapeOf("DeletedProject", "projectDeletedByUserEmail")).toBe(false);
    expect(shapeOf("IncidentPostmortemDocument", "mentionedByUserIds")).toBe(
      false,
    );
  });

  test("each is a user's id or the relation to that user, or the time a switch was turned", () => {
    const wrong: Array<string> = [];

    for (const entry of ATTRIBUTION_COLUMNS) {
      // What made a record and who last modified it: held below.
      if (UserAttribution.isRecordActorColumn(entry.column)) {
        continue;
      }

      const metadata: TableColumnMetadata =
        new entry.modelType().getTableColumnMetadata(entry.column);

      if (UserAttribution.isTimeColumn(entry.column)) {
        if (metadata.type !== TableColumnType.Date) {
          wrong.push(`${entry.table}.${entry.column}: ${metadata.type}`);
        }

        continue;
      }

      const isUserId: boolean = metadata.type === TableColumnType.ObjectID;
      const isUserRelation: boolean =
        metadata.type === TableColumnType.Entity &&
        metadata.modelType?.name === "User";

      if (!isUserId && !isUserRelation) {
        wrong.push(`${entry.table}.${entry.column}: ${metadata.type}`);
      }
    }

    expect(wrong).toEqual([]);
  });

  /*
   * What made a record and who last modified it (Types/Database/RecordActor,
   * #10290), on every model: a kind as text, the key's, workflow's or MCP
   * client's id, when, and the person by id and by relation.
   */
  test("what made a record and who last modified it are a kind, an id, a time and a person, on every model", () => {
    const EXPECTED_TYPES: Record<string, TableColumnType> = {
      createdByActorType: TableColumnType.ShortText,
      createdByActorId: TableColumnType.ObjectID,
      lastModifiedAt: TableColumnType.Date,
      lastModifiedByActorType: TableColumnType.ShortText,
      lastModifiedByActorId: TableColumnType.ObjectID,
      lastModifiedByUserId: TableColumnType.ObjectID,
      lastModifiedByUser: TableColumnType.Entity,
    };

    const wrong: Array<string> = [];

    for (const modelType of Models as Array<ModelType>) {
      const covered: Array<string> = attributionIn(tableOf(modelType));

      for (const [column, type] of Object.entries(EXPECTED_TYPES)) {
        const metadata: TableColumnMetadata =
          new modelType().getTableColumnMetadata(column);

        if (!covered.includes(column)) {
          wrong.push(`${tableOf(modelType)}.${column}: not covered`);
        }

        if (metadata?.type !== type) {
          wrong.push(`${tableOf(modelType)}.${column}: ${metadata?.type}`);
        }
      }

      if (
        new modelType().getTableColumnMetadata("lastModifiedByUser")?.modelType
          ?.name !== "User"
      ) {
        wrong.push(`${tableOf(modelType)}.lastModifiedByUser: not a user`);
      }
    }

    expect(wrong).toEqual([]);
  });

  test("a relation over one of those ID columns is named for the act too", () => {
    const wrong: Array<string> = [];

    for (const entry of ATTRIBUTION_COLUMNS) {
      if (!UserAttribution.isDecidedByServer(entry.column)) {
        wrong.push(`${entry.table}.${entry.column}`);
      }
    }

    expect(wrong).toEqual([]);
  });

  /*
   * The rule follows the name, so a new column named `<act>ByUserId` is
   * closed to every write the moment it is declared. That is right for a
   * new model's createdByUserId; for a new act, somebody decides that the
   * column records who did something - rather than a person a request
   * chooses, which is named for that instead (`ownerUserId`, `userId`) -
   * and adds the act here.
   */
  test("every act is one OneUptime records", () => {
    const KNOWN_ACTS: ReadonlyArray<string> = [
      /*
       * DataSecurityIssue.acceptedByUserId: who accepted a data security
       * issue's risk. The issue service stamps it from the caller as the
       * status changes to Accepted; no request chooses it.
       */
      "accepted",
      "acknowledged",
      "added",
      /*
       * SecurityCase.aiHoldEndedByUserId: who ended OneUptime AI's hold of a
       * case's alerts, by pressing Page now or taking the case (#10353).
       * SecurityCaseAiHold stamps it from the person who ended it, and leaves
       * it empty when OneUptime ended it; no request chooses it.
       */
      "aiHoldEnded",
      "answered",
      "approved",
      "archived",
      /*
       * SecurityCase.closedByUserId: who closed a security case. The case
       * service stamps it from the caller once the close is saved; no
       * request chooses it.
       */
      "closed",
      "created",
      /*
       * SecurityCaseAiAction.decidedByUserId: who approved or declined what
       * OneUptime AI asked on a case it works (#10352). The decisions on the
       * case's card (SecurityCaseResponseDecisions, SecurityCaseHandOff)
       * stamp it from the caller; no request chooses it.
       */
      "decided",
      "dismissed",
      /*
       * SecurityCaseTask.doneByUserId: who ticked a task on a security case
       * off. The task service stamps it from the caller as the task is
       * marked done, and clears it when it is opened again; no request
       * chooses it.
       */
      "done",
      /*
       * DataAlert.feedbackByUserId: who said whether a data alert was right.
       * DataAlertFeedbackRecorder stamps it from the caller as the feedback is
       * recorded; no request chooses it.
       */
      "feedback",
      /*
       * AutoRemediationSuggestion.firstApprovedByUserId: who gave the first
       * of the two approvals a riskier fix needs where the project asks two
       * people to approve one. RemediationApproval stamps it from the caller
       * once the approval has passed its checks; no request chooses it.
       */
      "firstApproved",
      /*
       * DataSecurityIssueGroup.fixRequestedByUserId: who last asked for a
       * group of Data Security issues to be fixed in Code (#10370).
       * DataSecurityIssueGroupFix stamps it from the caller, and leaves it
       * empty for OneUptime AI; no request chooses it.
       */
      "fixRequested",
      "humanVerdict",
      /*
       * <every model>.lastModifiedByUserId: the person who last modified a
       * record, or the member an MCP client modified it for (#10290).
       * DatabaseService stamps it, with the kind and the time beside it, on
       * each row an update made in a project really changes; no request
       * chooses it (Types/Database/RecordActor).
       */
      // Who edited a postmortem's live document last (#12071).
      "lastEdited",
      "lastModified",
      /*
       * SecurityBlock.liftedByUserId: who lifted a block of the blocklist
       * (#10338). SecurityBlockService stamps it from the caller once the
       * lift is permitted, and leaves it empty for OneUptime's own; no
       * request chooses it.
       */
      "lifted",
      /*
       * MarketplaceSubscription.linkedByUserId: who linked a cloud
       * marketplace purchase to a project, on the purchase page. OneUptime
       * stamps it from the signed-in caller as the link is made; no request
       * chooses it.
       */
      "linked",
      "markedAsArchived",
      "markedAsResolved",
      /*
       * GlobalConfig.masterApiKeyCreatedByUserId: the master admin who made
       * the server's master API key (#8903). The master API key's route
       * stamps it from the signed-in master admin as the key is made; no
       * request chooses it, and nobody reads it but OneUptime.
       */
      "masterApiKeyCreated",
      /*
       * TelemetryException.mergedByUserId: who merged an exception into
       * another as the same bug. TelemetryExceptionMerge stamps it from the
       * caller as the merge is made, and clears it on unmerge; the column is
       * never writable through the API, so no request chooses it.
       */
      "merged",
      /*
       * SecurityAutomaticResponsePolicy.modeChangedByUserId: who last turned
       * an automatic response policy off, into its trial run or on (#10350).
       * The policy service stamps it from the caller as the mode changes;
       * no request chooses it.
       */
      "modeChanged",
      /*
       * CloudCostReport.outsideRecipientsSetByUserId: the Cloud admin who
       * last set a cost report's addresses outside the project and its
       * channels (#11009), whose read of the costs they are sent. The report
       * service stamps it from the caller once they may send outside the
       * project, and clears it when the last of them is gone; no request
       * chooses it, and an API key cannot set them.
       */
      "outsideRecipientsSet",
      "overrided",
      "pinned",
      "previewSeen",
      "projectCreated",
      "projectDeleted",
      "requested",
      /*
       * IncidentPostmortemComment.resolvedByUserId: who resolved a thread of
       * comments on a postmortem (#12073). The comment service stamps it from
       * the caller as the thread is resolved; no request chooses it.
       */
      "resolved",
      /*
       * Workflow.runAsGivenByUserId: the person whose permissions a workflow
       * that runs as more than Default runs with - whoever last chose its
       * Run As, or saved its steps or its variables, while it did (#9695).
       * WorkflowService stamps it from the caller once the change has passed
       * its checks; no request chooses it. WorkflowLog.runAsGivenByUserId
       * keeps who that was for each run, as the runner read it.
       */
      "runAsGiven",
      /*
       * NetworkDeviceDiscoveryScan.runRequestedByUserId: who last ran a
       * discovery scan again on demand with Run Again (#10334), for the
       * run on the row. NetworkDeviceDiscoveryScanService.runAgain stamps
       * it from the caller once the run has passed its checks, and the
       * requeue worker and an edit's retire clear it as they queue a run of
       * their own; no request chooses it.
       */
      "runRequested",
      /*
       * IncidentVideoCall.rootCauseSuggestionReviewedByUserId: who used the
       * root cause OneUptime AI suggested from an incident call as the
       * incident's own, or dismissed it. The transcript routes stamp it
       * from the caller as the decision is saved; no request chooses it.
       */
      "rootCauseSuggestionReviewed",
      /*
       * SecurityHunt.scheduledByUserId: who a scheduled hunt's runs read
       * as - whoever last set its schedule, changed its search or saved its
       * schedule as it was. The hunt service stamps it from the caller once
       * the change has passed its checks; no request chooses it.
       */
      "scheduled",
      /*
       * WorkflowLog.startedByUserId: who ran a workflow by hand from its
       * Builder (Run Workflow or Run just this step), which is what lets a
       * run of a workflow that is off go ahead as a test run. OneUptime
       * records it from the signed-in caller; no request chooses it.
       */
      "started",
      /*
       * IncidentVideoCall.transcriptAddedByUserId: who added a call's
       * transcript, or had OneUptime read it from the provider. The
       * transcript routes stamp it from the caller; no request chooses it.
       */
      "transcriptAdded",
      /*
       * SecurityAutomaticResponsePolicy.trialSkippedByUserId: who turned a
       * policy on before its week of trial run was over (#10350). The policy
       * service stamps it from the caller as the policy is turned on, and
       * clears it when a trial run starts again; no request chooses it.
       */
      "trialSkipped",
      "triggered",
      /*
       * DataSecurityComplianceSetting.turnedOffByUserId: who last turned a
       * compliance framework or requirement off for a resource, or accepted
       * a Kubernetes finding (#9629). The setting's service stamps it from
       * the caller once the write has passed every permission check, as the
       * setting goes from on to off, and clears it when it is turned on
       * again; no request chooses it.
       */
      "turnedOff",
      /*
       * SecurityAutomaticResponsePolicy.turnedOnByUserId: who turned an
       * automatic response policy on (#10350) - the approval its blocks run
       * without. The policy service stamps it from the caller as the policy
       * is turned on; no request chooses it.
       */
      "turnedOn",
      /*
       * DataSecurityAiProposal.undoneByUserId: who undid a change OneUptime
       * AI made for a Data Security issue (#10364). DataSecurityAiProposals
       * stamps it from the caller once the undo has passed its checks, and
       * clears it when the undo could not be made; no request chooses it.
       */
      "undone",
      "viewed",
    ];

    const acts: Set<string> = new Set<string>(
      ATTRIBUTION_COLUMNS.filter((entry: AttributionColumn): boolean => {
        return UserAttribution.isColumn(entry.column);
      }).map((entry: AttributionColumn): string => {
        return entry.column.replace(/ByUser(Id)?$/, "");
      }),
    );

    expect([...acts].sort()).toEqual([...KNOWN_ACTS].sort());
  });

  test("the switches recorded with who and when are the ones the models have", () => {
    const wrong: Array<string> = [];

    for (const attributedSwitch of ATTRIBUTED_SWITCHES) {
      const models: Array<ModelType> = (Models as Array<ModelType>).filter(
        (modelType: ModelType): boolean => {
          return new modelType().hasColumn(attributedSwitch.byUserColumn);
        },
      );

      if (models.length === 0) {
        wrong.push(`no model has ${attributedSwitch.byUserColumn}`);
      }

      for (const modelType of models) {
        const model: DatabaseBaseModel = new modelType();

        for (const column of [
          attributedSwitch.switchColumn,
          attributedSwitch.atColumn,
        ]) {
          if (!model.hasColumn(column)) {
            wrong.push(`${tableOf(modelType)} has no ${column}`);
          }
        }
      }
    }

    expect(wrong).toEqual([]);
  });

  test("the analytics models record no person doing something", () => {
    const found: Array<string> = [];

    for (const modelType of AnalyticsModels as Array<{ new (): unknown }>) {
      const model: {
        tableName?: string;
        getTableColumns: () => Array<{ key: string }>;
      } = new modelType() as {
        tableName?: string;
        getTableColumns: () => Array<{ key: string }>;
      };

      for (const column of model.getTableColumns()) {
        if (
          UserAttribution.isColumn(column.key) ||
          LOOKS_LIKE_A_PERSON_WHO_ACTED.test(column.key)
        ) {
          found.push(`${model.tableName}.${column.key}`);
        }
      }
    }

    /*
     * The rule is applied by the database models' column decorators; an
     * analytics model that starts recording who did something needs it too.
     */
    expect(found).toEqual([]);
  });
});

describe("each is closed to every write", () => {
  test("no request creates or updates one, and each is computed", () => {
    const wrong: Array<string> = [];

    for (const entry of ATTRIBUTION_COLUMNS) {
      const model: DatabaseBaseModel = new entry.modelType();
      const accessControl: ColumnAccessControl | null =
        model.getColumnAccessControlFor(entry.column);

      if (
        (accessControl?.create || []).length > 0 ||
        (accessControl?.update || []).length > 0 ||
        !model.getTableColumnMetadata(entry.column).computed
      ) {
        wrong.push(`${entry.table}.${entry.column}`);
      }
    }

    expect(wrong).toEqual([]);
  });

  test("who may read one is left as each model declares it", () => {
    const incidentCreator: ColumnAccessControl | null = new ((
      Models as Array<ModelType>
    ).find((modelType: ModelType): boolean => {
      return tableOf(modelType) === "Incident";
    }) as ModelType)().getColumnAccessControlFor("createdByUserId");

    expect((incidentCreator?.read || []).length).toBeGreaterThan(0);
  });
});

describe("the API offers each for reading only", () => {
  function shapeKeys(schema: unknown): Array<string> {
    return Object.keys((schema as { shape: Record<string, unknown> }).shape);
  }

  test("no create or update schema has one", () => {
    const writable: Array<string> = [];

    for (const modelType of Models as Array<ModelType>) {
      const columns: Array<string> = UserAttribution.getColumns(
        new modelType(),
      );

      if (columns.length === 0) {
        continue;
      }

      const createKeys: Array<string> = shapeKeys(
        ModelSchema.getCreateModelSchema({ modelType }),
      );
      const updateKeys: Array<string> = shapeKeys(
        ModelSchema.getUpdateModelSchema({ modelType }),
      );

      for (const column of columns) {
        if (createKeys.includes(column)) {
          writable.push(`${tableOf(modelType)}.${column} (create)`);
        }

        if (updateKeys.includes(column)) {
          writable.push(`${tableOf(modelType)}.${column} (update)`);
        }
      }
    }

    expect(writable).toEqual([]);
  });

  describe("in the published OpenAPI document", () => {
    let schemas: Record<string, JSONObject>;

    beforeAll(() => {
      const spec: JSONObject = OpenAPIUtil.generateOpenAPISpec();
      schemas = (spec["components"] as JSONObject)["schemas"] as Record<
        string,
        JSONObject
      >;
    });

    function properties(schemaName: string): Record<string, JSONObject> {
      return (
        (((schemas[schemaName] || {}) as JSONObject)["properties"] as
          | Record<string, JSONObject>
          | undefined) || {}
      );
    }

    /*
     * A field as the spec writes it: its own schema, or the one it refers
     * to - what created a record and who last modified it are each
     * described once, by reference (ModelSchema.RECORD_ACTOR_SCHEMA_NAMES).
     */
    function resolved(field: JSONObject | undefined): JSONObject | undefined {
      const ref: unknown = field?.["$ref"];

      if (typeof ref !== "string") {
        return field;
      }

      return schemas[ref.replace("#/components/schemas/", "")];
    }

    test("a read schema marks each read-only, and no write schema has one", () => {
      const wrong: Array<string> = [];
      let readOnlySeen: number = 0;

      for (const entry of ATTRIBUTION_COLUMNS) {
        const read: JSONObject | undefined = resolved(
          properties(`${entry.table}ReadSchema`)[entry.column],
        );

        if (read) {
          if (read["readOnly"] !== true) {
            wrong.push(`${entry.table}ReadSchema.${entry.column} is writable`);
          } else {
            readOnlySeen++;
          }
        }

        for (const suffix of ["CreateSchema", "UpdateSchema"]) {
          if (properties(`${entry.table}${suffix}`)[entry.column]) {
            wrong.push(`${entry.table}${suffix}.${entry.column}`);
          }
        }
      }

      expect(wrong).toEqual([]);
      expect(readOnlySeen).toBeGreaterThan(100);
      expect(properties("IncidentReadSchema")["createdByUserId"]).toEqual(
        expect.objectContaining({ readOnly: true }),
      );
    });

    test("the Terraform provider generated from it computes each, never takes it", () => {
      const parser: OpenAPIParser = new OpenAPIParser();
      parser.setSpec(OpenAPIUtil.generateOpenAPISpec() as JSONObject as never);

      const resources: Map<string, TerraformResource> = new Map<
        string,
        TerraformResource
      >();

      for (const resource of parser.getResources()) {
        resources.set(`oneuptime_${resource.name}`, resource);
      }

      const takes: Array<string> = [];
      let computedSeen: number = 0;

      for (const modelType of Models as Array<ModelType>) {
        const typeName: string | null = getTerraformTypeName(modelType);
        const resource: TerraformResource | undefined = typeName
          ? resources.get(typeName)
          : undefined;

        if (!resource) {
          continue;
        }

        for (const column of UserAttribution.getColumns(new modelType())) {
          const attribute: TerraformAttribute | undefined =
            resource.schema[toTerraformSnakeCase(column)];

          if (!attribute) {
            continue;
          }

          if (attribute.required || attribute.optional || !attribute.computed) {
            takes.push(`${typeName}.${toTerraformSnakeCase(column)}`);
          } else {
            computedSeen++;
          }
        }
      }

      expect(takes).toEqual([]);
      expect(computedSeen).toBeGreaterThan(100);

      const incident: TerraformResource | undefined =
        resources.get("oneuptime_incident");

      expect(incident?.schema["created_by_user_id"]).toEqual(
        expect.objectContaining({ computed: true }),
      );
      expect(incident?.schema["created_by_user_id"]?.optional).toBeFalsy();
      expect(incident?.schema["created_by_user_id"]?.required).toBeFalsy();
    });
  });

  test("the dashboard's Terraform pages offer none as an attribute to set", () => {
    const offered: Array<string> = [];

    for (const modelType of Models as Array<ModelType>) {
      for (const descriptor of getTerraformAttributes(modelType)) {
        if (UserAttribution.isDecidedByServer(descriptor.columnName)) {
          offered.push(
            `${tableOf(modelType)}.${(descriptor as TerraformAttributeDescriptor).columnName}`,
          );
        }
      }
    }

    expect(offered).toEqual([]);
  });
});
