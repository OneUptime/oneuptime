import { IsBillingEnabled } from "../EnvironmentConfig";
import FindBy from "../Types/Database/FindBy";
import { OnFind } from "../Types/Database/Hooks";
import BillingService, { Invoice } from "./BillingService";
import {
  AdminProjectInvoice,
  InvoiceBilledFor,
  isInvoiceVoidable,
} from "../../Types/Billing/AdminProjectInvoice";
import { ExtendTrialFailedInvoice } from "../../Types/Billing/ExtendTrialResult";
import DatabaseService from "./DatabaseService";
import ProjectService from "./ProjectService";
import URL from "../../Types/API/URL";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import BadDataException from "../../Types/Exception/BadDataException";
import Model, {
  InvoiceStatus,
} from "../../Models/DatabaseModels/BillingInvoice";
import Project from "../../Models/DatabaseModels/Project";
import SubscriptionStatus, {
  SubscriptionStatusUtil,
} from "../../Types/Billing/SubscriptionStatus";
import ObjectID from "../../Types/ObjectID";
import Semaphore, { SemaphoreMutex } from "../Infrastructure/Semaphore";
import GlobalCache from "../Infrastructure/GlobalCache";
import QueryHelper from "../Types/Database/QueryHelper";
import logger, { LogAttributes } from "../Utils/Logger";
import ProjectsServedAgain from "../Utils/Probe/ProjectsServedAgain";
import OneUptimeDate from "../../Types/Date";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import TablePermission from "../Types/Database/Permissions/TablePermission";
import QueryDeepPartialEntity from "../../Types/Database/PartialEntity";

/*
 * What OneUptime staff are told when the payment provider has no invoice by
 * the id they asked to void: it was deleted there, or the list they acted
 * from is stale.
 */
export const ADMIN_INVOICE_NOT_FOUND_MESSAGE: string =
  "The payment provider has no invoice with this ID. Reload the list, then try again.";

export const ADMIN_INVOICE_OF_ANOTHER_PROJECT_MESSAGE: string =
  "This invoice does not belong to this project.";

export const BILLING_DISABLED_NO_INVOICES_MESSAGE: string =
  "Billing is not enabled on this server, so projects have no invoices.";

/*
 * How long the project's invoices, once read from the payment provider, are
 * served as they were stored (#12385): the reads of the list in that time -
 * a page view, a sort, the next page - ask the provider nothing and write
 * nothing. A payment or a void forgets it (forgetInvoiceListRead).
 */
export const INVOICE_LIST_FRESH_FOR_SECONDS: number = 5 * 60;

// Where it is kept that a project's invoices were just read (GlobalCache).
export const INVOICE_LIST_READ_NAMESPACE: string = "billing-invoice-list-read";

// The lock one read of a project's invoice list at a time holds.
export const INVOICE_LIST_LOCK_NAMESPACE: string =
  "BillingInvoiceService.readInvoiceList";

