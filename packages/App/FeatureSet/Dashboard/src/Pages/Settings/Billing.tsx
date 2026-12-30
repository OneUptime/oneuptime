import ProjectUtil from "Common/UI/Utils/Project";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import PageComponentProps from "../PageComponentProps";
import CheckoutForm, {
  getSetupIntentPaymentMethodId,
  SETUP_NOT_COMPLETED_ERROR_MESSAGE,
} from "./BillingPaymentMethodForm";
import { Elements } from "@stripe/react-stripe-js";
import { SetupIntent, SetupIntentResult, Stripe } from "@stripe/stripe-js";
/*
 * The default entrypoint injects a <script src="https://js.stripe.com/v3">
 * the moment the module is imported - not when loadStripe is called. This page
 * is part of the dashboard bundle, so that request went out on every page load
 * of every install, including the self-hosted ones that have billing turned
 * off and the air-gapped ones with no route to Stripe at all. /pure defers the
 * injection to the first loadStripe call, which is guarded below.
 */
import { loadStripe } from "@stripe/stripe-js/pure";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import SubscriptionPlan, {
  PlanType,
} from "Common/Types/Billing/SubscriptionPlan";
import { BillingPeriod } from "Common/Types/Billing/SubscriptionPlanPricing";
import PlanPicker from "Common/UI/Components/Billing/PlanPicker/PlanPicker";
import { joinSentences } from "Common/UI/Components/Billing/PlanPicker/PlanPickerCopy";
import {
  getStopSentences,
  getStoppedByMove,
  PlanCutoffCounts,
} from "../../Components/Billing/PlanCutoff";
import PlanCutoffNote from "../../Components/Billing/PlanCutoffNote";
import usePlanCutoffCounts from "../../Components/Billing/UsePlanCutoffCounts";
import ChangePlanBillingNote from "../../Components/Billing/ChangePlanBillingNote";
import CancelPlanCard, {
  CancelPlanCopy,
} from "../../Components/Billing/CancelPlanCard";
import { getChangePlanError } from "../../Components/Billing/ChangePlanBilling";
import { Green } from "Common/Types/BrandColors";
import { formatReaderDollars } from "Common/Types/DateLanguage";
import { PromiseVoidFunction, VoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import Email from "Common/Types/Email";
import Text from "Common/Types/Text";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import ButtonType from "Common/UI/Components/Button/ButtonTypes";
import AdvancedPageSection from "Common/UI/Components/AdvancedPageSection/AdvancedPageSection";
import { foldedSectionItem } from "Common/UI/Components/FoldedSection/FoldedSectionItem";
import Card from "Common/UI/Components/Card/Card";
import MarketplacePurchaseEndedCard from "../../Components/Billing/MarketplacePurchaseEndedCard";
import {
  getEndedPurchaseMarketplace,
  MarketplacePurchaseEndedCopy,
} from "../../Components/Billing/MarketplacePurchaseEnded";
import MarketplaceUsageCard from "../../Components/Billing/MarketplaceUsageCard";
import TelemetrySpendingGuardrailsCard from "../../Components/Billing/TelemetrySpendingGuardrailsCard";
import ProjectPaymentMethods from "../../Utils/ProjectPaymentMethods";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { CustomElementProps } from "Common/UI/Components/Forms/Types/Field";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import Icon from "Common/UI/Components/Icon/Icon";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import Pill from "Common/UI/Components/Pill/Pill";
import FieldType from "Common/UI/Components/Types/FieldType";
import {
  APP_API_URL,
  BILLING_ENABLED,
  BILLING_PUBLIC_KEY,
  getAllEnvVars,
} from "Common/UI/Config";
import BaseAPI from "Common/UI/Utils/API/API";
import UiAnalytics from "Common/UI/Utils/Analytics";
import Analytics, { PurchaseData } from "Common/Utils/Analytics";
import {
  RevenueEventName,
  RevenueFunnelStage,
} from "Common/Types/Analytics/RevenueEvent";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import Toast from "Common/UI/Utils/Toast";
import BillingPaymentMethod from "Common/Models/DatabaseModels/BillingPaymentMethod";
import Project from "Common/Models/DatabaseModels/Project";
import {
  getAddPaymentMethodGate,
  getBillingActionLockedReason,
  getChangePlanGate,
  getSetDefaultPaymentMethodGate,
} from "../../Components/Billing/BillingActionGates";
import Reseller from "Common/Models/DatabaseModels/Reseller";
import CloudMarketplace, {
  CloudMarketplaceUtil,
} from "Common/Types/Marketplace/CloudMarketplace";
import ResellerPlan from "Common/Models/DatabaseModels/ResellerPlan";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useRef,
  useState,
} from "react";
import useAsyncEffect from "use-async-effect";
import Countries from "Common/UI/Utils/Countries";
import ObjectID from "Common/Types/ObjectID";
import { Theme, useTheme } from "Common/UI/Utils/Theme";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { errorInSentence } from "Common/UI/Utils/ErrorInSentence";

export type ComponentProps = PageComponentProps;

