/**
 * WorkflowService trigger denormalization tests.
 *
 * The runner never parses workflow graphs. It finds workflows by the
 * triggerId / triggerArguments columns, which are derived from the graph and
 * written onto the row. Anything that puts a graph on a workflow without
 * populating those columns produces a workflow that looks correct in the
 * builder and silently never fires.
 *
 * That is exactly what creating a workflow with a graph already attached does
 * - importing a JSON export, or duplicating an existing workflow - so the
 * create path has to denormalize the trigger just like the update path does.
 *
 * updateOneById and the outbound call to the workflow service are both spied
 * on, so no database or network is touched.
 */

import WorkflowService from "../../../Server/Services/WorkflowService";
import Workflow from "../../../Models/DatabaseModels/Workflow";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import API from "../../../Utils/API";
import { afterEach, describe, expect, test, jest } from "@jest/globals";

const WORKFLOW_ID: string = "550e8400-e29b-41d4-a716-446655440000";

function scheduleGraph(): JSONObject {
  return {
    nodes: [
      {
        id: "node-1",
        data: {
          metadataId: "Schedule",
          componentType: "Trigger",
          nodeType: "Node",
          arguments: { "schedule-cron": "0 0 * * *" },
        },
      },
      {
        id: "node-2",
        data: {
          metadataId: "Webhook",
          componentType: "Component",
          nodeType: "Node",
          arguments: {},
        },
      },
    ],
    edges: [],
  };
}

function createdWorkflow(graph: JSONObject | undefined): Workflow {
  /*
   * webhookSecretKey is set so onCreateSuccess skips its own key-generation
   * update, leaving updateOneById calls attributable to trigger derivation.
   * projectId is left undefined so the fire-and-forget label/owner rule
   * engines are skipped.
   */
  return {
    _id: WORKFLOW_ID,
    id: new ObjectID(WORKFLOW_ID),
    graph: graph,
    webhookSecretKey: "already-set",
  } as unknown as Workflow;
}

function spyOnUpdateOneById(): jest.Spied<
  typeof WorkflowService.updateOneById
> {
  return jest
    .spyOn(WorkflowService, "updateOneById")
    .mockResolvedValue(undefined as never);
}

function spyOnApiPost(): jest.Spied<typeof API.post> {
  return jest.spyOn(API, "post").mockResolvedValue({} as never);
}

type OnCreateSuccessFunction = (
  onCreate: unknown,
  createdItem: Workflow,
) => Promise<Workflow>;

function onCreateSuccess(createdItem: Workflow): Promise<Workflow> {
  const hook: OnCreateSuccessFunction = (
    WorkflowService as unknown as { onCreateSuccess: OnCreateSuccessFunction }
  ).onCreateSuccess.bind(WorkflowService);

  return hook({ createBy: { data: createdItem }, carryForward: null }, {
    ...createdItem,
  } as Workflow);
}

type OnUpdateSuccessFunction = (
  onUpdate: unknown,
  updatedItemIds: Array<ObjectID>,
) => Promise<unknown>;

function onUpdateSuccess(graph: JSONObject | undefined): Promise<unknown> {
  const hook: OnUpdateSuccessFunction = (
    WorkflowService as unknown as { onUpdateSuccess: OnUpdateSuccessFunction }
  ).onUpdateSuccess.bind(WorkflowService);

  return hook(
    {
      updateBy: {
        query: { _id: WORKFLOW_ID },
        data: graph === undefined ? {} : { graph: graph },
      },
    },
    [new ObjectID(WORKFLOW_ID)],
  );
}

