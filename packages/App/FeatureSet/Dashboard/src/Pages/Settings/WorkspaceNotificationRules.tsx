import PageComponentProps from "../PageComponentProps";
import WorkspaceNotificationRuleTable from "../../Components/Workspace/WorkspaceNotificationRulesTable";
import WorkspaceConnectionGate from "../../Components/Workspace/WorkspaceConnectionGate";
import WorkspaceBrokenStatus, {
  WorkspaceBrokenScope,
} from "../../Components/Workspace/WorkspaceBrokenStatus";
import {
  EVENT_TYPE_DISPLAY_LABELS,
  filterWorkspaceNotificationRules,
  getContextualProductRuleRoute,
  getEventTypeDisplayLabel,
  getProductForEventType,
  getRuleTargetSummary,
  WORKSPACE_RULE_PRODUCTS,
  WorkspaceRuleProductDefinition,
  WorkspaceRuleProductKey,
  WorkspaceRuleTargetSummary,
} from "../../Components/Workspace/WorkspaceNotificationRulesHubHelper";
import {
  getOfferedWorkspaces,
  useWorkspaceConnections,
} from "../../Utils/Workspace/ConnectedWorkspaces";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import WorkspaceNotificationRule from "Common/Models/DatabaseModels/WorkspaceNotificationRule";
import Route from "Common/Types/API/Route";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import NotificationRuleEventType from "Common/Types/Workspace/NotificationRules/EventType";
import WorkspaceType, {
  getWorkspaceTypeDisplayName,
} from "Common/Types/Workspace/WorkspaceType";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import Input, { InputType } from "Common/UI/Components/Input/Input";
import Link from "Common/UI/Components/Link/Link";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useState,
} from "react";

interface ActiveRuleEditor {
  workspaceType: WorkspaceType;
  eventType: NotificationRuleEventType;
}

const ALL_WORKSPACES: ReadonlyArray<WorkspaceType> = [
  WorkspaceType.Slack,
  WorkspaceType.MicrosoftTeams,
  WorkspaceType.Mattermost,
  WorkspaceType.Matrix,
];

function getWorkspaceIcon(workspaceType: WorkspaceType | undefined): IconProp {
  if (workspaceType === WorkspaceType.MicrosoftTeams) {
    return IconProp.MicrosoftTeams;
  }

  if (workspaceType === WorkspaceType.Mattermost) {
    return IconProp.Mattermost;
  }

  if (workspaceType === WorkspaceType.Matrix) {
    return IconProp.Matrix;
  }

  return IconProp.Slack;
}

/*
 * Project Settings > Workspace > Notification Rules (#11686):
 * Unified hub listing and filtering every Slack, Microsoft Teams, and
 * Mattermost WorkspaceNotificationRule across all 7 products (Incidents,
 * Alerts, Monitors, On-Call, Maintenance, Security Events, and SLOs), with
 * one-click inline editing and contextual links to each product's page.
 */
const WorkspaceNotificationRulesPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
  const offeredWorkspaces: ReadonlyArray<WorkspaceType> | null =
    getOfferedWorkspaces(useWorkspaceConnections());

  const [rules, setRules] = useState<Array<WorkspaceNotificationRule>>([]);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const [search, setSearch] = useState<string>("");
  const [selectedWorkspace, setSelectedWorkspace] =
    useState<WorkspaceType | null>(null);
  const [selectedProduct, setSelectedProduct] =
    useState<WorkspaceRuleProductKey | null>(null);

  const [activeEditor, setActiveEditor] = useState<ActiveRuleEditor | null>(
    null,
  );

  const loadRules: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      if (!projectId) {
        setIsLoading(false);
        return;
      }

      setIsLoading(true);
      setError("");

      try {
        const result: ListResult<WorkspaceNotificationRule> =
          await ModelAPI.getList<WorkspaceNotificationRule>({
            modelType: WorkspaceNotificationRule,
            query: {
              projectId: projectId,
            },
            select: {
              _id: true,
              name: true,
              description: true,
              workspaceType: true,
              eventType: true,
              notificationRule: true,
              // A rule whose channel refuses its posts says so (#12939).
              brokenSince: true,
              brokenReason: true,
            },
            sort: {
              name: SortOrder.Ascending,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
          });

        setRules(result.data || []);
      } catch (err) {
        setError(API.getFriendlyMessage(err));
      } finally {
        setIsLoading(false);
      }
    }, [projectId?.toString()]);

  useEffect(() => {
    void loadRules();
  }, [loadRules]);

  const workspaceOptions: Array<DropdownOption> =
    useMemo((): Array<DropdownOption> => {
      return ALL_WORKSPACES.map(
        (workspaceType: WorkspaceType): DropdownOption => {
          return {
            value: workspaceType,
            label: getWorkspaceTypeDisplayName(workspaceType),
            isUserContent: true,
          };
        },
      );
    }, []);

  const productOptions: Array<DropdownOption> =
    useMemo((): Array<DropdownOption> => {
      return WORKSPACE_RULE_PRODUCTS.map(
        (product: WorkspaceRuleProductDefinition): DropdownOption => {
          return {
            value: product.productKey,
            label: product.label,
          };
        },
      );
    }, []);

  const eventTypeOptions: Array<DropdownOption> =
    useMemo((): Array<DropdownOption> => {
      return Object.values(NotificationRuleEventType).map(
        (eventType: NotificationRuleEventType): DropdownOption => {
          return {
            value: eventType,
            label: EVENT_TYPE_DISPLAY_LABELS[eventType] || eventType,
          };
        },
      );
    }, []);

  const filteredRules: Array<WorkspaceNotificationRule> =
    useMemo((): Array<WorkspaceNotificationRule> => {
      return filterWorkspaceNotificationRules(rules, {
        search: search,
        workspaceType: selectedWorkspace,
        productKey: selectedProduct,
      });
    }, [rules, search, selectedWorkspace, selectedProduct]);

  const hasActiveFilters: boolean = Boolean(
    search.trim() || selectedWorkspace || selectedProduct,
  );

  const openEditorForSelection: () => void = (): void => {
    const defaultWorkspace: WorkspaceType =
      selectedWorkspace || offeredWorkspaces?.[0] || WorkspaceType.Slack;
    const defaultProduct: WorkspaceRuleProductDefinition =
      WORKSPACE_RULE_PRODUCTS.find(
        (product: WorkspaceRuleProductDefinition): boolean => {
          return product.productKey === selectedProduct;
        },
      ) || WORKSPACE_RULE_PRODUCTS[0]!;

    setActiveEditor({
      workspaceType: defaultWorkspace,
      eventType: defaultProduct.defaultEventType,
    });
  };

  if (activeEditor) {
    const contextualRoute: Route | null = getContextualProductRuleRoute({
      eventType: activeEditor.eventType,
      workspaceType: activeEditor.workspaceType,
    });

    return (
      <Fragment>
        <Card
          title="Workspace Notification Rules"
          description="Create, edit, test, or delete rules for the selected workspace and event type."
          buttons={[
            {
              title: "Back to All Rules",
              icon: IconProp.ChevronLeft,
              buttonStyle: ButtonStyleType.OUTLINE,
              onClick: () => {
                setActiveEditor(null);
                void loadRules();
              },
            },
            ...(contextualRoute
              ? [
                  {
                    title: "Open Product Page",
                    icon: IconProp.ExternalLink,
                    buttonStyle: ButtonStyleType.NORMAL,
                    onClick: () => {
                      Navigation.navigate(contextualRoute);
                    },
                  },
                ]
              : []),
          ]}
          bodyClassName="mt-4"
        >
          <div
            className="grid grid-cols-1 gap-4 sm:grid-cols-2"
            data-testid="workspace-rules-hub-editor-controls"
          >
            <div>
              <label
                htmlFor="workspace-rules-hub-editor-workspace"
                className="mb-1 block text-xs font-medium text-gray-700 dark:text-gray-300"
              >
                {translator.translateText("Workspace")}
              </label>
              <Dropdown
                inputId="workspace-rules-hub-editor-workspace"
                isClearable={false}
                options={workspaceOptions}
                value={workspaceOptions.find((option: DropdownOption) => {
                  return option.value === activeEditor.workspaceType;
                })}
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                ) => {
                  if (typeof value === "string") {
                    setActiveEditor({
                      ...activeEditor,
                      workspaceType: value as WorkspaceType,
                    });
                  }
                }}
              />
            </div>
            <div>
              <label
                htmlFor="workspace-rules-hub-editor-event-type"
                className="mb-1 block text-xs font-medium text-gray-700 dark:text-gray-300"
              >
                {translator.translateText("Product Event")}
              </label>
              <Dropdown
                inputId="workspace-rules-hub-editor-event-type"
                isClearable={false}
                options={eventTypeOptions}
                value={eventTypeOptions.find((option: DropdownOption) => {
                  return option.value === activeEditor.eventType;
                })}
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                ) => {
                  if (typeof value === "string") {
                    setActiveEditor({
                      ...activeEditor,
                      eventType: value as NotificationRuleEventType,
                    });
                  }
                }}
              />
            </div>
          </div>
        </Card>

        <WorkspaceConnectionGate workspaceType={activeEditor.workspaceType}>
          <WorkspaceNotificationRuleTable
            key={`${activeEditor.workspaceType}-${activeEditor.eventType}`}
            workspaceType={activeEditor.workspaceType}
            eventType={activeEditor.eventType}
          />
        </WorkspaceConnectionGate>
      </Fragment>
    );
  }

  return (
    <Fragment>
      <Card
        title="Workspace Notification Rules"
        description="View, filter, and edit Slack, Microsoft Teams, and Mattermost notification rules across all products in one place."
        buttons={[
          {
            title: "Manage Rules",
            icon: IconProp.Edit,
            buttonStyle: ButtonStyleType.NORMAL,
            onClick: openEditorForSelection,
          },
          {
            title: "Refresh",
            icon: IconProp.Refresh,
            buttonStyle: ButtonStyleType.OUTLINE,
            onClick: () => {
              void loadRules();
            },
          },
        ]}
        bodyClassName="mt-4"
      >
        <div
          className="space-y-4"
          data-testid="workspace-notification-rules-hub"
        >
          <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
            <div>
              <label
                htmlFor="workspace-rules-hub-search"
                className="mb-1 block text-xs font-medium text-gray-700 dark:text-gray-300"
              >
                {translator.translateText("Search rules or channels")}
              </label>
              <Input
                type={InputType.TEXT}
                value={search}
                placeholder="Search by name or channel (e.g. ops-alerts)"
                dataTestId="workspace-rules-hub-search"
                isSearchOrFilter={true}
                onChange={(value: string) => {
                  setSearch(value);
                }}
              />
            </div>
            <div>
              <label
                htmlFor="workspace-rules-hub-workspace-filter"
                className="mb-1 block text-xs font-medium text-gray-700 dark:text-gray-300"
              >
                {translator.translateText("Workspace")}
              </label>
              <Dropdown
                inputId="workspace-rules-hub-workspace-filter"
                placeholder="All workspaces"
                options={workspaceOptions}
                value={
                  selectedWorkspace
                    ? workspaceOptions.find((option: DropdownOption) => {
                        return option.value === selectedWorkspace;
                      })
                    : undefined
                }
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                ) => {
                  setSelectedWorkspace(
                    typeof value === "string" ? (value as WorkspaceType) : null,
                  );
                }}
              />
            </div>
            <div>
              <label
                htmlFor="workspace-rules-hub-product-filter"
                className="mb-1 block text-xs font-medium text-gray-700 dark:text-gray-300"
              >
                {translator.translateText("Product")}
              </label>
              <Dropdown
                inputId="workspace-rules-hub-product-filter"
                placeholder="All products"
                options={productOptions}
                value={
                  selectedProduct
                    ? productOptions.find((option: DropdownOption) => {
                        return option.value === selectedProduct;
                      })
                    : undefined
                }
                onChange={(
                  value: DropdownValue | Array<DropdownValue> | null,
                ) => {
                  setSelectedProduct(
                    typeof value === "string"
                      ? (value as WorkspaceRuleProductKey)
                      : null,
                  );
                }}
              />
            </div>
          </div>

          {hasActiveFilters ? (
            <div className="flex items-center justify-between text-xs text-gray-600 dark:text-gray-400">
              <span>
                {translator.translatePlural(
                  {
                    one: "{{count}} matching rule",
                    other: "{{count}} matching rules",
                  },
                  filteredRules.length,
                )}
              </span>
              <Button
                title="Clear Filters"
                buttonStyle={ButtonStyleType.LINK}
                buttonSize={ButtonSize.Small}
                onClick={() => {
                  setSearch("");
                  setSelectedWorkspace(null);
                  setSelectedProduct(null);
                }}
              />
            </div>
          ) : (
            <></>
          )}

          {isLoading ? (
            <DetailListSkeleton fields={4} columns={1} />
          ) : error ? (
            <ErrorMessage
              message={error}
              onRefreshClick={() => {
                void loadRules();
              }}
            />
          ) : filteredRules.length === 0 ? (
            <div
              data-testid="workspace-rules-hub-empty"
              className="rounded-lg border border-dashed border-gray-300 px-6 py-8 text-center dark:border-gray-700"
            >
              <p className="text-sm font-medium text-gray-900 dark:text-gray-100">
                {translator.translateText(
                  hasActiveFilters
                    ? "No workspace notification rules match these filters."
                    : "No workspace notification rules yet.",
                )}
              </p>
              <p className="mt-1 text-xs text-gray-500 dark:text-gray-400">
                {translator.translateText(
                  hasActiveFilters
                    ? "Try clearing your search or choosing a different product or workspace."
                    : "Connect Slack, Microsoft Teams, or Mattermost, then create rules to post updates into your channels.",
                )}
              </p>
              <div className="mt-4 flex flex-wrap justify-center gap-2">
                {offeredWorkspaces && offeredWorkspaces.length === 0 ? (
                  <Button
                    title="Connect Slack"
                    icon={IconProp.Slack}
                    buttonStyle={ButtonStyleType.NORMAL}
                    onClick={() => {
                      Navigation.navigate(
                        RouteUtil.populateRouteParams(
                          RouteMap[PageMap.SETTINGS_SLACK_INTEGRATION] as Route,
                        ),
                      );
                    }}
                  />
                ) : (
                  <Button
                    title="Manage Rules"
                    icon={IconProp.Add}
                    buttonStyle={ButtonStyleType.NORMAL}
                    onClick={openEditorForSelection}
                  />
                )}
              </div>
            </div>
          ) : (
            <div className="divide-y divide-gray-100 rounded-lg border border-gray-200 dark:divide-gray-800 dark:border-gray-800">
              {filteredRules.map(
                (rule: WorkspaceNotificationRule): ReactElement => {
                  const ruleId: string =
                    rule._id?.toString() || rule.id?.toString() || "";
                  const product: WorkspaceRuleProductDefinition | undefined =
                    getProductForEventType(rule.eventType);
                  const targetSummary: WorkspaceRuleTargetSummary =
                    getRuleTargetSummary(rule);
                  const contextualRoute: Route | null =
                    getContextualProductRuleRoute({
                      eventType: rule.eventType,
                      workspaceType: rule.workspaceType,
                    });

                  return (
                    <div
                      key={ruleId}
                      data-testid={`workspace-rule-row-${ruleId}`}
                      className="flex flex-wrap items-start justify-between gap-4 px-4 py-3.5"
                    >
                      <div className="min-w-0 flex-1 space-y-1.5">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="inline-flex h-6 w-6 flex-shrink-0 items-center justify-center rounded bg-gray-100 text-gray-600 dark:bg-gray-800 dark:text-gray-300">
                            <Icon
                              icon={getWorkspaceIcon(rule.workspaceType)}
                              className="h-3.5 w-3.5"
                            />
                          </span>
                          <span className="text-sm font-medium text-gray-900 dark:text-gray-100">
                            {rule.name}
                          </span>
                          {rule.workspaceType ? (
                            <Pill
                              text={getWorkspaceTypeDisplayName(
                                rule.workspaceType,
                              )}
                              tone={PillTone.Neutral}
                              isDotHidden={true}
                              isUserContent={true}
                            />
                          ) : (
                            <></>
                          )}
                          {product ? (
                            <Pill
                              text={product.label}
                              tone={PillTone.Info}
                              isDotHidden={true}
                            />
                          ) : (
                            <></>
                          )}
                          {rule.eventType &&
                          product &&
                          product.eventTypes.length > 1 ? (
                            <span className="text-xs text-gray-500 dark:text-gray-400">
                              {translator.translateText(
                                getEventTypeDisplayLabel(rule.eventType),
                              )}
                            </span>
                          ) : (
                            <></>
                          )}
                        </div>

                        {rule.description ? (
                          <p className="text-xs text-gray-500 dark:text-gray-400">
                            {rule.description}
                          </p>
                        ) : (
                          <></>
                        )}

                        <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
                          {targetSummary.existingChannels.map(
                            (channel: string): ReactElement => {
                              const formattedChannel: string =
                                channel.startsWith("#")
                                  ? channel
                                  : `#${channel}`;
                              return (
                                <Pill
                                  key={formattedChannel}
                                  text={formattedChannel}
                                  tone={PillTone.Neutral}
                                  isDotHidden={true}
                                  isUserContent={true}
                                />
                              );
                            },
                          )}
                          {targetSummary.createsNewChannel ? (
                            <Pill
                              text="Creates new channel"
                              tone={PillTone.Success}
                              isDotHidden={true}
                            />
                          ) : (
                            <></>
                          )}
                          {targetSummary.postsToChatsCount > 0 ? (
                            <Pill
                              text={translator.translatePlural(
                                {
                                  one: "Posts to {{count}} chat",
                                  other: "Posts to {{count}} chats",
                                },
                                targetSummary.postsToChatsCount,
                              )}
                              tone={PillTone.Neutral}
                              isDotHidden={true}
                              isUserContent={true}
                            />
                          ) : (
                            <></>
                          )}
                        </div>

                        {rule.workspaceType && rule.brokenSince ? (
                          <WorkspaceBrokenStatus
                            scope={WorkspaceBrokenScope.RuleChannel}
                            workspaceType={rule.workspaceType}
                            brokenSince={rule.brokenSince}
                            brokenReason={rule.brokenReason}
                            className="pt-1"
                          />
                        ) : (
                          <></>
                        )}
                      </div>

                      <div className="flex flex-shrink-0 items-center gap-2">
                        {rule.workspaceType && rule.eventType ? (
                          <Button
                            title="Edit"
                            icon={IconProp.Edit}
                            buttonStyle={ButtonStyleType.OUTLINE}
                            buttonSize={ButtonSize.Small}
                            dataTestId={`edit-workspace-rule-${ruleId}`}
                            onClick={() => {
                              setActiveEditor({
                                workspaceType: rule.workspaceType!,
                                eventType: rule.eventType!,
                              });
                            }}
                          />
                        ) : (
                          <></>
                        )}
                        {contextualRoute ? (
                          <Link
                            to={contextualRoute}
                            className="text-xs font-medium text-indigo-600 hover:text-indigo-800 hover:underline dark:text-indigo-400 dark:hover:text-indigo-300"
                          >
                            {translator.translateText("Open in Product")}
                          </Link>
                        ) : (
                          <></>
                        )}
                      </div>
                    </div>
                  );
                },
              )}
            </div>
          )}
        </div>
      </Card>
    </Fragment>
  );
};

export default WorkspaceNotificationRulesPage;
