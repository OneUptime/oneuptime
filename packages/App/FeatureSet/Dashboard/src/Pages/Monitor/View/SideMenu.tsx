import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import SideMenu, {
  SideMenuSectionProps,
  SideMenuItemProps,
} from "Common/UI/Components/SideMenu/SideMenu";
import React, { FunctionComponent, ReactElement } from "react";
import MonitorModel from "Common/Models/DatabaseModels/Monitor";
import { addDeveloperSideMenuSection } from "../../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../../Components/DeveloperDocs/DeveloperDocsPages";

export interface ComponentProps {
  modelId: ObjectID;
  monitorType: MonitorType;
}

const DashboardSideMenu: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const isProbeableMonitor: boolean = MonitorTypeHelper.isProbableMonitor(
    props.monitorType,
  );

  const isManualMonitor: boolean = MonitorTypeHelper.isManualMonitor(
    props.monitorType,
  );

  // Overview section items
  const overviewItems: SideMenuItemProps[] = [
    {
      link: {
        title: "Overview",
        to: RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITOR_VIEW] as Route,
          { modelId: props.modelId },
        ),
      },
      icon: IconProp.Info,
    },
  ];

  overviewItems.push({
    link: {
      title: "Metrics",
      to: RouteUtil.populateRouteParams(
        RouteMap[PageMap.MONITOR_VIEW_METRICS] as Route,
        { modelId: props.modelId },
      ),
    },
    icon: IconProp.Heartbeat,
  });

  overviewItems.push({
    link: {
      title: "Status Timeline",
      to: RouteUtil.populateRouteParams(
        RouteMap[PageMap.MONITOR_VIEW_STATUS_TIMELINE] as Route,
        { modelId: props.modelId },
      ),
    },
    icon: IconProp.Timeline,
  });

  overviewItems.push({
    link: {
      title: "SLOs",
      to: RouteUtil.populateRouteParams(
        RouteMap[PageMap.MONITOR_VIEW_SLOS] as Route,
        { modelId: props.modelId },
      ),
    },
    icon: IconProp.Gauge,
  });

  // Activity section items
  const activityItems: SideMenuItemProps[] = [
    {
      link: {
        title: "Incidents",
        to: RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITOR_VIEW_INCIDENTS] as Route,
          { modelId: props.modelId },
        ),
      },
      icon: IconProp.Alert,
    },
    {
      link: {
        title: "Alerts",
        to: RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITOR_VIEW_ALERTS] as Route,
          { modelId: props.modelId },
        ),
      },
      icon: IconProp.ExclaimationCircle,
    },
    {
      link: {
        title: "Notification Logs",
        to: RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITOR_VIEW_NOTIFICATION_LOGS] as Route,
          { modelId: props.modelId },
        ),
      },
      icon: IconProp.Bell,
    },
  ];

  /*
   * Every check of every monitor but a Manual one is logged - the telemetry
   * worker's checks of a Metrics, Logs or Kubernetes monitor too - so every
   * monitor but a Manual one has its Monitoring Logs.
   */
  if (MonitorTypeHelper.hasMonitoringLogs(props.monitorType)) {
    activityItems.push({
      link: {
        title: "Monitoring Logs",
        to: RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITOR_VIEW_LOGS] as Route,
          { modelId: props.modelId },
        ),
      },
      icon: IconProp.Logs,
    });
  }

  // Configuration section items
  const configurationItems: SideMenuItemProps[] = [];

  if (MonitorTypeHelper.doesMonitorTypeHaveCriteria(props.monitorType)) {
    configurationItems.push({
      link: {
        title: "Criteria",
        to: RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITOR_VIEW_CRITERIA] as Route,
          { modelId: props.modelId },
        ),
      },
      icon: IconProp.Criteria,
    });
  }

  /*
   * Manual monitors never traverse the evaluation pipeline, so dependency
   * suppression can never act on them — offering the page would configure
   * a promise the product cannot keep.
   */
  if (!isManualMonitor) {
    configurationItems.push({
      link: {
        title: "Dependencies",
        to: RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITOR_VIEW_DEPENDENCIES] as Route,
          { modelId: props.modelId },
        ),
      },
      icon: IconProp.Link,
    });
  }

  /*
   * One page for how often the monitor is checked, the probes that check it
   * and how many of them must agree, as Create Monitor asks for them on one
   * step. Only monitors that probes check have one.
   */
  if (isProbeableMonitor) {
    configurationItems.push({
      link: {
        title: "Probes & Interval",
        to: RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITOR_VIEW_PROBES] as Route,
          { modelId: props.modelId },
        ),
      },
      icon: IconProp.Signal,
    });
  }

  if (MonitorTypeHelper.doesMonitorTypeHaveDocumentation(props.monitorType)) {
    configurationItems.push({
      link: {
        title: "Documentation",
        to: RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITOR_VIEW_DOCUMENTATION] as Route,
          { modelId: props.modelId },
        ),
      },
      icon: IconProp.Book,
    });
  }

  // Advanced section items
  const advancedItems: SideMenuItemProps[] = [
    {
      link: {
        title: "Owners",
        to: RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITOR_VIEW_OWNERS] as Route,
          { modelId: props.modelId },
        ),
      },
      icon: IconProp.Team,
    },
    {
      link: {
        title: "Custom Fields",
        to: RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITOR_VIEW_CUSTOM_FIELDS] as Route,
          { modelId: props.modelId },
        ),
      },
      icon: IconProp.TableCells,
    },
    {
      link: {
        title: "Settings",
        to: RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITOR_VIEW_SETTINGS] as Route,
          { modelId: props.modelId },
        ),
      },
      icon: IconProp.Settings,
    },
    {
      link: {
        title: "Audit Logs",
        to: RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITOR_VIEW_AUDIT_LOGS] as Route,
          { modelId: props.modelId },
        ),
      },
      icon: IconProp.ClipboardDocumentList,
    },
    {
      link: {
        title: "Delete Monitor",
        to: RouteUtil.populateRouteParams(
          RouteMap[PageMap.MONITOR_VIEW_DELETE] as Route,
          { modelId: props.modelId },
        ),
      },
      icon: IconProp.Trash,
      className: "danger-on-hover",
    },
  ];

  // Build sections array
  const sections: SideMenuSectionProps[] = [
    {
      title: "Overview",
      items: overviewItems,
    },
    {
      title: "Activity",
      items: activityItems,
    },
  ];

  /*
   * Only add Configuration section if there are items. It starts folded down
   * to its title, like every rarely used kind of section (by its title: see
   * SideMenuSectionState.ts): a monitor's criteria and probes are set up
   * once and tuned now and then, while its overview and activity above are
   * what this menu is opened for. It opens by itself on its own pages.
   */
  if (configurationItems.length > 0) {
    sections.push({
      title: "Configuration",
      items: configurationItems,
    });
  }

  sections.push({
    title: "Advanced",
    items: advancedItems,
  });

  addDeveloperSideMenuSection(sections, {
    modelType: MonitorModel,
    scope: DeveloperDocsScope.View,
    modelId: props.modelId,
  });

  return <SideMenu sections={sections} />;
};

export default DashboardSideMenu;