describe("WorkflowService trigger denormalization on create", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("writes the trigger from the graph when a workflow is created with one", async () => {
    const updateSpy: jest.Spied<typeof WorkflowService.updateOneById> =
      spyOnUpdateOneById();
    spyOnApiPost();

    await onCreateSuccess(createdWorkflow(scheduleGraph()));

    expect(updateSpy).toHaveBeenCalledTimes(1);

    const updateArgs: JSONObject = updateSpy.mock.calls[0]![0] as JSONObject;
    const data: JSONObject = updateArgs["data"] as JSONObject;

    expect(data["triggerId"]).toBe("Schedule");
    expect(data["triggerArguments"]).toEqual({ "schedule-cron": "0 0 * * *" });

    // must not recurse back through the hooks it is running inside of.
    expect(updateArgs["props"]).toEqual({ isRoot: true, ignoreHooks: true });
  });

  test("notifies the workflow service so schedule triggers get registered", async () => {
    spyOnUpdateOneById();
    const postSpy: jest.Spied<typeof API.post> = spyOnApiPost();

    await onCreateSuccess(createdWorkflow(scheduleGraph()));

    expect(postSpy).toHaveBeenCalledTimes(1);

    const postArgs: JSONObject = postSpy.mock.calls[0]![0] as JSONObject;

    expect(postArgs["url"]!.toString()).toContain(
      `/workflow/update/${WORKFLOW_ID}`,
    );
  });

  test("clears the trigger when the graph has no trigger node", async () => {
    const updateSpy: jest.Spied<typeof WorkflowService.updateOneById> =
      spyOnUpdateOneById();
    spyOnApiPost();

    await onCreateSuccess(
      createdWorkflow({
        nodes: [
          {
            id: "node-1",
            data: {
              metadataId: "Webhook",
              componentType: "Component",
              nodeType: "Node",
              arguments: {},
            },
          },
        ],
        edges: [],
      }),
    );

    const data: JSONObject = (updateSpy.mock.calls[0]![0] as JSONObject)[
      "data"
    ] as JSONObject;

    expect(data["triggerId"]).toBeNull();
    expect(data["triggerArguments"]).toEqual({});
  });

  test("does no trigger work for a workflow created without a graph", async () => {
    const updateSpy: jest.Spied<typeof WorkflowService.updateOneById> =
      spyOnUpdateOneById();
    const postSpy: jest.Spied<typeof API.post> = spyOnApiPost();

    await onCreateSuccess(createdWorkflow(undefined));

    expect(updateSpy).not.toHaveBeenCalled();
    expect(postSpy).not.toHaveBeenCalled();
  });

  test("does not fail the create when the workflow service is unreachable", async () => {
    const updateSpy: jest.Spied<typeof WorkflowService.updateOneById> =
      spyOnUpdateOneById();

    jest
      .spyOn(API, "post")
      .mockRejectedValue(new Error("connect ECONNREFUSED") as never);

    /*
     * The row and its trigger are already persisted at this point, so a
     * workflow service outage must not turn a successful import into an error.
     */
    await expect(
      onCreateSuccess(createdWorkflow(scheduleGraph())),
    ).resolves.toBeDefined();

    expect(updateSpy).toHaveBeenCalledTimes(1);
  });

  test("derives the trigger for a genuinely imported workflow, which has no webhook secret yet", async () => {
    const updateSpy: jest.Spied<typeof WorkflowService.updateOneById> =
      spyOnUpdateOneById();
    spyOnApiPost();

    /*
     * webhookSecretKey carries create: [] access control, so it is stripped
     * from export files and an imported workflow reaches this hook without
     * one. That means two updates run in sequence - key generation, then
     * trigger derivation - and the trigger write must still happen.
     */
    const imported: Workflow = {
      _id: WORKFLOW_ID,
      id: new ObjectID(WORKFLOW_ID),
      graph: scheduleGraph(),
    } as unknown as Workflow;

    await onCreateSuccess(imported);

    expect(updateSpy).toHaveBeenCalledTimes(2);

    const secretUpdate: JSONObject = (
      updateSpy.mock.calls[0]![0] as JSONObject
    )["data"] as JSONObject;
    const triggerUpdate: JSONObject = (
      updateSpy.mock.calls[1]![0] as JSONObject
    )["data"] as JSONObject;

    expect(secretUpdate["webhookSecretKey"]).toBeDefined();
    expect(triggerUpdate["triggerId"]).toBe("Schedule");
  });

  test("writes no trigger for a graph that carries no nodes key", async () => {
    const updateSpy: jest.Spied<typeof WorkflowService.updateOneById> =
      spyOnUpdateOneById();
    spyOnApiPost();

    await onCreateSuccess(createdWorkflow({ edges: [] }));

    expect(updateSpy).not.toHaveBeenCalled();
  });
});

