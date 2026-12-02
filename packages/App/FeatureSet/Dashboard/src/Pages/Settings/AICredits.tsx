import ProjectUtil from "Common/UI/Utils/Project";
import PageComponentProps from "../PageComponentProps";
import {
  getAddToBalanceAmountDescription,
  getCurrentProjectBillingMarketplace,
  getMarketplaceBalanceCardDescription,
  getProjectBalanceAccess,
  getProjectBalanceCardDescription,
  getRechargeBalanceButtons,
  isPaymentMethodNeededFirst,
  ProjectBalanceAccess,
} from "../../Components/ProjectBalance/ProjectBalanceAccess";
import CloudMarketplace from "Common/Types/Marketplace/CloudMarketplace";
import AddPaymentMethodFirstModal from "../../Components/ProjectBalance/AddPaymentMethodFirstModal";
import AutoRechargeFailedNotice from "../../Components/ProjectBalance/AutoRechargeFailedNotice";
import {
  ProjectPaymentMethodsState,
  useProjectPaymentMethods,
} from "../../Utils/ProjectPaymentMethods";
import AutoRechargeCard from "../../Components/ProjectBalance/AutoRechargeCard";
import {
  ADD_TO_BALANCE_AMOUNT_TITLE,
  ADD_TO_BALANCE_TITLE,
  CURRENT_BALANCE_ROW_TITLE,
} from "../../Components/ProjectBalance/ProjectBalanceCopy";
import {
  getProjectColumnsEditGate,
  ProjectColumnsEditGate,
} from "./ProjectColumnEditGate";
import {
  PROJECT_BALANCE_AUTO_RECHARGE_COLUMNS,
  ProjectBalanceType,
} from "Common/Utils/Project/ProjectBalance";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import FieldType from "Common/UI/Components/Types/FieldType";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import Toast from "Common/UI/Utils/Toast";
import Project from "Common/Models/DatabaseModels/Project";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useState,
} from "react";

/*
 * Project Settings -> AI -> AI Credits (listed only where billing is on): the
 * balance OneUptime AI is paid from on the OneUptime-hosted provider, and
 * its Auto Recharge.
 *
 * Only a project owner or someone with Manage Billing may add AI credits or
 * change Auto Recharge (Common/Utils/Project/ProjectBalance). So the balance
 * card asks them to add to it and offers the button; everyone else is
 * told who can, and the button stays locked, saying why - it used to open a
 * form whose save the server then refused. Auto Recharge's Edit is gated on
 * its own columns rather than the Project table's wider update list, for
 * the same reason.
 *
 * When Auto Recharge's last charge failed, the page says so first
 * (AutoRechargeFailedNotice), with what to do or who can.
 *
 * On a project known to have no payment method, and no cloud marketplace
 * billing it, Add to Balance says a payment method is needed first, and
 * where it is added, before it asks for an amount (AddPaymentMethodFirstModal,
 * #11053).
 */
