import GuidedSetupFrame, { GuidedSetupFrameStep } from "../GuidedSetupFrame";
import GuidedSetupRunStore, {
  GuidedSetupRun,
  GuidedSetupRunSync,
  getFirstOpenStepKey,
} from "../GuidedSetupProgress";
import GuidedSetupSummaryCard, {
  GuidedSetupSummaryDetailRow,
  GuidedSetupSummaryNextLink,
} from "../GuidedSetupSummaryCard";
import useGuidedSetupRunSync from "../UseGuidedSetupRunSync";
import {
  INFRASTRUCTURE_SETUP,
  INFRASTRUCTURE_SETUP_COPY,
  InfrastructureSetupProgressFacts,
  InfrastructureSetupRowFacts,
  InfrastructureSetupRunValue,
  InfrastructureSetupStep,
  InfrastructureTarget,
  InfrastructureTargetOption,
  getAvailableInfrastructureTargets,
  getInfrastructureChooseRows,
  getInfrastructureConnectRows,
  getInfrastructureSetupProgress,
  getInfrastructureTargetOption,
  isInfrastructureSetupFinished,
  isInfrastructureTarget,
} from "./InfrastructureSetup";
import InfrastructureSetupApi, {
  InfrastructureConnectedResource,
} from "./InfrastructureSetupApi";
import AppLink from "../../AppLink/AppLink";
import DockerDocumentationCard from "../../Docker/DocumentationCard";
import AddHostGuide from "../../HostCollector/AddHostGuide";
import KubernetesDocumentationCard from "../../Kubernetes/DocumentationCard";
import ResourceConnectionWatch from "../../ResourceOnboarding/ResourceConnectionWatch";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import { ProjectProductsState } from "../../../Utils/ProjectProducts/ProjectProductsStore";
import useProjectProducts from "../../../Utils/ProjectProducts/UseProjectProducts";
import CloudAccount from "Common/Models/DatabaseModels/CloudAccount";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import Host from "Common/Models/DatabaseModels/Host";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import ActivationMilestone from "Common/Types/Analytics/ActivationMilestone";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import ProductKey from "Common/Types/Product/ProductKey";
import { getOffProducts } from "Common/Types/Product/ServerProducts";
import {
  WELCOME_STEP_MINUTES,
  WelcomeStep,
} from "Common/Types/WelcomeChecklist/WelcomeChecklist";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import API from "Common/UI/Utils/API/API";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import UserUtil from "Common/UI/Utils/User";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useState,
} from "react";

/*
 * GUIDED SETUP: CONNECT YOUR SERVERS, KUBERNETES, CLOUD OR DOCKER (#11670).
 *
 * Replaces the broken WelcomeStep.Infrastructure link to /hosts with a real
 * two-step guided setup in GuidedSetupFrame:
 *   1. Pick what to connect (Server/Host, Kubernetes Cluster, Cloud Account,
 *      or Docker Host), with a bridge to the full Connect Data Sources hub.
 *   2. Follow the live setup guide (Ingestion Key + connect command) and wait
 *      for OneUptime to confirm first data arrived.
 */

const routeOf: (page: PageMap, modelId?: string | undefined) => Route = (
  page: PageMap,
  modelId?: string | undefined,
): Route => {
  return RouteUtil.populateRouteParams(RouteMap[page] as Route, {
    modelId: modelId,
  });
};

const ACTIONS_CLASS_NAME: string = "flex flex-wrap items-center gap-3";