export interface VoidOpenInvoicesResult {
  voidedInvoiceIds: Array<string>;
  failedToVoidInvoices: Array<ExtendTrialFailedInvoice>;
}

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
    this.setDoNotAllowDelete(true);
  }

  /*
   * A project's invoices, newest first, as the payment provider has them -
   * for the Admin Dashboard, where OneUptime staff read them and void one the
   * customer should no longer pay. Read live: the BillingInvoice rows are the
   * customer's copy, rewritten whenever they open their own Invoices page.
   *
   * Each says which of the project's two subscriptions raised it, so staff
   * can tell the plan's invoice from the usage one before voiding either.
   */
  @CaptureSpan()
  public async getInvoicesForAdmin(
    projectId: ObjectID,
  ): Promise<Array<AdminProjectInvoice>> {
    if (!IsBillingEnabled) {
      throw new BadDataException(BILLING_DISABLED_NO_INVOICES_MESSAGE);
    }

    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        _id: true,
        paymentProviderCustomerId: true,
        paymentProviderSubscriptionId: true,
        paymentProviderMeteredSubscriptionId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!project) {
      throw new BadDataException(
        "This project no longer exists. It may have been deleted.",
      );
    }

    // A project with no customer at the payment provider was never invoiced.
    if (!project.paymentProviderCustomerId) {
      return [];
    }

    const invoices: Array<Invoice> = await BillingService.getInvoices(
      project.paymentProviderCustomerId,
    );

    return invoices
      .map((invoice: Invoice): AdminProjectInvoice => {
        return {
          id: invoice.id,
          invoiceNumber: invoice.invoiceNumber,
          invoiceDate: invoice.invoiceDate.toISOString(),
          amount: invoice.amount,
          currencyCode: invoice.currencyCode,
          status: invoice.status,
          downloadableLink: invoice.downloadableLink || undefined,
          billedFor: this.getInvoiceBilledFor({ invoice, project }),
        };
      })
      .sort((a: AdminProjectInvoice, b: AdminProjectInvoice): number => {
        return (
          new Date(b.invoiceDate).getTime() - new Date(a.invoiceDate).getTime()
        );
      });
  }

  private getInvoiceBilledFor(data: {
    invoice: Invoice;
    project: Project;
  }): InvoiceBilledFor | undefined {
    if (!data.invoice.subscriptionId) {
      return undefined;
    }

    if (
      data.invoice.subscriptionId === data.project.paymentProviderSubscriptionId
    ) {
      return InvoiceBilledFor.Plan;
    }

    if (
      data.invoice.subscriptionId ===
      data.project.paymentProviderMeteredSubscriptionId
    ) {
      return InvoiceBilledFor.Usage;
    }

    return undefined;
  }

  /*
   * Voids one of a project's invoices at the payment provider, from the Admin
   * Dashboard: the customer no longer owes it, and the provider stops trying
   * to collect it. Used when staff waive a charge - a plan invoice raised as a
   * trial ended, for a customer whose trial was then extended.
   *
   * The invoice is read back from the provider first. It is fetched by its id
   * alone, which reaches every customer's invoices, so it has to belong to
   * this project's customer, and it has to be one the provider can void.
   * Once it is void, the customer's copy and the project's subscription
   * statuses are brought up to date; neither may fail a void that already
   * happened, which retrying could only refuse.
   */
  @CaptureSpan()
  public async voidInvoiceForProject(data: {
    projectId: ObjectID;
    paymentProviderInvoiceId: string;
    voidedByUserId?: ObjectID | undefined;
  }): Promise<void> {
    if (!IsBillingEnabled) {
      throw new BadDataException(BILLING_DISABLED_NO_INVOICES_MESSAGE);
    }

    const project: Project | null = await ProjectService.findOneById({
      id: data.projectId,
      select: {
        _id: true,
        paymentProviderCustomerId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!project) {
      throw new BadDataException(
        "This project no longer exists. It may have been deleted.",
      );
    }

    if (!project.paymentProviderCustomerId) {
      throw new BadDataException(
        "This project has no customer at the payment provider, so it has no invoices to void.",
      );
    }

    let invoice: Invoice;

    try {
      invoice = await BillingService.getInvoice(
        project.paymentProviderCustomerId,
        data.paymentProviderInvoiceId,
      );
    } catch (err) {
      // Anything but "no such invoice" says nothing about the invoice.
      if ((err as { code?: unknown } | null)?.code === "resource_missing") {
        throw new BadDataException(ADMIN_INVOICE_NOT_FOUND_MESSAGE);
      }

      throw err;
    }

    if (invoice.customerId !== project.paymentProviderCustomerId) {
      throw new BadDataException(ADMIN_INVOICE_OF_ANOTHER_PROJECT_MESSAGE);
    }

    if (!isInvoiceVoidable(invoice.status)) {
      throw new BadDataException(
        `Only an open or uncollectible invoice can be voided. This one is ${
          invoice.status || "in no status"
        }.`,
      );
    }

    await BillingService.voidInvoice(invoice.id);

    // Voiding waives what the customer owed, so it is logged with who did it.
    logger.info(
      `Invoice ${invoice.id} of project ${data.projectId.toString()} voided by master admin ${
        data.voidedByUserId?.toString() || "unknown"
      }`,
    );

    try {
      await this.updateOneBy({
        query: {
          projectId: data.projectId,
          paymentProviderInvoiceId: invoice.id,
        },
        data: {
          status: InvoiceStatus.Void,
        },
        props: {
          isRoot: true,
          ignoreHooks: true,
        },
      });
    } catch (err) {
      logger.error(err, {
        projectId: data.projectId.toString(),
      } as LogAttributes);
    }

    try {
      await this.refreshSubscriptionStatus({ projectId: data.projectId });
    } catch (err) {
      logger.error(err, {
        projectId: data.projectId.toString(),
      } as LogAttributes);
    }

    await this.forgetInvoiceListRead(data.projectId);
  }

  /*
   * Voids every open invoice belonging to a project's payment provider
   * customer - called when OneUptime staff opt in to voiding open invoices
   * while extending a trial (#11861).
   *
   * Strictly filters to invoices in `open` status whose customer matches this
   * project (leaving paid, void, draft, uncollectible, or another customer's
   * invoices untouched). Each invoice is voided individually so a provider
   * refusal on one does not stop the rest, and failures are reported back so
   * staff can handle them on the Invoices page.
   */
  @CaptureSpan()
  public async voidOpenInvoicesForProject(data: {
    projectId: ObjectID;
    paymentProviderCustomerId: string;
    voidedByUserId?: ObjectID | undefined;
  }): Promise<VoidOpenInvoicesResult> {
    if (!IsBillingEnabled) {
      throw new BadDataException(BILLING_DISABLED_NO_INVOICES_MESSAGE);
    }

    const invoices: Array<Invoice> = await BillingService.getInvoices(
      data.paymentProviderCustomerId,
    );

    const openInvoices: Array<Invoice> = invoices.filter(
      (invoice: Invoice): boolean => {
        if (invoice.status !== InvoiceStatus.Open) {
          return false;
        }

        if (invoice.customerId !== data.paymentProviderCustomerId) {
          return false;
        }

        return Boolean(invoice.id);
      },
    );

    const voidedInvoiceIds: Array<string> = [];
    const failedToVoidInvoices: Array<ExtendTrialFailedInvoice> = [];

    for (const invoice of openInvoices) {
      try {
        await BillingService.voidInvoice(invoice.id);

        voidedInvoiceIds.push(invoice.id);

        // Voiding waives what the customer owed, so it is logged with who did it.
        logger.info(
          `Invoice ${invoice.id} of project ${data.projectId.toString()} voided by master admin ${
            data.voidedByUserId?.toString() || "unknown"
          }`,
        );

        try {
          await this.updateOneBy({
            query: {
              projectId: data.projectId,
              paymentProviderInvoiceId: invoice.id,
            },
            data: {
              status: InvoiceStatus.Void,
            },
            props: {
              isRoot: true,
              ignoreHooks: true,
            },
          });
        } catch (err) {
          logger.error(err, {
            projectId: data.projectId.toString(),
          } as LogAttributes);
        }
      } catch (err) {
        logger.error(err, {
          projectId: data.projectId.toString(),
        } as LogAttributes);

        failedToVoidInvoices.push({
          invoiceId: invoice.id,
          invoiceNumber: invoice.invoiceNumber || undefined,
          error:
            err instanceof Error && err.message
              ? err.message
              : "Could not void this invoice.",
        });
      }
    }

    if (voidedInvoiceIds.length > 0) {
      await this.forgetInvoiceListRead(data.projectId);
    }

    return {
      voidedInvoiceIds,
      failedToVoidInvoices,
    };
  }

  @CaptureSpan()
  public async refreshSubscriptionStatus(data: {
    projectId: ObjectID;
  }): Promise<void> {
    let mutex: SemaphoreMutex | null = null;

    try {
      mutex = await Semaphore.lock({
        key: data.projectId.toString(),
        namespace: "BillingInoviceService.refreshSubscriptionStatus",
        lockTimeout: 15000,
        acquireTimeout: 20000,
      });
      logger.debug(
        "Mutex acquired - " +
          data.projectId.toString() +
          " at " +
          OneUptimeDate.getCurrentDateAsFormattedString(),
      );
    } catch (err) {
      logger.debug(
        "Mutex acquire failed - " +
          data.projectId.toString() +
          " at " +
          OneUptimeDate.getCurrentDateAsFormattedString(),
      );
      logger.error(err, {
        projectId: data.projectId?.toString(),
      } as LogAttributes);
    }

    try {
      const project: Project | null = await ProjectService.findOneById({
        id: data.projectId,
        props: {
          isRoot: true,
        },
        select: {
          _id: true,
          paymentProviderCustomerId: true,
          paymentProviderSubscriptionId: true,
          paymentProviderMeteredSubscriptionId: true,
          billingMarketplace: true,
        },
      });

      /*
       * refresh the subscription status. This is a hack to ensure that the subscription status is always up to date.
       * This is because the subscription status can change at any time and we need to ensure that the subscription status is always up to date.
       */

      if (!project) {
        throw new BadDataException("Project not found");
      }

      /*
       * A cloud marketplace bills this project, and its status follows the
       * marketplace purchase (ProjectService.setMarketplaceBillingStatus).
       * The card invoices left from before the move must not decide it - and
       * paying one must never bring the card subscriptions back.
       */
      if (project.billingMarketplace) {
        return;
      }

      if (!project.paymentProviderCustomerId) {
        throw new BadDataException("Payment provider customer id not found.");
      }

      const subscriptionState: SubscriptionStatus =
        await BillingService.getSubscriptionStatus(
          project.paymentProviderSubscriptionId as string,
        );

      const meteredSubscriptionState: SubscriptionStatus =
        await BillingService.getSubscriptionStatus(
          project.paymentProviderMeteredSubscriptionId as string,
        );

      // update the project.

      const statuses: QueryDeepPartialEntity<Project> = {
        paymentProviderSubscriptionStatus: subscriptionState,
        paymentProviderMeteredSubscriptionStatus: meteredSubscriptionState,
      };

      /*
       * Paid: a project whose subscriptions are active again is served
       * again, and its probe work is made due now (#12697).
       */
      const servedBefore: Set<string> | null =
        await ProjectsServedAgain.readServedBefore([project.id!], statuses);

      await ProjectService.updateOneById({
        id: project.id!,
        data: statuses,
        props: {
          isRoot: true,
          ignoreHooks: true,
        },
      });

      await ProjectsServedAgain.resume({
        projectIds: [project.id!],
        servedBefore: servedBefore,
      });

      if (
        SubscriptionStatusUtil.isSubscriptionInactive(
          meteredSubscriptionState,
        ) ||
        SubscriptionStatusUtil.isSubscriptionInactive(subscriptionState)
      ) {
        // check if all invoices are paid. If yes, then reactivate the subscription.

        const invoices: Array<Invoice> = await BillingService.getInvoices(
          project.paymentProviderCustomerId,
        );

        let allInvoicesPaid: boolean = true;

        for (const invoice of invoices) {
          if (
            invoice.status === InvoiceStatus.Open ||
            invoice.status === InvoiceStatus.Uncollectible
          ) {
            allInvoicesPaid = false;
            break;
          }
        }

        if (allInvoicesPaid) {
          try {
            await ProjectService.reactiveSubscription(project.id!);
          } catch (err) {
            logger.error(err, {
              projectId: data.projectId?.toString(),
            } as LogAttributes);
          }

          /*
           * No Open/Uncollectible invoices means the project has no outstanding
           * payment obligations, so we mark the subscription as Active. Stripe may
           * still report the (re)created subscription as "incomplete" until the
           * first payment confirms, which would otherwise surface a misleading
           * "invoices are unpaid" banner.
           */
          const activeStatuses: QueryDeepPartialEntity<Project> = {
            paymentProviderSubscriptionStatus: SubscriptionStatus.Active,
            paymentProviderMeteredSubscriptionStatus: SubscriptionStatus.Active,
          };

          const servedBeforeActive: Set<string> | null =
            await ProjectsServedAgain.readServedBefore(
              [project.id!],
              activeStatuses,
            );

          await ProjectService.updateOneById({
            id: project.id!,
            data: activeStatuses,
            props: {
              isRoot: true,
              ignoreHooks: true,
            },
          });

          await ProjectsServedAgain.resume({
            projectIds: [project.id!],
            servedBefore: servedBeforeActive,
          });
        }
      }
    } finally {
      /*
       * Released on every exit. A Stripe or database error used to skip the
       * release, leaving the project locked until lockTimeout and making the
       * next pay attempt or invoice list wait out acquireTimeout first.
       */
      if (mutex) {
        try {
          await Semaphore.release(mutex);
          logger.debug(
            "Mutex released - " +
              data.projectId.toString() +
              " at " +
              OneUptimeDate.getCurrentDateAsFormattedString(),
          );
        } catch (err) {
          logger.debug(
            "Mutex release failed - " +
              data.projectId.toString() +
              " at " +
              OneUptimeDate.getCurrentDateAsFormattedString(),
          );
          logger.error(err, {
            projectId: data.projectId?.toString(),
          } as LogAttributes);
        }
      }
    }
  }

  /*
   * A list of the project's invoices: its Invoices page, each sort and each
   * next page. The first read in INVOICE_LIST_FRESH_FOR_SECONDS refreshes
   * the project's subscription statuses, asks the payment provider for its
   * invoices and brings the stored copy to what it says (keepInvoices). A
   * read after it, within that time, is served the stored copy as it is:
   * no call to the provider, no write (#12385). It used to do all of that
   * on every read, deleting every stored invoice and inserting each again.
   *
   * One read of a project's list at a time asks the provider: a read that
   * waited for another finds the list just read, and is served it.
   */
  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    if (!findBy.props.tenantId) {
      throw new BadDataException("ProjectID not found.");
    }

    /*
     * Only someone who may read the project's invoices makes OneUptime
     * refresh its subscription, ask the payment provider for its invoices
     * and write them: anyone else is refused here, before any of it, as the
     * read would refuse them after.
     */
    TablePermission.assertCallerMayReadTable(Model, findBy.props);

    const projectId: ObjectID = findBy.props.tenantId;

    if (await this.wasInvoiceListReadRecently(projectId)) {
      return { findBy, carryForward: null };
    }

    let mutex: SemaphoreMutex | null = null;

    try {
      mutex = await Semaphore.lock({
        key: projectId.toString(),
        namespace: INVOICE_LIST_LOCK_NAMESPACE,
        lockTimeout: 30000,
        acquireTimeout: 20000,
      });
    } catch (err) {
      /*
       * Read on without it, as before: a read beside this one may store an
       * invoice new to both twice, and the next read keeps one.
       */
      logger.warn(
        `Could not lock the invoice list of project ${projectId.toString()}; reading it from the payment provider without the lock.`,
        { projectId: projectId.toString() } as LogAttributes,
      );
      logger.warn(err, { projectId: projectId.toString() } as LogAttributes);
    }

    try {
      // Read by the read this one waited for.
      if (mutex && (await this.wasInvoiceListReadRecently(projectId))) {
        return { findBy, carryForward: null };
      }

      const project: Project | null = await ProjectService.findOneById({
        id: projectId,
        props: {
          ...findBy.props,
          isRoot: true,
          ignoreHooks: true,
        },
        select: {
          _id: true,
          paymentProviderCustomerId: true,
        },
      });

      /*
       * The subscription statuses, and a subscription to bring back once
       * every invoice is paid: Stripe's webhooks keep the statuses in step
       * (#12352), and this catches what they missed, once a read.
       */
      await this.refreshSubscriptionStatus({ projectId: projectId });

      if (!project) {
        throw new BadDataException("Project not found");
      }

      if (!project.paymentProviderCustomerId) {
        throw new BadDataException("Payment provider customer id not found.");
      }

      const invoices: Array<Invoice> = await BillingService.getInvoices(
        project.paymentProviderCustomerId,
      );

      await this.keepInvoices({ projectId: project.id!, invoices: invoices });

      await this.rememberInvoiceListRead(projectId);

      return { findBy, carryForward: invoices };
    } finally {
      if (mutex) {
        try {
          await Semaphore.release(mutex);
        } catch (err) {
          logger.error(err, {
            projectId: projectId.toString(),
          } as LogAttributes);
        }
      }
    }
  }

  /*
   * Brings the stored copy of a project's invoices to the list the payment
   * provider gave (#12385): an invoice not stored yet is added, one whose
   * amount, status, link, number or date changed is updated in place, and
   * one the provider no longer lists is removed - as is a second copy of an
   * invoice stored twice. An invoice that did not change is not written.
   */
  @CaptureSpan()
  public async keepInvoices(data: {
    projectId: ObjectID;
    invoices: Array<Invoice>;
  }): Promise<void> {
    const stored: Array<Model> = await this.findBy({
      query: {
        projectId: data.projectId,
      },
      select: {
        _id: true,
        amount: true,
        currencyCode: true,
        downloadableLink: true,
        status: true,
        paymentProviderCustomerId: true,
        paymentProviderSubscriptionId: true,
        paymentProviderInvoiceId: true,
        invoiceDate: true,
        invoiceNumber: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    const storedByInvoiceId: Map<string, Model> = new Map<string, Model>();
    const toRemove: Array<ObjectID> = [];

    for (const row of stored) {
      const invoiceId: string = row.paymentProviderInvoiceId || "";

      if (!invoiceId || storedByInvoiceId.has(invoiceId)) {
        toRemove.push(row.id!);
        continue;
      }

      storedByInvoiceId.set(invoiceId, row);
    }

    const listed: Set<string> = new Set<string>();

    for (const invoice of data.invoices) {
      if (listed.has(invoice.id)) {
        continue;
      }

      listed.add(invoice.id);

      const wanted: Model = this.getStoredInvoice({
        projectId: data.projectId,
        invoice: invoice,
      });
      const row: Model | undefined = storedByInvoiceId.get(invoice.id);

      if (!row) {
        await this.create({
          data: wanted,
          props: {
            isRoot: true,
          },
        });
        continue;
      }

      const changes: Record<string, unknown> = this.getChangedInvoiceColumns({
        stored: row,
        wanted: wanted,
      });

      if (Object.keys(changes).length > 0) {
        await this.updateOneById({
          id: row.id!,
          data: changes as never,
          props: {
            isRoot: true,
            ignoreHooks: true,
          },
        });
      }
    }

    for (const [invoiceId, row] of storedByInvoiceId) {
      if (!listed.has(invoiceId)) {
        toRemove.push(row.id!);
      }
    }

    if (toRemove.length > 0) {
      await this.deleteBy({
        query: {
          projectId: data.projectId,
          _id: QueryHelper.any(toRemove),
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
          ignoreHooks: true,
        },
      });
    }
  }

  // An invoice of the payment provider's list, as it is stored.
  private getStoredInvoice(data: {
    projectId: ObjectID;
    invoice: Invoice;
  }): Model {
    const invoice: Invoice = data.invoice;
    const billingInvoice: Model = new Model();

    billingInvoice.projectId = data.projectId;
    billingInvoice.amount = invoice.amount;
    billingInvoice.downloadableLink = URL.fromString(invoice.downloadableLink);
    billingInvoice.currencyCode = invoice.currencyCode;
    billingInvoice.paymentProviderCustomerId = invoice.customerId || "";
    billingInvoice.paymentProviderSubscriptionId = invoice.subscriptionId || "";
    billingInvoice.status =
      (invoice.status as InvoiceStatus) || InvoiceStatus.Undefined;
    billingInvoice.paymentProviderInvoiceId = invoice.id;
    billingInvoice.invoiceDate = invoice.invoiceDate;
    billingInvoice.invoiceNumber = invoice.invoiceNumber || "Unknown";

    return billingInvoice;
  }

  // The columns of a stored invoice that differ from what is to be stored.
  private getChangedInvoiceColumns(data: {
    stored: Model;
    wanted: Model;
  }): Record<string, unknown> {
    const stored: Model = data.stored;
    const wanted: Model = data.wanted;
    const changes: Record<string, unknown> = {};

    if (stored.amount !== wanted.amount) {
      changes["amount"] = wanted.amount;
    }

    if (stored.currencyCode !== wanted.currencyCode) {
      changes["currencyCode"] = wanted.currencyCode;
    }

    if (
      (stored.downloadableLink?.toString() || "") !==
      (wanted.downloadableLink?.toString() || "")
    ) {
      changes["downloadableLink"] = wanted.downloadableLink;
    }

    if (stored.status !== wanted.status) {
      changes["status"] = wanted.status;
    }

    if (stored.paymentProviderCustomerId !== wanted.paymentProviderCustomerId) {
      changes["paymentProviderCustomerId"] = wanted.paymentProviderCustomerId;
    }

    if (
      stored.paymentProviderSubscriptionId !==
      wanted.paymentProviderSubscriptionId
    ) {
      changes["paymentProviderSubscriptionId"] =
        wanted.paymentProviderSubscriptionId;
    }

    if (
      (stored.invoiceDate ? new Date(stored.invoiceDate).getTime() : null) !==
      (wanted.invoiceDate ? new Date(wanted.invoiceDate).getTime() : null)
    ) {
      changes["invoiceDate"] = wanted.invoiceDate;
    }

    if (stored.invoiceNumber !== wanted.invoiceNumber) {
      changes["invoiceNumber"] = wanted.invoiceNumber;
    }

    return changes;
  }

  /*
   * Whether the project's invoices were read from the payment provider in
   * the last INVOICE_LIST_FRESH_FOR_SECONDS. Kept in Valkey, so every server
   * knows it; with Valkey out of reach, no: the list is read from the
   * provider, as it always was.
   */
  private async wasInvoiceListReadRecently(
    projectId: ObjectID,
  ): Promise<boolean> {
    try {
      return Boolean(
        await GlobalCache.getString(
          INVOICE_LIST_READ_NAMESPACE,
          projectId.toString(),
        ),
      );
    } catch {
      return false;
    }
  }

  private async rememberInvoiceListRead(projectId: ObjectID): Promise<void> {
    try {
      await GlobalCache.setString(
        INVOICE_LIST_READ_NAMESPACE,
        projectId.toString(),
        OneUptimeDate.getCurrentDate().toISOString(),
        { expiresInSeconds: INVOICE_LIST_FRESH_FOR_SECONDS },
      );
    } catch (err) {
      logger.warn(err, { projectId: projectId.toString() } as LogAttributes);
    }
  }

  /*
   * Forgets that the project's invoices were read a moment ago, so the next
   * read asks the payment provider: after a payment or a void, whose outcome
   * the provider's list shows. Never throws.
   */
  @CaptureSpan()
  public async forgetInvoiceListRead(projectId: ObjectID): Promise<void> {
    try {
      await GlobalCache.deleteKey(
        INVOICE_LIST_READ_NAMESPACE,
        projectId.toString(),
      );
    } catch (err) {
      logger.warn(err, { projectId: projectId.toString() } as LogAttributes);
    }
  }
}

export default new Service();
