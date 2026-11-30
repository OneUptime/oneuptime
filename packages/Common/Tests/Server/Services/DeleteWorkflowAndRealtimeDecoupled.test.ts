import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ObjectID from "../../../Types/ObjectID";
import {
  AN_INCIDENT,
  Kind,
  PROJECT_ID,
  RECORD_ID,
  World,
  WriteRecorders,
  rootProps,
  useDatabase,
  useWriteRecorders,
} from "./WriteWorld";
import { describe, expect, jest, test } from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

/*
 * A DELETE'S REALTIME EVENT AND ON-DELETE WORKFLOW TRIGGER ARE INDEPENDENT OF
 * THE MODEL'S ON-CREATE WORKFLOW SETTING (#9667).
 *
 * DatabaseService._deleteBy previously gated its per-row on-delete workflow
 * trigger on `enableWorkflowOn?.create`, so a model configured with On Delete
 * workflows without On Create never triggered workflows when deleted. And
 * Delete realtime events must fire whenever `enableRealtimeEventsOn?.delete` is
 * enabled on the model, regardless of `enableWorkflowOn`.
 */

const { posted }: WriteRecorders = useWriteRecorders();

const INCIDENT_KIND: Kind<BaseModel> =
  AN_INCIDENT as unknown as Kind<BaseModel>;

function spyModelSettings(
  world: World,
  overrides: {
    enableWorkflowOn?:
      | { create?: boolean; update?: boolean; delete?: boolean }
      | undefined;
    enableRealtimeEventsOn?:
      | { create?: boolean; update?: boolean; delete?: boolean }
      | undefined;
  },
): void {
  const realModel: BaseModel = world.service.getModel();
  const proxyModel: BaseModel = Object.create(realModel) as BaseModel;

  Object.defineProperty(proxyModel, "enableWorkflowOn", {
    value: overrides.enableWorkflowOn,
    configurable: true,
  });
  Object.defineProperty(proxyModel, "enableRealtimeEventsOn", {
    value: overrides.enableRealtimeEventsOn,
    configurable: true,
  });

  jest.spyOn(world.service, "getModel").mockReturnValue(proxyModel);
}

describe("deleteBy realtime events and on-delete workflow triggers (#9667)", () => {
  test("REGRESSION: a model with On Delete workflows only (no On Create) still posts its on-delete workflow trigger", async () => {
    const world: World = useDatabase(INCIDENT_KIND, "not private", [RECORD_ID]);

    spyModelSettings(world, {
      enableWorkflowOn: { create: false, update: false, delete: true },
      enableRealtimeEventsOn: undefined,
    });

    await world.service.deleteBy({
      query: { _id: new ObjectID(RECORD_ID), projectId: PROJECT_ID } as never,
      limit: 1,
      skip: 0,
      props: rootProps(),
    });

    expect(posted).toEqual([`incident on-delete ${RECORD_ID}`]);
    expect(world.realtime).toEqual([]);
    expect(world.service.successHooks).toEqual(["delete: 1"]);
  });

  test("REGRESSION: a model with realtime delete events and no workflows still sends its Delete realtime event", async () => {
    const world: World = useDatabase(INCIDENT_KIND, "not private", [RECORD_ID]);

    spyModelSettings(world, {
      enableWorkflowOn: undefined,
      enableRealtimeEventsOn: { delete: true },
    });

    await world.service.deleteBy({
      query: { _id: new ObjectID(RECORD_ID), projectId: PROJECT_ID } as never,
      limit: 1,
      skip: 0,
      props: rootProps(),
    });

    expect(posted).toEqual([]);
    expect(world.realtime).toEqual([`Delete ${RECORD_ID}`]);
    expect(world.service.successHooks).toEqual(["delete: 1"]);
  });

  test("a model with On Create workflows only (no On Delete) does not post an on-delete workflow trigger", async () => {
    const world: World = useDatabase(INCIDENT_KIND, "not private", [RECORD_ID]);

    spyModelSettings(world, {
      enableWorkflowOn: { create: true, update: true, delete: false },
      enableRealtimeEventsOn: { delete: true },
    });

    await world.service.deleteBy({
      query: { _id: new ObjectID(RECORD_ID), projectId: PROJECT_ID } as never,
      limit: 1,
      skip: 0,
      props: rootProps(),
    });

    expect(posted).toEqual([]);
    expect(world.realtime).toEqual([`Delete ${RECORD_ID}`]);
  });

  test("both on-delete workflow trigger and Delete realtime event run before onDeleteSuccess", async () => {
    const world: World = useDatabase(INCIDENT_KIND, "not private", [RECORD_ID]);
    const snapshotAtSuccessHook: Array<string> = [];

    spyModelSettings(world, {
      enableWorkflowOn: { delete: true },
      enableRealtimeEventsOn: { delete: true },
    });

    world.service.successHookActs.delete = async (): Promise<void> => {
      snapshotAtSuccessHook.push(
        `posted=${posted.length},realtime=${world.realtime.length}`,
      );
    };

    await world.service.deleteBy({
      query: { _id: new ObjectID(RECORD_ID), projectId: PROJECT_ID } as never,
      limit: 1,
      skip: 0,
      props: rootProps(),
    });

    expect(snapshotAtSuccessHook).toEqual(["posted=1,realtime=1"]);
  });
});
