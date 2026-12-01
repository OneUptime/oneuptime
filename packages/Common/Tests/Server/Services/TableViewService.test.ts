import { describe, expect, jest, test } from "@jest/globals";
import TableView from "../../../Models/DatabaseModels/TableView";
import DatabaseService from "../../../Server/Services/DatabaseService";
import { Service as TableViewServiceClass } from "../../../Server/Services/TableViewService";
import CountBy from "../../../Server/Types/Database/CountBy";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import FindBy from "../../../Server/Types/Database/FindBy";
import { OnFind } from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { PlanType } from "../../../Types/Billing/SubscriptionPlan";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import PositiveNumber from "../../../Types/PositiveNumber";
import {
  TABLE_VIEW_SEARCH_KEY,
  TABLE_VIEW_SHARED_KEY,
  buildTableViewFacets,
  getTableViewFacetSelections,
  getTableViewSearchState,
  isTableViewSharedWithProject,
  setTableViewSharedInFacets,
} from "../../../Types/TableView/TableViewState";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const ALICE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const BOB_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");

function makeProps(
  userId: ObjectID,
  permissions: Array<Permission>,
): DatabaseCommonInteractionProps {
  return {
    tenantId: PROJECT_ID,
    userId,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        projectId: PROJECT_ID,
        permissions: permissions.map((permission: Permission) => {
          return {
            permission,
            labelIds: [],
            _type: "UserPermission",
          };
        }),
        _type: "UserTenantAccessPermission",
      },
    },
  };
}

function makeView(data: {
  id: string;
  name: string;
  createdByUserId: ObjectID;
  shared?: boolean;
}): TableView {
  const view: TableView = new TableView();
  view._id = data.id;
  view.name = data.name;
  view.createdByUserId = data.createdByUserId;
  if (data.shared) {
    view.facets = { [TABLE_VIEW_SHARED_KEY]: true };
  }
  return view;
}

describe("TableViewState helpers", () => {
  test("packs and unpacks facets, search state, and project-shared flag cleanly", () => {
    const packed: JSONObject | undefined = buildTableViewFacets({
      facets: { owner: ["u1"], [TABLE_VIEW_SHARED_KEY]: false },
      searchText: "  checkout ",
      searchLabelIds: [" lbl-1 ", "", "lbl-2"],
      isSharedWithProject: true,
    });

    expect(packed).toEqual({
      owner: ["u1"],
      [TABLE_VIEW_SEARCH_KEY]: {
        text: "checkout",
        labelIds: ["lbl-1", "lbl-2"],
      },
      [TABLE_VIEW_SHARED_KEY]: true,
    });

    expect(isTableViewSharedWithProject({ facets: packed })).toBe(true);
    expect(getTableViewSearchState({ facets: packed })).toEqual({
      text: "checkout",
      labelIds: ["lbl-1", "lbl-2"],
    });
    expect(getTableViewFacetSelections({ facets: packed })).toEqual({
      owner: ["u1"],
    });

    const unshared: JSONObject | undefined = setTableViewSharedInFacets(
      packed,
      false,
    );
    expect(isTableViewSharedWithProject({ facets: unshared })).toBe(false);
    expect(getTableViewSearchState({ facets: unshared })).toEqual({
      text: "checkout",
      labelIds: ["lbl-1", "lbl-2"],
    });
  });

  test("returns empty defaults when facets is missing", () => {
    expect(isTableViewSharedWithProject(null)).toBe(false);
    expect(getTableViewSearchState(undefined)).toEqual({
      text: "",
      labelIds: [],
    });
    expect(getTableViewFacetSelections({})).toBeNull();
    expect(buildTableViewFacets({})).toBeUndefined();
  });
});

describe("TableView billing plan & permissions", () => {
  test("is available on the Free plan for create, read, update, and delete", () => {
    const model: TableView = new TableView();

    expect(model.createBillingPlan).toBe(PlanType.Free);
    expect(model.readBillingPlan).toBe(PlanType.Free);
    expect(model.updateBillingPlan).toBe(PlanType.Free);
    expect(model.deleteBillingPlan).toBe(PlanType.Free);
  });
});

