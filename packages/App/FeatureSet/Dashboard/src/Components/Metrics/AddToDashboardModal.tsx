import React, {
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";
import Dashboard from "Common/Models/DatabaseModels/Dashboard";
import MetricViewData from "Common/Types/Metrics/MetricViewData";
import MetricQueryConfigData, {
  MetricChartType,
} from "Common/Types/Metrics/MetricQueryConfigData";
import MetricFormulaConfigData from "Common/Types/Metrics/MetricFormulaConfigData";
import MetricExplorerUrl, {
  SerializedMetricFormula,
  SerializedMetricQuery,
} from "Common/Utils/Metrics/MetricExplorerUrl";
import {
  buildFormulaConfigsFromSerializedFormulas,
  buildQueryConfigsFromSerializedQueries,
} from "./Utils/MetricConfigReconstruct";
import DashboardViewConfig from "Common/Types/Dashboard/DashboardViewConfig";
import DashboardChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardChartComponent";
import DashboardChartType from "Common/Types/Dashboard/Chart/ChartType";
import {
  translateTemplate,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import DashboardChartComponentUtil from "Common/Utils/Dashboard/Components/DashboardChartComponent";
import DashboardViewConfigUtil from "Common/Utils/Dashboard/DashboardViewConfig";
import StoredDashboardViewConfig from "Common/Utils/Dashboard/StoredDashboardViewConfig";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ModelListModal from "Common/UI/Components/ModelListModal/ModelListModal";
import Modal from "Common/UI/Components/Modal/Modal";
import Input from "Common/UI/Components/Input/Input";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import Toast from "Common/UI/Utils/Toast";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import Navigation from "Common/UI/Utils/Navigation";
import { getDashboardWidgetRoute } from "../Dashboard/DashboardWidgetRoute";
import ObjectID from "Common/Types/ObjectID";
import JSONFunctions from "Common/Types/JSONFunctions";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/UI/Utils/API/API";
import Query from "Common/Types/BaseDatabase/Query";
import Select from "Common/Types/BaseDatabase/Select";

export interface ComponentProps {
  metricViewData: MetricViewData;
  onClose: () => void;
}

type MapChartTypeFunction = (
  chartType: MetricChartType | undefined,
) => DashboardChartType;

/*
 * The explorer renders an area chart when no explicit type is chosen
 * (see MetricCharts.getChartTypeForConfig), so an unset type maps to
 * Area — the widget then shows what the user was looking at.
 */
const mapMetricChartTypeToDashboardChartType: MapChartTypeFunction = (
  chartType: MetricChartType | undefined,
): DashboardChartType => {
  if (chartType === MetricChartType.LINE) {
    return DashboardChartType.Line;
  }
  if (chartType === MetricChartType.BAR) {
    return DashboardChartType.Bar;
  }
  return DashboardChartType.Area;
};

/*
 * Picks a project dashboard and appends the explorer's current view to it
 * as a chart component. Read-modify-write on dashboardViewConfig — same
 * (accepted) concurrency model as the dashboard editor itself.
 */
const AddToDashboardModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const canCreateDashboard: boolean = useMemo(() => {
    return PermissionGate.check(new Dashboard(), ModelAction.Create).isAllowed;
  }, []);
  const [mode, setMode] = useState<"existing" | "new">("existing");
  const [newDashboardName, setNewDashboardName] = useState<string>("");
  const [isAdding, setIsAdding] = useState<boolean>(false);
  const [error, setError] = useState<string>("");

  /*
   * Persistable plain shapes of the current view. Round-tripping through
   * the shared serializer strips any runtime-injected function fields, so
   * only JSON-safe data lands in the dashboard config.
   */
  const serializedQueries: Array<SerializedMetricQuery> =
    props.metricViewData.queryConfigs
      .map((queryConfig: MetricQueryConfigData): SerializedMetricQuery => {
        return MetricExplorerUrl.buildSerializedMetricQuery(queryConfig);
      })
      .filter(MetricExplorerUrl.isMeaningfulMetricQuery);

  const serializedFormulas: Array<SerializedMetricFormula> =
    props.metricViewData.formulaConfigs
      .map(
        (formulaConfig: MetricFormulaConfigData): SerializedMetricFormula => {
          return MetricExplorerUrl.buildSerializedMetricFormula(formulaConfig);
        },
      )
      .filter(MetricExplorerUrl.isMeaningfulMetricFormula);

  const buildChartComponent: () => DashboardChartComponent =
    (): DashboardChartComponent => {
      const plainQueryConfigs: Array<MetricQueryConfigData> =
        buildQueryConfigsFromSerializedQueries(serializedQueries);
      const plainFormulaConfigs: Array<MetricFormulaConfigData> =
        buildFormulaConfigsFromSerializedFormulas(
          serializedFormulas,
          plainQueryConfigs.length,
        );

      const firstQueryConfig: MetricQueryConfigData | undefined =
        plainQueryConfigs[0];

      const chartTitle: string =
        firstQueryConfig?.metricAliasData?.title ||
        firstQueryConfig?.metricAliasData?.legend ||
        firstQueryConfig?.metricQueryData?.filterData?.metricName?.toString() ||
        "Metric Chart";

      const chartComponent: DashboardChartComponent =
        DashboardChartComponentUtil.getDefaultComponent();

      chartComponent.arguments = {
        metricQueryConfig: firstQueryConfig,
        ...(plainQueryConfigs.length > 1
          ? { metricQueryConfigs: plainQueryConfigs.slice(1) }
          : {}),
        ...(plainFormulaConfigs.length > 0
          ? { metricFormulaConfigs: plainFormulaConfigs }
          : {}),
        chartTitle: chartTitle,
        chartType: mapMetricChartTypeToDashboardChartType(
          firstQueryConfig?.chartType,
        ),
      };

      return chartComponent;
    };

  const notifyChartAdded: (data: {
    dashboardId: ObjectID;
    dashboardName?: string | undefined;
    chartComponentId: string;
  }) => void = (data: {
    dashboardId: ObjectID;
    dashboardName?: string | undefined;
    chartComponentId: string;
  }): void => {
    /*
     * Said in the corner, with the way to the dashboard: "Chart Added" was
     * a dialog over the explorer the person was still working in (#9120).
     * Open Dashboard opens it at the chart just added, wherever on the
     * board it was placed (#10084): the first free spot that fits it is
     * often at the board's foot.
     */
    Toast.success(translator.translateText("Chart Added") || "Chart Added", {
      description: data.dashboardName
        ? translator.translateTemplate(
            "The chart was added to the {{dashboard}} dashboard.",
            { dashboard: data.dashboardName },
          )
        : translator.translateTemplate(
            "The chart was added to the selected dashboard.",
          ),
      action: {
        title: translator.translateText("Open Dashboard") || "Open Dashboard",
        onClick: () => {
          Navigation.navigate(
            getDashboardWidgetRoute({
              dashboardId: data.dashboardId,
              widgetId: data.chartComponentId,
            }),
          );
        },
      },
    });
  };

  const addChartToDashboard: (dashboard: Dashboard) => Promise<void> = async (
    dashboard: Dashboard,
  ): Promise<void> => {
    setIsAdding(true);
    setError("");

    try {
      /*
       * ModelList keeps selected records as plain object copies. That strips
       * BaseModel's prototype getter for `id`, while retaining the underlying
       * `_id` value. Resolve both shapes so submitting the dashboard picker
       * cannot silently return without adding the chart.
       */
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

      /*
       * Read the way the dashboard itself reads it. A config stored in
       * another shape (the API reference's envelope, JSON text) used to fail
       * the `components` check here and be replaced by an empty one: the
       * new chart went in, and every widget already on the dashboard was
       * written away.
       */
      const dashboardViewConfig: DashboardViewConfig =
        StoredDashboardViewConfig.read(fullDashboard.dashboardViewConfig);

      const chartComponent: DashboardChartComponent = buildChartComponent();

      const updatedViewConfig: DashboardViewConfig =
        DashboardViewConfigUtil.addComponentToDashboard({
          component: chartComponent,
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

      notifyChartAdded({
        dashboardId: dashboardId,
        dashboardName: fullDashboard.name,
        chartComponentId: chartComponent.componentId.toString(),
      });

      props.onClose();
      return;
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }

    setIsAdding(false);
  };

  const createNewDashboardWithChart: () => Promise<void> =
    async (): Promise<void> => {
      const trimmedName: string = newDashboardName.trim();
      if (!trimmedName) {
        return;
      }

      setIsAdding(true);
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

        const chartComponent: DashboardChartComponent = buildChartComponent();

        const initialConfig: DashboardViewConfig =
          DashboardViewConfigUtil.addComponentToDashboard({
            component: chartComponent,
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

        notifyChartAdded({
          dashboardId: createdId,
          dashboardName: trimmedName,
          chartComponentId: chartComponent.componentId.toString(),
        });

        props.onClose();
        return;
      } catch (err) {
        setError(API.getFriendlyMessage(err));
      }

      setIsAdding(false);
    };

  // Nothing chartable yet — nudge instead of writing an empty widget.
  if (serializedQueries.length === 0) {
    return (
      <ConfirmModal
        title="Nothing to Add Yet"
        description="Select a metric in the explorer before adding this view to a dashboard."
        submitButtonText="Close"
        submitButtonType={ButtonStyleType.NORMAL}
        onSubmit={props.onClose}
      />
    );
  }

  if (error) {
    return (
      <ConfirmModal
        title="Could Not Add Chart"
        description={error}
        // Its title says what failed: the explanation does not again (#7680).
        titleSaysWhatFailed={true}
        submitButtonText="Close"
        submitButtonType={ButtonStyleType.NORMAL}
        onSubmit={props.onClose}
      />
    );
  }

  if (isAdding) {
    return (
      <ConfirmModal
        title="Add to Dashboard"
        description="Adding this chart to the dashboard..."
        isLoading={true}
        submitButtonText="Close"
        submitButtonType={ButtonStyleType.NORMAL}
        onSubmit={props.onClose}
      />
    );
  }

  const modeToggle: ReactElement | undefined = canCreateDashboard ? (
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
  ) : undefined;

  if (mode === "new" && canCreateDashboard) {
    return (
      <Modal
        title="Add to Dashboard"
        description={translationKey(
          "Choose an existing dashboard or create a new one for this telemetry widget.",
        )}
        onClose={props.onClose}
        isLoading={isAdding}
        disableSubmitButton={isAdding || newDashboardName.trim().length === 0}
        submitButtonText="Create and Add Widget"
        onSubmit={() => {
          void createNewDashboardWithChart();
        }}
      >
        <div className="space-y-4">
          {modeToggle}
          <div className="space-y-2">
            <label
              htmlFor="new-metric-dashboard-name"
              className="block text-sm font-medium text-gray-700"
            >
              {translator.translateText("Dashboard Name")}
            </label>
            <Input
              id="new-metric-dashboard-name"
              value={newDashboardName}
              onChange={(value: string) => {
                setNewDashboardName(value);
              }}
              placeholder="Checkout Service Telemetry"
              dataTestId="new-metric-dashboard-name"
            />
            <p className="text-xs text-gray-500">
              {translator.translateText(
                "Creates a new dashboard in this project with this widget already added.",
              )}
            </p>
          </div>
        </div>
      </Modal>
    );
  }

  return (
    <ModelListModal<Dashboard>
      modalTitle="Add to Dashboard"
      modalDescription={
        canCreateDashboard
          ? translationKey(
              "Choose an existing dashboard or create a new one for this telemetry widget.",
            )
          : translationKey(
              "Select the dashboard this chart should be added to.",
            )
      }
      topContent={modeToggle}
      modelType={Dashboard}
      titleField="name"
      descriptionField="description"
      isSearchEnabled={true}
      /*
       * The project's dashboards, searched on the server as the person types
       * (#10764): the list read the first 10,000 and filtered them here, so a
       * dashboard past them could not be picked.
       */
      searchesServer={true}
      noItemsMessage={
        canCreateDashboard
          ? "No dashboards yet. Switch to New Dashboard to create one."
          : "No dashboards yet. Create a dashboard first, then add this chart to it."
      }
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
      onClose={props.onClose}
      onSave={(dashboards: Array<Dashboard>) => {
        const selectedDashboard: Dashboard | undefined = dashboards[0];
        if (!selectedDashboard) {
          props.onClose();
          return;
        }
        void addChartToDashboard(selectedDashboard);
      }}
    />
  );
};

export default AddToDashboardModal;
