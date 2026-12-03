// First, so the Stripe client the enterprise module builds is the mocked one.
import { Stripe, mockStripe } from "./Helpers/Stripe.mock";
import getJestMockFunction, { MockFunction } from "Common/Tests/MockType";
import Project from "Common/Models/DatabaseModels/Project";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import EnterpriseEdition from "Common/Server/Enterprise/EnterpriseEdition";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import Queue, { QueueJob } from "Common/Server/Infrastructure/Queue";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import Semaphore, {
  SemaphoreMutex,
} from "Common/Server/Infrastructure/Semaphore";
import ProjectService from "Common/Server/Services/ProjectService";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import { OnCreate } from "Common/Server/Types/Database/Hooks";
import { TEAM_MEMBER_SEAT_SYNC_JOB } from "Common/Server/Utils/Billing/TeamMemberSeatSyncJob";
import logger from "Common/Server/Utils/Logger";
import ProductAnalytics from "Common/Server/Utils/ProductAnalytics";
import SubscriptionPlan from "Common/Types/Billing/SubscriptionPlan";
import ObjectID from "Common/Types/ObjectID";
import DeduplicatedQueueInMemory, {
  AddJobOptionsInMemory,
  QueuedJobInMemory,
} from "Common/Tests/Server/TestingUtils/DeduplicatedQueueInMemory";
import { stubProjectDirectory } from "Common/Tests/Server/TestingUtils/ProjectDirectory";
import JobDictionary from "App/FeatureSet/Workers/Utils/JobDictionary";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import EnterpriseModule from "../../../Server/Index";
// Requiring it registers the seat sync with the Worker, as the Billing area does.
import "../../../Server/Billing/Jobs/SyncTeamMemberSeats";

/*
 * "We provisioned 500 people through SCIM and got 500 invoices."
 *
 * Each membership created or deleted synced the project's seats with Stripe
 * there and then: past a trial, every change of the subscription's quantity
 * raises and charges a prorated invoice of its own (StripeBillingProvider
 * .changeQuantity, proration_behavior "always_invoice"). Now a membership
 * change queues the project's seat sync (TeamMemberSeatSyncJob, #12354), and
 * the Worker runs it (Billing/Jobs/SyncTeamMemberSeats) once the burst is
 * over, to the count it ends at.
 *
 * Here the membership hook, the job, the seat sync and the enterprise
 * module's Stripe provider are the real ones; Stripe, the database, the lock
 * and BullMQ (its deduplication, in memory: DeduplicatedQueueInMemory) are
 * stand-ins. That BullMQ itself coalesces the jobs so is shown on a real
 * Valkey in Common's TeamMemberSeatSyncValkey.test.ts.
 */

beforeAll(() => {
  EnterpriseEdition.resetForTests();
  EnterpriseEdition.register(EnterpriseModule);
});

afterAll(() => {
  EnterpriseEdition.resetForTests();
});

jest.mock("Common/Server/EnvironmentConfig", () => {
  const config: Record<string, unknown> = {
    ...jest.requireActual("Common/Server/EnvironmentConfig"),
  };

  // Preserve the configurable getter when TypeScript imports this namespace.
  Object.defineProperty(config, "__esModule", { value: true });

  Object.defineProperty(config, "IsBillingEnabled", {
    configurable: true,
    enumerable: true,
    get: (): boolean => {
      return true;
    },
  });

  return config;
});

const PROJECT_ID: ObjectID = new ObjectID(
  "12354000-0000-4000-8000-0000000000a1",
);
const TEAM_ID: ObjectID = new ObjectID("12354000-0000-4000-8000-0000000000b1");
const SUBSCRIPTION_ID: string = "sub_seats_12354";
const ITEM_ID: string = "si_seats_12354";
const PLAN_ID: string = "price_growth_monthly";

let project: Project;

// The project's people, as the seat sync counts them.
let people: number;

// The quantity of the subscription's plan item, at Stripe.
let stripeSeats: number;

let queue: DeduplicatedQueueInMemory;
let isValkeyConnected: boolean;

// Run while Stripe updates the subscription: where a test adds people.
let whileStripeUpdates: (() => Promise<void>) | null;

let errorSpy: jest.SpyInstance;

interface SeatUpdate {
  projectId: ObjectID;
  subscriptionId: string;
  planId: string;
  seats: number | null;
}

