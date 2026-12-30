// UX rule: Docs/ux/README.md#lists
/*
 * WHOEVER MAY READ A RECORD MAY READ WHO CREATED IT (#22020).
 *
 * Every list of records offers who created each as a column and a filter,
 * and a record's own page says it. What a reader may not read is left out of
 * both, without a word: a kind declared with fewer readers for its creator
 * than for its records would lose the column for some of its readers, and
 * nobody would know why. So such a kind is named here, with its reason, and
 * any other is held to the rule.
 */
import AllModelTypes from "../../../Models/DatabaseModels/Index";
import DatabaseBaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { ColumnAccessControl } from "../../../Types/BaseDatabase/AccessControl";
import {
  CREATED_BY_ACTOR_ID_COLUMN,
  CREATED_BY_ACTOR_TYPE_COLUMN,
} from "../../../Types/Database/RecordActor";
import { getTableColumns } from "../../../Types/Database/TableColumn";
import {
  CREATED_BY_USER_COLUMN,
  CREATED_BY_USER_ID_COLUMN,
} from "../../../Types/Database/UserAttribution";
import Dictionary from "../../../Types/Dictionary";
import Permission from "../../../Types/Permission";
import { describe, expect, test } from "@jest/globals";

const SHARED_WITH_EVERY_PROJECT: string =
  "A project reads the ones a server admin made for everyone too, and who that was is not theirs to read.";
const WRITTEN_BY_ONEUPTIME: string =
  "OneUptime writes them itself, as its AI works.";
const SIGN_IN_SETTINGS: string =
  "How people sign in is managed by few, and who set it up is theirs to read.";

// The kinds whose creator fewer people may read than their records, and why.
const KEPT_FROM_SOME_READERS: Record<string, string> = {
  AIAgent: SHARED_WITH_EVERY_PROJECT,
  LlmProvider: SHARED_WITH_EVERY_PROJECT,
  Probe: SHARED_WITH_EVERY_PROJECT,
  AIAgentTaskPullRequest: WRITTEN_BY_ONEUPTIME,
  AIConversationMessage: WRITTEN_BY_ONEUPTIME,
  AIInsight: WRITTEN_BY_ONEUPTIME,
  AIRun: WRITTEN_BY_ONEUPTIME,
  AIRunEvent: WRITTEN_BY_ONEUPTIME,
  DashboardOIDC: SIGN_IN_SETTINGS,
  DashboardSSO: SIGN_IN_SETTINGS,
  FormOIDC: SIGN_IN_SETTINGS,
  FormSSO: SIGN_IN_SETTINGS,
  ProjectOIDC: SIGN_IN_SETTINGS,
  ProjectSSO: SIGN_IN_SETTINGS,
  StatusPageOIDC: SIGN_IN_SETTINGS,
  StatusPageSSO: SIGN_IN_SETTINGS,
  BillingPaymentMethod:
    "Anyone in the project sees that there is a card, and who added it only who may see billing.",
  MonitorStatus:
    "The Network roles read what the status of a site or a device is (#22103), and nothing else of it.",
  Project:
    "Someone who has not signed in with the project's SSO yet, and whoever holds its billing alone, reads its name and no more of it.",
  Reseller: "The installation's own, made by a server admin.",
  ResellerPlan: "The installation's own, made by a server admin.",
  TeamMember: "Who invited a person is not told to the project.",
  User: "A person reads their own account, which nobody else made.",
};

type ModelType = new () => DatabaseBaseModel;

interface Kind {
  name: string;
  recordReaders: Array<Permission>;
  access: Dictionary<ColumnAccessControl>;
}

// Every kind of record that keeps who created it.
const KINDS: Array<Kind> = (AllModelTypes as Array<ModelType>)
  .filter((modelType: ModelType): boolean => {
    return CREATED_BY_USER_COLUMN in getTableColumns(new modelType());
  })
  .map((modelType: ModelType): Kind => {
    const model: DatabaseBaseModel = new modelType();

    return {
      name: model.tableName || modelType.name,
      recordReaders: model.getReadPermissions() || [],
      access: model.getColumnAccessControlForAllColumns(),
    };
  });

const readersOf: (kind: Kind, column: string) => Array<Permission> = (
  kind: Kind,
  column: string,
): Array<Permission> => {
  return kind.access[column]?.read || [];
};

// Whoever may read the kind's records, and not this column of them.
const keptFrom: (kind: Kind, column: string) => Array<Permission> = (
  kind: Kind,
  column: string,
): Array<Permission> => {
  return kind.recordReaders.filter((permission: Permission): boolean => {
    return !readersOf(kind, column).includes(permission);
  });
};

test("most of the product's records keep who created them", () => {
  expect(KINDS.length).toBeGreaterThan(500);
});

describe("who created a record", () => {
  test("is read by whoever may read the record, but for the kinds named here", () => {
    expect(
      KINDS.filter((kind: Kind): boolean => {
        return keptFrom(kind, CREATED_BY_USER_ID_COLUMN).length > 0;
      })
        .map((kind: Kind): string => {
          return kind.name;
        })
        .sort(),
    ).toEqual(Object.keys(KEPT_FROM_SOME_READERS).sort());
  });

  /*
   * The column reads the person (createdByUser), and the filter asks for
   * their id (createdByUserId): one without the other would offer a column
   * no filter finds, or a filter that names nobody.
   */
  test("is read by the same people as a name and as an id", () => {
    expect(
      KINDS.filter((kind: Kind): boolean => {
        return (
          keptFrom(kind, CREATED_BY_USER_COLUMN).join() !==
          keptFrom(kind, CREATED_BY_USER_ID_COLUMN).join()
        );
      }).map((kind: Kind): string => {
        return kind.name;
      }),
    ).toEqual([]);
  });

  /*
   * What created it - an API key, a workflow - is read by whoever reads who
   * did, and by nobody else. Never by a status page's visitor.
   */
  test.each([CREATED_BY_ACTOR_TYPE_COLUMN, CREATED_BY_ACTOR_ID_COLUMN])(
    "%s is read by the same people, and by no visitor who is not signed in",
    (column: string) => {
      expect(
        KINDS.filter((kind: Kind): boolean => {
          return (
            readersOf(kind, column).join() !==
            readersOf(kind, CREATED_BY_USER_ID_COLUMN)
              .filter((permission: Permission): boolean => {
                return permission !== Permission.Public;
              })
              .join()
          );
        }).map((kind: Kind): string => {
          return kind.name;
        }),
      ).toEqual([]);
    },
  );
});