describe("WorkflowService trigger denormalization on update", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("writes the trigger when a saved graph carries one", async () => {
    const updateSpy: jest.Spied<typeof WorkflowService.updateOneById> =
      spyOnUpdateOneById();
    spyOnApiPost();

    await onUpdateSuccess(scheduleGraph());

    expect(updateSpy).toHaveBeenCalledTimes(1);

    const data: JSONObject = (updateSpy.mock.calls[0]![0] as JSONObject)[
      "data"
    ] as JSONObject;

    expect(data["triggerId"]).toBe("Schedule");
    expect(data["triggerArguments"]).toEqual({ "schedule-cron": "0 0 * * *" });
  });

  test("clears the trigger when the trigger node is removed in the builder", async () => {
    const updateSpy: jest.Spied<typeof WorkflowService.updateOneById> =
      spyOnUpdateOneById();
    spyOnApiPost();

    await onUpdateSuccess({ nodes: [], edges: [] });

    const data: JSONObject = (updateSpy.mock.calls[0]![0] as JSONObject)[
      "data"
    ] as JSONObject;

    expect(data["triggerId"]).toBeNull();
    expect(data["triggerArguments"]).toEqual({});
  });

  test("touches no trigger columns when an update does not carry the graph", async () => {
    const updateSpy: jest.Spied<typeof WorkflowService.updateOneById> =
      spyOnUpdateOneById();
    spyOnApiPost();

    // e.g. renaming a workflow must leave its trigger alone.
    await onUpdateSuccess(undefined);

    expect(updateSpy).not.toHaveBeenCalled();
  });

  /*
   * An update that wrote several workflows - one held to the rows a check
   * read, say, which names them by "any of" their ids - writes the trigger
   * of each, and tells the workflow service about each.
   */
  test("writes the trigger of, and notifies the workflow service about, every workflow the update wrote", async () => {
    const OTHER_WORKFLOW_ID: string = "550e8400-e29b-41d4-a716-446655440001";
    const updateSpy: jest.Spied<typeof WorkflowService.updateOneById> =
      spyOnUpdateOneById();
    const postSpy: jest.Spied<typeof API.post> = spyOnApiPost();

    const hook: OnUpdateSuccessFunction = (
      WorkflowService as unknown as {
        onUpdateSuccess: OnUpdateSuccessFunction;
      }
    ).onUpdateSuccess.bind(WorkflowService);

    await hook(
      {
        updateBy: {
          query: { name: "Nightly" },
          data: { graph: scheduleGraph() },
        },
      },
      [new ObjectID(WORKFLOW_ID), new ObjectID(OTHER_WORKFLOW_ID)],
    );

    expect(
      updateSpy.mock.calls.map((call: Array<unknown>): string => {
        return String((call[0] as JSONObject)["id"]);
      }),
    ).toEqual([WORKFLOW_ID, OTHER_WORKFLOW_ID]);

    const urls: Array<string> = postSpy.mock.calls.map(
      (call: Array<unknown>): string => {
        return (call[0] as JSONObject)["url"]!.toString();
      },
    );

    expect(urls).toHaveLength(2);
    expect(urls[0]).toContain(`/workflow/update/${WORKFLOW_ID}`);
    expect(urls[1]).toContain(`/workflow/update/${OTHER_WORKFLOW_ID}`);
  });

  test("always notifies the workflow service so trigger changes take effect", async () => {
    spyOnUpdateOneById();
    const postSpy: jest.Spied<typeof API.post> = spyOnApiPost();

    await onUpdateSuccess(scheduleGraph());

    expect(postSpy).toHaveBeenCalledTimes(1);
    expect(
      (postSpy.mock.calls[0]![0] as JSONObject)["url"]!.toString(),
    ).toContain(`/workflow/update/${WORKFLOW_ID}`);
  });
});

/*
 * A workflow whose trigger is Incoming Email needs an address, and the
 * address is built from Workflow.incomingEmailSecretKey. Nobody can set that
 * column on create, so the service gives it whenever a graph with the trigger
 * is saved - by the builder, through the API, or with an import or a
 * duplicate - and only when the workflow has none: a key it already has,
 * including one just reset, is never replaced.
 */