function updateCalls(): Array<[string, Stripe.SubscriptionUpdateParams]> {
  return (
    mockStripe.subscriptions.update as unknown as {
      mock: { calls: Array<[string, Stripe.SubscriptionUpdateParams]> };
    }
  ).mock.calls;
}

// The quantity each update of the subscription put on its plan item.
function quantitiesSentToStripe(): Array<number | undefined> {
  return updateCalls().map(
    (call: [string, Stripe.SubscriptionUpdateParams]): number | undefined => {
      return call[1].items?.[0]?.quantity;
    },
  );
}

// Someone is invited, as an invitation, SSO, SCIM or an import adds them.
async function personJoins(): Promise<void> {
  people++;

  const invited: TeamMember = new TeamMember(ObjectID.generate());
  invited.projectId = PROJECT_ID;
  invited.teamId = TEAM_ID;
  invited.userId = ObjectID.generate();
  invited.hasAcceptedInvitation = false;

  const onCreate: OnCreate<TeamMember> = {
    createBy: {
      data: invited,
      props: { isRoot: true, tenantId: PROJECT_ID },
    },
    carryForward: null,
  };

  await (
    TeamMemberService as unknown as {
      onCreateSuccess: (
        onCreate: OnCreate<TeamMember>,
        createdItem: TeamMember,
      ) => Promise<TeamMember>;
    }
  ).onCreateSuccess(onCreate, invited);
}

// The Worker: each job by its name, as RunWorkerJob looks it up.
async function runWorker(): Promise<number> {
  return await queue.drain(async (job: QueuedJobInMemory): Promise<void> => {
    await JobDictionary.getJobFunction(job.name)({
      id: job.id,
      name: job.name,
      data: job.data,
    } as unknown as QueueJob);
  });
}

