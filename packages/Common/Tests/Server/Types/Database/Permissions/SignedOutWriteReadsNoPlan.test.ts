import ProjectService from "../../../../../Server/Services/ProjectService";
import DatabaseRequestType from "../../../../../Server/Types/BaseDatabase/DatabaseRequestType";
import ModelPermission from "../../../../../Server/Types/Database/Permissions/Index";
import PlanGates from "../../../../../Server/Types/Database/Permissions/PlanGates";
import PublicPermission from "../../../../../Server/Types/Database/Permissions/PublicPermission";
import AllModelTypes from "../../../../../Models/DatabaseModels/Index";
import BaseModel from "../../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import NotAuthenticatedException from "../../../../../Types/Exception/NotAuthenticatedException";
import ObjectID from "../../../../../Types/ObjectID";
import UserType from "../../../../../Types/UserType";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";

// OneUptime Cloud: every table a plan sells is held to the project's plan.
jest.mock("../../../../../Server/BillingConfig", () => {
  return {
    __esModule: true,
    default: {
      IsBillingEnabled: true,
      BillingPublicKey: "pk_test_signed_out_write",
      BillingPrivateKey: "sk_test_signed_out_write",
      BillingWebhookSecret: "whsec_test_signed_out_write",
    },
  };
});

// Every refusal below is deliberate; @CaptureSpan logs each one's stack.
jest.mock("../../../../../Server/Utils/Logger");

/*
 * SOMEONE NOT SIGNED IN IS REFUSED A WRITE BEFORE ANY PLAN IS READ.
 *
 * A write to a table a plan decides is checked against the plan of the
 * project it is made in (CallerPlan.withPlanFor), read from the database on
 * each miss of its cache when the caller's props carry none. Someone with
 * neither a session nor an API key is refused every write of a table that
 * is not Public for it, and the plan decides nothing for them: 18.4.0
 * stopped reading it for their counts and other reads (28a3ad4ab04), and
 * DatabaseService refuses them before it asks for one. ModelPermission's
 * update and delete checks, which services and API handlers call
 * themselves, still asked for it first: a read of the project's plan for
 * someone about to be refused.
 *
 * Held here over every table and both operations a plan decides, with the
 * plan read spied on: it is never asked for, and the query checks refuse
 * the caller with the sign-in check's own refusal - not one for want of a
 * plan (CallerPlan.assertPlanKnown), which ModelPermission.toAnonymousRefusal
 * would turn into the same class for them.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "13159000-0000-4000-8000-0000000a11e0",
);

const SIGNED_OUT: DatabaseCommonInteractionProps = {
  userType: UserType.Public,
  tenantId: PROJECT_ID,
};

type ModelType = { new (): BaseModel };

const modelTypes: Array<ModelType> = AllModelTypes as Array<ModelType>;

// The tables a plan decides the operation on, that are not Public for it.
const planDecidedTables: (type: DatabaseRequestType) => Array<ModelType> = (
  type: DatabaseRequestType,
): Array<ModelType> => {
  return modelTypes.filter((modelType: ModelType): boolean => {
    return (
      PlanGates.isPlanAtStake(new modelType(), type) &&
      PublicPermission.isRefusedAsNotSignedIn(modelType, SIGNED_OUT, type)
    );
  });
};

interface Refusal {
  type: unknown;
  message: string;
}

/*
 * What an operation was refused with: a Refusal, the error's class and
 * message (toEqual weighs only an error's message), or null when it was not.
 */
const refusalOf: (operation: Promise<unknown>) => Promise<unknown> = async (
  operation: Promise<unknown>,
): Promise<unknown> => {
  try {
    await operation;
  } catch (error) {
    return error instanceof Error
      ? { type: error.constructor, message: error.message }
      : error;
  }

  return null;
};

/*
 * Refused as not signed in, with the sign-in check's own message
 * (PublicPermission.checkIfUserIsLoggedIn).
 */
const signInRefusal: (
  modelType: ModelType,
  type: DatabaseRequestType,
) => Refusal = (modelType: ModelType, type: DatabaseRequestType): Refusal => {
  try {
    PublicPermission.checkIfUserIsLoggedIn(modelType, SIGNED_OUT, type);
  } catch (error) {
    return {
      type: NotAuthenticatedException,
      message: (error as Error).message,
    };
  }

  throw new Error(`${modelType.name} lets someone not signed in ${type}.`);
};

