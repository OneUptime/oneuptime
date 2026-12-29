import LabelsElement from "Common/UI/Components/Label/Labels";
import PageComponentProps from "../PageComponentProps";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import useBulkLabelActions from "Common/UI/Components/BulkUpdate/BulkLabelActions";
import useBulkOwnerActions from "Common/UI/Components/BulkUpdate/BulkOwnerActions";
import {
  SwitchActionsResult,
  useSwitchActions,
} from "Common/UI/Components/BulkUpdate/BulkSwitchActions";
import FieldType from "Common/UI/Components/Types/FieldType";
import Navigation from "Common/UI/Utils/Navigation";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import { ModelField } from "Common/UI/Components/Forms/ModelForm";
import {
  INCOMING_CALL_POLICIES_CARD_DESCRIPTION,
  INCOMING_CALL_POLICY_DOCS_PATH,
  getIncomingCallPolicyCreateFormFields,
} from "../../Components/IncomingCallPolicy/IncomingCallPolicyCreateForm";
import IncomingCallPolicy from "Common/Models/DatabaseModels/IncomingCallPolicy";
import IncomingCallPolicyPhoneNumber from "Common/Models/DatabaseModels/IncomingCallPolicyPhoneNumber";
import IncomingCallPolicyOwnerTeam from "Common/Models/DatabaseModels/IncomingCallPolicyOwnerTeam";
import IncomingCallPolicyOwnerUser from "Common/Models/DatabaseModels/IncomingCallPolicyOwnerUser";
import useRememberedFilters from "Common/UI/Hooks/useRememberedFilters";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useMemo,
  useRef,
  useState,
} from "react";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Pill from "Common/UI/Components/Pill/Pill";
import { Green } from "Common/Types/BrandColors";
import Icon from "Common/UI/Components/Icon/Icon";
import PhoneNumberText from "Common/UI/Components/PhoneNumber/PhoneNumberText";
import IconProp from "Common/Types/Icon/IconProp";
import OwnersCell from "../../Components/ResourceOwners/OwnersCell";
import useResourceOwners, {
  ResourceFacet,
  buildBooleanFacetQuery,
} from "../../Components/ResourceOwners/useResourceOwners";
import { FilterOperator } from "../../Components/ResourceOwners/FilterChipDropdown";
import ModelAPI, { type ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Includes from "Common/Types/BaseDatabase/Includes";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ProjectUtil from "Common/UI/Utils/Project";
import API from "Common/UI/Utils/API/API";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ObjectID from "Common/Types/ObjectID";
import {
  getCompactPhoneNumberSummary,
  getIncomingCallPolicyPhoneNumberText,
  groupIncomingCallPolicyPhoneNumbers,
  includeLegacyIncomingCallPolicyPhoneNumber,
  type CompactPhoneNumberSummary,
  type IncomingCallPolicyPhoneNumbersByPolicyId,
} from "../../Components/CallSMS/IncomingCallPolicyPhoneNumberUtil";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { getErrorInSentenceText } from "Common/UI/Utils/ErrorInSentence";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

/*
 * A row's Phone Numbers cell: the handset, the first number and "+2 more",
 * 8px apart in every language. Spaced by the row's gap, never space-x: a
 * number reads left to right in its own isolate (PhoneNumberText's
 * dir="ltr"), so the start margin space-x gives it is its left one, and on
 * a Persian or Arabic page the number touched the handset at its right
 * while "+2 more" stood 16px off.
 */
export const PHONE_NUMBER_LINE_CLASS_NAME: string =
  "flex items-center gap-2 min-w-0";

const IncomingCallPoliciesPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [phoneNumbersByPolicyId, setPhoneNumbersByPolicyId] =
    useState<IncomingCallPolicyPhoneNumbersByPolicyId>({});
  const [isLoadingPhoneNumbers, setIsLoadingPhoneNumbers] =
    useState<boolean>(false);
  const [phoneNumbersError, setPhoneNumbersError] = useState<string>("");
  const phoneNumberRequestId: React.MutableRefObject<number> =
    useRef<number>(0);

  const { bulkActions: labelBulkActions, modals: labelBulkActionModals } =
    useBulkLabelActions<IncomingCallPolicy>({ modelType: IncomingCallPolicy });

  const { bulkActions: ownerBulkActions, modals: ownerBulkActionModals } =
    useBulkOwnerActions<IncomingCallPolicy>({
      ownerUserModelType: IncomingCallPolicyOwnerUser,
      ownerTeamModelType: IncomingCallPolicyOwnerTeam,
      resourceIdField: "incomingCallPolicyId",
    });

  /*
   * Enable and Disable, as the list already filters by them: a disabled
   * policy answers its number with a short message and pages nobody.
   */
  const {
    bulkActions: switchBulkActions,
    rowActions: switchRowActions,
  }: SwitchActionsResult<IncomingCallPolicy> =
    useSwitchActions<IncomingCallPolicy>({
      modelType: IncomingCallPolicy,
      column: "isEnabled",
    });

  const incomingCallPolicyExtraFacets: Array<ResourceFacet> = [
    {
      key: "isEnabled",
      label: "Enabled",
      icon: IconProp.Power,
      isMultiSelect: false,
      options: [
        { value: "true", label: "Enabled" },
        { value: "false", label: "Disabled" },
      ],
      supportedOperators: ["is", "is_not"],
      toQueryValue: (
        values: Array<string>,
        operator: FilterOperator,
      ): unknown => {
        return buildBooleanFacetQuery(values, operator);
      },
    },
  ];

  // The list opens with the filters its reader last set on it (#16266).
  useRememberedFilters({ listKey: "incoming-call-policies-table" });

  const {
    getOwnersForResource,
    isLoadingOwners,
    onResourcesFetched,
    filterBar,
    emptyState: facetEmptyState,
    mergeFiltersIntoQuery,
    facetSaveState,
    restoreFacetState,
  } = useResourceOwners<IncomingCallPolicy>({
    persistKey: "incoming-call-policies-table",
    ownerUserModelType: IncomingCallPolicyOwnerUser,
    ownerTeamModelType: IncomingCallPolicyOwnerTeam,
    resourceIdField: "incomingCallPolicyId",
    showLabelsFacet: true,
    extraFacets: incomingCallPolicyExtraFacets,
  });

  /*
   * The name, with the description and the labels under More fields
   * (IncomingCallPolicyCreateForm.ts). Built once, not on every render.
   */
  const createFormFields: Array<ModelField<IncomingCallPolicy>> =
    useMemo((): Array<ModelField<IncomingCallPolicy>> => {
      return getIncomingCallPolicyCreateFormFields();
    }, []);

  const fetchPhoneNumbersForPolicies: (
    policies: Array<IncomingCallPolicy>,
  ) => Promise<void> = async (
    policies: Array<IncomingCallPolicy>,
  ): Promise<void> => {
    const requestId: number = ++phoneNumberRequestId.current;
    const policyIds: Array<ObjectID> = [];

    for (const policy of policies) {
      if (policy.id) {
        policyIds.push(policy.id);
      }
    }

    if (policyIds.length === 0) {
      setPhoneNumbersByPolicyId({});
      setPhoneNumbersError("");
      setIsLoadingPhoneNumbers(false);
      return;
    }

    try {
      setIsLoadingPhoneNumbers(true);
      setPhoneNumbersError("");

      const result: ListResult<IncomingCallPolicyPhoneNumber> =
        await ModelAPI.getList<IncomingCallPolicyPhoneNumber>({
          modelType: IncomingCallPolicyPhoneNumber,
          query: {
            projectId: ProjectUtil.getCurrentProjectId()!,
            incomingCallPolicyId: new Includes(policyIds),
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          select: {
            _id: true,
            incomingCallPolicyId: true,
            phoneNumber: true,
            callProviderPhoneNumberId: true,
            countryCode: true,
            areaCode: true,
            phoneNumberPurchasedAt: true,
          },
          sort: {
            phoneNumberPurchasedAt: SortOrder.Ascending,
          },
        });

      if (requestId !== phoneNumberRequestId.current) {
        return;
      }

      const groupedPhoneNumbers: IncomingCallPolicyPhoneNumbersByPolicyId =
        groupIncomingCallPolicyPhoneNumbers(result.data);

      for (const policy of policies) {
        if (!policy.id) {
          continue;
        }

        const policyId: string = policy.id.toString();
        groupedPhoneNumbers[policyId] =
          includeLegacyIncomingCallPolicyPhoneNumber(
            groupedPhoneNumbers[policyId] || [],
            policy,
          );
      }

      setPhoneNumbersByPolicyId(groupedPhoneNumbers);
      setIsLoadingPhoneNumbers(false);
    } catch (err) {
      if (requestId !== phoneNumberRequestId.current) {
        return;
      }

      setPhoneNumbersByPolicyId({});
      setPhoneNumbersError(API.getFriendlyMessage(err));
      setIsLoadingPhoneNumbers(false);
    }
  };

  return (
    <Fragment>
      <ModelTable<IncomingCallPolicy>
        modelType={IncomingCallPolicy}
        // Enable or Disable in each row's ⋯ menu: the one that changes the row.
        actionButtons={[...switchRowActions]}
        id="incoming-call-policy-table"
        userPreferencesKey="incoming-call-policy-table"
        topContent={filterBar}
        emptyState={facetEmptyState}
        currentFacetState={facetSaveState}
        onFacetStateRestored={restoreFacetState}
        query={mergeFiltersIntoQuery(undefined)}
        onFetchSuccess={(data: Array<IncomingCallPolicy>) => {
          onResourcesFetched(data);
          void fetchPhoneNumbersForPolicies(data);
        }}
        saveFilterProps={{
          tableId: "incoming-call-policies-table",
        }}
        isDeleteable={true}
        name="On-Call > Incoming Call Policies"
        showViewIdButton={true}
        isEditable={false}
        isCreateable={true}
        isViewable={true}
        bulkActions={{
          buttons: [
            ...switchBulkActions,
            ...labelBulkActions,
            ...ownerBulkActions,
          ],
        }}
        // Whether each row is on, for Enable and Disable to count.
        selectMoreFields={{
          isEnabled: true,
        }}
        cardProps={{
          title: "Incoming Call Policies",
          description: INCOMING_CALL_POLICIES_CARD_DESCRIPTION,
        }}
        documentationLink={Route.fromString(INCOMING_CALL_POLICY_DOCS_PATH)}
        formFields={createFormFields}
        onCreateSuccess={(
          item: IncomingCallPolicy,
        ): Promise<IncomingCallPolicy> => {
          /*
           * A new policy opens on its Overview, where its Setup card walks
           * through what it still needs: a Twilio account, a number and
           * the rules that ring people.
           */
          if (item._id) {
            Navigation.navigate(
              RouteUtil.populateRouteParams(
                RouteMap[
                  PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW
                ] as Route,
                { modelId: new ObjectID(item._id.toString()) },
              ),
            );
          }

          return Promise.resolve(item);
        }}
        showRefreshButton={true}
        searchableFields={["name", "description"]}
        viewPageRoute={Navigation.getCurrentRoute()}
        filters={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Text,
          },
        ]}
        columns={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Text,
          },
          {
            field: {
              _id: true,
              projectId: true,
              projectCallSMSConfigId: true,
              routingPhoneNumber: true,
              callProviderPhoneNumberId: true,
              phoneNumberCountryCode: true,
              phoneNumberAreaCode: true,
              phoneNumberPurchasedAt: true,
            },
            title: "Phone Numbers",
            type: FieldType.Element,
            /*
             * The cell renders from a second request rather than from this
             * column's own fields, so sorting by them is meaningless and the
             * CSV would otherwise export the raw ids they declare.
             */
            disableSort: true,
            getExportValue: (item: IncomingCallPolicy): string => {
              const policyId: string = item.id?.toString() || "";
              const phoneNumbers: Array<IncomingCallPolicyPhoneNumber> =
                phoneNumbersByPolicyId[policyId] || [];
              const phoneNumberTexts: Array<string> = phoneNumbers
                .map(getIncomingCallPolicyPhoneNumberText)
                .filter((phoneNumber: string): boolean => {
                  return Boolean(phoneNumber);
                });

              if (phoneNumberTexts.length > 0) {
                return phoneNumberTexts.join("; ");
              }

              return item.routingPhoneNumber?.toString() || "";
            },
            getElement: (item: IncomingCallPolicy): ReactElement => {
              const policyId: string = item.id?.toString() || "";
              const phoneNumbers: Array<IncomingCallPolicyPhoneNumber> =
                phoneNumbersByPolicyId[policyId] || [];

              /*
               * Until the attachment request lands (or when it fails) the row
               * already carries the legacy scalar number, so show that rather
               * than blanking a cell that has something true to display.
               */
              const legacyPhoneNumber: string =
                item.routingPhoneNumber?.toString() || "";

              if (
                (isLoadingPhoneNumbers || phoneNumbersError) &&
                phoneNumbers.length === 0
              ) {
                if (legacyPhoneNumber) {
                  return (
                    <div className={PHONE_NUMBER_LINE_CLASS_NAME}>
                      <Icon
                        icon={IconProp.Call}
                        className="h-4 w-4 text-green-500 flex-shrink-0"
                      />
                      <PhoneNumberText
                        phoneNumber={legacyPhoneNumber}
                        className="font-mono truncate"
                        dataTestId="incoming-call-policy-row-phone-number"
                      />
                    </div>
                  );
                }

                if (isLoadingPhoneNumbers) {
                  return (
                    <span className="text-gray-500">
                      {translator.translateText("Loading…")}
                    </span>
                  );
                }

                return (
                  <span
                    className="text-red-600"
                    title={getErrorInSentenceText({
                      message: phoneNumbersError,
                      translator: translator,
                    })}
                  >
                    {translator.translateText("Unavailable")}
                  </span>
                );
              }

              const summary: CompactPhoneNumberSummary =
                getCompactPhoneNumberSummary(phoneNumbers);

              if (summary.visiblePhoneNumbers.length > 0) {
                return (
                  <div className={PHONE_NUMBER_LINE_CLASS_NAME}>
                    <Icon
                      icon={IconProp.Call}
                      className="h-4 w-4 text-green-500 flex-shrink-0"
                    />
                    <PhoneNumberText
                      phoneNumber={summary.visiblePhoneNumbers[0]}
                      className="font-mono truncate"
                      dataTestId="incoming-call-policy-row-phone-number"
                    />
                    {summary.additionalPhoneNumbersCount > 0 ? (
                      <span className="whitespace-nowrap rounded-full bg-gray-100 px-2 py-0.5 text-xs font-medium text-gray-600">
                        {translator.translatePlural(
                          { one: "+{{count}} more", other: "+{{count}} more" },
                          summary.additionalPhoneNumbersCount,
                        )}
                      </span>
                    ) : (
                      <></>
                    )}
                  </div>
                );
              }
              return (
                <div className="flex items-center gap-2">
                  <Icon
                    icon={IconProp.ExclaimationCircle}
                    className="h-4 w-4 text-yellow-500"
                  />
                  <span className="text-yellow-600 font-medium">
                    {translator.translateText("Setup Needed")}
                  </span>
                </div>
              );
            },
          },
          {
            field: {
              isEnabled: true,
            },
            title: "Status",
            type: FieldType.Boolean,
            getElement: (item: IncomingCallPolicy): ReactElement => {
              if (item.isEnabled) {
                return <Pill text="Enabled" color={Green} />;
              }
              return <Pill text="Disabled" tone={PillTone.Paused} />;
            },
          },
          {
            field: {
              labels: {
                name: true,
                color: true,
              },
            },
            title: "Labels",
            type: FieldType.EntityArray,
            getElement: (item: IncomingCallPolicy): ReactElement => {
              return <LabelsElement labels={item["labels"] || []} />;
            },
          },
          {
            field: {
              _id: true,
            },
            title: "Owners",
            type: FieldType.Element,
            hideOnMobile: true,
            getElement: (item: IncomingCallPolicy): ReactElement => {
              return (
                <OwnersCell
                  owners={getOwnersForResource(item)}
                  isLoading={isLoadingOwners}
                />
              );
            },
          },
        ]}
      />
      {labelBulkActionModals}
      {ownerBulkActionModals}
    </Fragment>
  );
};

export default IncomingCallPoliciesPage;
