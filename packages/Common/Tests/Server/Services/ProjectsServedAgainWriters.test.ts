import BillingService from "../../../Server/Services/BillingService";
import PayAsYouGoBillingService from "../../../Server/Services/PayAsYouGoBillingService";
import ProjectService, {
  ProjectUpdateCarryForward,
} from "../../../Server/Services/ProjectService";
import { OnUpdate } from "../../../Server/Types/Database/Hooks";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import ProjectsServedAgain from "../../../Server/Utils/Probe/ProjectsServedAgain";
import RealtimeAccessChanges from "../../../Server/Utils/Realtime/RealtimeAccessChanges";
import Project from "../../../Models/DatabaseModels/Project";
import SubscriptionStatus from "../../../Types/Billing/SubscriptionStatus";
import CloudMarketplace from "../../../Types/Marketplace/CloudMarketplace";
import MarketplaceSubscriptionStatus from "../../../Types/Marketplace/MarketplaceSubscriptionStatus";
import ObjectID from "../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * Every write that may serve a project again - unblocked, or a subscription
 * status written that is served - reads which projects were served before
 * it and hands that to ProjectsServedAgain.resume once it has written, so
 * the probe work its probes' claims set aside while it was not served is
 * made due now (#12697). Through the hooks (onBeforeUpdate, onUpdateSuccess)
 * and round them (the marketplace's statuses; changePlan, extendTrial and
 * BillingInvoiceService have theirs in their own suites; ee's Stripe sync
 * in SubscriptionStatusSync). No database: what ProjectsServedAgain reads
 * and writes is its own suite's.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "c1000000-0000-4000-8000-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "c1000000-0000-4000-8000-000000000002",
);