const InfrastructureGuidedSetup: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const userId: string = UserUtil.getUserId()?.toString() || "";
  const products: ProjectProductsState = useProjectProducts();

  const offProducts: Array<ProductKey> = useMemo(() => {
    return getOffProducts(products.answer.offOnServer || {});
  }, [products.answer.offOnServer]);

  const availableTargets: Array<InfrastructureTargetOption> = useMemo(() => {
    return getAvailableInfrastructureTargets(offProducts);
  }, [offProducts]);

  const store: GuidedSetupRunStore = useMemo(() => {
    return new GuidedSetupRunStore({
      setup: INFRASTRUCTURE_SETUP,
      projectId: ProjectUtil.getCurrentProjectId()?.toString() || "",
      userId: userId,
    });
  }, [userId]);
  const runSync: GuidedSetupRunSync = useGuidedSetupRunSync(store);

  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [loadError, setLoadError] = useState<string>("");
  const [target, setTarget] = useState<InfrastructureTarget | null>(null);
  const [connected, setConnected] =
    useState<InfrastructureConnectedResource | null>(null);
  const [existingResources, setExistingResources] = useState<
    Array<InfrastructureConnectedResource>
  >([]);
  const [openStepKey, setOpenStepKey] = useState<string | null>(
    InfrastructureSetupStep.Choose,
  );

  const translate: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  // Load saved run & verify the connected resource still exists.
  useEffect(() => {
    let isActive: boolean = true;

    const load: () => Promise<void> = async (): Promise<void> => {
      const stored: GuidedSetupRun = await store.load();
      const rawTarget: unknown = stored[InfrastructureSetupRunValue.Target];
      const loadedTarget: InfrastructureTarget | null = isInfrastructureTarget(
        rawTarget,
      )
        ? rawTarget
        : null;

      let loadedResource: InfrastructureConnectedResource | null = null;
      const resourceId: unknown =
        stored[InfrastructureSetupRunValue.ResourceId];

      if (loadedTarget && typeof resourceId === "string" && resourceId) {
        loadedResource = await InfrastructureSetupApi.loadResource({
          target: loadedTarget,
          id: resourceId,
        }).catch(() => {
          return null;
        });

        if (!loadedResource) {
          store.save({
            [InfrastructureSetupRunValue.ResourceId]: null,
            [InfrastructureSetupRunValue.ResourceName]: null,
          });
        }
      }

      if (!isActive) {
        return;
      }

      setTarget(loadedTarget);
      setConnected(loadedResource);
      setOpenStepKey(
        getFirstOpenStepKey(
          getInfrastructureSetupProgress({
            target: loadedTarget,
            hasConnectedResource: Boolean(loadedResource),
          }),
        ),
      );
      setIsLoading(false);
    };

    load().catch((err: Error) => {
      if (isActive) {
        setLoadError(API.getFriendlyMessage(err));
        setIsLoading(false);
      }
    });

    return () => {
      isActive = false;
    };
  }, [store]);

  // Whenever step 2 opens for a target, load already-reporting resources of that kind.
  useEffect(() => {
    if (!target || openStepKey !== InfrastructureSetupStep.Connect) {
      return;
    }

    let isActive: boolean = true;

    InfrastructureSetupApi.loadExistingResources(target)
      .then((items: Array<InfrastructureConnectedResource>) => {
        if (isActive) {
          setExistingResources(items);
        }
      })
      .catch(() => {
        if (isActive) {
          setExistingResources([]);
        }
      });

    return () => {
      isActive = false;
    };
  }, [target, openStepKey]);

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (loadError) {
    return <Alert type={AlertType.DANGER} title={loadError} />;
  }

  const facts: InfrastructureSetupProgressFacts = {
    target: target,
    hasConnectedResource: Boolean(connected),
  };
  const progress: ReturnType<typeof getInfrastructureSetupProgress> =
    getInfrastructureSetupProgress(facts);

  const selectedOption: InfrastructureTargetOption | null = target
    ? getInfrastructureTargetOption(target)
    : null;

  const chooseTarget: (nextTarget: InfrastructureTarget) => void = (
    nextTarget: InfrastructureTarget,
  ): void => {
    const isChangingTarget: boolean = target !== nextTarget;

    setTarget(nextTarget);
    if (isChangingTarget) {
      setConnected(null);
      setExistingResources([]);
      store.save({
        [InfrastructureSetupRunValue.Target]: nextTarget,
        [InfrastructureSetupRunValue.ResourceId]: null,
        [InfrastructureSetupRunValue.ResourceName]: null,
      });
    } else {
      store.save({
        [InfrastructureSetupRunValue.Target]: nextTarget,
      });
    }
    setOpenStepKey(InfrastructureSetupStep.Connect);
  };

  const confirmConnected: (
    resource: InfrastructureConnectedResource,
  ) => void = (resource: InfrastructureConnectedResource): void => {
    setConnected(resource);
    store.save({
      [InfrastructureSetupRunValue.Target]: resource.target,
      [InfrastructureSetupRunValue.ResourceId]: resource.id,
      [InfrastructureSetupRunValue.ResourceName]: resource.name,
    });
    setOpenStepKey(null);
  };

  const connectedResourceRoute: Route | undefined =
    connected && selectedOption
      ? routeOf(selectedOption.viewPageMap, connected.id)
      : undefined;

  const rowFacts: InfrastructureSetupRowFacts = {
    target: target,
    targetTitle: selectedOption ? translate(selectedOption.title) : undefined,
    resource: connected ? { id: connected.id, name: connected.name } : null,
    resourceRoute: connectedResourceRoute,
  };

  /*
   * STEP 1: CHOOSE WHAT TO CONNECT.
   */
  const chooseContent: ReactElement = (
    <div className="space-y-4">
      <p className="text-sm text-gray-600">
        {translate(INFRASTRUCTURE_SETUP_COPY.chooseHelp)}
      </p>
      <div
        className="grid grid-cols-1 gap-3 sm:grid-cols-2"
        data-testid="infrastructure-setup-targets"
      >
        {availableTargets.map(
          (option: InfrastructureTargetOption): ReactElement => {
            const isSelected: boolean = target === option.target;

            return (
              <button
                key={option.target}
                type="button"
                onClick={() => {
                  chooseTarget(option.target);
                }}
                aria-pressed={isSelected}
                data-testid={`infrastructure-setup-target-${option.target}`}
                className={`group flex items-start gap-3.5 rounded-xl border p-4 text-left transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                  isSelected
                    ? "border-indigo-500 bg-indigo-50/40 ring-1 ring-indigo-500"
                    : "border-gray-200 bg-white hover:border-indigo-300 hover:bg-gray-50"
                }`}
              >
                <span
                  className={`flex h-10 w-10 flex-shrink-0 items-center justify-center rounded-lg ${option.iconBackgroundClassName}`}
                >
                  <Icon
                    icon={option.icon}
                    className={`h-5 w-5 ${option.iconColorClassName}`}
                  />
                </span>
                <span className="min-w-0 flex-1">
                  <span className="block text-sm font-semibold text-gray-900">
                    {translate(option.title)}
                  </span>
                  <span className="mt-1 block text-xs leading-5 text-gray-600">
                    {translate(option.description)}
                  </span>
                </span>
              </button>
            );
          },
        )}
      </div>
      <div className="pt-1">
        <AppLink
          to={routeOf(PageMap.HOME_CONNECT)}
          dataTestId="infrastructure-setup-browse-all"
          className="inline-flex items-center gap-1.5 text-sm font-medium text-indigo-600 underline-offset-2 hover:text-indigo-800 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
        >
          <span>{translate(INFRASTRUCTURE_SETUP_COPY.browseAllSources)}</span>
          <Icon icon={IconProp.ChevronRight} className="h-4 w-4" />
        </AppLink>
      </div>
    </div>
  );

  /*
   * STEP 2: CONNECT AND VERIFY FIRST DATA.
   */
  const renderTargetGuide: () => ReactElement = (): ReactElement => {
    if (!target || !selectedOption) {
      return <></>;
    }

    switch (target) {
      case InfrastructureTarget.Host:
        return (
          <div
            className="space-y-4"
            data-testid="infrastructure-setup-host-guide"
          >
            <p className="text-sm text-gray-600">
              {translate(INFRASTRUCTURE_SETUP_COPY.connectHostHelp)}
            </p>
            {/*
             * Done when the host's first data arrives, not when its
             * collector registers: the step verifies first data, and a
             * host whose config did not start registers but never reports
             * - the guide's last step says why, and the step waits on.
             */}
            <AddHostGuide
              isBare={true}
              onHostReporting={(host: Host) => {
                const id: string = host._id?.toString() || "";
                if (id) {
                  confirmConnected({
                    id: id,
                    name: host.name || host.hostIdentifier || "",
                    target: InfrastructureTarget.Host,
                  });
                }
              }}
            />
          </div>
        );

      case InfrastructureTarget.Kubernetes:
        return (
          <div
            className="space-y-5"
            data-testid="infrastructure-setup-kubernetes-guide"
          >
            <p className="text-sm text-gray-600">
              {translate(INFRASTRUCTURE_SETUP_COPY.connectKubernetesHelp)}
            </p>
            <KubernetesDocumentationCard
              title={translate(selectedOption.title)}
              description=""
              isBare={true}
            />
            <div>
              <h3 className="mb-2 text-sm font-semibold text-gray-900">
                {translate(INFRASTRUCTURE_SETUP_COPY.waitTitle)}
              </h3>
              <ResourceConnectionWatch
                modelType={KubernetesCluster}
                nameField="clusterIdentifier"
                viewPage={PageMap.KUBERNETES_CLUSTER_VIEW}
                viewText={selectedOption.viewText}
                products={[ProductKey.Kubernetes]}
                firstDataMilestones={[ActivationMilestone.FirstMetricsReceived]}
                onConnected={(record: BaseModel) => {
                  const id: string = record._id?.toString() || "";
                  const name: unknown =
                    record.getColumnValue("name") ||
                    record.getColumnValue("clusterIdentifier");
                  if (id) {
                    confirmConnected({
                      id: id,
                      name: typeof name === "string" ? name : "",
                      target: InfrastructureTarget.Kubernetes,
                    });
                  }
                }}
              />
            </div>
          </div>
        );

      case InfrastructureTarget.Cloud:
        return (
          <div
            className="space-y-5"
            data-testid="infrastructure-setup-cloud-guide"
          >
            <p className="text-sm text-gray-600">
              {translate(INFRASTRUCTURE_SETUP_COPY.connectCloudHelp)}
            </p>
            <div className={ACTIONS_CLASS_NAME}>
              <Button
                title={INFRASTRUCTURE_SETUP_COPY.openCloudConnect}
                buttonStyle={ButtonStyleType.PRIMARY}
                icon={IconProp.Cloud}
                dataTestId="infrastructure-setup-open-cloud-connect"
                onClick={() => {
                  Navigation.navigate(routeOf(PageMap.CLOUD_CONNECT), {
                    openInNewTab: true,
                  });
                }}
              />
            </div>
            <div>
              <h3 className="mb-2 text-sm font-semibold text-gray-900">
                {translate(INFRASTRUCTURE_SETUP_COPY.waitTitle)}
              </h3>
              <ResourceConnectionWatch
                modelType={CloudAccount}
                viewPage={PageMap.CLOUD_ACCOUNT_VIEW}
                viewText={selectedOption.viewText}
                products={[ProductKey.Cloud]}
                onConnected={(record: BaseModel) => {
                  const id: string = record._id?.toString() || "";
                  const name: unknown =
                    record.getColumnValue("name") ||
                    record.getColumnValue("providerAccountName");
                  if (id) {
                    confirmConnected({
                      id: id,
                      name: typeof name === "string" ? name : "",
                      target: InfrastructureTarget.Cloud,
                    });
                  }
                }}
              />
            </div>
          </div>
        );

      case InfrastructureTarget.Docker:
        return (
          <div
            className="space-y-5"
            data-testid="infrastructure-setup-docker-guide"
          >
            <p className="text-sm text-gray-600">
              {translate(INFRASTRUCTURE_SETUP_COPY.connectDockerHelp)}
            </p>
            <DockerDocumentationCard
              title={translate(selectedOption.title)}
              description=""
              isBare={true}
            />
            <div>
              <h3 className="mb-2 text-sm font-semibold text-gray-900">
                {translate(INFRASTRUCTURE_SETUP_COPY.waitTitle)}
              </h3>
              <ResourceConnectionWatch
                modelType={DockerHost}
                nameField="hostIdentifier"
                viewPage={PageMap.DOCKER_HOST_VIEW}
                viewText={selectedOption.viewText}
                products={[ProductKey.Docker]}
                firstDataMilestones={[ActivationMilestone.FirstMetricsReceived]}
                onConnected={(record: BaseModel) => {
                  const id: string = record._id?.toString() || "";
                  const name: unknown =
                    record.getColumnValue("name") ||
                    record.getColumnValue("hostIdentifier");
                  if (id) {
                    confirmConnected({
                      id: id,
                      name: typeof name === "string" ? name : "",
                      target: InfrastructureTarget.Docker,
                    });
                  }
                }}
              />
            </div>
          </div>
        );
    }
  };

  const connectContent: ReactElement = connected ? (
    <div className="space-y-4">
      <p className="text-sm text-gray-700">
        {translator.translateTemplate(INFRASTRUCTURE_SETUP_COPY.connectedLine, {
          name: connected.name,
        })}
      </p>
      <div className={ACTIONS_CLASS_NAME}>
        <Button
          title={INFRASTRUCTURE_SETUP_COPY.continueButton}
          buttonStyle={ButtonStyleType.PRIMARY}
          dataTestId="infrastructure-setup-connect-continue"
          onClick={() => {
            setOpenStepKey(getFirstOpenStepKey(progress));
          }}
        />
        <Button
          title={INFRASTRUCTURE_SETUP_COPY.changeTarget}
          buttonStyle={ButtonStyleType.OUTLINE}
          onClick={() => {
            setOpenStepKey(InfrastructureSetupStep.Choose);
          }}
        />
      </div>
    </div>
  ) : (
    <div className="space-y-5">
      {renderTargetGuide()}

      {existingResources.length > 0 ? (
        <div
          data-testid="infrastructure-setup-existing"
          className="border-t border-gray-100 pt-4"
        >
          <h3 className="text-sm font-semibold text-gray-900">
            {translate(INFRASTRUCTURE_SETUP_COPY.existingTitle)}
          </h3>
          <p className="mt-1 text-sm text-gray-500">
            {translate(INFRASTRUCTURE_SETUP_COPY.existingHelp)}
          </p>
          <div className="mt-2 flex flex-wrap gap-2">
            {existingResources.map(
              (candidate: InfrastructureConnectedResource): ReactElement => {
                return (
                  <button
                    key={candidate.id}
                    type="button"
                    data-testid={`infrastructure-setup-use-existing-${candidate.id}`}
                    onClick={() => {
                      confirmConnected(candidate);
                    }}
                    className="inline-flex max-w-full items-center rounded-md border border-gray-300 bg-white px-3 py-1.5 text-sm font-medium text-gray-700 shadow-sm hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                  >
                    <span className="truncate">
                      {translator.translateTemplate(
                        INFRASTRUCTURE_SETUP_COPY.useResource,
                        { name: candidate.name },
                      )}
                    </span>
                  </button>
                );
              },
            )}
          </div>
        </div>
      ) : (
        <></>
      )}

      <div className={ACTIONS_CLASS_NAME}>
        <Button
          title={INFRASTRUCTURE_SETUP_COPY.changeTarget}
          buttonStyle={ButtonStyleType.OUTLINE}
          dataTestId="infrastructure-setup-change-target"
          onClick={() => {
            setOpenStepKey(InfrastructureSetupStep.Choose);
          }}
        />
      </div>
    </div>
  );

  const steps: Array<GuidedSetupFrameStep> = [
    {
      key: InfrastructureSetupStep.Choose,
      isDone: progress[0]!.isDone,
      title: INFRASTRUCTURE_SETUP_COPY.chooseTitle,
      description: INFRASTRUCTURE_SETUP_COPY.chooseDescription,
      outcome: INFRASTRUCTURE_SETUP_COPY.chooseOutcome,
      doneLine: selectedOption ? translate(selectedOption.title) : undefined,
      resources: getInfrastructureChooseRows(rowFacts),
      content: chooseContent,
    },
    {
      key: InfrastructureSetupStep.Connect,
      isDone: progress[1]!.isDone,
      title: INFRASTRUCTURE_SETUP_COPY.connectTitle,
      description: INFRASTRUCTURE_SETUP_COPY.connectDescription,
      outcome: INFRASTRUCTURE_SETUP_COPY.connectOutcome,
      doneLine: connected
        ? translator.translateTemplate(
            INFRASTRUCTURE_SETUP_COPY.connectedLine,
            { name: connected.name },
          )
        : undefined,
      resources: getInfrastructureConnectRows(rowFacts),
      content: connectContent,
    },
  ];

  const summaryRows: Array<GuidedSetupSummaryDetailRow> =
    connected && selectedOption
      ? [
          {
            key: "type",
            label: translate(INFRASTRUCTURE_SETUP_COPY.summaryType),
            value: translate(selectedOption.title),
          },
          {
            key: "resource",
            label: translate(INFRASTRUCTURE_SETUP_COPY.summaryResource),
            value: connectedResourceRoute ? (
              <AppLink
                to={connectedResourceRoute}
                className="font-medium text-indigo-600 hover:text-indigo-800 hover:underline"
              >
                {connected.name}
              </AppLink>
            ) : (
              connected.name
            ),
          },
          {
            key: "status",
            label: translate(INFRASTRUCTURE_SETUP_COPY.summaryStatus),
            value: translate(INFRASTRUCTURE_SETUP_COPY.summaryStatusConnected),
          },
        ]
      : [];

  const nextLinks: Array<GuidedSetupSummaryNextLink> = [];

  if (connected && connectedResourceRoute) {
    nextLinks.push({
      key: "open-resource",
      label: translator.translateTemplate(
        INFRASTRUCTURE_SETUP_COPY.nextOpenResource,
        { name: connected.name },
      ),
      to: connectedResourceRoute,
      dataTestId: "infrastructure-setup-next-open",
    });
  }

  if (!offProducts.includes(ProductKey.Inventory)) {
    nextLinks.push({
      key: "view-fleet",
      label: translate(INFRASTRUCTURE_SETUP_COPY.nextViewFleet),
      to: routeOf(PageMap.INVENTORY_FLEET),
      dataTestId: "infrastructure-setup-next-fleet",
    });
  }

  nextLinks.push({
    key: "connect-more",
    label: translate(INFRASTRUCTURE_SETUP_COPY.nextConnectMore),
    to: routeOf(PageMap.HOME_CONNECT),
    dataTestId: "infrastructure-setup-next-connect",
  });

  if (!offProducts.includes(ProductKey.Monitors)) {
    nextLinks.push({
      key: "create-monitor",
      label: translate(INFRASTRUCTURE_SETUP_COPY.nextCreateMonitor),
      to: routeOf(PageMap.MONITOR_GUIDED_SETUP),
      dataTestId: "infrastructure-setup-next-monitor",
    });
  }

  const summary: ReactElement = (
    <GuidedSetupSummaryCard
      title={translator.translateTemplate(
        INFRASTRUCTURE_SETUP_COPY.summaryTitle,
        { name: connected?.name || "" },
      )}
      titleDataTestId="infrastructure-setup-summary-title"
      rows={summaryRows}
      nextTitle={
        translator.translateText(INFRASTRUCTURE_SETUP_COPY.summaryNext) || ""
      }
      nextLinks={nextLinks}
      backToSetupRoute={routeOf(PageMap.HOME)}
      actions={
        <Button
          title={INFRASTRUCTURE_SETUP_COPY.startOver}
          buttonStyle={ButtonStyleType.OUTLINE}
          dataTestId="infrastructure-setup-start-over"
          onClick={() => {
            store.forget();
            setTarget(null);
            setConnected(null);
            setExistingResources([]);
            setOpenStepKey(InfrastructureSetupStep.Choose);
          }}
        />
      }
    />
  );

  return (
    <GuidedSetupFrame
      setup={INFRASTRUCTURE_SETUP}
      steps={steps}
      openStepKey={openStepKey}
      onOpenStep={(key: string) => {
        setOpenStepKey(key);
      }}
      summary={summary}
      isFinished={isInfrastructureSetupFinished(facts)}
      minutes={WELCOME_STEP_MINUTES[WelcomeStep.Infrastructure]}
      runSync={runSync}
      onRetryRunSync={() => {
        void store.retry();
      }}
    />
  );
};

export default InfrastructureGuidedSetup;