beforeEach(() => {
  jest.clearAllMocks();
  stubProjectDirectory({});

  project = new Project(PROJECT_ID);
  project.paymentProviderSubscriptionId = SUBSCRIPTION_ID;
  project.paymentProviderPlanId = PLAN_ID;
  project.paymentProviderSubscriptionSeats = 12;

  people = 12;
  stripeSeats = 12;
  queue = new DeduplicatedQueueInMemory();
  isValkeyConnected = true;
  whileStripeUpdates = null;

  // A subscription past its trial: each change of its seats is invoiced.
  mockStripe.subscriptions.retrieve = getJestMockFunction().mockImplementation(
    async (): Promise<Stripe.Subscription> => {
      return {
        id: SUBSCRIPTION_ID,
        status: "active",
        trial_end: null,
        items: {
          data: [
            { id: ITEM_ID, price: { id: PLAN_ID }, quantity: stripeSeats },
          ],
        },
      } as unknown as Stripe.Subscription;
    },
  );

  mockStripe.subscriptions.update = getJestMockFunction().mockImplementation(
    async (
      _subscriptionId: string,
      params: Stripe.SubscriptionUpdateParams,
    ): Promise<Record<string, unknown>> => {
      if (whileStripeUpdates) {
        const during: () => Promise<void> = whileStripeUpdates;
        whileStripeUpdates = null;
        await during();
      }

      stripeSeats = params.items?.[0]?.quantity ?? stripeSeats;
      return {};
    },
  );

  jest.spyOn(Semaphore, "lock").mockResolvedValue({} as SemaphoreMutex);
  jest.spyOn(Semaphore, "release").mockResolvedValue(undefined);
  jest
    .spyOn(ProjectService, "findOneById")
    .mockImplementation(async (): Promise<Project> => {
      return Object.assign(new Project(PROJECT_ID), project);
    });
  jest
    .spyOn(ProjectService, "updateSubscriptionSeats")
    .mockImplementation((async (update: SeatUpdate): Promise<number> => {
      project.setColumnValue("paymentProviderSubscriptionSeats", update.seats);
      return 1;
    }) as never);
  jest
    .spyOn(TeamMemberService, "getUniqueTeamMemberCountInProject")
    .mockImplementation(async (): Promise<number> => {
      return people;
    });
  jest
    .spyOn(SubscriptionPlan, "getSubscriptionPlanById")
    .mockReturnValue(
      new SubscriptionPlan(
        PLAN_ID,
        "price_growth_yearly",
        "Growth",
        22,
        20,
        2,
        14,
      ),
    );

  // What else the hook does once an invitation is saved.
  jest.spyOn(TeamMemberService, "refreshTokens").mockResolvedValue(undefined);
  jest.spyOn(ProductAnalytics, "captureForUser").mockImplementation(() => {});
  errorSpy = jest.spyOn(logger, "error").mockImplementation(() => {});
  jest.spyOn(logger, "warn").mockImplementation(() => {});

  // Valkey and the Worker queue, BullMQ's deduplication in memory.
  jest.spyOn(Redis, "getClient").mockImplementation((): ClientType | null => {
    return isValkeyConnected ? ({} as ClientType) : null;
  });
  jest.spyOn(Redis, "isConnected").mockImplementation((): boolean => {
    return isValkeyConnected;
  });
  // The hook also drops the project's cached pending invitees from Valkey.
  jest.spyOn(GlobalCache, "deleteKey").mockResolvedValue(undefined);
  jest.spyOn(Queue, "addJob").mockImplementation((async (
    _queueName: string,
    jobId: string,
    jobName: string,
    data: QueuedJobInMemory["data"],
    options?: AddJobOptionsInMemory,
  ): Promise<never> => {
    queue.add(jobId, jobName, data, options);
    return {} as never;
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a burst of people added to a project", () => {
  test("500 people provisioned one at a time make one change of the subscription's seats, and one prorated invoice, not 500", async () => {
    for (let person: number = 0; person < 500; person++) {
      await personJoins();
    }

    // Nothing reached Stripe while they were added: one job waits.
    expect(updateCalls()).toEqual([]);
    expect(queue.added).toHaveLength(500);
    expect(queue.dropped).toHaveLength(499);
    expect(
      queue.added.every((job: QueuedJobInMemory): boolean => {
        return job.name === TEAM_MEMBER_SEAT_SYNC_JOB;
      }),
    ).toBe(true);

    await expect(runWorker()).resolves.toBe(1);

    expect(updateCalls()).toEqual([
      [
        SUBSCRIPTION_ID,
        {
          items: [{ id: ITEM_ID, quantity: 512 }],
          proration_behavior: "always_invoice",
        },
      ],
    ]);
    expect(stripeSeats).toBe(512);
    expect(project.paymentProviderSubscriptionSeats).toBe(512);
    expect(errorSpy).not.toHaveBeenCalled();
  });

  test("people added while the sync is with Stripe are followed by one more sync, which counts them", async () => {
    for (let person: number = 0; person < 10; person++) {
      await personJoins();
    }

    // Five more while the first sync's update is with Stripe.
    whileStripeUpdates = async (): Promise<void> => {
      for (let person: number = 0; person < 5; person++) {
        await personJoins();
      }
    };

    await expect(runWorker()).resolves.toBe(2);

    expect(quantitiesSentToStripe()).toEqual([22, 27]);
    expect(stripeSeats).toBe(27);
    expect(project.paymentProviderSubscriptionSeats).toBe(27);
  });

  test("a sync Stripe refuses is run again by the queue, and the seats end at the people", async () => {
    for (let person: number = 0; person < 5; person++) {
      await personJoins();
    }

    (
      mockStripe.subscriptions.update as unknown as MockFunction
    ).mockRejectedValueOnce(
      Object.assign(new Error("Too many requests"), {
        statusCode: 429,
        type: "StripeRateLimitError",
      }),
    );

    await expect(runWorker()).resolves.toBe(2);

    expect(queue.failed).toEqual([]);
    expect(quantitiesSentToStripe()).toEqual([17, 17]);
    expect(stripeSeats).toBe(17);
    expect(project.paymentProviderSubscriptionSeats).toBe(17);
  });

  test("people removed and added in the same burst make no change at all when the count ends where it began", async () => {
    for (let person: number = 0; person < 3; person++) {
      await personJoins();
    }

    // Three others leave before the job runs.
    people -= 3;

    await expect(runWorker()).resolves.toBe(1);

    expect(updateCalls()).toEqual([]);
    expect(project.paymentProviderSubscriptionSeats).toBe(12);
  });

  test("with Valkey down each person is synced as they are added, as before: 500 people, 500 invoices", async () => {
    isValkeyConnected = false;

    for (let person: number = 0; person < 500; person++) {
      await personJoins();
    }

    expect(queue.added).toEqual([]);
    expect(updateCalls()).toHaveLength(500);
    expect(quantitiesSentToStripe()[499]).toBe(512);
    expect(project.paymentProviderSubscriptionSeats).toBe(512);
  });
});