describe("WorkflowService gives an Incoming Email trigger its address", () => {
  function incomingEmailGraph(): JSONObject {
    return {
      nodes: [
        {
          id: "node-1",
          data: {
            metadataId: "incoming-email",
            componentType: "Trigger",
            nodeType: "Node",
            arguments: {},
          },
        },
        {
          id: "node-2",
          data: {
            metadataId: "log",
            componentType: "Component",
            nodeType: "Node",
            arguments: {},
          },
        },
      ],
      edges: [],
    };
  }

  function spyOnCompareAndSet(
    written: boolean = true,
  ): jest.Spied<typeof WorkflowService.compareAndSetColumnsByIdWithoutHooks> {
    return jest
      .spyOn(WorkflowService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(written as never);
  }

  type CompareAndSetArgs = {
    id: ObjectID;
    data: JSONObject;
    expectedData: JSONObject;
  };

  function compareAndSetArgs(
    spy: jest.Spied<
      typeof WorkflowService.compareAndSetColumnsByIdWithoutHooks
    >,
    call: number = 0,
  ): CompareAndSetArgs {
    return spy.mock.calls[call]![0] as unknown as CompareAndSetArgs;
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("saving a graph with the trigger gives the workflow a key, only if it has none", async () => {
    spyOnUpdateOneById();
    spyOnApiPost();
    const casSpy: jest.Spied<
      typeof WorkflowService.compareAndSetColumnsByIdWithoutHooks
    > = spyOnCompareAndSet();

    await onUpdateSuccess(incomingEmailGraph());

    expect(casSpy).toHaveBeenCalledTimes(1);

    const args: CompareAndSetArgs = compareAndSetArgs(casSpy);

    expect(args.id.toString()).toBe(WORKFLOW_ID);
    expect(Object.keys(args.data)).toEqual(["incomingEmailSecretKey"]);
    expect(
      ObjectID.isValidUUID(
        (args.data["incomingEmailSecretKey"] as unknown as ObjectID).toString(),
      ),
    ).toBe(true);
    // Compare-and-set on "no key yet": an existing key is never replaced.
    expect(args.expectedData).toEqual({ incomingEmailSecretKey: null });
  });

  test("the trigger is still written, before the key", async () => {
    const updateSpy: jest.Spied<typeof WorkflowService.updateOneById> =
      spyOnUpdateOneById();
    spyOnApiPost();
    spyOnCompareAndSet();

    await onUpdateSuccess(incomingEmailGraph());

    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(
      ((updateSpy.mock.calls[0]![0] as JSONObject)["data"] as JSONObject)[
        "triggerId"
      ],
    ).toBe("incoming-email");
  });

  test("every new key is a fresh random one", async () => {
    spyOnUpdateOneById();
    spyOnApiPost();
    const casSpy: jest.Spied<
      typeof WorkflowService.compareAndSetColumnsByIdWithoutHooks
    > = spyOnCompareAndSet(false);

    await onUpdateSuccess(incomingEmailGraph());
    await onUpdateSuccess(incomingEmailGraph());

    const first: string = (
      compareAndSetArgs(casSpy, 0).data[
        "incomingEmailSecretKey"
      ] as unknown as ObjectID
    ).toString();
    const second: string = (
      compareAndSetArgs(casSpy, 1).data[
        "incomingEmailSecretKey"
      ] as unknown as ObjectID
    ).toString();

    expect(first).not.toBe(second);
    expect(first).not.toBe(WORKFLOW_ID);
  });

  test("a workflow created with the trigger already in its graph - an import or a duplicate - gets a key", async () => {
    spyOnUpdateOneById();
    spyOnApiPost();
    const casSpy: jest.Spied<
      typeof WorkflowService.compareAndSetColumnsByIdWithoutHooks
    > = spyOnCompareAndSet();

    await onCreateSuccess(createdWorkflow(incomingEmailGraph()));

    expect(casSpy).toHaveBeenCalledTimes(1);
    expect(compareAndSetArgs(casSpy).id.toString()).toBe(WORKFLOW_ID);
  });

  test("other triggers get no email key", async () => {
    spyOnUpdateOneById();
    spyOnApiPost();
    const casSpy: jest.Spied<
      typeof WorkflowService.compareAndSetColumnsByIdWithoutHooks
    > = spyOnCompareAndSet();

    await onUpdateSuccess(scheduleGraph());
    await onCreateSuccess(createdWorkflow(scheduleGraph()));

    expect(casSpy).not.toHaveBeenCalled();
  });

  test("an Incoming Email step that is not the trigger node gets no key", async () => {
    spyOnUpdateOneById();
    spyOnApiPost();
    const casSpy: jest.Spied<
      typeof WorkflowService.compareAndSetColumnsByIdWithoutHooks
    > = spyOnCompareAndSet();

    await onUpdateSuccess({
      nodes: [
        {
          id: "node-1",
          data: {
            metadataId: "incoming-email",
            componentType: "Trigger",
            nodeType: "PlaceholderNode",
            arguments: {},
          },
        },
      ],
      edges: [],
    });

    expect(casSpy).not.toHaveBeenCalled();
  });

  test("an update that does not carry the graph leaves the key alone", async () => {
    spyOnUpdateOneById();
    spyOnApiPost();
    const casSpy: jest.Spied<
      typeof WorkflowService.compareAndSetColumnsByIdWithoutHooks
    > = spyOnCompareAndSet();

    await onUpdateSuccess(undefined);

    expect(casSpy).not.toHaveBeenCalled();
  });

  test("says whether it wrote a key", async () => {
    spyOnCompareAndSet(true);
    await expect(
      WorkflowService.ensureIncomingEmailSecretKey(new ObjectID(WORKFLOW_ID)),
    ).resolves.toBe(true);

    jest.restoreAllMocks();

    spyOnCompareAndSet(false);
    await expect(
      WorkflowService.ensureIncomingEmailSecretKey(new ObjectID(WORKFLOW_ID)),
    ).resolves.toBe(false);
  });
});
