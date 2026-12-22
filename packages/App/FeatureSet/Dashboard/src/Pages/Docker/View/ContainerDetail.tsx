import PageComponentProps from "../../PageComponentProps";
import { getUnnamedText } from "../../../Components/Dashboard/Components/DashboardWidgetFallbackWords";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import Card from "Common/UI/Components/Card/Card";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";
import DatabaseServerWorkloadBadge from "../../../Components/DatabaseServer/DatabaseServerWorkloadBadge";
import { DatabaseWorkloadTarget } from "../../../Components/DatabaseServer/DatabaseWorkloadLookup";
import useContainerDatabaseWorkloadTarget from "../../../Components/DatabaseServer/useContainerDatabaseWorkloadTarget";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import { Tab } from "Common/UI/Components/Tabs/Tab";
import DashboardLogsViewer from "../../../Components/Logs/LogsViewer";
import {
  buildSavedViewScope,
  SavedViewScopeKind,
} from "Common/Utils/Telemetry/SavedViewScope";
import Query from "Common/Types/BaseDatabase/Query";
import Log from "Common/Models/AnalyticsModels/Log";
import EmbeddedMetricCard from "../../../Components/Metrics/EmbeddedMetricCard";
import MetricQueryConfigData from "Common/Types/Metrics/MetricQueryConfigData";
import MetricsAggregationType from "Common/Types/Metrics/MetricsAggregationType";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import ResourcePartReadError from "../../../Components/ResourcePart/ResourcePartReadError";
import ResourcePartTabs from "../../../Components/ResourcePart/ResourcePartTabs";
import ContainerHostContainerHero from "../../../Components/ContainerHost/ContainerHostContainerHero";
import ContainerHostContainerOverview from "../../../Components/ContainerHost/ContainerHostContainerOverview";
import {
  ContainerHostContainer,
  getContainerHostPartAttention,
} from "../../../Components/ContainerHost/ContainerHostHealth";
import { ResourcePartAttention } from "../../../Components/ResourcePart/ResourcePartTypes";
import {
  ContainerHostRoutes,
  DOCKER_CONTAINER_HOST_RUNTIME,
  getContainerHostRoutes,
} from "../../../Components/ContainerHost/ContainerHostRuntime";
import useContainerHostReadings, {
  ContainerHostReadingsState,
} from "../../../Components/ContainerHost/UseContainerHostReadings";

/*
 * A Docker container's page: its hero (its state by the host's rules, the
 * host it runs on, its image and Compose project), its Overview - what needs
 * attention on it, what it uses, how often it restarted, what is open on it,
 * the container alerts and its details (ContainerHostContainerOverview) -
 * its metrics and its logs.
 */

/*
 * Labels for the locked chips the Logs tab builds from logQuery.attributes.
 * Without them the chips read as raw OTel resource keys
 * ("resource.container.id: 3f2a9c…"). Display only — the query keeps
 * filtering on the attribute keys and values.
 */
const LOG_ATTRIBUTE_DISPLAY_KEYS: Record<string, string> = {
  "resource.host.name": "Docker Host",
  "resource.container.runtime": "Runtime",
  "resource.container.id": "Container",
};