describe("TableViewService visibility and ownership enforcement", () => {
  interface InternalTableViewService {
    onBeforeFind: (findBy: FindBy<TableView>) => Promise<OnFind<TableView>>;
    onFindSuccess: (
      onFind: OnFind<TableView>,
      items: Array<TableView>,
    ) => Promise<OnFind<TableView>>;
    onBeforeCreate: (createBy: CreateBy<TableView>) => Promise<unknown>;
    onBeforeUpdate: (updateBy: UpdateBy<TableView>) => Promise<unknown>;
    onBeforeDelete: (deleteBy: DeleteBy<TableView>) => Promise<unknown>;
    findBy: (findBy: FindBy<TableView>) => Promise<Array<TableView>>;
  }

  const service: TableViewServiceClass = new TableViewServiceClass();
  const internalService: InternalTableViewService =
    service as unknown as InternalTableViewService;

  test("onBeforeFind + onFindSuccess returns caller's personal views and shared views while hiding other users' personal views", async () => {
    const aliceProps: DatabaseCommonInteractionProps = makeProps(ALICE_ID, [
      Permission.ProjectMember,
    ]);
    const findBy: FindBy<TableView> = {
      query: { tableId: "monitors" },
      select: { _id: true, name: true },
      limit: 100,
      skip: 0,
      props: aliceProps,
    };

    const before: OnFind<TableView> =
      await internalService.onBeforeFind(findBy);

    expect(before.findBy.select?.["createdByUserId"]).toBe(true);
    expect(before.findBy.select?.["facets"]).toBe(true);

    const alicePersonal: TableView = makeView({
      id: "v-1",
      name: "Alice Personal",
      createdByUserId: ALICE_ID,
    });
    const bobPersonal: TableView = makeView({
      id: "v-2",
      name: "Bob Personal",
      createdByUserId: BOB_ID,
    });
    const bobShared: TableView = makeView({
      id: "v-3",
      name: "Team Shared",
      createdByUserId: BOB_ID,
      shared: true,
    });

    const after: OnFind<TableView> = await internalService.onFindSuccess(
      before,
      [alicePersonal, bobPersonal, bobShared],
    );
    const visible: Array<TableView> = after.carryForward as Array<TableView>;

    expect(
      visible.map((v: TableView) => {
        return v.name;
      }),
    ).toEqual(["Alice Personal", "Team Shared"]);
    // Columns added internally for visibility checks are stripped back off.
    expect(visible[0]!.createdByUserId).toBeUndefined();
    expect(visible[0]!.facets).toBeUndefined();
  });

  test("onBeforeCreate blocks non-admins from sharing a view with the project", async () => {
    const memberProps: DatabaseCommonInteractionProps = makeProps(ALICE_ID, [
      Permission.ProjectMember,
    ]);
    const sharedView: TableView = makeView({
      id: "v-new",
      name: "Shared",
      createdByUserId: ALICE_ID,
      shared: true,
    });

    await expect(
      internalService.onBeforeCreate({
        data: sharedView,
        props: memberProps,
      }),
    ).rejects.toThrow(NotAuthorizedException);

    const adminProps: DatabaseCommonInteractionProps = makeProps(ALICE_ID, [
      Permission.ProjectAdmin,
    ]);

    await expect(
      internalService.onBeforeCreate({
        data: sharedView,
        props: adminProps,
      }),
    ).resolves.toBeDefined();
  });

  test("onBeforeUpdate allows owner on personal view and admin on shared view, but blocks editing another user's or shared view as member", async () => {
    const findHeldRowsSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      service,
      "findRowsAndHoldUpdateToThem",
    );
    const aliceProps: DatabaseCommonInteractionProps = makeProps(ALICE_ID, [
      Permission.ProjectMember,
    ]);
    const adminProps: DatabaseCommonInteractionProps = makeProps(ALICE_ID, [
      Permission.ProjectAdmin,
    ]);

    const alicePersonal: TableView = makeView({
      id: "v-1",
      name: "Alice Personal",
      createdByUserId: ALICE_ID,
    });
    const bobPersonal: TableView = makeView({
      id: "v-2",
      name: "Bob Personal",
      createdByUserId: BOB_ID,
    });
    const sharedView: TableView = makeView({
      id: "v-3",
      name: "Shared",
      createdByUserId: BOB_ID,
      shared: true,
    });

    // Owner editing their own personal view: allowed.
    findHeldRowsSpy.mockResolvedValueOnce([alicePersonal]);
    await expect(
      internalService.onBeforeUpdate({
        query: { _id: new ObjectID("v-1") },
        data: { name: "Renamed" },
        props: aliceProps,
        limit: 1,
        skip: 0,
      }),
    ).resolves.toBeDefined();

    // Non-admin attempting to toggle sharing on their own view: blocked.
    await expect(
      internalService.onBeforeUpdate({
        query: { _id: new ObjectID("v-1") },
        data: { facets: { [TABLE_VIEW_SHARED_KEY]: true } as never },
        props: aliceProps,
        limit: 1,
        skip: 0,
      }),
    ).rejects.toThrow(NotAuthorizedException);

    // Member attempting to edit Bob's personal view: blocked.
    findHeldRowsSpy.mockResolvedValueOnce([bobPersonal]);
    await expect(
      internalService.onBeforeUpdate({
        query: { _id: new ObjectID("v-2") },
        data: { name: "Hijacked" },
        props: aliceProps,
        limit: 1,
        skip: 0,
      }),
    ).rejects.toThrow(NotAuthorizedException);

    // Member attempting to edit shared view: blocked.
    findHeldRowsSpy.mockResolvedValueOnce([sharedView]);
    await expect(
      internalService.onBeforeUpdate({
        query: { _id: new ObjectID("v-3") },
        data: { name: "Hijacked Shared" },
        props: aliceProps,
        limit: 1,
        skip: 0,
      }),
    ).rejects.toThrow(NotAuthorizedException);

    // Admin editing shared view: allowed.
    findHeldRowsSpy.mockResolvedValueOnce([sharedView]);
    await expect(
      internalService.onBeforeUpdate({
        query: { _id: new ObjectID("v-3") },
        data: { name: "Updated Shared" },
        props: adminProps,
        limit: 1,
        skip: 0,
      }),
    ).resolves.toBeDefined();

    findHeldRowsSpy.mockRestore();
  });

  test("onBeforeDelete enforces ownership for personal views and admin rights for shared views", async () => {
    const findHeldRowsSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      service,
      "findRowsAndHoldDeleteToThem",
    );
    const aliceProps: DatabaseCommonInteractionProps = makeProps(ALICE_ID, [
      Permission.ProjectMember,
    ]);
    const adminProps: DatabaseCommonInteractionProps = makeProps(ALICE_ID, [
      Permission.ProjectOwner,
    ]);

    const alicePersonal: TableView = makeView({
      id: "v-1",
      name: "Alice Personal",
      createdByUserId: ALICE_ID,
    });
    const bobPersonal: TableView = makeView({
      id: "v-2",
      name: "Bob Personal",
      createdByUserId: BOB_ID,
    });
    const sharedView: TableView = makeView({
      id: "v-3",
      name: "Shared",
      createdByUserId: BOB_ID,
      shared: true,
    });

    // Owner deleting own personal view: allowed.
    findHeldRowsSpy.mockResolvedValueOnce([alicePersonal]);
    await expect(
      internalService.onBeforeDelete({
        query: { _id: new ObjectID("v-1") },
        props: aliceProps,
        limit: 1,
        skip: 0,
      }),
    ).resolves.toBeDefined();

    // Member deleting Bob's personal view: blocked.
    findHeldRowsSpy.mockResolvedValueOnce([bobPersonal]);
    await expect(
      internalService.onBeforeDelete({
        query: { _id: new ObjectID("v-2") },
        props: aliceProps,
        limit: 1,
        skip: 0,
      }),
    ).rejects.toThrow(NotAuthorizedException);

    // Member deleting shared view: blocked.
    findHeldRowsSpy.mockResolvedValueOnce([sharedView]);
    await expect(
      internalService.onBeforeDelete({
        query: { _id: new ObjectID("v-3") },
        props: aliceProps,
        limit: 1,
        skip: 0,
      }),
    ).rejects.toThrow(NotAuthorizedException);

    // Owner deleting shared view: allowed.
    findHeldRowsSpy.mockResolvedValueOnce([sharedView]);
    await expect(
      internalService.onBeforeDelete({
        query: { _id: new ObjectID("v-3") },
        props: adminProps,
        limit: 1,
        skip: 0,
      }),
    ).resolves.toBeDefined();

    findHeldRowsSpy.mockRestore();
  });

  test("findBy and countBy paginate across visibility batches so caller views past hidden rows are never lost (#11894)", async () => {
    const aliceProps: DatabaseCommonInteractionProps = makeProps(ALICE_ID, [
      Permission.ProjectMember,
    ]);

    // 250 personal views by Bob followed by 3 visible views (2 Alice personal + 1 Bob shared).
    const allRows: Array<TableView> = [];
    for (let i: number = 0; i < 250; i++) {
      allRows.push(
        makeView({
          id: `bob-${i}`,
          name: `Bob View ${i}`,
          createdByUserId: BOB_ID,
        }),
      );
    }
    allRows.push(
      makeView({
        id: "alice-1",
        name: "Alice First",
        createdByUserId: ALICE_ID,
      }),
      makeView({
        id: "shared-1",
        name: "Team Shared",
        createdByUserId: BOB_ID,
        shared: true,
      }),
      makeView({
        id: "alice-2",
        name: "Alice Second",
        createdByUserId: ALICE_ID,
      }),
    );

    const superFindBySpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(DatabaseService.prototype, "findBy")
      .mockImplementation(async (arg: unknown): Promise<Array<TableView>> => {
        const call: FindBy<TableView> = arg as FindBy<TableView>;
        const before: OnFind<TableView> =
          await internalService.onBeforeFind(call);
        const start: number = Number(call.skip || 0);
        const take: number = Number(call.limit || 0);
        const slice: Array<TableView> = allRows
          .slice(start, start + take)
          .map((row: TableView) => {
            return makeView({
              id: row._id?.toString() || "",
              name: row.name || "",
              createdByUserId: row.createdByUserId!,
              shared: isTableViewSharedWithProject(row),
            });
          });
        const after: OnFind<TableView> = await internalService.onFindSuccess(
          before,
          slice,
        );
        return after.carryForward as Array<TableView>;
      });

    try {
      const page1: Array<TableView> = await service.findBy({
        query: { tableId: "monitors" },
        select: { _id: true, name: true },
        limit: 2,
        skip: 0,
        props: aliceProps,
      });
      expect(
        page1.map((v: TableView) => {
          return v.name;
        }),
      ).toEqual(["Alice First", "Team Shared"]);

      const page2: Array<TableView> = await service.findBy({
        query: { tableId: "monitors" },
        select: { _id: true, name: true },
        limit: 2,
        skip: 2,
        props: aliceProps,
      });
      expect(
        page2.map((v: TableView) => {
          return v.name;
        }),
      ).toEqual(["Alice Second"]);

      const countArg: CountBy<TableView> = {
        query: { tableId: "monitors" },
        props: aliceProps,
      };
      const visibleCount: PositiveNumber = await service.countBy(countArg);
      expect(visibleCount.toNumber()).toBe(3);

      const cappedCount: PositiveNumber = await service.countBy({
        query: { tableId: "monitors" },
        props: aliceProps,
        upTo: 2,
      });
      expect(cappedCount.toNumber()).toBe(3);
    } finally {
      superFindBySpy.mockRestore();
    }
  });
});