interface ProjectServiceHooks {
  onBeforeUpdate(updateBy: UpdateBy<Project>): Promise<OnUpdate<Project>>;
  onUpdateSuccess(
    onUpdate: OnUpdate<Project>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Project>>;
  sendSubscriptionChangeWebhookSlackNotification(
    projectId: ObjectID,
  ): Promise<void>;
}

const hooks: ProjectServiceHooks =
  ProjectService as unknown as ProjectServiceHooks;

let order: Array<string>;
let readServed: SpyInstance<typeof ProjectsServedAgain.readServed>;
let resume: SpyInstance<typeof ProjectsServedAgain.resume>;

beforeEach(() => {
  order = [];

  readServed = jest
    .spyOn(ProjectsServedAgain, "readServed")
    .mockImplementation(async (): Promise<Set<string>> => {
      order.push("read");
      return new Set([OTHER_PROJECT_ID.toString()]);
    });

  resume = jest
    .spyOn(ProjectsServedAgain, "resume")
    .mockImplementation(async (): Promise<void> => {
      order.push("resume");
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

function updateOf(data: Record<string, unknown>): UpdateBy<Project> {
  return {
    query: { _id: PROJECT_ID.toString() },
    data: data,
    props: { isRoot: true },
  } as unknown as UpdateBy<Project>;
}

describe("an update through the hooks", () => {
  beforeEach(() => {
    jest.spyOn(RealtimeAccessChanges, "announce").mockReturnValue(undefined);
  });

  it("unblocking reads which of the projects it writes are served, and hands that on", async () => {
    const findRows: SpyInstance<
      typeof ProjectService.findRowsAndHoldUpdateToThem
    > = jest
      .spyOn(ProjectService, "findRowsAndHoldUpdateToThem")
      .mockResolvedValue([
        { id: PROJECT_ID } as unknown as Project,
        { id: OTHER_PROJECT_ID } as unknown as Project,
      ]);

    const onUpdate: OnUpdate<Project> = await hooks.onBeforeUpdate(
      updateOf({ isBlocked: false }),
    );

    expect(findRows).toHaveBeenCalledWith(expect.anything(), { _id: true });
    expect(readServed).toHaveBeenCalledWith([PROJECT_ID, OTHER_PROJECT_ID]);
    expect(onUpdate.carryForward as ProjectUpdateCarryForward).toEqual({
      projectsServedBefore: new Set([OTHER_PROJECT_ID.toString()]),
    });
  });

  it.each([
    ["a served subscription status", SubscriptionStatus.Active],
    ["no subscription status", null],
  ])(
    "writing %s reads them too",
    async (_label: string, status: SubscriptionStatus | null) => {
      jest
        .spyOn(ProjectService, "findRowsAndHoldUpdateToThem")
        .mockResolvedValue([{ id: PROJECT_ID } as unknown as Project]);

      const onUpdate: OnUpdate<Project> = await hooks.onBeforeUpdate(
        updateOf({ paymentProviderMeteredSubscriptionStatus: status }),
      );

      expect(readServed).toHaveBeenCalledWith([PROJECT_ID]);
      expect(
        (onUpdate.carryForward as ProjectUpdateCarryForward)
          .projectsServedBefore,
      ).toEqual(new Set([OTHER_PROJECT_ID.toString()]));
    },
  );

  it.each([
    ["blocking", { isBlocked: true }],
    [
      "a lapsed subscription",
      { paymentProviderSubscriptionStatus: SubscriptionStatus.Unpaid },
    ],
    ["a rename", { name: "Renamed" }],
  ])(
    "%s cannot serve a project again: nothing is read",
    async (_label: string, data: Record<string, unknown>) => {
      const findRows: SpyInstance<
        typeof ProjectService.findRowsAndHoldUpdateToThem
      > = jest.spyOn(ProjectService, "findRowsAndHoldUpdateToThem");

      const onUpdate: OnUpdate<Project> = await hooks.onBeforeUpdate(
        updateOf(data),
      );

      expect(findRows).not.toHaveBeenCalled();
      expect(readServed).not.toHaveBeenCalled();
      expect(onUpdate.carryForward as ProjectUpdateCarryForward).toEqual({
        projectsServedBefore: null,
      });
    },
  );

  it("once written, the projects it wrote are resumed against those served before", async () => {
    const servedBefore: Set<string> = new Set([OTHER_PROJECT_ID.toString()]);

    await hooks.onUpdateSuccess(
      {
        updateBy: updateOf({ isBlocked: false }),
        carryForward: { projectsServedBefore: servedBefore },
      } as OnUpdate<Project>,
      [PROJECT_ID, OTHER_PROJECT_ID],
    );

    expect(resume).toHaveBeenCalledWith({
      projectIds: [PROJECT_ID, OTHER_PROJECT_ID],
      servedBefore: servedBefore,
    });
  });

  it("with nothing read before the write, nothing is resumed", async () => {
    await hooks.onUpdateSuccess(
      {
        updateBy: updateOf({ name: "Renamed" }),
        carryForward: null,
      } as unknown as OnUpdate<Project>,
      [PROJECT_ID],
    );

    expect(resume).toHaveBeenCalledWith({
      projectIds: [PROJECT_ID],
      servedBefore: null,
    });
  });
});

describe("a marketplace's statuses, written round the hooks", () => {
  let updateOneById: SpyInstance<typeof ProjectService.updateOneById>;

  beforeEach(() => {
    updateOneById = jest
      .spyOn(ProjectService, "updateOneById")
      .mockImplementation(async (): Promise<number> => {
        order.push("write");
        return 1;
      });

    jest.spyOn(ProjectService, "forgetCurrentPlan").mockReturnValue(undefined);
    jest
      .spyOn(PayAsYouGoBillingService, "invalidate")
      .mockResolvedValue(undefined);
    jest
      .spyOn(hooks, "sendSubscriptionChangeWebhookSlackNotification")
      .mockResolvedValue(undefined);
  });

  it("a purchase active again: served before is read, the row written, then resumed", async () => {
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_ID,
      billingMarketplace: CloudMarketplace.AWS,
    } as unknown as Project);

    await ProjectService.setMarketplaceBillingStatus({
      projectId: PROJECT_ID,
      status: MarketplaceSubscriptionStatus.Active,
    });

    expect(order).toEqual(["read", "write", "resume"]);
    expect(readServed).toHaveBeenCalledWith([PROJECT_ID]);
    expect(resume).toHaveBeenCalledWith({
      projectIds: [PROJECT_ID],
      servedBefore: new Set([OTHER_PROJECT_ID.toString()]),
    });
    expect(updateOneById).toHaveBeenCalledWith(
      expect.objectContaining({
        props: { isRoot: true, ignoreHooks: true },
      }),
    );
  });

  it("a purchase suspended cannot serve the project: nothing is read or resumed", async () => {
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_ID,
      billingMarketplace: CloudMarketplace.AWS,
    } as unknown as Project);

    await ProjectService.setMarketplaceBillingStatus({
      projectId: PROJECT_ID,
      status: MarketplaceSubscriptionStatus.Suspended,
    });

    expect(order).toEqual(["write", "resume"]);
    expect(resume).toHaveBeenCalledWith({
      projectIds: [PROJECT_ID],
      servedBefore: null,
    });
  });

  it("billing moved to a marketplace that bills it: the same", async () => {
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_ID,
      paymentProviderSubscriptionId: null,
      paymentProviderMeteredSubscriptionId: null,
    } as unknown as Project);
    const cancel: SpyInstance<
      typeof BillingService.cancelSubscriptionWithFinalInvoice
    > = jest.spyOn(BillingService, "cancelSubscriptionWithFinalInvoice");

    await ProjectService.moveBillingToMarketplace({
      projectId: PROJECT_ID,
      marketplace: CloudMarketplace.Azure,
      status: MarketplaceSubscriptionStatus.Active,
    });

    expect(cancel).not.toHaveBeenCalled();
    expect(order).toEqual(["read", "write", "resume"]);
    expect(resume).toHaveBeenCalledWith({
      projectIds: [PROJECT_ID],
      servedBefore: new Set([OTHER_PROJECT_ID.toString()]),
    });
  });
});