const AIBillingSettings: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [showRechargeBalanceModal, setShowRechargeBalanceModal] =
    useState<boolean>(false);
  const [isRechargeBalanceLoading, setIsRechargeBalanceLoading] =
    useState<boolean>(false);
  const [rechargeBalanceError, setRechargeBalanceError] = useState<
    string | null
  >(null);
  // Add to Balance pressed on a project with no payment method (#11053).
  const [showAddPaymentMethodFirst, setShowAddPaymentMethodFirst] =
    useState<boolean>(false);
  // Saving Auto Recharge tries the card at once: ask again whether it failed.
  const [autoRechargeSaves, setAutoRechargeSaves] = useState<number>(0);
  const [balanceRefresher, setBalanceRefresher] = useState<boolean>(false);

  /*
   * Read on every render rather than remembered: the permission snapshot
   * arrives on a response header, and may land after the first paint.
   */
  const balanceAccess: ProjectBalanceAccess = getProjectBalanceAccess(
    ProjectBalanceType.AI,
  );
  // A project a cloud marketplace bills has no card: its recharges go there.
  const billingMarketplace: CloudMarketplace | null =
    getCurrentProjectBillingMarketplace();
  // Whether the project has a payment method, once counted (no request here).
  const paymentMethods: ProjectPaymentMethodsState = useProjectPaymentMethods();
  const autoRechargeGate: ProjectColumnsEditGate = getProjectColumnsEditGate({
    fields: [...PROJECT_BALANCE_AUTO_RECHARGE_COLUMNS[ProjectBalanceType.AI]],
    buttonTitle: "Edit Auto Recharge",
  });

  return (
    <Fragment>
      <AutoRechargeFailedNotice
        balance={ProjectBalanceType.AI}
        access={balanceAccess}
        refreshKey={autoRechargeSaves}
      />

      {/* Current Balance */}
      <CardModelDetail
        name="Current Balance"
        refresher={balanceRefresher}
        cardProps={{
          title: "Current Balance",
          description: billingMarketplace
            ? getMarketplaceBalanceCardDescription({
                balance: ProjectBalanceType.AI,
                access: balanceAccess,
                marketplace: billingMarketplace,
                translator: translator,
              })
            : getProjectBalanceCardDescription(
                ProjectBalanceType.AI,
                balanceAccess,
              ),
          buttons: getRechargeBalanceButtons({
            access: balanceAccess,
            translator: translator,
            onRecharge: () => {
              // No payment method yet: say so before asking for an amount.
              if (
                isPaymentMethodNeededFirst({
                  paymentMethods: paymentMethods,
                  marketplace: billingMarketplace,
                })
              ) {
                setShowAddPaymentMethodFirst(true);
                return;
              }

              setShowRechargeBalanceModal(true);
              setRechargeBalanceError(null);
              setIsRechargeBalanceLoading(false);
            },
          }),
        }}
        isEditable={false}
        modelDetailProps={{
          modelType: Project,
          id: "ai-current-balance",
          fields: [
            {
              field: {
                aiCurrentBalanceInUSDCents: true,
              },
              fieldType: FieldType.USDCents,
              // The card's description says what the balance pays for.
              title: CURRENT_BALANCE_ROW_TITLE,
              placeholder: "0 USD",
            },
          ],
          modelId: ProjectUtil.getCurrentProjectId()!,
        }}
      />

      {/*
       * Enable AI moved to Project Settings → AI → AI Features
       * (Pages/Settings/AIFeatures), which every install shows. This page is
       * listed only when billing is on, so it keeps the balance and recharge
       * settings alone.
       */}
      <AutoRechargeCard
        balance={ProjectBalanceType.AI}
        projectId={ProjectUtil.getCurrentProjectId()!}
        isEditable={autoRechargeGate.isEditable}
        lockedButtons={autoRechargeGate.lockedButtons}
        onSaveSuccess={() => {
          setAutoRechargeSaves(autoRechargeSaves + 1);
        }}
      />

      {showAddPaymentMethodFirst ? (
        <AddPaymentMethodFirstModal
          balance={ProjectBalanceType.AI}
          onClose={() => {
            setShowAddPaymentMethodFirst(false);
          }}
        />
      ) : (
        <></>
      )}

      {showRechargeBalanceModal ? (
        <BasicFormModal
          // One verb from the card's button to the dialog's (#7475).
          title={ADD_TO_BALANCE_TITLE}
          onClose={() => {
            setShowRechargeBalanceModal(false);
          }}
          isLoading={isRechargeBalanceLoading}
          submitButtonText={ADD_TO_BALANCE_TITLE}
          onSubmit={async (item: JSONObject) => {
            setIsRechargeBalanceLoading(true);
            try {
              const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
                await API.post({
                  url: URL.fromString(APP_API_URL.toString()).addRoute(
                    "/ai/recharge",
                  ),
                  data: {
                    amount: item["amount"],
                    projectId: ProjectUtil.getCurrentProjectId()!,
                  },
                });

              if (response.isFailure()) {
                setRechargeBalanceError(API.getFriendlyMessage(response));
                setIsRechargeBalanceLoading(false);
              } else {
                setIsRechargeBalanceLoading(false);
                setShowRechargeBalanceModal(false);
                setBalanceRefresher((prev: boolean) => {
                  return !prev;
                });
                setAutoRechargeSaves((prev: number) => {
                  return prev + 1;
                });
                Toast.success(translator.translateText("Saved") || "Saved");
              }
            } catch (e) {
              setRechargeBalanceError(API.getFriendlyMessage(e));
              setIsRechargeBalanceLoading(false);
            }
          }}
          formProps={{
            name: ADD_TO_BALANCE_TITLE,
            error: rechargeBalanceError || "",
            fields: [
              {
                title: ADD_TO_BALANCE_AMOUNT_TITLE,
                /*
                 * What the money is for - the AI credits - and where it is
                 * charged, in the reader's words already: an element, which
                 * the form's label draws as given.
                 */
                description: (
                  <>
                    {getAddToBalanceAmountDescription({
                      balance: ProjectBalanceType.AI,
                      marketplace: billingMarketplace,
                      translator: translator,
                    })}
                  </>
                ),
                field: {
                  amount: true,
                },
                placeholder: "100",
                required: true,
                validation: {
                  minValue: 20,
                  maxValue: 1000,
                },
                fieldType: FormFieldSchemaType.Number,
              },
            ],
          }}
        />
      ) : (
        <></>
      )}
    </Fragment>
  );
};

export default AIBillingSettings;
