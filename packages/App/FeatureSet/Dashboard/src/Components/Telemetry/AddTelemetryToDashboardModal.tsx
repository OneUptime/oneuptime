import React, {
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";
import Dashboard from "Common/Models/DatabaseModels/Dashboard";
import DashboardBaseComponent from "Common/Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardChartComponent";
import DashboardDataSourceChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardDataSourceChartComponent";
import DashboardLogChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardLogChartComponent";
import DashboardTextComponent from "Common/Types/Dashboard/DashboardComponents/DashboardTextComponent";
import DashboardTraceChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardTraceChartComponent";
import DashboardChartType from "Common/Types/Dashboard/Chart/ChartType";
import DashboardViewConfig from "Common/Types/Dashboard/DashboardViewConfig";
import { PROJECT_METRICS_DATA_SOURCE_ID } from "Common/Types/DataSource/ProjectMetricsDataSource";
import MetricQueryConfigData, {
  MetricChartType,
} from "Common/Types/Metrics/MetricQueryConfigData";
import Query from "Common/Types/BaseDatabase/Query";
import Select from "Common/Types/BaseDatabase/Select";
import { JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import DashboardChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardChartComponent";
import DashboardDataSourceChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardDataSourceChartComponent";
import DashboardLogChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardLogChartComponent";
import DashboardTextComponentUtil from "Common/Utils/Dashboard/Components/DashboardTextComponent";
import DashboardTraceChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardTraceChartComponent";
import DashboardViewConfigUtil from "Common/Utils/Dashboard/DashboardViewConfig";
import StoredDashboardViewConfig from "Common/Utils/Dashboard/StoredDashboardViewConfig";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Input from "Common/UI/Components/Input/Input";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import Modal from "Common/UI/Components/Modal/Modal";
import ModelList from "Common/UI/Components/ModelList/ModelList";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import Toast from "Common/UI/Utils/Toast";
import {
  translateTemplate,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { getDashboardWidgetRoute } from "../Dashboard/DashboardWidgetRoute";

/*
 * Shared "Add to Dashboard" dialog for every telemetry explorer (#11684).
 *
 * Appends a signal-appropriate live widget (LogChart, TraceChart,
 * DataSourceChart for PromQL, Chart for Metrics, error TraceChart for
 * Exceptions, or a Markdown summary card for Profiles) to either an existing
 * Dashboard or a brand-new Dashboard created inline.
 */

export type AddToDashboardTargetMode = "existing" | "new";

export function buildLogChartWidget(data: {
  title?: string | undefined;
  severityFilters?: Array<string> | undefined;
  bodyContains?: string | undefined;
  attributeFilters?: Record<string, string | number | boolean> | undefined;
}): DashboardLogChartComponent {
  const component: DashboardLogChartComponent =
    DashboardLogChartComponentUtil.getDefaultComponent();

  component.arguments = {
    ...component.arguments,
    title: data.title?.trim() || "Logs",
    chartType: DashboardChartType.Bar,
    ...(data.severityFilters && data.severityFilters.length > 0
      ? { severityFilters: data.severityFilters }
      : {}),
    ...(data.bodyContains && data.bodyContains.trim()
      ? { bodyContains: data.bodyContains.trim() }
      : {}),
    ...(data.attributeFilters && Object.keys(data.attributeFilters).length > 0
      ? { attributeFilters: data.attributeFilters }
      : {}),
  };

  return component;
}

export function buildTraceChartWidget(data: {
  title?: string | undefined;
  metric?: string | undefined;
  spanNameContains?: string | undefined;
  attributeFilters?: Record<string, string | number | boolean> | undefined;
  includeChildSpans?: boolean | undefined;
}): DashboardTraceChartComponent {
  const component: DashboardTraceChartComponent =
    DashboardTraceChartComponentUtil.getDefaultComponent();

  component.arguments = {
    ...component.arguments,
    title: data.title?.trim() || "Traces",
    metric: data.metric || "count",
    ...(data.spanNameContains && data.spanNameContains.trim()
      ? { spanNameContains: data.spanNameContains.trim() }
      : {}),
    ...(data.attributeFilters && Object.keys(data.attributeFilters).length > 0
      ? { attributeFilters: data.attributeFilters }
      : {}),
    ...(data.includeChildSpans !== undefined
      ? { includeChildSpans: data.includeChildSpans }
      : {}),
  };

  return component;
}

export function buildPromQLChartWidget(data: {
  query: string;
  title?: string | undefined;
}): DashboardDataSourceChartComponent {
  const component: DashboardDataSourceChartComponent =
    DashboardDataSourceChartComponentUtil.getDefaultComponent();

  const trimmedQuery: string = data.query.trim();

  component.arguments = {
    ...component.arguments,
    chartTitle: data.title?.trim() || trimmedQuery || "PromQL Query",
    chartType: DashboardChartType.Line,
    queries: [
      {
        id: "A",
        dataSourceId: PROJECT_METRICS_DATA_SOURCE_ID,
        query: trimmedQuery,
      },
    ],
  };

  return component;
}

export function buildMetricChartWidget(data: {
  metricName: string;
  title?: string | undefined;
  attributes?: Record<string, string | number | boolean> | undefined;
  chartType?: MetricChartType | undefined;
}): DashboardChartComponent {
  const component: DashboardChartComponent =
    DashboardChartComponentUtil.getDefaultComponent();

  const queryConfig: MetricQueryConfigData = {
    metricAliasData: {
      metricVariable: "a",
      title: data.title?.trim() || data.metricName,
      description: undefined,
      legend: data.metricName,
      legendUnit: undefined,
    },
    metricQueryData: {
      filterData: {
        metricName: data.metricName,
        ...(data.attributes && Object.keys(data.attributes).length > 0
          ? { attributes: data.attributes }
          : {}),
      },
    },
  };

  component.arguments = {
    metricQueryConfig: queryConfig,
    chartTitle: data.title?.trim() || data.metricName || "Metric Chart",
    chartType:
      data.chartType === MetricChartType.LINE
        ? DashboardChartType.Line
        : data.chartType === MetricChartType.BAR
          ? DashboardChartType.Bar
          : DashboardChartType.Area,
  };

  return component;
}

export function buildExceptionChartWidget(data: {
  title?: string | undefined;
  attributeFilters?: Record<string, string | number | boolean> | undefined;
}): DashboardTraceChartComponent {
  return buildTraceChartWidget({
    title: data.title?.trim() || "Exceptions",
    metric: "errorCount",
    includeChildSpans: true,
    attributeFilters: data.attributeFilters,
  });
}

export function buildProfileSummaryWidget(data: {
  title: string;
  serviceName?: string | null | undefined;
  profileKindLabel: string;
  topFunctionName?: string | null | undefined;
  explorerUrl: string;
}): DashboardTextComponent {
  const component: DashboardTextComponent =
    DashboardTextComponentUtil.getDefaultComponent();

  const lines: Array<string> = [`### ${data.title.trim() || "Profile View"}`];

  if (data.serviceName && data.serviceName.trim()) {
    lines.push(`- **Service:** ${data.serviceName.trim()}`);
  }

  lines.push(`- **Profile type:** ${data.profileKindLabel}`);

  if (data.topFunctionName && data.topFunctionName.trim()) {
    lines.push(`- **Top function:** \`${data.topFunctionName.trim()}\``);
  }

  if (data.explorerUrl.trim()) {
    lines.push("");
    lines.push(`[Open live flame graph](${data.explorerUrl.trim()})`);
  }

  component.arguments = {
    text: lines.join("\n"),
    isBold: false,
    isItalic: false,
    isUnderline: false,
    isMarkdown: true,
  };

  return component;
}

export function canAddTelemetryToDashboard(): boolean {
  const updateGate: PermissionGateResult = PermissionGate.check(
    new Dashboard(),
    ModelAction.Update,
  );
  const createGate: PermissionGateResult = PermissionGate.check(
    new Dashboard(),
    ModelAction.Create,
  );
  return updateGate.isAllowed || createGate.isAllowed;
}

export interface ComponentProps {
  /** Builds a fresh dashboard widget instance to append. */
  buildComponent: () => DashboardBaseComponent | null;
  /** Shown when buildComponent returns null (e.g. empty query). */
  emptyMessage?: string | undefined;
  /** Default name offered when creating a new dashboard inline. */
  defaultNewDashboardName?: string | undefined;
  onClose: () => void;
}

const AddTelemetryToDashboardModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const canUpdateDashboard: boolean = useMemo(() => {
    return PermissionGate.check(new Dashboard(), ModelAction.Update).isAllowed;
  }, []);

  const canCreateDashboard: boolean = useMemo(() => {
    return PermissionGate.check(new Dashboard(), ModelAction.Create).isAllowed;
  }, []);

  const [mode, setMode] = useState<AddToDashboardTargetMode>(
    canUpdateDashboard ? "existing" : "new",
  );
  const [selectedDashboards, setSelectedDashboards] = useState<
    Array<Dashboard>
  >([]);
  const [newDashboardName, setNewDashboardName] = useState<string>(
    props.defaultNewDashboardName || "",
  );
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [error, setError] = useState<string>("");

  const previewComponent: DashboardBaseComponent | null = useMemo(() => {
    return props.buildComponent();
  }, [props.buildComponent]);

  const notifyAdded: (data: {
    dashboardId: ObjectID;
    dashboardName?: string | undefined;
    widgetId: string;
  }) => void = (data: {
    dashboardId: ObjectID;
    dashboardName?: string | undefined;
    widgetId: string;
  }): void => {
    Toast.success(translator.translateText("Widget Added") || "Widget Added", {
      description: data.dashboardName
        ? translator.translateTemplate(
            "Added to the {{dashboard}} dashboard.",
            { dashboard: data.dashboardName },
          )
        : translator.translateTemplate("Added to the selected dashboard."),
      action: {
        title: translator.translateText("Open Dashboard") || "Open Dashboard",
        onClick: () => {
          Navigation.navigate(
            getDashboardWidgetRoute({
              dashboardId: data.dashboardId,
              widgetId: data.widgetId,
            }),
          );
        },
      },
    });
  };

  const handleSaveToExisting: (dashboard: Dashboard) => Promise<void> = async (
    dashboard: Dashboard,
  ): Promise<void> => {
    const component: DashboardBaseComponent | null = props.buildComponent();
    if (!component) {
      return;
    }

    setIsSaving(true);
    setError("");

    try {
      const dashboardId: ObjectID | null =
        dashboard.id || (dashboard._id ? new ObjectID(dashboard._id) : null);

      if (!dashboardId) {
        throw new Error(
          translateTemplate("The selected dashboard does not have a valid ID."),
        );
      }

      const fullDashboard: Dashboard | null = await ModelAPI.getItem<Dashboard>(
        {
          modelType: Dashboard,
          id: dashboardId,
          select: {
            name: true,
            dashboardViewConfig: true,
          },
        },
      );

      if (!fullDashboard) {
        throw new Error(
          translateTemplate("This dashboard could not be loaded."),
        );
      }

      const dashboardViewConfig: DashboardViewConfig =
        StoredDashboardViewConfig.read(fullDashboard.dashboardViewConfig);

      const updatedViewConfig: DashboardViewConfig =
        DashboardViewConfigUtil.addComponentToDashboard({
          component: component,
          dashboardViewConfig: dashboardViewConfig,
        });

      await ModelAPI.updateById({
        modelType: Dashboard,
        id: dashboardId,
        data: {
          dashboardViewConfig: JSONFunctions.serializeValue(
            updatedViewConfig as unknown as JSONObject,
          ),
        },
      });

      notifyAdded({
        dashboardId: dashboardId,
        dashboardName: fullDashboard.name,
        widgetId: component.componentId.toString(),
      });

      props.onClose();
      return;
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsSaving(false);
  };

  const handleCreateNewDashboard: () => Promise<void> =
    async (): Promise<void> => {
      const component: DashboardBaseComponent | null = props.buildComponent();
      const trimmedName: string = newDashboardName.trim();

      if (!component || !trimmedName) {
        return;
      }

      setIsSaving(true);
      setError("");

      try {
        const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

        if (!projectId) {
          throw new Error(
            translateTemplate(
              "No active project was found for this dashboard.",
            ),
          );
        }

        const initialConfig: DashboardViewConfig =
          DashboardViewConfigUtil.addComponentToDashboard({
            component: component,
            dashboardViewConfig:
              DashboardViewConfigUtil.createDefaultDashboardViewConfig(),
          });

        const dashboard: Dashboard = new Dashboard();
        dashboard.projectId = projectId;
        dashboard.name = trimmedName;
        dashboard.dashboardViewConfig = initialConfig;

        const created: { data?: Dashboard | undefined } =
          (await ModelAPI.create({
            model: dashboard,
            modelType: Dashboard,
          })) as { data?: Dashboard | undefined };

        const createdId: ObjectID | null =
          created.data?.id ||
          (created.data?._id
            ? new ObjectID(created.data._id.toString())
            : null);

        if (!createdId) {
          throw new Error(
            translateTemplate("The new dashboard could not be opened."),
          );
        }

        notifyAdded({
          dashboardId: createdId,
          dashboardName: trimmedName,
          widgetId: component.componentId.toString(),
        });

        props.onClose();
        return;
      } catch (err) {
        setError(API.getFriendlyMessage(err));
      }

      setIsSaving(false);
    };

  if (!previewComponent) {
    return (
      <ConfirmModal
        title="Nothing to Add Yet"
        description={
          props.emptyMessage ||
          "Run a query or select data in the explorer before adding this view to a dashboard."
        }
        submitButtonText="Close"
        submitButtonType={ButtonStyleType.NORMAL}
        onSubmit={props.onClose}
      />
    );
  }

  if (error) {
    return (
      <ConfirmModal
        title="Could Not Add Widget"
        description={error}
        titleSaysWhatFailed={true}
        submitButtonText="Close"
        submitButtonType={ButtonStyleType.NORMAL}
        onSubmit={props.onClose}
      />
    );
  }

  const isSubmitDisabled: boolean =
    isSaving ||
    (mode === "existing"
      ? selectedDashboards.length === 0
      : newDashboardName.trim().length === 0);

  return (
    <Modal
      title="Add to Dashboard"
      description={translationKey(
        "Choose an existing dashboard or create a new one for this telemetry widget.",
      )}
      onClose={props.onClose}
      isLoading={isSaving}
      disableSubmitButton={isSubmitDisabled}
      submitButtonText={
        mode === "new" ? "Create and Add Widget" : "Add to Dashboard"
      }
      onSubmit={() => {
        if (mode === "new") {
          void handleCreateNewDashboard();
          return;
        }
        const selected: Dashboard | undefined = selectedDashboards[0];
        if (!selected) {
          return;
        }
        void handleSaveToExisting(selected);
      }}
    >
      <div className="space-y-4">
        {canUpdateDashboard && canCreateDashboard && (
          <div
            className="inline-flex rounded-lg border border-gray-200 bg-gray-50 p-0.5"
            role="group"
            aria-label={translator.translateText("Dashboard destination")}
          >
            <button
              type="button"
              aria-pressed={mode === "existing"}
              data-testid="add-to-dashboard-mode-existing"
              className={`rounded-md px-3 py-1.5 text-xs font-medium transition-colors ${
                mode === "existing"
                  ? "bg-white text-gray-900 shadow-sm ring-1 ring-gray-200"
                  : "text-gray-600 hover:text-gray-900"
              }`}
              onClick={() => {
                setMode("existing");
              }}
            >
              {translator.translateText("Existing Dashboard")}
            </button>
            <button
              type="button"
              aria-pressed={mode === "new"}
              data-testid="add-to-dashboard-mode-new"
              className={`rounded-md px-3 py-1.5 text-xs font-medium transition-colors ${
                mode === "new"
                  ? "bg-white text-gray-900 shadow-sm ring-1 ring-gray-200"
                  : "text-gray-600 hover:text-gray-900"
              }`}
              onClick={() => {
                setMode("new");
              }}
            >
              {translator.translateText("New Dashboard")}
            </button>
          </div>
        )}

        {mode === "existing" ? (
          <ModelList<Dashboard>
            id="telemetry-add-to-dashboard-list"
            modelType={Dashboard}
            titleField="name"
            descriptionField="description"
            isSearchEnabled={true}
            searchesServer={true}
            noItemsMessage="No dashboards yet. Switch to New Dashboard to create one."
            query={
              {
                projectId: ProjectUtil.getCurrentProjectId() as ObjectID,
              } as Query<Dashboard>
            }
            select={
              {
                name: true,
                description: true,
              } as Select<Dashboard>
            }
            onSelectChange={(list: Array<Dashboard>) => {
              setSelectedDashboards([...list]);
            }}
          />
        ) : (
          <div className="space-y-2">
            <label
              htmlFor="new-telemetry-dashboard-name"
              className="block text-sm font-medium text-gray-700"
            >
              {translator.translateText("Dashboard Name")}
            </label>
            <Input
              id="new-telemetry-dashboard-name"
              value={newDashboardName}
              onChange={(value: string) => {
                setNewDashboardName(value);
              }}
              placeholder="Checkout Service Telemetry"
              dataTestId="new-telemetry-dashboard-name"
            />
            <p className="text-xs text-gray-500">
              {translator.translateText(
                "Creates a new dashboard in this project with this widget already added.",
              )}
            </p>
          </div>
        )}
      </div>
    </Modal>
  );
};

export default AddTelemetryToDashboardModal;