const spyOnPlanReads: () => SpyInstance<
  typeof ProjectService.getCurrentPlan
> = (): SpyInstance<typeof ProjectService.getCurrentPlan> => {
  return jest
    .spyOn(ProjectService, "getCurrentPlan")
    .mockImplementation((): never => {
      throw new Error("The plan was read for someone not signed in.");
    });
};

afterEach(() => {
  jest.restoreAllMocks();
});

describe("someone not signed in, with no API key, writing to a table a plan decides", () => {
  test("is refused an update, as not signed in, with no plan read", async () => {
    const tables: Array<ModelType> = planDecidedTables(
      DatabaseRequestType.Update,
    );
    const planReads: SpyInstance<typeof ProjectService.getCurrentPlan> =
      spyOnPlanReads();

    // Tables a plan sells updates of: there are some to hold.
    expect(tables.length).toBeGreaterThan(20);

    for (const modelType of tables) {
      const name: string = new modelType().tableName || modelType.name;
      const refusal: Refusal = signInRefusal(
        modelType,
        DatabaseRequestType.Update,
      );

      expect([
        name,
        await refusalOf(
          ModelPermission.checkUpdateQueryPermissions(
            modelType,
            {},
            {},
            SIGNED_OUT,
          ),
        ),
      ]).toEqual([name, refusal]);

      expect([
        name,
        await refusalOf(
          ModelPermission.getUpdatableQuery(modelType, {}, SIGNED_OUT),
        ),
      ]).toEqual([name, refusal]);

      // Whatever the record's blocks and grants answer, with no plan read.
      await refusalOf(
        ModelPermission.checkUpdatePermissionByModel({
          modelType: modelType,
          fetchModelWithAccessControlIds: async (): Promise<null> => {
            return null;
          },
          props: SIGNED_OUT,
        }),
      );
    }

    expect(planReads).not.toHaveBeenCalled();
  });

  test("is refused a delete, as not signed in, with no plan read", async () => {
    const tables: Array<ModelType> = planDecidedTables(
      DatabaseRequestType.Delete,
    );
    const planReads: SpyInstance<typeof ProjectService.getCurrentPlan> =
      spyOnPlanReads();

    expect(tables.length).toBeGreaterThan(20);

    for (const modelType of tables) {
      const name: string = new modelType().tableName || modelType.name;

      expect([
        name,
        await refusalOf(
          ModelPermission.checkDeleteQueryPermission(modelType, {}, SIGNED_OUT),
        ),
      ]).toEqual([name, signInRefusal(modelType, DatabaseRequestType.Delete)]);

      // Whatever the record's blocks and grants answer, with no plan read.
      await refusalOf(
        ModelPermission.checkDeletePermissionByModel({
          modelType: modelType,
          fetchModelWithAccessControlIds: async (): Promise<null> => {
            return null;
          },
          props: SIGNED_OUT,
        }),
      );
    }

    expect(planReads).not.toHaveBeenCalled();
  });

  test("an API key's or a signed-in person's write still reads the plan it is held to", async () => {
    const [updated] = planDecidedTables(DatabaseRequestType.Update);
    const [deleted] = planDecidedTables(DatabaseRequestType.Delete);
    const planReads: SpyInstance<typeof ProjectService.getCurrentPlan> =
      spyOnPlanReads();

    // A person signed in to the project, updating.
    await refusalOf(
      ModelPermission.checkUpdateQueryPermissions(
        updated!,
        {},
        {},
        {
          userType: UserType.User,
          userId: new ObjectID("13159000-0000-4000-8000-00000000a5e1"),
          tenantId: PROJECT_ID,
        },
      ),
    );

    expect(planReads).toHaveBeenCalledTimes(1);

    // One of the project's API keys, deleting: signed in, though no person.
    await refusalOf(
      ModelPermission.checkDeleteQueryPermission(
        deleted!,
        {},
        {
          userType: UserType.API,
          tenantId: PROJECT_ID,
        },
      ),
    );

    expect(planReads).toHaveBeenCalledTimes(2);
    expect(planReads).toHaveBeenLastCalledWith(PROJECT_ID);
  });
});