const DockerHostContainerDetail: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(2);
  const containerName: string = Navigation.getLastParamAsString();

  const [host, setHost] = useState<DockerHost | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const fetchData: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    setError("");
    try {
      const item: DockerHost | null = await ModelAPI.getItem({
        modelType: DockerHost,
        id: modelId,
        select: {
          hostIdentifier: true,
          name: true,
        },
      });

      if (!item?.hostIdentifier) {
        setError("Host not found.");
        setIsLoading(false);
        return;
      }

      setHost(item);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }
    setIsLoading(false);
  };

  useEffect(() => {
    fetchData().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, [containerName]);

  /*
   * Every container of the host with its latest readings (the host's
   * newest reading is what this one is measured against), its restarts and
   * its inventory row - its id, image, labels and when its run started.
   */
  const readingsState: ContainerHostReadingsState = useContainerHostReadings({
    runtime: DOCKER_CONTAINER_HOST_RUNTIME,
    hostId: modelId,
    hostIdentifier: host?.hostIdentifier as string | undefined,
  });

  const container: ContainerHostContainer | null = useMemo(() => {
    return (
      readingsState.readings?.containers.find(
        (candidate: ContainerHostContainer): boolean => {
          return candidate.name === containerName;
        },
      ) || null
    );
  }, [readingsState.readings, containerName]);

  /*
   * filelog-ingested logs only carry resource.container.id (not name), so
   * the name -> id mapping comes from the container's readings and its
   * inventory row, and the Logs tab filters precisely to THIS container.
   */
  const containerId: string = container?.containerId || "";
  const containerImage: string = container?.image || "";

  const logQuery: Query<Log> = useMemo(() => {
    const attributeFilters: Record<string, string> = {
      "resource.host.name": host?.hostIdentifier || "",
      "resource.container.runtime": "docker",
    };

    /*
     * filelog records the container id (not name) from the file path.
     * If we resolved it from docker_stats metrics, filter exactly.
     */
    if (containerId) {
      attributeFilters["resource.container.id"] = containerId;
    }

    // Cast via `any` to sidestep a TS2589 depth error on Query<Log>.
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const q: any = { attributes: attributeFilters };
    return q as Query<Log>;
  }, [host?.hostIdentifier, containerId]);

  /*
   * What the Logs tab's locked chips read. The filter matches the host's
   * machine identifier and the container's id (filelog only records the
   * id), but a person knows the host by its name and the container by the
   * name they clicked through from — show those instead.
   */
  const logAttributeDisplayValues: Record<string, string> = useMemo(() => {
    const displayValues: Record<string, string> = {
      "resource.host.name": host?.name || host?.hostIdentifier || "",
    };

    if (containerId) {
      displayValues["resource.container.id"] = containerName || containerId;
    }

    return displayValues;
  }, [host?.name, host?.hostIdentifier, containerId, containerName]);

  const metricQueryConfigs: Array<MetricQueryConfigData> = useMemo(() => {
    const hostIdentifier: string = host?.hostIdentifier || "";

    const commonAttributes: Record<string, string> = {
      "resource.host.name": hostIdentifier,
      "resource.container.runtime": "docker",
      "resource.container.name": containerName,
    };

    const cpuQuery: MetricQueryConfigData = {
      metricAliasData: {
        metricVariable: "container_cpu",
        title: translator.translateText("CPU Utilization"),
        description: translator.translateTemplate(
          "CPU utilization for {{containerName}}",
          { containerName: containerName },
        ),
        legend: translator.translateText("CPU %"),
        legendUnit: "%",
      },
      metricQueryData: {
        filterData: {
          metricName: "container.cpu.utilization",
          attributes: commonAttributes,
          aggegationType: MetricsAggregationType.Avg,
          aggregateBy: {},
        },
      },
    };

    const memPctQuery: MetricQueryConfigData = {
      metricAliasData: {
        metricVariable: "container_memory_percent",
        title: translator.translateText("Memory Usage"),
        description: translator.translateTemplate(
          "Memory usage percentage for {{containerName}}",
          { containerName: containerName },
        ),
        legend: translator.translateText("Memory %"),
        legendUnit: "%",
      },
      metricQueryData: {
        filterData: {
          metricName: "container.memory.percent",
          attributes: commonAttributes,
          aggegationType: MetricsAggregationType.Avg,
          aggregateBy: {},
        },
      },
    };

    return [cpuQuery, memPctQuery];
  }, [host?.hostIdentifier, containerName]);

  /*
   * The Database discovered in this container, if any: by its name, or the
   * Swarm / Compose service discovery groups a database image under — read
   * from the container's inventory row (its labels, and its image when no
   * recent metric carried one).
   */
  const databaseTarget: DatabaseWorkloadTarget | null =
    useContainerDatabaseWorkloadTarget({
      platform: "docker",
      hostId: modelId,
      containerName: containerName,
      imageName: containerImage,
    });

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!host) {
    return <ErrorMessage message="Host not found." />;
  }

  const routes: ContainerHostRoutes = getContainerHostRoutes(
    DOCKER_CONTAINER_HOST_RUNTIME,
    modelId,
  );
  const hostName: string = host.name || host.hostIdentifier || getUnnamedText();
  const hostLatestReadingAt: Date | null =
    readingsState.readings?.hostLatestReadingAt || null;
  // Read once: the Overview's card lists it, the hero's status opens it.
  const attention: ResourcePartAttention = getContainerHostPartAttention({
    container: container,
    hostLatestReadingAt: hostLatestReadingAt,
  });

  const tabs: Array<Tab> = [
    {
      name: "Overview",
      children:
        readingsState.isLoading && !readingsState.readings ? (
          <PageSkeleton />
        ) : readingsState.error && !readingsState.readings ? (
          <ResourcePartReadError
            testId="container-host-container-read-error"
            title="Couldn't load this container"
            message={readingsState.error}
            onRetry={readingsState.refresh}
          />
        ) : (
          <ContainerHostContainerOverview
            runtime={DOCKER_CONTAINER_HOST_RUNTIME}
            hostId={modelId}
            hostName={hostName}
            hostIdentifier={host.hostIdentifier || ""}
            container={container}
            hostLatestReadingAt={hostLatestReadingAt}
            attention={attention}
            hasRestartCounts={Boolean(readingsState.readings?.hasRestartCounts)}
            routes={routes}
            readAt={readingsState.readings?.readAt || new Date()}
          />
        ),
    },
    {
      name: "Metrics",
      children: (
        <EmbeddedMetricCard
          title={translator.translateTemplate(
            "Container Metrics: {{containerName}}",
            { containerName: containerName },
          )}
          isTitleTranslated={true}
          description="CPU and memory usage for this container."
          queryConfigs={metricQueryConfigs}
        />
      ),
    },
    {
      name: "Logs",
      children: (
        <Card
          title="Container Logs"
          description={
            containerId
              ? "Live OpenTelemetry logs for this container."
              : "Showing logs for this Docker host. Specific container filtering is unavailable until the agent reports container metadata."
          }
        >
          <DashboardLogsViewer
            offersCreateMonitor={true}
            id={`docker-container-logs-${containerName}`}
            savedViewScope={buildSavedViewScope(
              SavedViewScopeKind.DockerContainer,
              modelId,
              containerName,
            )}
            logQuery={logQuery}
            attributeFilterDisplayKeys={LOG_ATTRIBUTE_DISPLAY_KEYS}
            attributeFilterDisplayValues={logAttributeDisplayValues}
            showFilters={true}
            enableRealtime={true}
            noLogsMessage="Make sure the Docker agent's filelog receiver is collecting logs from /var/lib/docker/containers."
          />
        </Card>
      ),
    },
  ];

  return (
    <Fragment>
      <ContainerHostContainerHero
        containerName={containerName}
        container={container}
        hostLatestReadingAt={hostLatestReadingAt}
        hostName={hostName}
        hostRoute={routes.hostRoute}
        attention={attention}
      />
      <DatabaseServerWorkloadBadge
        resourceLabel="container"
        target={databaseTarget}
      />
      <ResourcePartTabs label="Container" tabs={tabs} />
    </Fragment>
  );
};

export default DockerHostContainerDetail;
