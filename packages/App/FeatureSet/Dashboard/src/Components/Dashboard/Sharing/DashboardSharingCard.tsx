import Dashboard from "Common/Models/DatabaseModels/Dashboard";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import Route from "Common/Types/API/Route";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import {
  DASHBOARD_ACCESS_CHOICES,
  DASHBOARD_MASTER_PASSWORD_COLUMN,
  DashboardAccess,
  DashboardAccessState,
  getDashboardAccess,
  getDashboardAccessChanges,
  getDashboardAccessStateAfter,
  isDashboardLockedWithoutPassword,
} from "Common/Types/Dashboard/DashboardAccess";
import HashedString from "Common/Types/HashedString";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ChoiceRows, {
  ChoiceRowOption,
  getChoicePlanLeftoverText,
} from "Common/UI/Components/ChoiceRows/ChoiceRows";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import BasicFormModal from "Common/UI/Components/FormModal/BasicFormModal";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Icon from "Common/UI/Components/Icon/Icon";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import { getPlanNeededToWriteColumn } from "Common/UI/Components/ModelSwitch/ModelSwitchUtil";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionGate, {
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  ReactNode,
  useEffect,
  useRef,
  useState,
} from "react";
import {
  DASHBOARD_ACCESS_CHOICE_COPY,
  DASHBOARD_ACCESS_GATED_COLUMNS,
  DASHBOARD_EXAMPLE_DOMAIN,
  DASHBOARD_PUBLIC_LINK_TEST_ID,
  DASHBOARD_SHARING_CARD_TEST_ID,
  DASHBOARD_SHARING_CHANGE_PASSWORD_TEST_ID,
  DASHBOARD_SHARING_COMPATIBILITY_WARNING_TEST_ID,
  DASHBOARD_SHARING_DIALOG_COMPATIBILITY_WARNING_TEST_ID,
  DASHBOARD_SHARING_LOCKED_TEST_ID,
  DASHBOARD_SHARING_PLAN_LEFTOVER_TEST_ID,
  DASHBOARD_SHARING_SET_PASSWORD_TEST_ID,
  DASHBOARD_SHARING_SIGN_IN_TEST_ID,
  DashboardAccessConfirmationCopy,
  DashboardSharingCopy,
  getDashboardAccessChoiceTestId,
  getDashboardAccessConfirmationCopy,
  getDashboardAccessSelect,
  getDashboardAccessState,
  getPlanNeededForDashboardAccess,
  getPlanNeededToComeBackToDashboardAccess,
  isDashboardPasswordRequiredInDialog,
} from "./DashboardSharingCopy";
import {
  PublicDashboardIncompatibilityReason,
  PublicDashboardIncompatibleWidget,
  getPublicDashboardIncompatibleWidgets,
} from "Common/Utils/Dashboard/PublicDashboardCompatibility";
import { getWidgetTypeBadgeText } from "../Toolbar/WidgetCatalog";
import { getPublicDashboardUrl } from "./PublicDashboardUrl";
import { DASHBOARD_CUSTOM_DOMAINS } from "../../CustomDomain/CustomDomainKinds";
import PublicAddresses from "../../CustomDomain/PublicAddresses";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import { useCardRuledBodyClassName } from "Common/UI/Components/Card/CardSurface";

/*
 * "Who can view this dashboard", on a dashboard's Sharing page: only people
 * in this project, anyone with the link, anyone with the link and a
 * password, or only people who sign in - one choice (see
 * DashboardSharingCopy for why, and Common/Types/Dashboard/DashboardAccess
 * for the rule the server enforces). Under Only people who sign in, while
 * it is the choice: the ways to its Private Users and Single Sign-On
 * (#10250).
 *
 * - The checked choice is what the server enforces now, read from the
 *   dashboard.
 * - Picking another asks first, in a dialog that says what changes for
 *   visitors. A move to the password asks for the password in the same
 *   dialog when the dashboard has none, and offers to replace it when it
 *   has one. Confirming writes only the columns that change, then the
 *   choice says "Saved"; a refusal keeps the dialog open with the server's
 *   reason.
 * - Under the public choice in force: where visitors open it - its custom
 *   domains first, each live one a link that opens in a new tab with Copy
 *   link, each one not live yet saying why - then its public link on
 *   OneUptime's own domain (PublicAddresses, as on a status page's
 *   Overview).
 * - Under "Anyone with the link and a password", while it is the choice:
 *   Change Password - or, on a dashboard that asks for a password it does
 *   not have (the server lets nobody in then), why nobody can open it and
 *   Set Password.
 * - A choice the plan does not include shows the plan and cannot be picked
 *   (sharing a dashboard needs Growth on OneUptime Cloud; moving between
 *   the two public choices does not). Stopping never needs a plan: a
 *   dashboard a trial left public can always be made private again, and the
 *   dialog for that move says that sharing it again needs Growth. Someone
 *   who may not edit the dashboard sees the choices locked, with why - and
 *   can still copy the link.
 */