const Settings: FunctionComponent<ComponentProps> = (
  _props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const theme: Theme = useTheme();
  const [showPaymentMethodModal, setShowPaymentMethodModal] =
    useState<boolean>(false);
  const [isModalLoading, setIsModalLoading] = useState<boolean>(false);
  const [isModalSubmitButtonLoading, setIsModalSubmitButtonLoading] =
    useState<boolean>(false);
  const [modalError, setModalError] = useState<string | null>(null);
  const [setupIntent, setSetupIntent] = useState<string>("");
  const [stripe, setStripe] = useState<Stripe | null>(null);

  const [isLoading, setIsLoading] = useState<boolean>(true);

  const [error, setError] = useState<string | null>(null);

  const [reseller, setReseller] = useState<Reseller | null>(null);

  const [resellerPlan, setResellerPlan] = useState<ResellerPlan | null>(null);

  /*
   * The cloud marketplace that bills this project, when one does (AWS,
   * Microsoft or Google Cloud Marketplace). Its plan is still chosen here,
   * without a card; everything about payment happens on the marketplace.
   */
  const [billingMarketplace, setBillingMarketplace] =
    useState<CloudMarketplace | null>(null);

  /*
   * The marketplace that billed the project until its purchase ended. The
   * project is paid by card again once its owner chooses a plan here, so
   * the page is that of a project billed by card, which saves the plan to
   * /billing/pay-by-card (Components/Billing/MarketplacePurchaseEnded).
   */
  const [endedMarketplace, setEndedMarketplace] =
    useState<CloudMarketplace | null>(null);

  const [balance, setBalance] = useState<number>(0);
  const [hasBusinessDetails, setHasBusinessDetails] = useState<boolean>(false);

  const [paymentMethodsCount, setPaymentMethodsCount] = useState<number | null>(
    null,
  );
  const [paymentMethodsRefresh, setPaymentMethodsRefresh] = useState<number>(0);
  const [paymentMethodError, setPaymentMethodError] = useState<string | null>(
    null,
  );
  const [showNoPaymentMethodModal, setShowNoPaymentMethodModal] =
    useState<boolean>(false);

  const [currentPlanId, setCurrentPlanId] = useState<string | null>(null);

  // Flipped to make the Current Plan card read the project again.
  const [planDetailsRefresher, setPlanDetailsRefresher] =
    useState<boolean>(false);

  /*
   * When the project's trial ends (or ended). The plan picker speaks only of
   * a trial the project is still on: a plan change keeps that one and never
   * starts another (Components/Billing/ChangePlanBilling).
   */
  const [trialEndsAt, setTrialEndsAt] = useState<Date | null>(null);

  // The plan the project is on, or null while it loads or is not one of ours.
  const currentPlanType: PlanType | null = currentPlanId
    ? (SubscriptionPlan.getSubscriptionPlanById(
        currentPlanId,
        getAllEnvVars(),
      )?.getName() as PlanType | undefined) ?? null
    : null;

  /*
   * How many API keys and SCIM connections the project has: they stop
   * working below the plans that sell them, so the plan picker names how
   * many a lower plan stops, and the page how many the project's plan has
   * stopped (Components/Billing/PlanCutoff).
   */
  const planCutoffCounts: PlanCutoffCounts | null = usePlanCutoffCounts({
    enabled: BILLING_ENABLED && Boolean(currentPlanType),
  });

  const formRef: React.RefObject<HTMLButtonElement> =
    useRef<HTMLButtonElement>(null);

  const currentProjectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
  const projectCrudRoute: Route | null = new Project().getCrudApiPath();
  const changePlanApiUrl: URL | undefined =
    currentProjectId && projectCrudRoute
      ? URL.fromString(APP_API_URL.toString())
          .addRoute(projectCrudRoute)
          .addRoute(`/${currentProjectId.toString()}/change-plan`)
      : undefined;
  const payByCardApiUrl: URL = URL.fromString(APP_API_URL.toString()).addRoute(
    `/billing/pay-by-card`,
  );

  /*
   * Each count here is the project's payment methods as the payment
   * provider has them, read a moment ago: the rest of the Dashboard learns
   * it too (ProjectPaymentMethods) - Add to Balance and the header's Add
   * Card Details - so a payment method added here is known there at once.
   */
  const knowPaymentMethodsCount: (count: number) => void = (
    count: number,
  ): void => {
    setPaymentMethodsCount(count);
    ProjectPaymentMethods.setCount({
      projectId: ProjectUtil.getCurrentProjectId(),
      count: count,
    });
  };

  const fetchPaymentMethodsCount: PromiseVoidFunction =
    async (): Promise<void> => {
      try {
        const result: ListResult<BillingPaymentMethod> =
          await ModelAPI.getList<BillingPaymentMethod>({
            modelType: BillingPaymentMethod,
            query: {
              projectId: ProjectUtil.getCurrentProjectId()!,
            },
            limit: 1,
            skip: 0,
            select: {
              _id: true,
            },
            sort: {},
          });
        knowPaymentMethodsCount(result.count);
      } catch {
        setPaymentMethodsCount(null);
      }
    };

  const countSyncedPaymentMethods: PromiseVoidFunction =
    async (): Promise<void> => {
      try {
        // Listing again would replace the row IDs already held by the table.
        const count: number = await ModelAPI.count<BillingPaymentMethod>({
          modelType: BillingPaymentMethod,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
          },
        });
        knowPaymentMethodsCount(count);
      } catch {
        setPaymentMethodsCount(null);
      }
    };

  const refreshPaymentMethodsTable: VoidFunction = (): void => {
    /*
     * Let the table re-list itself: listing from here would replace the row
     * IDs the table already holds (see countSyncedPaymentMethods).
     */
    setPaymentMethodsRefresh((value: number) => {
      return value + 1;
    });
  };

  type SetDefaultPaymentMethodFunction = (
    paymentProviderPaymentMethodId: string,
  ) => Promise<void>;

  /*
   * Autopay charges the customer's default payment method. Before this
   * existed a customer had no way to choose it: adding a card never made it
   * the default, so a replacement for a declining card was never charged.
   * The server also clears any card pinned on the subscriptions themselves,
   * which Stripe would otherwise charge ahead of the customer default.
   */
  const setDefaultPaymentMethod: SetDefaultPaymentMethodFunction = async (
    paymentProviderPaymentMethodId: string,
  ): Promise<void> => {
    const response: HTTPResponse<JSONObject> = await BaseAPI.post<JSONObject>({
      url: URL.fromString(APP_API_URL.toString()).addRoute(
        `/billing-payment-methods/set-default`,
      ),
      data: {
        data: {
          paymentProviderPaymentMethodId: paymentProviderPaymentMethodId,
        },
      },
      headers: ModelAPI.getCommonHeaders(),
    });

    if (response.isFailure()) {
      throw response;
    }
  };

  type PaymentMethodRowActionFunction = (
    item: BillingPaymentMethod,
    onCompleteAction: VoidFunction,
  ) => Promise<void>;

  /*
   * Shared by "Set as Default" and "Re-sync Autopay": both ask the server for
   * the same thing, and the server does the same two things for both - write
   * the customer default, then clear any card pinned on the subscriptions.
   *
   * Failures go to this page's own error modal rather than the table's, so a
   * card added through the form and a card picked here report the same way.
   */
  const makeRowTheDefaultPaymentMethod: PaymentMethodRowActionFunction = async (
    item: BillingPaymentMethod,
    onCompleteAction: VoidFunction,
  ): Promise<void> => {
    try {
      await setDefaultPaymentMethod(
        item.paymentProviderPaymentMethodId as string,
      );
      onCompleteAction();
      refreshPaymentMethodsTable();
    } catch (err) {
      onCompleteAction();
      setPaymentMethodError(BaseAPI.getFriendlyMessage(err));
    }
  };

  type GetNotDefaultMessageFunction = (err: unknown) => string;

  /*
   * Deliberately says "automatic payments could not be switched to it" rather
   * than "it could not be made the default": the server writes the default
   * first and then moves the subscriptions off any card pinned on them, so a
   * failure at the second step leaves the card as the default with autopay
   * still on the old one. Telling the customer nothing happened would send
   * them to do again the thing they just did.
   */
  const getSavedButNotDefaultMessage: GetNotDefaultMessageFunction = (
    err: unknown,
  ): string => {
    return translator.translateTemplate(
      'Your payment method was saved, but automatic payments could not be switched to it. You can try again with "Set as Default" in the payment methods table. Reason: {{reason}}',
      { reason: errorInSentence(BaseAPI.getFriendlyMessage(err)) },
    );
  };

  type CompleteRedirectedSetupFunction = (
    loadedStripe: Stripe | null,
  ) => Promise<void>;

  /*
   * Card setups finish on this page (BillingPaymentMethodForm confirms with
   * redirect: "if_required"), but redirect-based payment methods and some
   * bank authentications leave the page and come back to it with the
   * SetupIntent in the query string. Make that payment method the default
   * too, so every way of adding one behaves the same.
   */
  const completeRedirectedPaymentMethodSetup: CompleteRedirectedSetupFunction =
    async (loadedStripe: Stripe | null): Promise<void> => {
      const setupIntentClientSecret: string | null =
        Navigation.getQueryStringByName("setup_intent_client_secret");

      if (!setupIntentClientSecret) {
        return;
      }

      const redirectStatus: string | null =
        Navigation.getQueryStringByName("redirect_status");

      /*
       * Strip the parameters before doing anything else, so a reload - or a
       * failure below - never replays this and overrides a default the
       * customer picked afterwards.
       */
      Navigation.setQueryString({
        setup_intent: null,
        setup_intent_client_secret: null,
        redirect_status: null,
      });

      if (redirectStatus === "failed") {
        setPaymentMethodError(
          translator.translateTemplate(SETUP_NOT_COMPLETED_ERROR_MESSAGE),
        );
        return;
      }

      if (redirectStatus !== "succeeded" || !loadedStripe) {
        return;
      }

      try {
        const result: SetupIntentResult =
          await loadedStripe.retrieveSetupIntent(setupIntentClientSecret);

        if (result.error) {
          throw new Error(
            result.error.message ||
              translator.translateTemplate(
                "The payment provider could not load your payment method.",
              ),
          );
        }

        const setupIntent: SetupIntent | undefined = result.setupIntent;

        // A processing method is not attached to the customer yet.
        if (!setupIntent || setupIntent.status !== "succeeded") {
          return;
        }

        const paymentMethodId: string | null =
          getSetupIntentPaymentMethodId(setupIntent);

        if (!paymentMethodId) {
          return;
        }

        await setDefaultPaymentMethod(paymentMethodId);
      } catch (err) {
        setPaymentMethodError(getSavedButNotDefaultMessage(err));
      }
    };

  useAsyncEffect(async () => {
    let loadedStripe: Stripe | null = null;

    /*
     * Nothing on this page can talk to Stripe when billing is off, so there is
     * no reason to reach for js.stripe.com and hang until it times out.
     */
    if (BILLING_ENABLED) {
      setIsModalLoading(true);
      loadedStripe = await loadStripe(BILLING_PUBLIC_KEY);
      setStripe(loadedStripe);
      setIsModalLoading(false);
    }

    setIsLoading(true);

    if (BILLING_ENABLED) {
      // Before the table first lists, so it already shows the new default.
      await completeRedirectedPaymentMethodSetup(loadedStripe);
    }

    try {
      await fetchPaymentMethodsCount();

      const project: Project | null = await ModelAPI.getItem<Project>({
        modelType: Project,
        id: ProjectUtil.getCurrentProjectId()!,
        select: {
          paymentProviderPlanId: true,
          trialEndsAt: true,
          billingMarketplace: true,
          paymentProviderSubscriptionStatus: true,
          reseller: {
            name: true,
            description: true,
            _id: true,
            changePlanLink: true,
          },
          resellerPlan: {
            name: true,
            description: true,
            _id: true,
            monitorLimit: true,
            teamMemberLimit: true,
            planType: true,
            otherFeatures: true,
          },
        },
      });

      if (project?.paymentProviderPlanId) {
        setCurrentPlanId(project.paymentProviderPlanId);
      }

      setTrialEndsAt(project?.trialEndsAt || null);

      const endedPurchaseMarketplace: CloudMarketplace | null =
        getEndedPurchaseMarketplace(project);

      if (endedPurchaseMarketplace) {
        setEndedMarketplace(endedPurchaseMarketplace);
      } else if (
        project?.billingMarketplace &&
        CloudMarketplaceUtil.isCloudMarketplace(project.billingMarketplace)
      ) {
        setBillingMarketplace(project.billingMarketplace);
      }

      if (project?.reseller) {
        setReseller(project.reseller);
      }

      if (project?.resellerPlan) {
        setResellerPlan(project.resellerPlan);
      }

      // Fetch customer balance
      try {
        const balanceResponse: HTTPResponse<JSONObject> =
          await BaseAPI.get<JSONObject>({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              `/billing/customer-balance`,
            ),
            headers: ModelAPI.getCommonHeaders(), // headers
          });
        const balanceData: JSONObject = balanceResponse.data;
        setBalance(balanceData["balance"] as number);
      } catch {
        // Balance might not be available, set to 0
        setBalance(0);
      }
    } catch (err) {
      setError(BaseAPI.getFriendlyMessage(err));
    }

    setIsLoading(false);
  }, []);

  type GetPlanMonthlyAmountFunction = (planId: string | null) => number | null;

  // Per-month amount, or null when unknown (custom pricing / unknown plan).
  const getPlanMonthlyAmountInUSD: GetPlanMonthlyAmountFunction = (
    planId: string | null,
  ): number | null => {
    if (!planId) {
      return null;
    }

    const plan: SubscriptionPlan | undefined =
      SubscriptionPlan.getSubscriptionPlanById(planId, getAllEnvVars());

    if (!plan || plan.isCustomPricing()) {
      return null;
    }

    return SubscriptionPlan.isYearlyPlan(planId, getAllEnvVars())
      ? plan.getYearlySubscriptionAmountInUSD()
      : plan.getMonthlySubscriptionAmountInUSD();
  };

  /*
   * The paid-conversion events for ad platforms. The change-plan API returns
   * an empty response, so refetch the project's plan and diff against the
   * plan we loaded when the page opened. Events reach both PostHog and the
   * GTM dataLayer (where Google Ads conversion tags can trigger on them).
   *
   * Upgrade/downgrade is classified by plan tier (getPlanOrder), not price:
   * monthly<->yearly switches of the same tier and custom-pricing plans
   * (amount sentinel -1) would misclassify on price comparison. The value
   * matches the server event: per-month amount times subscription seats.
   */
  const capturePlanChangeEvents: PromiseVoidFunction =
    async (): Promise<void> => {
      try {
        const project: Project | null = await ModelAPI.getItem<Project>({
          modelType: Project,
          id: ProjectUtil.getCurrentProjectId()!,
          select: {
            paymentProviderPlanId: true,
            paymentProviderSubscriptionSeats: true,
            trialEndsAt: true,
          },
        });

        const newPlanId: string | null = project?.paymentProviderPlanId || null;

        if (!newPlanId || newPlanId === currentPlanId) {
          return;
        }

        /*
         * The page moves to the new plan first - the Current plan pill, the
         * cut-off notes and the trial note all read it - so an analytics
         * call that throws below never leaves Change Plan on the old one.
         */
        setCurrentPlanId(newPlanId);
        setTrialEndsAt(project?.trialEndsAt || null);

        const newPlan: SubscriptionPlan | undefined =
          SubscriptionPlan.getSubscriptionPlanById(newPlanId, getAllEnvVars());

        const oldPlan: SubscriptionPlan | undefined = currentPlanId
          ? SubscriptionPlan.getSubscriptionPlanById(
              currentPlanId,
              getAllEnvVars(),
            )
          : undefined;

        const seats: number = project?.paymentProviderSubscriptionSeats || 1;

        const oldMonthlyAmountInUSD: number | null =
          getPlanMonthlyAmountInUSD(currentPlanId);
        const newMonthlyAmountInUSD: number | null =
          getPlanMonthlyAmountInUSD(newPlanId);

        const oldPlanOrder: number | null = oldPlan
          ? oldPlan.getPlanOrder()
          : null;
        const newPlanOrder: number | null = newPlan
          ? newPlan.getPlanOrder()
          : null;

        const newPlanIsPaid: boolean = Boolean(
          newPlan?.isCustomPricing() ||
            (newMonthlyAmountInUSD !== null && newMonthlyAmountInUSD > 0),
        );

        UiAnalytics.capture("dashboard/billing/plan-changed", {
          old_plan: oldPlan?.getName() || "",
          new_plan: newPlan?.getName() || "",
          seats: seats,
          is_interval_change:
            oldPlanOrder !== null &&
            newPlanOrder !== null &&
            oldPlanOrder === newPlanOrder,
        });

        if (
          oldPlanOrder !== null &&
          newPlanOrder !== null &&
          newPlanOrder > oldPlanOrder
        ) {
          const isPaidConversion: boolean =
            oldMonthlyAmountInUSD === 0 && newPlanIsPaid;

          // GA4/Google Ads friendly conversion event.
          UiAnalytics.captureRevenueEvent(
            RevenueEventName.SubscriptionUpgraded,
            {
              funnel_stage: RevenueFunnelStage.Revenue,
              plan: newPlan?.getName() || "",
              ...(newMonthlyAmountInUSD !== null
                ? {
                    value: newMonthlyAmountInUSD * seats,
                    currency: "USD",
                  }
                : {}),
              is_paid_conversion: isPaidConversion,
            },
          );

          const purchase: PurchaseData | null = Analytics.purchaseForPlanChange(
            {
              projectId: ProjectUtil.getCurrentProjectId()?.toString() || "",
              planName: newPlan?.getName() || "",
              isPaidConversion: isPaidConversion,
              monthlyAmountInUSD: newMonthlyAmountInUSD,
              seats: seats,
              changedAt: new Date(),
            },
          );

          if (purchase) {
            UiAnalytics.capturePurchase(purchase);
          }
        } else if (
          oldPlanOrder !== null &&
          newPlanOrder !== null &&
          newPlanOrder < oldPlanOrder
        ) {
          UiAnalytics.captureRevenueEvent(
            RevenueEventName.SubscriptionDowngraded,
            {
              funnel_stage: RevenueFunnelStage.Revenue,
              plan: newPlan?.getName() || "",
            },
          );
        }
      } catch {
        // Analytics must never break the billing page.
      }
    };

  const fetchSetupIntent: PromiseVoidFunction = async (): Promise<void> => {
    try {
      setIsModalLoading(true);
      setIsModalSubmitButtonLoading(false);
      setModalError(null);
      setSetupIntent("");

      const response: HTTPResponse<JSONObject> = await BaseAPI.post<JSONObject>(
        {
          url: URL.fromString(APP_API_URL.toString()).addRoute(
            `/billing-payment-methods/setup`,
          ),
          data: {},
          headers: ModelAPI.getCommonHeaders(),
        },
      );
      const data: JSONObject = response.data;

      setSetupIntent(data["setupIntent"] as string);
      setIsModalLoading(false);
    } catch (err) {
      setModalError(BaseAPI.getFriendlyMessage(err));
      setIsModalLoading(false);
    }
  };

  /*
   * Adding a payment method, and choosing which one is charged, stay with a
   * project owner and Manage Billing: the billing roles read this page and
   * see those locked, saying why (Components/Billing/BillingActionGates).
   * Read on every render: the permission snapshot rides on a response
   * header and may land after the first paint.
   */
  const addPaymentMethodLockedReason: string | undefined =
    getBillingActionLockedReason(getAddPaymentMethodGate());
  const setDefaultLockedReason: string | undefined =
    getBillingActionLockedReason(getSetDefaultPaymentMethodGate());

  /*
   * What moving to a plan stops, said on its row before it is picked: the
   * API keys and SCIM connections a lower plan does not include
   * (Components/Billing/PlanCutoff). Null when it stops nothing, or while
   * the counts are not read yet.
   */
  const getPlanCutoffNote: (plan: SubscriptionPlan) => string | null = (
    plan: SubscriptionPlan,
  ): string | null => {
    if (!planCutoffCounts) {
      return null;
    }

    const sentences: Array<string> = getStopSentences({
      translator,
      stopped: getStoppedByMove({
        counts: planCutoffCounts,
        fromPlan: currentPlanType,
        toPlan: plan.getName() as PlanType,
      }),
    });

    return sentences.length > 0 ? joinSentences(sentences) : null;
  };

  // What a move to the Free plan stops, for Cancel Plan's question.
  const getFreePlanStopNote: () => string | null = (): string | null => {
    const freePlan: SubscriptionPlan | undefined =
      SubscriptionPlan.getSubscriptionPlans(getAllEnvVars()).find(
        (plan: SubscriptionPlan) => {
          return plan.getName() === PlanType.Free;
        },
      );

    return freePlan ? getPlanCutoffNote(freePlan) : null;
  };

  /*
   * Cancel Plan's Switch to Free Plan: the same plan change Change Plan
   * makes, then the Current Plan card reads the project again.
   */
  const switchToPlan: (planId: string) => Promise<void> = async (
    planId: string,
  ): Promise<void> => {
    if (!changePlanApiUrl) {
      return;
    }

    try {
      const response: HTTPResponse<JSONObject> = await BaseAPI.put<JSONObject>({
        url: changePlanApiUrl,
        data: {
          data: {
            paymentProviderPlanId: planId,
          },
        },
        headers: ModelAPI.getCommonHeaders(),
      });

      if (response.isFailure()) {
        throw response;
      }
    } catch (err) {
      throw new Error(BaseAPI.getFriendlyMessage(err));
    }

    setPlanDetailsRefresher((value: boolean) => {
      return !value;
    });
    Toast.success(
      translator.translateText(CancelPlanCopy.switched) ||
        CancelPlanCopy.switched,
    );

    await capturePlanChangeEvents();
  };

  return (
    <Fragment>
      {isLoading ? <PageSkeleton /> : <></>}

      {error ? <ErrorMessage message={error} /> : <></>}

      {!isLoading && !error ? (
        <div>
          <PlanCutoffNote counts={planCutoffCounts} plan={currentPlanType} />

          {endedMarketplace && (
            <MarketplacePurchaseEndedCard marketplace={endedMarketplace} />
          )}

          {billingMarketplace && (
            <Card
              title={translator.translateTemplate(
                "Billed through {{marketplace}}",
                {
                  marketplace:
                    CloudMarketplaceUtil.getDisplayName(billingMarketplace),
                },
              )}
              description={translator.translateTemplate(
                "This project's plan and usage are billed on your {{marketplace}} bill, at the prices on oneuptime.com/pricing. You can change the plan here; the purchase itself is managed on {{marketplace}}.",
                {
                  marketplace:
                    CloudMarketplaceUtil.getDisplayName(billingMarketplace),
                },
              )}
              buttons={[
                {
                  title: translator.translateTemplate(
                    "Manage on {{marketplace}}",
                    {
                      marketplace:
                        CloudMarketplaceUtil.getDisplayName(billingMarketplace),
                    },
                  ),
                  buttonStyle: ButtonStyleType.NORMAL,
                  onClick: () => {
                    Navigation.navigate(
                      URL.fromString(
                        CloudMarketplaceUtil.getManageSubscriptionUrl(
                          billingMarketplace,
                        ),
                      ),
                      { openInNewTab: true },
                    );
                  },
                  icon: IconProp.ExternalLink,
                },
              ]}
            />
          )}

          {billingMarketplace && (
            <MarketplaceUsageCard marketplace={billingMarketplace} />
          )}

          {!reseller && (
            <CardModelDetail<Project>
              name="Plan Details"
              refresher={planDetailsRefresher}
              cardProps={{
                title: "Current Plan",
                description:
                  "Your subscription plan controls included features. Pay as you go usage is billed separately.",
              }}
              isEditable={
                paymentMethodsCount !== null || Boolean(billingMarketplace)
              }
              editButtonText={
                endedMarketplace
                  ? MarketplacePurchaseEndedCopy.payByCard
                  : "Change Plan"
              }
              // The dialog is the plan change itself, as wide as Create New Project's.
              editModalTitle={
                endedMarketplace
                  ? MarketplacePurchaseEndedCopy.payByCard
                  : "Change Plan"
              }
              createEditModalWidth={ModalWidth.Medium}
              onBeforeEdit={() => {
                if (!billingMarketplace && paymentMethodsCount === 0) {
                  setShowNoPaymentMethodModal(true);
                  return false;
                }
                return true;
              }}
              createOrUpdateApiUrl={
                endedMarketplace ? payByCardApiUrl : changePlanApiUrl
              }
              onSaveSuccess={() => {
                capturePlanChangeEvents()
                  .catch(() => {
                    // Analytics must never break the billing page.
                  })
                  .finally(() => {
                    if (endedMarketplace) {
                      /*
                       * The project is active again and paid by card: the
                       * rest of the Dashboard has to read that too.
                       */
                      Navigation.reload();
                    }
                  });
              }}
              formFields={[
                {
                  field: {
                    paymentProviderPlanId: true,
                  },
                  title: "Plan",
                  fieldType: FormFieldSchemaType.CustomComponent,
                  // The picker draws "Plan" itself, with the Monthly | Yearly switch beside it.
                  customElementDrawsOwnLabel: true,
                  required: true,
                  /*
                   * Save Changes with the plan the project is on still
                   * picked says so under the plans, rather than running a
                   * plan change that changes nothing (getChangePlanError).
                   * To pay for it by card again does change something.
                   */
                  customValidation: (
                    values: FormValues<Project>,
                  ): string | null => {
                    if (endedMarketplace) {
                      return null;
                    }

                    const error: string | null = getChangePlanError({
                      plans:
                        SubscriptionPlan.getSubscriptionPlans(getAllEnvVars()),
                      pickedPlanId: values.paymentProviderPlanId as
                        | string
                        | undefined,
                      currentPlanId: currentPlanId,
                    });

                    return error
                      ? translator.translateText(error) || error
                      : null;
                  },
                  /*
                   * The plan picker a new project starts on, for a plan
                   * change: it opens at the period the project is billed
                   * for, marks the plan it is on, offers no trial (a change
                   * keeps a running trial and never starts one, which the
                   * note under the plans says), and names what moving to a
                   * plan stops. A cloud marketplace bills month to month, so
                   * a project it bills sees the monthly prices alone: a
                   * yearly price is a private offer there.
                   */
                  getCustomElement: (
                    _values: FormValues<Project>,
                    props: CustomElementProps,
                  ): ReactElement => {
                    return (
                      <PlanPicker
                        plans={SubscriptionPlan.getSubscriptionPlans(
                          getAllEnvVars(),
                        )}
                        value={(props.initialValue as string) || ""}
                        isPlanChange={true}
                        currentPlanId={currentPlanId || undefined}
                        periods={
                          billingMarketplace
                            ? [BillingPeriod.Monthly]
                            : undefined
                        }
                        getPlanNote={getPlanCutoffNote}
                        error={props.error}
                        dataTestId="change-plan-picker"
                        onChange={(planId: string) => {
                          props.onChange?.(planId);
                        }}
                      />
                    );
                  },
                  footerElement: BILLING_ENABLED ? (
                    <ChangePlanBillingNote
                      trialEndsAt={trialEndsAt}
                      isPaidByCardAgain={Boolean(endedMarketplace)}
                    />
                  ) : undefined,
                },
              ]}
              modelDetailProps={{
                modelType: Project,
                id: "model-detail-project",
                fields: [
                  {
                    field: {
                      paymentProviderPlanId: true,
                    },
                    title: "Current Plan",
                    getElement: (item: Project): ReactElement => {
                      const plan: SubscriptionPlan | undefined =
                        SubscriptionPlan.getSubscriptionPlanById(
                          item["paymentProviderPlanId"] as string,
                          getAllEnvVars(),
                        );

                      if (!plan) {
                        return (
                          <p>
                            {translator.translateText(
                              "No plan selected for this project",
                            )}
                          </p>
                        );
                      }

                      const isYearlyPlan: boolean =
                        SubscriptionPlan.isYearlyPlan(
                          item["paymentProviderPlanId"] as string,
                          getAllEnvVars(),
                        );

                      let description: string = plan.isCustomPricing()
                        ? translator.translateTemplate(
                            "Custom Pricing based on your needs. Our sales team will contact you shortly.",
                          )
                        : isYearlyPlan
                          ? translator.translateTemplate(
                              "${{amount}} / month per user. Billed yearly.",
                              {
                                amount: plan.getYearlySubscriptionAmountInUSD(),
                              },
                            )
                          : translator.translateTemplate(
                              "${{amount}} / month per user. Billed monthly.",
                              {
                                amount:
                                  plan.getMonthlySubscriptionAmountInUSD(),
                              },
                            );

                      if (
                        isYearlyPlan &&
                        plan.getYearlySubscriptionAmountInUSD() === 0
                      ) {
                        description = translator.translateTemplate(
                          "$0 subscription. Paid features are billed separately when pay as you go is enabled.",
                        );
                      }

                      if (
                        !isYearlyPlan &&
                        plan.getMonthlySubscriptionAmountInUSD() === 0
                      ) {
                        description = translator.translateTemplate(
                          "$0 subscription. Paid features are billed separately when pay as you go is enabled.",
                        );
                      }

                      return (
                        <div>
                          <div className="bold">{plan.getName()}</div>
                          <div>{description}</div>
                        </div>
                      );
                    },
                  },
                  {
                    field: {
                      paymentProviderSubscriptionSeats: true,
                    },
                    title: "Seats",
                    description:
                      "These are current users in this project. To change this you need to add or remove them.",
                    getElement: (item: Project): ReactElement => {
                      return (
                        <div>
                          <div className="bold">
                            {translator.translatePlural(
                              {
                                one: "{{count}} user in this project.",
                                other: "{{count}} users in this project.",
                              },
                              Number(
                                item["paymentProviderSubscriptionSeats"] || 0,
                              ),
                            )}
                          </div>
                        </div>
                      );
                    },
                  },
                ],
                modelId: ProjectUtil.getCurrentProjectId()!,
              }}
            />
          )}

          {reseller && (
            <Card
              title={translator.translateTemplate(
                "You have purchased this plan from {{reseller}}",
                { reseller: reseller.name || "" },
              )}
              description={translator.translateTemplate(
                "If you would like to change the plan, please contact {{reseller}} at {{contact}}",
                {
                  reseller: reseller.name || "",
                  contact: reseller.description || "",
                },
              )}
              buttons={
                reseller.changePlanLink
                  ? [
                      {
                        title: `Change Plan`,
                        onClick: () => {
                          Navigation.navigate(reseller.changePlanLink!);
                        },
                        icon: IconProp.Edit,
                      },
                    ]
                  : []
              }
            >
              <div className="space-y-2">
                <div className="text-sm font-medium text-gray-500">
                  {translator.translateTemplate(
                    "The plan you purchased from {{reseller}} is {{plan}}",
                    {
                      reseller: reseller.name || "",
                      plan: resellerPlan?.name || "",
                    },
                  )}
                </div>
                <div>
                  <span className="text-sm font-medium text-gray-500 mt-10">
                    {translator.translateText("With the following features:")}
                  </span>

                  <ul className="space-y-1 mt-2">
                    <li className="text-sm font-medium text-gray-500">
                      {" "}
                      <span className="text-gray-700 flex">
                        <Icon
                          icon={IconProp.CheckCircle}
                          className="h-5 w-5 mr-1"
                        />{" "}
                        {translator.translatePlural(
                          {
                            one: "{{count}} Monitor",
                            other: "{{count}} Monitors",
                          },
                          Number(resellerPlan?.monitorLimit || 0),
                        )}
                      </span>
                    </li>
                    <li className="text-sm font-medium text-gray-500">
                      {" "}
                      <span className="text-gray-700 flex">
                        <Icon
                          icon={IconProp.CheckCircle}
                          className="h-5 w-5 mr-1"
                        />{" "}
                        {translator.translatePlural(
                          {
                            one: "{{count}} Team Member",
                            other: "{{count}} Team Members",
                          },
                          Number(resellerPlan?.teamMemberLimit || 0),
                        )}
                      </span>
                    </li>

                    {resellerPlan?.otherFeatures ? (
                      resellerPlan.otherFeatures
                        .split(",")
                        .map((item: string, i: number) => {
                          return (
                            <li
                              key={i}
                              className="text-sm font-medium text-gray-500"
                            >
                              {" "}
                              <span className="text-gray-700 flex">
                                <Icon
                                  icon={IconProp.CheckCircle}
                                  className="h-5 w-5 mr-1"
                                />{" "}
                                {item}
                              </span>
                            </li>
                          );
                        })
                    ) : (
                      <></>
                    )}
                  </ul>
                </div>
              </div>
            </Card>
          )}

          {!billingMarketplace && (
            <ModelTable<BillingPaymentMethod>
              modelType={BillingPaymentMethod}
              id="payment-methods-table"
              userPreferencesKey="billing-payment-methods-table"
              saveFilterProps={{
                tableId: "settings-payment-methods-table",
              }}
              isDeleteable={true}
              isEditable={false}
              isCreateable={false}
              isViewable={false}
              refreshToggle={paymentMethodsRefresh.toString()}
              onItemDeleted={countSyncedPaymentMethods}
              // Table filters can hide saved methods; plan controls need the unfiltered count.
              onFetchSuccess={countSyncedPaymentMethods}
              name="Settings > Billing > Add Payment Method"
              selectMoreFields={{
                isDefault: true,
                paymentProviderPaymentMethodId: true,
              }}
              actionButtons={[
                {
                  title: "Set as Default",
                  buttonStyleType: ButtonStyleType.NORMAL,
                  icon: IconProp.Check,
                  disabled: Boolean(setDefaultLockedReason),
                  tooltip: setDefaultLockedReason,
                  isVisible: (item: BillingPaymentMethod): boolean => {
                    return (
                      !item.isDefault &&
                      Boolean(item.paymentProviderPaymentMethodId)
                    );
                  },
                  onClick: makeRowTheDefaultPaymentMethod,
                },
              ]}
              cardProps={{
                buttons: [
                  addPaymentMethodLockedReason
                    ? {
                        title: "Add Payment Method",
                        phoneTitle: "Add",
                        icon: IconProp.Add,
                        buttonStyle: ButtonStyleType.NORMAL,
                        disabled: true,
                        tooltip: addPaymentMethodLockedReason,
                        onClick: () => {
                          // Locked. The tooltip says who may add one.
                        },
                      }
                    : {
                        title: "Add Payment Method",
                        phoneTitle: "Add",
                        icon: IconProp.Add,
                        onClick: async () => {
                          setShowPaymentMethodModal(true);
                          await fetchSetupIntent();
                        },
                        buttonStyle: ButtonStyleType.NORMAL,
                      },
                ],
                title: "Payment Methods",
                description:
                  "Invoices are charged automatically to the default payment method. A payment method you add becomes the default. Adding a payment method enables paid usage. It does not upgrade your subscription plan.",
              }}
              noItemsMessage={"No payment methods yet."}
              query={{
                projectId: ProjectUtil.getCurrentProjectId()!,
              }}
              showRefreshButton={true}
              filters={[
                {
                  field: {
                    paymentMethodType: true,
                  },
                  title: "Payment Method Type",
                  type: FieldType.Text,
                },
                {
                  field: {
                    last4Digits: true,
                  },
                  title: "Number",
                  type: FieldType.Text,
                },
              ]}
              columns={[
                {
                  field: {
                    paymentMethodType: true,
                  },
                  title: "Payment Method Type",
                  type: FieldType.Text,

                  getElement: (item: BillingPaymentMethod) => {
                    return (
                      <span>{`${Text.uppercaseFirstLetter(
                        item.paymentMethodType as string,
                      )}`}</span>
                    );
                  },
                },
                {
                  field: {
                    last4Digits: true,
                  },
                  title: "Number",
                  type: FieldType.Text,

                  getElement: (item: BillingPaymentMethod) => {
                    return (
                      <span className="inline-flex items-center gap-2">
                        <span>{`*****${item["last4Digits"]}`}</span>
                        {item.isDefault ? (
                          <Pill
                            text="Default"
                            color={Green}
                            tooltip="New invoices and subscription renewals are charged automatically to this payment method."
                          />
                        ) : (
                          <></>
                        )}
                      </span>
                    );
                  },
                },
              ]}
            />
          )}

          {endedMarketplace && (
            <MarketplaceUsageCard marketplace={endedMarketplace} />
          )}

          {showNoPaymentMethodModal ? (
            <ConfirmModal
              title={`Add a Payment Method`}
              description={
                "You need a payment method before changing your subscription plan. Adding one also enables pay as you go usage at the published rates."
              }
              submitButtonText={"Add Payment Method"}
              onSubmit={async () => {
                setShowNoPaymentMethodModal(false);
                setShowPaymentMethodModal(true);
                await fetchSetupIntent();
              }}
              onClose={() => {
                setShowNoPaymentMethodModal(false);
              }}
            />
          ) : (
            <></>
          )}

          {paymentMethodError ? (
            <ConfirmModal
              title={`Something is not quite right...`}
              description={paymentMethodError}
              submitButtonText={"Close"}
              onSubmit={() => {
                setPaymentMethodError(null);
              }}
              submitButtonType={ButtonStyleType.NORMAL}
            />
          ) : (
            <></>
          )}

          {showPaymentMethodModal ? (
            <Modal
              title={`Add Payment Method`}
              onSubmit={async () => {
                if (!formRef.current) {
                  return;
                }
                setModalError(null);
                setIsModalSubmitButtonLoading(true);
                formRef.current.click();
              }}
              isLoading={isModalSubmitButtonLoading}
              disableSubmitButton={isModalLoading || !setupIntent || !stripe}
              onClose={() => {
                setShowPaymentMethodModal(false);
              }}
              submitButtonText={`Save payment method`}
              error={modalError || ""}
              isBodyLoading={isModalLoading}
              submitButtonType={ButtonType.Submit}
            >
              {setupIntent && stripe ? (
                <Elements
                  stripe={stripe}
                  options={{
                    // passing the client secret obtained in step 3
                    clientSecret: setupIntent,
                    appearance: {
                      theme: theme === Theme.Dark ? "night" : "stripe",
                      variables:
                        theme === Theme.Dark
                          ? {
                              colorBackground: "#111827",
                              colorText: "#f8fafc",
                              colorTextSecondary: "#cbd5e1",
                              colorPrimary: "#818cf8",
                              colorDanger: "#f87171",
                              colorIcon: "#cbd5e1",
                              colorIconTab: "#94a3b8",
                              colorIconTabSelected: "#a5b4fc",
                              colorIconTabHover: "#e2e8f0",
                            }
                          : {},
                    },
                  }}
                >
                  <CheckoutForm
                    onSuccess={async (paymentMethodId: string | null) => {
                      if (paymentMethodId) {
                        /*
                         * A customer adds a card because they want it charged
                         * - typically replacing one that is declining. Make
                         * it the default before re-listing so the table shows
                         * it as such.
                         */
                        try {
                          await setDefaultPaymentMethod(paymentMethodId);
                        } catch (err) {
                          // The card is saved either way; say what did not happen.
                          setPaymentMethodError(
                            getSavedButNotDefaultMessage(err),
                          );
                        }
                      }
                      setIsModalSubmitButtonLoading(false);
                      await fetchPaymentMethodsCount();
                      refreshPaymentMethodsTable();
                      setShowPaymentMethodModal(false);
                    }}
                    onError={(errorMessage: string) => {
                      setModalError(errorMessage);
                      setIsModalSubmitButtonLoading(false);
                    }}
                    formRef={formRef}
                  />
                </Elements>
              ) : (
                <></>
              )}
              {!modalError && !setupIntent && !stripe ? (
                <p>{translator.translateText("Loading...")}</p>
              ) : (
                <></>
              )}
            </Modal>
          ) : (
            <></>
          )}

          {BILLING_ENABLED ? <TelemetrySpendingGuardrailsCard /> : <></>}

          <AdvancedPageSection
            description="Billing address, invoice delivery email, and account balance."
            items={[
              foldedSectionItem("Business Details / Billing Address", {
                isSet: hasBusinessDetails,
              }),
              ...(balance < 0 && !billingMarketplace
                ? [
                    foldedSectionItem("Customer Balance", {
                      isSet: true,
                      value: formatReaderDollars(-balance, {
                        decimals: Number.isInteger(balance) ? 0 : 2,
                        english: `$${balance * -1}`,
                      }),
                    }),
                  ]
                : []),
            ]}
            dataTestId="billing-more-settings"
          >
            <CardModelDetail<Project>
              name="Business Details"
              cardProps={{
                title: "Business Details / Billing Address",
                description:
                  "Enter your business legal name, address and optional tax info. This will appear on your invoices.",
              }}
              isEditable={true}
              editButtonText={"Update"}
              onSaveSuccess={(project: Project) => {
                setHasBusinessDetails(
                  Boolean(
                    project.businessDetails ||
                      project.businessDetailsCountry ||
                      project.financeAccountingEmail,
                  ),
                );
              }}
              formSteps={[
                { title: "Billing Address", id: "billing-address" },
                { title: "Invoices", id: "invoices" },
              ]}
              formFields={[
                {
                  field: {
                    businessDetails: true,
                  },
                  title: "Business Details / Billing Address",
                  stepId: "billing-address",
                  description:
                    "This information will appear on invoices. Include company legal name, address, and tax / VAT ID if applicable.",
                  required: false,
                  fieldType: FormFieldSchemaType.LongText,
                  validation: {
                    maxLength: 10000,
                  },
                },
                {
                  field: {
                    businessDetailsCountry: true,
                  },
                  title: "Country",
                  stepId: "billing-address",
                  description:
                    "Required by Stripe. Select your billing country.",
                  required: false,
                  placeholder: "Select Country",
                  fieldType: FormFieldSchemaType.Dropdown,
                  dropdownOptions: Countries,
                },
                {
                  field: {
                    financeAccountingEmail: true,
                  },
                  title: "Finance / Accounting Email",
                  stepId: "invoices",
                  description:
                    "Invoices, receipts and billing notifications will be sent here (optional). Separate multiple emails with a comma.",
                  required: false,
                  placeholder:
                    "finance@yourcompany.com, accounting@yourcompany.com",
                  fieldType: FormFieldSchemaType.Text,
                  validation: {
                    minLength: 3,
                    maxLength: 500,
                  },
                  customValidation: (
                    values: FormValues<Project>,
                  ): string | null => {
                    const raw: string =
                      typeof values.financeAccountingEmail === "string"
                        ? values.financeAccountingEmail
                        : "";
                    if (!raw.trim()) {
                      return null;
                    }
                    if (!Email.isValidList(raw)) {
                      return translator.translateTemplate(
                        "Enter one or more valid emails separated by a comma.",
                      );
                    }
                    return null;
                  },
                },
                {
                  field: {
                    sendInvoicesByEmail: true,
                  },
                  title: "Send Invoices by Email",
                  stepId: "invoices",
                  description:
                    "When enabled, invoices will be automatically sent to the finance/accounting email when they are generated.",
                  required: false,
                  fieldType: FormFieldSchemaType.Toggle,
                },
              ]}
              modelDetailProps={{
                modelType: Project,
                id: "model-detail-project-business-details",
                onItemLoaded: (project: Project) => {
                  setHasBusinessDetails(
                    Boolean(
                      project.businessDetails ||
                        project.businessDetailsCountry ||
                        project.financeAccountingEmail,
                    ),
                  );
                },
                fields: [
                  {
                    field: {
                      businessDetails: true,
                    },
                    title: "Business Details / Billing Address",
                    placeholder: "No business details added yet.",
                    fieldType: FieldType.LongText,
                  },
                  {
                    field: {
                      businessDetailsCountry: true,
                    },
                    title: "Country",
                    placeholder: "No country details added yet.",
                    fieldType: FieldType.Text,
                  },
                  {
                    field: {
                      financeAccountingEmail: true,
                    },
                    title: "Finance / Accounting Email",
                    placeholder: "No finance / accounting email added yet.",
                    fieldType: FieldType.Text,
                  },
                  {
                    field: {
                      sendInvoicesByEmail: true,
                    },
                    title: "Send Invoices by Email",
                    placeholder: "Disabled",
                    fieldType: FieldType.Boolean,
                  },
                ],
                modelId: ProjectUtil.getCurrentProjectId()!,
              }}
            />

            {balance < 0 && !billingMarketplace ? (
              <Card
                title="Customer Balance"
                description={translator.translateTemplate(
                  "Your current customer balance is ${{balance}}. This balance will be applied to your next invoice.",
                  { balance: balance * -1 },
                )}
              />
            ) : (
              <></>
            )}
          </AdvancedPageSection>

          {billingMarketplace && (
            <Card
              title={`Cancel Plan`}
              description={translator.translateTemplate(
                "To cancel, cancel your OneUptime purchase on {{marketplace}}. The project stops being billed when the purchase ends.",
                {
                  marketplace:
                    CloudMarketplaceUtil.getDisplayName(billingMarketplace),
                },
              )}
            />
          )}

          {!reseller && !billingMarketplace && !endedMarketplace && (
            <CancelPlanCard
              plans={SubscriptionPlan.getSubscriptionPlans(getAllEnvVars())}
              currentPlanId={currentPlanId}
              freePlanStopNote={getFreePlanStopNote()}
              lockedReason={getBillingActionLockedReason(getChangePlanGate())}
              onBeforeSwitch={() => {
                if (paymentMethodsCount === 0) {
                  setShowNoPaymentMethodModal(true);
                  return false;
                }
                return true;
              }}
              onSwitch={switchToPlan}
            />
          )}

          {reseller && (
            <Card
              title={`Cancel Plan`}
              description={translator.translateTemplate(
                "If you would like to cancel the plan or delete the project, please contact {{reseller}} at {{contact}}",
                {
                  reseller: reseller.name || "",
                  contact: reseller.description || "",
                },
              )}
            />
          )}
        </div>
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default Settings;
