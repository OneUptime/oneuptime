import Model, {
  InvoiceStatus,
} from "../../../Models/DatabaseModels/BillingInvoice";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import Semaphore, {
  SemaphoreMutex,
} from "../../../Server/Infrastructure/Semaphore";
import {
  INVOICE_LIST_FRESH_FOR_SECONDS,
  INVOICE_LIST_LOCK_NAMESPACE,
  INVOICE_LIST_READ_NAMESPACE,
  Service as BillingInvoiceService,
} from "../../../Server/Services/BillingInvoiceService";
import BillingService, {
  Invoice,
} from "../../../Server/Services/BillingService";
import ProjectService from "../../../Server/Services/ProjectService";
import logger from "../../../Server/Utils/Logger";
import URL from "../../../Types/API/URL";
import DatabaseNotConnectedException from "../../../Types/Exception/DatabaseNotConnectedException";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";
import { Redis as RedisClient } from "ioredis";
import { Mutex } from "redis-semaphore";
import { FindOperator } from "typeorm";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A READ OF A PROJECT'S INVOICES ASKS THE PAYMENT PROVIDER ONCE IN FIVE
 * MINUTES, AND WRITES ONLY WHAT CHANGED (#12385).
 *
 * The Invoices page's every read - each view, sort and next page - refreshed
 * the project's subscription statuses (two Stripe reads and a Project
 * update), listed its invoices from Stripe, deleted every stored invoice and
 * inserted each again. Now the first read in INVOICE_LIST_FRESH_FOR_SECONDS
 * does the asking, and brings the stored copy to Stripe's list: a new
 * invoice added, a changed one updated in place, a gone one removed. A read
 * after it in that time is served the stored copy: no Stripe call, no
 * write. A payment or a void forgets the read, so the next asks again; and
 * without Valkey, every read asks, as before.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const CUSTOMER_ID: string = "cus_acme";
const SUBSCRIPTION_ID: string = "sub_plan";

function invoiceOf(id: string, overrides: Partial<Invoice> = {}): Invoice {
  return {
    id: id,
    amount: 2200,
    currencyCode: "usd",
    subscriptionId: SUBSCRIPTION_ID,
    status: InvoiceStatus.Open,
    downloadableLink: `https://pay.stripe.com/invoice/${id}/pdf`,
    customerId: CUSTOMER_ID,
    invoiceDate: new Date("2026-11-01T00:00:00.000Z"),
    invoiceNumber: `ACME-${id}`,
    ...overrides,
  } as Invoice;
}

// A stored invoice, as a read of the stored copy gives it back.
function storedOf(invoice: Invoice): Model {
  const row: Model = new Model();
  row.id = ObjectID.generate();
  row.projectId = PROJECT_ID;
  row.amount = invoice.amount;
  row.currencyCode = invoice.currencyCode;
  row.downloadableLink = URL.fromString(invoice.downloadableLink);
  row.status = invoice.status as InvoiceStatus;
  row.paymentProviderCustomerId = invoice.customerId || "";
  row.paymentProviderSubscriptionId = invoice.subscriptionId || "";
  row.paymentProviderInvoiceId = invoice.id;
  row.invoiceDate = new Date(invoice.invoiceDate);
  row.invoiceNumber = invoice.invoiceNumber || "Unknown";
  return row;
}

/*
 * The lock a read holds: only tested for and handed back to Semaphore.release,
 * which is stood in for too. A mutex never taken, on a client that never
 * connects.
 */
const HELD_LOCK: SemaphoreMutex = new Mutex(
  new RedisClient({ lazyConnect: true }),
  "invoice-read",
);

