import DeleteBy from "../Types/Database/DeleteBy";
import FindBy from "../Types/Database/FindBy";
import { OnDelete, OnFind } from "../Types/Database/Hooks";
import BillingService, { PaymentMethod } from "./BillingService";
import DatabaseService from "./DatabaseService";
import ProjectService from "./ProjectService";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import BadDataException from "../../Types/Exception/BadDataException";
import Model from "../../Models/DatabaseModels/BillingPaymentMethod";
import Project from "../../Models/DatabaseModels/Project";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import TablePermission from "../Types/Database/Permissions/TablePermission";
import PayAsYouGoBillingService from "./PayAsYouGoBillingService";
import logger from "../Utils/Logger";
import Dictionary from "../../Types/Dictionary";
import ObjectID from "../../Types/ObjectID";

export const SUBSCRIPTION_PIN_SYNC_THROTTLE_MS: number = 10 * 60 * 1000;

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  private lastSubscriptionSyncAt: Dictionary<number> = {};

  public resetSubscriptionSyncThrottleForTesting(): void {
    this.lastSubscriptionSyncAt = {};
  }

  /*
   * Every read of this model re-syncs it from the payment provider, and one
   * billing page render issues two list requests at once (the table itself,
   * and the unfiltered count beside it). That was 10 provider reads - four
   * payment-method types plus the customer, twice - fired simultaneously for a
   * single page, on top of a hard delete and re-insert of the same rows from
   * both requests at once. Against a rate-limited account that is what makes a
   * read fail; it also raced the two re-syncs against each other in Postgres.
   *
   * Collapse only requests that genuinely overlap in time: a caller arriving
   * while a sync is in flight awaits that one instead of starting a second.
   * Nothing is cached beyond the in-flight window, so a payment method added
   * a moment ago is still read fresh by the next request.
   */
  private syncsInFlight: Dictionary<Promise<Array<PaymentMethod>>> = {};

  private syncPaymentMethodsFromProvider(data: {
    projectId: ObjectID;
    customerId: string;
  }): Promise<Array<PaymentMethod>> {
    const key: string = data.projectId.toString();

    const inFlight: Promise<Array<PaymentMethod>> | undefined =
      this.syncsInFlight[key];
    if (inFlight) {
      return inFlight;
    }

    const sync: Promise<Array<PaymentMethod>> = this.runPaymentMethodSync(
      data,
    ).finally(() => {
      delete this.syncsInFlight[key];
    });

    this.syncsInFlight[key] = sync;

    return sync;
  }

  private async runPaymentMethodSync(data: {
    projectId: ObjectID;
    customerId: string;
  }): Promise<Array<PaymentMethod>> {
    // Stamped before the read: what the kept answer is as fresh as.
    const readStartedAt: Date = new Date(Date.now());

    const paymentMethods: Array<PaymentMethod> =
      await BillingService.getPaymentMethods(data.customerId);

    await this.deleteBy({
      query: {
        projectId: data.projectId,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });

    for (const paymentMethod of paymentMethods) {
      const billingPaymentMethod: Model = new Model();

      billingPaymentMethod.projectId = data.projectId;

      billingPaymentMethod.paymentMethodType = paymentMethod.type;
      billingPaymentMethod.last4Digits = paymentMethod.last4Digits;
      billingPaymentMethod.isDefault = paymentMethod.isDefault;
      billingPaymentMethod.paymentProviderPaymentMethodId = paymentMethod.id;
      billingPaymentMethod.paymentProviderCustomerId = data.customerId;

      await this.create({
        data: billingPaymentMethod,
        props: {
          isRoot: true,
        },
      });
    }

    /*
     * Automatically clear stale Stripe subscription default_payment_method
     * pins whenever the customer has a default payment method (throttled per
     * customer to avoid extra Stripe traffic on rapid re-renders). Best effort
     * so reading payment methods still succeeds if Stripe is transiently busy.
     */
    const hasDefaultPaymentMethod: boolean = paymentMethods.some(
      (pm: PaymentMethod): boolean => {
        return Boolean(pm.isDefault);
      },
    );

    if (hasDefaultPaymentMethod) {
      const now: number = Date.now();
      const lastSyncedAt: number =
        this.lastSubscriptionSyncAt[data.customerId] || 0;

      if (now - lastSyncedAt >= SUBSCRIPTION_PIN_SYNC_THROTTLE_MS) {
        this.lastSubscriptionSyncAt[data.customerId] = now;
        try {
          await BillingService.syncSubscriptionPaymentMethodsWithCustomerDefault(
            data.customerId,
          );
        } catch (err) {
          logger.debug(
            `Could not auto-sync subscription default payment methods for customer ${data.customerId}: ${err}`,
          );
        }
      }
    }

    /*
     * We have just read the authoritative list of payment methods for this
     * project, so any cached authorization decision is now stale by
     * definition. Clearing it here is what makes the admission path's denial
     * cache safe: the billing page reads this table immediately after a card
     * is added, so ingest stops being denied on the very next batch instead of
     * at the end of the denial TTL.
     *
     * Kept on the project first, as the admission check answers from it
     * (#12353): a card added a moment ago is on the row before any server
     * is told to look again.
     */
    await PayAsYouGoBillingService.keepPaymentMethod({
      projectId: data.projectId,
      hasPaymentMethod: paymentMethods.length > 0,
      readStartedAt: readStartedAt,
    });

    await PayAsYouGoBillingService.invalidate(data.projectId);

    return paymentMethods;
  }

  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    if (!findBy.props.tenantId) {
      throw new BadDataException("ProjectID not found.");
    }

    /*
     * Only someone who may read the project's payment methods makes
     * OneUptime ask the payment provider for them and write them again:
     * anyone else is refused here, before any of it, as the read would
     * refuse them after.
     */
    TablePermission.assertCallerMayReadTable(Model, findBy.props);

    const project: Project | null = await ProjectService.findOneById({
      id: findBy.props.tenantId!,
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

    if (!project) {
      throw new BadDataException("Project not found");
    }

    if (!project.paymentProviderCustomerId) {
      throw new BadDataException("Payment provider customer id not found.");
    }

    const paymentMethods: Array<PaymentMethod> =
      await this.syncPaymentMethodsFromProvider({
        projectId: project.id!,
        customerId: project.paymentProviderCustomerId,
      });

    return { findBy, carryForward: paymentMethods };
  }

  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    /*
     * The payment methods the delete removes, and the delete held to them:
     * only those are detached at the provider.
     */
    const items: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
        paymentProviderPaymentMethodId: true,
        paymentProviderCustomerId: true,
      },
    );

    for (const item of items) {
      if (
        item.paymentProviderPaymentMethodId &&
        item.paymentProviderCustomerId
      ) {
        await BillingService.deletePaymentMethod(
          item.paymentProviderCustomerId,
          item.paymentProviderPaymentMethodId,
        );
      }
    }

    /*
     * No authorization invalidation here on purpose: BillingService
     * .deletePaymentMethod refuses to detach the last remaining method, so a
     * successful delete always leaves the project with at least one card and
     * its authorization unchanged. Clearing the cache would only force a
     * needless provider read.
     */
    return { deleteBy, carryForward: null };
  }
}

export default new Service();