export interface ComponentProps {
  dashboardId: ObjectID;
}

/*
 * Whether the signed-in person may change who can view the dashboard: every
 * column a choice can write must allow it. The first one that does not
 * answers, with why.
 */
export const getDashboardSharingGate: (
  model: Dashboard,
) => PermissionGateResult = (model: Dashboard): PermissionGateResult => {
  let gate: PermissionGateResult = { isAllowed: true };

  for (const column of DASHBOARD_ACCESS_GATED_COLUMNS) {
    gate = PermissionGate.checkColumnUpdate(model, column);

    if (!gate.isAllowed) {
      return gate;
    }
  }

  return gate;
};

// The password a form handed back: BasicForm wraps a password in a HashedString.
const getEnteredPassword: (value: unknown) => string = (
  value: unknown,
): string => {
  if (value instanceof HashedString) {
    return value.toString();
  }

  return typeof value === "string" ? value : "";
};

interface PasswordFormData {
  password: string | HashedString;
}

// The password dialog opened from under the password choice.
enum PasswordDialog {
  // The dashboard asks for a password it does not have.
  Set = "Set",
  // It has one.
  Change = "Change",
}

const DashboardSharingCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const ruledBodyClassName: string = useCardRuledBodyClassName();
  const translator: Translator = useTranslator();

  // A fixed English sentence in the reader's language.
  const translate: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  const [state, setState] = useState<DashboardAccessState | null>(null);
  const [incompatibleWidgets, setIncompatibleWidgets] = useState<
    Array<PublicDashboardIncompatibleWidget>
  >([]);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  // The choice its dialog is asking about.
  const [pending, setPending] = useState<DashboardAccess | null>(null);
  const [passwordDialog, setPasswordDialog] = useState<PasswordDialog | null>(
    null,
  );
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [saveError, setSaveError] = useState<string>("");
  // The choice saved last, which says "Saved".
  const [saved, setSaved] = useState<DashboardAccess | null>(null);

  // Set at once: a second press before the dialog locks must not save twice.
  const isSavingRef: MutableRefObject<boolean> = useRef<boolean>(false);

  // Bumped by every read: an answer for an older one is dropped.
  const readRef: MutableRefObject<number> = useRef<number>(0);

  const dashboardIdString: string = props.dashboardId.toString();
  const model: Dashboard = new Dashboard();

  /*
   * The plan a column needs for the value a move writes to it: none to put
   * isPublicDashboard back to its default (private), on any plan.
   */
  const getPlanNeeded: (column: string, value: unknown) => PlanType | null = (
    column: string,
    value: unknown,
  ): PlanType | null => {
    return getPlanNeededToWriteColumn(model, column, value);
  };

  const fetchDashboard: () => Promise<void> = async (): Promise<void> => {
    const read: number = readRef.current + 1;
    readRef.current = read;

    setIsLoading(true);
    setError("");

    try {
      const item: Dashboard | null = await ModelAPI.getItem<Dashboard>({
        modelType: Dashboard,
        id: props.dashboardId,
        select: {
          ...getDashboardAccessSelect(),
          dashboardViewConfig: true,
        },
      });

      if (read !== readRef.current) {
        return;
      }

      if (!item) {
        setState(null);
        setIncompatibleWidgets([]);
        setError(translate(DashboardSharingCopy.notFound));
      } else {
        setState(getDashboardAccessState(item));
        setIncompatibleWidgets(
          getPublicDashboardIncompatibleWidgets(item.dashboardViewConfig),
        );
      }
    } catch (err) {
      if (read !== readRef.current) {
        return;
      }

      setState(null);
      setIncompatibleWidgets([]);
      setError(API.getFriendlyMessage(err));
    }

    setIsLoading(false);
  };

  useEffect(() => {
    setPending(null);
    setPasswordDialog(null);
    setSaved(null);
    void fetchDashboard();
  }, [dashboardIdString]);

  /*
   * Writes a choice: only the columns that change, and the password when one
   * was entered. The dialog stays open, with why, when the server refuses.
   */
  const save: (data: {
    to: DashboardAccess;
    password: string;
  }) => Promise<void> = async (data: {
    to: DashboardAccess;
    password: string;
  }): Promise<void> => {
    if (!state || isSavingRef.current) {
      return;
    }

    isSavingRef.current = true;
    setIsSaving(true);
    setSaveError("");

    const changes: JSONObject = {
      ...getDashboardAccessChanges({ from: state, to: data.to }),
    };

    if (data.password) {
      changes[DASHBOARD_MASTER_PASSWORD_COLUMN] = new HashedString(
        data.password,
        false,
      ).toJSON();
    }

    try {
      if (Object.keys(changes).length > 0) {
        await ModelAPI.updateById<Dashboard>({
          modelType: Dashboard,
          id: props.dashboardId,
          data: JSONFunctions.serialize(changes),
        });
      }

      setState(
        getDashboardAccessStateAfter({
          from: state,
          to: data.to,
          isPasswordEntered: Boolean(data.password),
        }),
      );
      setPending(null);
      setPasswordDialog(null);
      setSaved(data.to);
    } catch (err) {
      setSaveError(API.getFriendlyMessage(err));
    }

    isSavingRef.current = false;
    setIsSaving(false);
  };

  const closeDialog: () => void = (): void => {
    if (isSavingRef.current) {
      return;
    }

    setPending(null);
    setPasswordDialog(null);
    setSaveError("");
  };

  /*
   * Where visitors open the dashboard: its custom domains first, each live
   * one to open and copy, each one not live yet saying why - then its public
   * link on OneUptime's own domain, drawn as a status page's Overview draws
   * its addresses (PublicAddresses).
   */
  const getPublicLink: () => ReactElement = (): ReactElement => {
    return (
      <div data-testid={DASHBOARD_PUBLIC_LINK_TEST_ID}>
        <PublicAddresses
          kind={DASHBOARD_CUSTOM_DOMAINS}
          parentId={props.dashboardId}
          oneUptimeUrl={getPublicDashboardUrl(props.dashboardId)}
          customDomainsRoute={RouteUtil.populateRouteParams(
            RouteMap[PageMap.DASHBOARD_VIEW_CUSTOM_DOMAINS] as Route,
            { modelId: props.dashboardId },
          )}
          exampleDomain={DASHBOARD_EXAMPLE_DOMAIN}
        />
      </div>
    );
  };

  /*
   * Under Only people who sign in, while it is the choice: the ways to who
   * signs in - the dashboard's private users, and its single sign-on.
   */
  const getSignInDetails: () => ReactElement = (): ReactElement => {
    return (
      <div
        className="space-y-2"
        data-testid={DASHBOARD_SHARING_SIGN_IN_TEST_ID}
      >
        <p>{translate(DashboardSharingCopy.signInManage)}</p>
        <div className="flex flex-wrap gap-2">
          <Button
            title={DashboardSharingCopy.privateUsers}
            buttonStyle={ButtonStyleType.NORMAL}
            buttonSize={ButtonSize.Small}
            icon={IconProp.User}
            dataTestId={`${DASHBOARD_SHARING_SIGN_IN_TEST_ID}-private-users`}
            onClick={() => {
              Navigation.navigate(
                RouteUtil.populateRouteParams(
                  RouteMap[PageMap.DASHBOARD_VIEW_PRIVATE_USERS] as Route,
                  { modelId: props.dashboardId },
                ),
              );
            }}
          />
          <Button
            title={DashboardSharingCopy.singleSignOn}
            buttonStyle={ButtonStyleType.NORMAL}
            buttonSize={ButtonSize.Small}
            icon={IconProp.Lock}
            dataTestId={`${DASHBOARD_SHARING_SIGN_IN_TEST_ID}-single-sign-on`}
            onClick={() => {
              Navigation.navigate(
                RouteUtil.populateRouteParams(
                  RouteMap[PageMap.DASHBOARD_VIEW_SINGLE_SIGN_ON] as Route,
                  { modelId: props.dashboardId },
                ),
              );
            }}
          />
        </div>
      </div>
    );
  };

  // Under the password choice, while it is the choice.
  const getPasswordDetails: (data: {
    gate: PermissionGateResult;
    isLocked: boolean;
  }) => ReactElement = (data: {
    gate: PermissionGateResult;
    isLocked: boolean;
  }): ReactElement => {
    const isDisabled: boolean = !data.gate.isAllowed || isSaving;

    if (data.isLocked) {
      return (
        <div className="space-y-2">
          <div
            className="flex items-start gap-2 text-amber-700"
            data-testid={DASHBOARD_SHARING_LOCKED_TEST_ID}
          >
            <Icon
              icon={IconProp.Alert}
              className="mt-0.5 h-4 w-4 flex-shrink-0"
            />
            <p>{translate(DashboardSharingCopy.lockedWithoutPassword)}</p>
          </div>
          <div>
            <Button
              title={DashboardSharingCopy.setPassword}
              buttonStyle={ButtonStyleType.PRIMARY}
              buttonSize={ButtonSize.Small}
              icon={IconProp.Lock}
              disabled={isDisabled}
              tooltip={data.gate.disabledReason}
              dataTestId={DASHBOARD_SHARING_SET_PASSWORD_TEST_ID}
              onClick={() => {
                setSaveError("");
                setSaved(null);
                setPasswordDialog(PasswordDialog.Set);
              }}
            />
          </div>
        </div>
      );
    }

    return (
      <div>
        <Button
          title={DashboardSharingCopy.changePassword}
          buttonStyle={ButtonStyleType.NORMAL}
          buttonSize={ButtonSize.Small}
          icon={IconProp.Lock}
          disabled={isDisabled}
          tooltip={data.gate.disabledReason}
          dataTestId={DASHBOARD_SHARING_CHANGE_PASSWORD_TEST_ID}
          onClick={() => {
            setSaveError("");
            setSaved(null);
            setPasswordDialog(PasswordDialog.Change);
          }}
        />
      </div>
    );
  };

  const getCompatibilityReasonText: (
    reason: PublicDashboardIncompatibilityReason,
  ) => string = (reason: PublicDashboardIncompatibilityReason): string => {
    if (reason === "external_data_source") {
      return translate(
        DashboardSharingCopy.compatibilityReasonExternalDataSource,
      );
    }

    if (reason === "unknown_widget_type") {
      return translate(DashboardSharingCopy.compatibilityReasonUnknown);
    }

    return translate(DashboardSharingCopy.compatibilityReasonUndrawn);
  };

  const getCompatibilityWarning: (testId: string) => ReactElement | null = (
    testId: string,
  ): ReactElement | null => {
    if (incompatibleWidgets.length === 0) {
      return null;
    }

    return (
      <div
        className="rounded-lg border border-amber-200 bg-amber-50 p-3.5 text-amber-900"
        data-testid={testId}
        role="status"
      >
        <div className="flex items-start gap-2.5">
          <Icon
            icon={IconProp.Alert}
            className="mt-0.5 h-4 w-4 flex-shrink-0 text-amber-700"
          />
          <div className="min-w-0 space-y-1.5 text-xs">
            <p className="font-semibold text-amber-900">
              {translate(DashboardSharingCopy.compatibilityWarningTitle)}
            </p>
            <p className="text-amber-800">
              {translate(DashboardSharingCopy.compatibilityWarningDescription)}
            </p>
            <ul className="list-disc space-y-1 ps-4 text-amber-900">
              {incompatibleWidgets.map(
                (widget: PublicDashboardIncompatibleWidget) => {
                  const typeLabel: string =
                    getWidgetTypeBadgeText(widget.componentType, translator) ||
                    widget.componentType;
                  const widgetLabel: string = widget.title
                    ? `${widget.title} (${typeLabel})`
                    : typeLabel;
                  return (
                    <li key={widget.componentId} className="break-words">
                      <span className="font-medium" dir="auto">
                        {widgetLabel}
                      </span>
                      {" — "}
                      <span className="text-amber-800">
                        {getCompatibilityReasonText(widget.reason)}
                      </span>
                    </li>
                  );
                },
              )}
            </ul>
          </div>
        </div>
      </div>
    );
  };

  const getBody: () => ReactElement = (): ReactElement => {
    if (isLoading) {
      return <DetailListSkeleton fields={2} columns={1} />;
    }

    if (error || !state) {
      return (
        <ErrorMessage
          message={error}
          onRefreshClick={() => {
            void fetchDashboard();
          }}
        />
      );
    }

    const current: DashboardAccess = getDashboardAccess(state);

    /*
     * Locked for someone who may not change every column a choice can
     * write (the record's update permission, then each column's own, as the
     * server checks them).
     */
    const gate: PermissionGateResult = getDashboardSharingGate(model);

    const options: Array<ChoiceRowOption<DashboardAccess>> =
      DASHBOARD_ACCESS_CHOICES.map(
        (access: DashboardAccess): ChoiceRowOption<DashboardAccess> => {
          const isCurrent: boolean = access === current;

          const planNeeded: PlanType | null = isCurrent
            ? null
            : getPlanNeededForDashboardAccess({
                from: state,
                to: access,
                getPlanNeeded: getPlanNeeded,
              });

          let details: ReactNode = undefined;

          if (isCurrent && access !== DashboardAccess.ProjectOnly) {
            details = (
              <div className="space-y-3">
                {getPublicLink()}
                {access === DashboardAccess.AnyoneWithPassword ? (
                  getPasswordDetails({
                    gate,
                    isLocked: isDashboardLockedWithoutPassword(state),
                  })
                ) : (
                  <></>
                )}
                {access === DashboardAccess.SignIn ? getSignInDetails() : <></>}
              </div>
            );
          }

          return {
            value: access,
            title: DASHBOARD_ACCESS_CHOICE_COPY[access].title,
            description: DASHBOARD_ACCESS_CHOICE_COPY[access].description,
            planNeeded,
            details,
            dataTestId: getDashboardAccessChoiceTestId(access),
          };
        },
      );

    return (
      /*
       * Full-bleed rows, ruled like the card's own header rule, as on a
       * status page's "Who can see this status page" card.
       */
      <div className="space-y-4">
        {getCompatibilityWarning(
          DASHBOARD_SHARING_COMPATIBILITY_WARNING_TEST_ID,
        )}
        <div className={ruledBodyClassName}>
          <ChoiceRows<DashboardAccess>
            value={pending || current}
            options={options}
            onPick={(access: DashboardAccess) => {
              setSaveError("");
              setSaved(null);
              setPending(access);
            }}
            isLocked={Boolean(pending) || Boolean(passwordDialog) || isSaving}
            lockedReason={gate.isAllowed ? undefined : gate.disabledReason}
            isLockedReasonTranslated={true}
            status={
              saved === current && !pending && !passwordDialog ? (
                <span className="inline-flex items-center gap-1 text-emerald-700">
                  <Icon icon={IconProp.Check} className="h-4 w-4" />
                  {translate("Saved")}
                </span>
              ) : undefined
            }
            ariaLabel={DashboardSharingCopy.cardTitle}
            dataTestId={`${DASHBOARD_SHARING_CARD_TEST_ID}-choices`}
          />
        </div>
      </div>
    );
  };

  const getDialog: () => ReactElement | null = (): ReactElement | null => {
    if (!state) {
      return null;
    }

    if (passwordDialog) {
      const isSetting: boolean = passwordDialog === PasswordDialog.Set;

      return (
        <BasicFormModal<PasswordFormData>
          title={
            isSetting
              ? DashboardSharingCopy.setPassword
              : DashboardSharingCopy.changePassword
          }
          description={
            isSetting
              ? DashboardSharingCopy.setPasswordDescription
              : DashboardSharingCopy.changePasswordDescription
          }
          submitButtonText={
            isSetting
              ? DashboardSharingCopy.setPassword
              : DashboardSharingCopy.changePassword
          }
          isLoading={isSaving}
          error={saveError || undefined}
          onClose={closeDialog}
          onSubmit={(values: PasswordFormData) => {
            void save({
              to: DashboardAccess.AnyoneWithPassword,
              password: getEnteredPassword(values.password),
            });
          }}
          formProps={{
            name: isSetting
              ? "Dashboard > Sharing > Set Password"
              : "Dashboard > Sharing > Change Password",
            fields: [
              {
                field: { password: true },
                title: isSetting
                  ? DashboardSharingCopy.passwordFieldTitle
                  : DashboardSharingCopy.newPasswordFieldTitle,
                fieldType: FormFieldSchemaType.Password,
                required: true,
                placeholder: DashboardSharingCopy.passwordPlaceholder,
                disableSpellCheck: true,
              },
            ],
          }}
        />
      );
    }

    if (!pending) {
      return null;
    }

    const copy: DashboardAccessConfirmationCopy =
      getDashboardAccessConfirmationCopy({
        from: getDashboardAccess(state),
        to: pending,
      });

    if (pending === DashboardAccess.AnyoneWithPassword) {
      const isPasswordRequired: boolean = isDashboardPasswordRequiredInDialog({
        from: state,
        to: pending,
      });

      return (
        <BasicFormModal<PasswordFormData>
          title={copy.title}
          description={copy.description}
          submitButtonText={copy.submitButtonText}
          isLoading={isSaving}
          error={saveError || undefined}
          onClose={closeDialog}
          onSubmit={(values: PasswordFormData) => {
            void save({
              to: DashboardAccess.AnyoneWithPassword,
              password: getEnteredPassword(values.password),
            });
          }}
          formProps={{
            name: "Dashboard > Sharing > Require Password",
            fields: [
              {
                field: { password: true },
                title: isPasswordRequired
                  ? DashboardSharingCopy.passwordFieldTitle
                  : DashboardSharingCopy.newPasswordFieldTitle,
                ...(isPasswordRequired
                  ? {}
                  : {
                      description: DashboardSharingCopy.keepPasswordDescription,
                    }),
                fieldType: FormFieldSchemaType.Password,
                required: isPasswordRequired,
                placeholder: DashboardSharingCopy.passwordPlaceholder,
                disableSpellCheck: true,
              },
            ],
          }}
        />
      );
    }

    /*
     * Leaving a choice the plan does not include (a trial left the
     * dashboard public): the move needs no plan, coming back does - said
     * before it is saved.
     */
    const planToComeBack: PlanType | null =
      getPlanNeededToComeBackToDashboardAccess({
        from: state,
        to: pending,
        getPlanNeeded: getPlanNeeded,
      });

    return (
      <ConfirmModal
        title={copy.title}
        description={
          <div className="space-y-3">
            <p>{translate(copy.description)}</p>
            {pending !== DashboardAccess.ProjectOnly
              ? getCompatibilityWarning(
                  DASHBOARD_SHARING_DIALOG_COMPATIBILITY_WARNING_TEST_ID,
                )
              : null}
            {planToComeBack ? (
              <p data-testid={DASHBOARD_SHARING_PLAN_LEFTOVER_TEST_ID}>
                {getChoicePlanLeftoverText(translator, {
                  choiceTitle:
                    DASHBOARD_ACCESS_CHOICE_COPY[getDashboardAccess(state)]
                      .title,
                  planNeeded: planToComeBack,
                })}
              </p>
            ) : (
              <></>
            )}
          </div>
        }
        submitButtonText={copy.submitButtonText}
        submitButtonType={ButtonStyleType.PRIMARY}
        isLoading={isSaving}
        error={saveError || undefined}
        onClose={closeDialog}
        onSubmit={() => {
          void save({ to: pending, password: "" });
        }}
      />
    );
  };

  return (
    <>
      <Card
        title={DashboardSharingCopy.cardTitle}
        description={DashboardSharingCopy.cardDescription}
      >
        <div data-testid={DASHBOARD_SHARING_CARD_TEST_ID}>{getBody()}</div>
      </Card>
      {getDialog()}
    </>
  );
};

export default DashboardSharingCard;