describe("reading a project's invoices (#12385)", () => {
  let service: BillingInvoiceService;
  let cache: Map<string, string>;
  let valkeyDown: boolean;
  let stored: Array<Model>;
  let listed: Array<Invoice>;

  let getInvoices: jest.Spied<typeof BillingService.getInvoices>;
  let refresh: jest.Spied<typeof service.refreshSubscriptionStatus>;
  let findProject: jest.Spied<typeof ProjectService.findOneById>;
  let create: jest.Spied<typeof service.create>;
  let update: jest.Spied<typeof service.updateOneById>;
  let remove: jest.Spied<typeof service.deleteBy>;
  let setString: jest.Spied<typeof GlobalCache.setString>;
  let lock: jest.Spied<typeof Semaphore.lock>;
  let release: jest.Spied<typeof Semaphore.release>;

  const read: () => Promise<unknown> = (): Promise<unknown> => {
    return (
      service as unknown as {
        onBeforeFind: (findBy: unknown) => Promise<unknown>;
      }
    ).onBeforeFind({
      query: {},
      props: { tenantId: PROJECT_ID, isRoot: true },
    });
  };

  const writes: () => number = (): number => {
    return (
      create.mock.calls.length +
      update.mock.calls.length +
      remove.mock.calls.length
    );
  };

  beforeEach(() => {
    service = new BillingInvoiceService();
    cache = new Map<string, string>();
    valkeyDown = false;
    stored = [];
    listed = [];

    const unreachable: () => never = (): never => {
      throw new DatabaseNotConnectedException("Cache is not connected");
    };

    getJestSpyOn(GlobalCache, "getString").mockImplementation(
      async (namespace: string, key: string): Promise<string | null> => {
        if (valkeyDown) {
          unreachable();
        }
        return cache.get(`${namespace}-${key}`) || null;
      },
    );
    setString = jest
      .spyOn(GlobalCache, "setString")
      .mockImplementation(
        async (
          namespace: string,
          key: string,
          value: string,
        ): Promise<void> => {
          if (valkeyDown) {
            unreachable();
          }
          cache.set(`${namespace}-${key}`, value);
        },
      );
    getJestSpyOn(GlobalCache, "deleteKey").mockImplementation(
      async (namespace: string, key: string): Promise<void> => {
        if (valkeyDown) {
          unreachable();
        }
        cache.delete(`${namespace}-${key}`);
      },
    );
    lock = jest
      .spyOn(Semaphore, "lock")
      .mockImplementation(async (): Promise<SemaphoreMutex> => {
        if (valkeyDown) {
          throw new Error("Redis client is not connected");
        }
        return HELD_LOCK;
      });
    release = jest
      .spyOn(Semaphore, "release")
      .mockResolvedValue(undefined as never);

    findProject = jest.spyOn(ProjectService, "findOneById").mockResolvedValue({
      id: PROJECT_ID,
      paymentProviderCustomerId: CUSTOMER_ID,
    } as never);
    refresh = jest
      .spyOn(service, "refreshSubscriptionStatus")
      .mockResolvedValue(undefined as never);
    getInvoices = jest
      .spyOn(BillingService, "getInvoices")
      .mockImplementation(async (): Promise<Array<Invoice>> => {
        return listed;
      });

    getJestSpyOn(service, "findBy").mockImplementation(
      async (): Promise<Array<Model>> => {
        return stored;
      },
    );
    create = jest
      .spyOn(service, "create")
      .mockImplementation(async (data: { data: Model }): Promise<Model> => {
        return data.data;
      });
    update = jest
      .spyOn(service, "updateOneById")
      .mockResolvedValue(undefined as never);
    remove = jest.spyOn(service, "deleteBy").mockResolvedValue(0 as never);

    getJestSpyOn(logger, "warn").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the first read asks the provider, and brings the stored copy to its list: the new added, the changed updated in place, the unchanged left, the gone and a second copy removed", async () => {
    const unchanged: Invoice = invoiceOf("in_unchanged");
    const paid: Invoice = invoiceOf("in_paid");
    const gone: Invoice = invoiceOf("in_gone");
    const added: Invoice = invoiceOf("in_new");

    const unchangedRow: Model = storedOf(unchanged);
    const paidRow: Model = storedOf(paid);
    const goneRow: Model = storedOf(gone);
    const secondCopy: Model = storedOf(unchanged);
    stored = [unchangedRow, paidRow, goneRow, secondCopy];

    listed = [unchanged, { ...paid, status: InvoiceStatus.Paid }, added];

    await read();

    expect(refresh).toHaveBeenCalledTimes(1);
    expect(getInvoices).toHaveBeenCalledWith(CUSTOMER_ID);

    expect(create).toHaveBeenCalledTimes(1);
    const createdRow: Model = (create.mock.calls[0]![0] as { data: Model })
      .data;
    expect(createdRow.paymentProviderInvoiceId).toBe("in_new");
    expect(createdRow.projectId?.toString()).toBe(PROJECT_ID.toString());
    expect(createdRow.status).toBe(InvoiceStatus.Open);

    expect(update).toHaveBeenCalledTimes(1);
    expect(update).toHaveBeenCalledWith({
      id: paidRow.id,
      data: { status: InvoiceStatus.Paid },
      props: { isRoot: true, ignoreHooks: true },
    });

    expect(remove).toHaveBeenCalledTimes(1);
    // What this reads of the delete: its project, and the ids it names.
    const removed: { query: { projectId?: unknown; _id?: unknown } } =
      remove.mock.calls[0]![0];
    expect(String(removed.query.projectId)).toBe(PROJECT_ID.toString());
    // QueryHelper.any, typeorm's operator: the ids are the statement's one parameter.
    expect(
      Object.values(
        (removed.query._id as FindOperator<string>).objectLiteralParameters ||
          {},
      ),
    ).toEqual([[secondCopy.id!.toString(), goneRow.id!.toString()]]);
  });

  test("a read a minute after it asks the provider nothing and writes nothing", async () => {
    stored = [storedOf(invoiceOf("in_1"))];
    listed = [invoiceOf("in_1"), invoiceOf("in_2")];

    await read();

    expect(getInvoices).toHaveBeenCalledTimes(1);
    expect(writes()).toBe(1);
    // Kept for five minutes: what "a minute later" falls within.
    expect(INVOICE_LIST_FRESH_FOR_SECONDS).toBe(300);
    expect(setString).toHaveBeenCalledWith(
      INVOICE_LIST_READ_NAMESPACE,
      PROJECT_ID.toString(),
      expect.any(String),
      { expiresInSeconds: 300 },
    );

    await read();
    await read();

    expect(getInvoices).toHaveBeenCalledTimes(1);
    expect(refresh).toHaveBeenCalledTimes(1);
    expect(findProject).toHaveBeenCalledTimes(1);
    expect(writes()).toBe(1);
  });

  test("an invoice whose status changed is updated in place: not removed and added again", async () => {
    const invoice: Invoice = invoiceOf("in_open");
    const row: Model = storedOf(invoice);
    stored = [row];
    listed = [{ ...invoice, status: InvoiceStatus.Paid }];

    await read();

    expect(update).toHaveBeenCalledWith({
      id: row.id,
      data: { status: InvoiceStatus.Paid },
      props: { isRoot: true, ignoreHooks: true },
    });
    expect(create).not.toHaveBeenCalled();
    expect(remove).not.toHaveBeenCalled();
  });

  test("each column that changes is written, and only those", async () => {
    const invoice: Invoice = invoiceOf("in_draft", {
      status: "draft",
      downloadableLink: "",
      invoiceNumber: undefined,
    });
    const row: Model = storedOf(invoice);
    stored = [row];
    listed = [
      {
        ...invoice,
        status: InvoiceStatus.Open,
        amount: 2400,
        downloadableLink: "https://pay.stripe.com/invoice/in_draft/pdf",
        invoiceNumber: "ACME-0009",
      },
    ];

    await read();

    expect(update).toHaveBeenCalledTimes(1);
    const changes: Record<string, unknown> = (
      update.mock.calls[0]![0] as { data: Record<string, unknown> }
    ).data;
    expect(Object.keys(changes).sort()).toEqual([
      "amount",
      "downloadableLink",
      "invoiceNumber",
      "status",
    ]);
    expect(changes["downloadableLink"]?.toString()).toBe(
      "https://pay.stripe.com/invoice/in_draft/pdf",
    );
  });

  test("a list that did not change writes nothing", async () => {
    listed = [invoiceOf("in_1"), invoiceOf("in_2", { status: "paid" })];
    stored = listed.map(storedOf);

    await read();

    expect(getInvoices).toHaveBeenCalledTimes(1);
    expect(writes()).toBe(0);
  });

  test("an invoice the provider lists twice is stored once", async () => {
    listed = [invoiceOf("in_1"), invoiceOf("in_1")];

    await read();

    expect(create).toHaveBeenCalledTimes(1);
  });

  test("after a payment or a void, the next read asks the provider again", async () => {
    listed = [invoiceOf("in_1")];

    await read();
    await service.forgetInvoiceListRead(PROJECT_ID);
    await read();

    expect(getInvoices).toHaveBeenCalledTimes(2);
    expect(refresh).toHaveBeenCalledTimes(2);
  });

  test("a read that waited for another read's lock finds the list it read, and asks nothing", async () => {
    lock.mockImplementation(async (): Promise<SemaphoreMutex> => {
      // The other read finished while this one waited.
      cache.set(`${INVOICE_LIST_READ_NAMESPACE}-${PROJECT_ID.toString()}`, "x");
      return HELD_LOCK;
    });

    await read();

    expect(lock).toHaveBeenCalledWith(
      expect.objectContaining({
        key: PROJECT_ID.toString(),
        namespace: INVOICE_LIST_LOCK_NAMESPACE,
      }),
    );
    expect(getInvoices).not.toHaveBeenCalled();
    expect(refresh).not.toHaveBeenCalled();
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("the lock and the record of the read are kept apart", () => {
    expect(INVOICE_LIST_LOCK_NAMESPACE).not.toBe(INVOICE_LIST_READ_NAMESPACE);
  });

  test("without Valkey, every read asks the provider, as before, and none fails for it", async () => {
    valkeyDown = true;
    listed = [invoiceOf("in_1")];
    stored = [storedOf(invoiceOf("in_1"))];

    await read();
    await read();

    expect(getInvoices).toHaveBeenCalledTimes(2);
    expect(writes()).toBe(0);
    expect(release).not.toHaveBeenCalled();
  });

  test("a read the provider fails keeps nothing, so the next asks again; the lock is let go", async () => {
    getInvoices.mockRejectedValueOnce(new Error("Stripe is down") as never);

    await expect(read()).rejects.toThrow("Stripe is down");

    expect(setString).not.toHaveBeenCalled();
    expect(release).toHaveBeenCalledTimes(1);

    await read();

    expect(getInvoices).toHaveBeenCalledTimes(2);
  });

  test("a project with no customer at the payment provider is refused as before, and nothing is kept", async () => {
    findProject.mockResolvedValue({ id: PROJECT_ID } as never);

    await expect(read()).rejects.toThrow(
      "Payment provider customer id not found.",
    );

    expect(getInvoices).not.toHaveBeenCalled();
    expect(setString).not.toHaveBeenCalled();
    expect(release).toHaveBeenCalledTimes(1);
  });
});
