import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import EmptyState from "Common/UI/Components/EmptyState/EmptyState";
import IconProp from "Common/Types/Icon/IconProp";
import CephCluster from "Common/Models/DatabaseModels/CephCluster";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import DockerSwarmCluster from "Common/Models/DatabaseModels/DockerSwarmCluster";
import Host from "Common/Models/DatabaseModels/Host";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import OpenStackCloud from "Common/Models/DatabaseModels/OpenStackCloud";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import ProxmoxCluster from "Common/Models/DatabaseModels/ProxmoxCluster";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import ObjectID from "Common/Types/ObjectID";
import Service from "Common/Models/DatabaseModels/Service";
import StorageArray from "Common/Models/DatabaseModels/StorageArray";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import { JSONObject } from "Common/Types/JSON";
import useInventoryItem, { UseInventoryItemResult } from "./useInventoryItem";
import {
  LinkedResource,
  LinkedResourceKind,
  describeMissingLink,
  getLinkedResourceKindForEntityType,
} from "./LinkedResource";
import {
  DatabaseEntityEndpoint,
  getDatabaseEntityEndpoint,
  resolveDatabaseServerIdForEndpoint,
} from "./ResolveTypedRowLink";
import EntityType from "Common/Types/Telemetry/EntityType";
import { MANAGED_DEVICE_RESOURCE_TYPE } from "Common/Types/DeviceManagement/ManagedDeviceIdentity";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * The shared body of an inventory item's Incidents / Alerts / Maintenance
 * tabs.
 *
 * Each of those pages differs only in which table it renders, so the whole of
 * the interesting part — resolve the item, resolve the typed row it points
 * at, and say something useful when there is not one — lives here once.
 *
 * The empty state is the point of the component. An item with no typed row
 * genuinely has no incidents, and an empty table would read as "nothing is
 * wrong" when the truth is "you are looking in the wrong place".
 */

export interface ComponentProps {
  modelId: ObjectID;
  /** Plural noun for this page: "incidents", "alerts", "maintenance windows". */
  signal: string;
  children: (resource: LinkedResource) => ReactElement;
  /*
   * A device a device manager imports, with no Host of its own (the Android
   * agent does not report it): what its device manager's monitors raised
   * about it, drawn in place of the empty state (#10007). The device the
   * item stands for is its ManagedDevice row.
   */
  renderManagedDevice?:
    | ((managedDeviceId: ObjectID) => ReactElement)
    | undefined;
}

type ResolveFunction = (
  item: InventoryItem,
  kind: LinkedResourceKind,
) => Promise<ObjectID | null>;

/*
 * The registry stamps `(resourceType, resourceId)` at reconcile time, so use
 * it when present. Rows written before that existed — and host / cluster rows,
 * which never carried it — fall back to the natural identity the entity key
 * was hashed from.
 */
const resolveResourceId: ResolveFunction = async (
  item: InventoryItem,
  kind: LinkedResourceKind,
): Promise<ObjectID | null> => {
  if (item.resourceType === kind && item.resourceId) {
    return new ObjectID(item.resourceId.toString());
  }

  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  if (!projectId) {
    return null;
  }

  const identifying: JSONObject = (item.identifyingAttributes ||
    {}) as JSONObject;

  if (kind === LinkedResourceKind.Service) {
    const name: string | undefined =
      (identifying["service.name"] as string | undefined) || item.displayName;

    if (!name) {
      return null;
    }

    const byTelemetryName: ListResult<Service> =
      await ModelAPI.getList<Service>({
        modelType: Service,
        query: { projectId, telemetryServiceName: name },
        select: { _id: true },
        sort: {},
        skip: 0,
        limit: 1,
      });

    let id: string | undefined = byTelemetryName.data[0]?._id;

    if (!id) {
      const byName: ListResult<Service> = await ModelAPI.getList<Service>({
        modelType: Service,
        query: { projectId, name },
        select: { _id: true },
        sort: {},
        skip: 0,
        limit: 1,
      });

      id = byName.data[0]?._id;
    }

    return id ? new ObjectID(id) : null;
  }

  if (kind === LinkedResourceKind.Host) {
    const hostIdentifier: string | undefined =
      (identifying["host.name"] as string | undefined) || item.displayName;

    if (!hostIdentifier) {
      return null;
    }

    const result: ListResult<Host> = await ModelAPI.getList<Host>({
      modelType: Host,
      query: { projectId, hostIdentifier },
      select: { _id: true },
      sort: {},
      skip: 0,
      limit: 1,
    });

    const id: string | undefined = result.data[0]?._id;

    return id ? new ObjectID(id) : null;
  }

  if (kind === LinkedResourceKind.KubernetesCluster) {
    const clusterIdentifier: string | undefined =
      (identifying["k8s.cluster.name"] as string | undefined) ||
      item.displayName;

    if (!clusterIdentifier) {
      return null;
    }

    const result: ListResult<KubernetesCluster> =
      await ModelAPI.getList<KubernetesCluster>({
        modelType: KubernetesCluster,
        query: { projectId, clusterIdentifier },
        select: { _id: true },
        sort: {},
        skip: 0,
        limit: 1,
      });

    const id: string | undefined = result.data[0]?._id;

    return id ? new ObjectID(id) : null;
  }

  if (kind === LinkedResourceKind.DockerHost) {
    const hostIdentifier: string | undefined =
      (identifying["host.name"] as string | undefined) || item.displayName;

    if (!hostIdentifier) {
      return null;
    }

    const result: ListResult<DockerHost> = await ModelAPI.getList<DockerHost>({
      modelType: DockerHost,
      query: { projectId, hostIdentifier },
      select: { _id: true },
      sort: {},
      skip: 0,
      limit: 1,
    });

    const id: string | undefined = result.data[0]?._id;

    return id ? new ObjectID(id) : null;
  }

  if (kind === LinkedResourceKind.PodmanHost) {
    const hostIdentifier: string | undefined =
      (identifying["host.name"] as string | undefined) || item.displayName;

    if (!hostIdentifier) {
      return null;
    }

    const result: ListResult<PodmanHost> = await ModelAPI.getList<PodmanHost>({
      modelType: PodmanHost,
      query: { projectId, hostIdentifier },
      select: { _id: true },
      sort: {},
      skip: 0,
      limit: 1,
    });

    const id: string | undefined = result.data[0]?._id;

    return id ? new ObjectID(id) : null;
  }

  if (kind === LinkedResourceKind.ProxmoxCluster) {
    const name: string | undefined =
      (identifying["proxmox.cluster.name"] as string | undefined) ||
      item.displayName;

    if (!name) {
      return null;
    }

    const result: ListResult<ProxmoxCluster> =
      await ModelAPI.getList<ProxmoxCluster>({
        modelType: ProxmoxCluster,
        query: { projectId, name },
        select: { _id: true },
        sort: {},
        skip: 0,
        limit: 1,
      });

    const id: string | undefined = result.data[0]?._id;

    return id ? new ObjectID(id) : null;
  }

  if (kind === LinkedResourceKind.OpenStackCloud) {
    const name: string | undefined =
      (identifying["openstack.cloud.name"] as string | undefined) ||
      item.displayName;

    if (!name) {
      return null;
    }

    const result: ListResult<OpenStackCloud> =
      await ModelAPI.getList<OpenStackCloud>({
        modelType: OpenStackCloud,
        query: { projectId, name },
        select: { _id: true },
        sort: {},
        skip: 0,
        limit: 1,
      });

    const id: string | undefined = result.data[0]?._id;

    return id ? new ObjectID(id) : null;
  }

  if (kind === LinkedResourceKind.VMwareVCenter) {
    const name: string | undefined =
      (identifying["vmware.vcenter.name"] as string | undefined) ||
      item.displayName;

    if (!name) {
      return null;
    }

    const result: ListResult<VMwareVCenter> =
      await ModelAPI.getList<VMwareVCenter>({
        modelType: VMwareVCenter,
        query: { projectId, name },
        select: { _id: true },
        sort: {},
        skip: 0,
        limit: 1,
      });

    const id: string | undefined = result.data[0]?._id;

    return id ? new ObjectID(id) : null;
  }

  if (kind === LinkedResourceKind.XcpNgPool) {
    const poolIdentifier: string | undefined =
      (identifying["xcp_ng.pool.id"] as string | undefined) || item.displayName;

    if (!poolIdentifier) {
      return null;
    }

    const result: ListResult<XcpNgPool> = await ModelAPI.getList<XcpNgPool>({
      modelType: XcpNgPool,
      query: { projectId, poolIdentifier },
      select: { _id: true },
      sort: {},
      skip: 0,
      limit: 1,
    });

    const id: string | undefined = result.data[0]?._id;

    return id ? new ObjectID(id) : null;
  }

  if (kind === LinkedResourceKind.CephCluster) {
    const name: string | undefined =
      (identifying["ceph.cluster.name"] as string | undefined) ||
      item.displayName;

    if (!name) {
      return null;
    }

    const result: ListResult<CephCluster> = await ModelAPI.getList<CephCluster>(
      {
        modelType: CephCluster,
        query: { projectId, name },
        select: { _id: true },
        sort: {},
        skip: 0,
        limit: 1,
      },
    );

    const id: string | undefined = result.data[0]?._id;

    return id ? new ObjectID(id) : null;
  }

  if (kind === LinkedResourceKind.StorageArray) {
    const name: string | undefined =
      (identifying["storage.array.name"] as string | undefined) ||
      item.displayName;

    if (!name) {
      return null;
    }

    const result: ListResult<StorageArray> =
      await ModelAPI.getList<StorageArray>({
        modelType: StorageArray,
        query: { projectId, name },
        select: { _id: true },
        sort: {},
        skip: 0,
        limit: 1,
      });

    const id: string | undefined = result.data[0]?._id;

    return id ? new ObjectID(id) : null;
  }

  if (kind === LinkedResourceKind.DockerSwarmCluster) {
    const name: string | undefined =
      (identifying["docker.swarm.cluster.name"] as string | undefined) ||
      item.displayName;

    if (!name) {
      return null;
    }

    const result: ListResult<DockerSwarmCluster> =
      await ModelAPI.getList<DockerSwarmCluster>({
        modelType: DockerSwarmCluster,
        query: { projectId, name },
        select: { _id: true },
        sort: {},
        skip: 0,
        limit: 1,
      });

    const id: string | undefined = result.data[0]?._id;

    return id ? new ObjectID(id) : null;
  }

  if (kind === LinkedResourceKind.DatabaseServer) {
    const endpoint: DatabaseEntityEndpoint | null = getDatabaseEntityEndpoint(
      identifying,
      (item.descriptiveAttributes || {}) as JSONObject,
    );

    if (!endpoint) {
      return null;
    }

    const id: string | null = await resolveDatabaseServerIdForEndpoint({
      projectId,
      endpoint,
    });

    return id ? new ObjectID(id) : null;
  }

  return null;
};

const InventoryLinkedResource: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { item, isLoading, error }: UseInventoryItemResult = useInventoryItem(
    props.modelId,
  );

  const [resource, setResource] = useState<LinkedResource | null>(null);
  const [isResolving, setIsResolving] = useState<boolean>(true);

  useEffect(() => {
    if (!item) {
      return;
    }

    let isCancelled: boolean = false;

    const resolve: () => Promise<void> = async (): Promise<void> => {
      setIsResolving(true);

      const kind: LinkedResourceKind | null =
        getLinkedResourceKindForEntityType(item.entityType);

      if (!kind) {
        if (!isCancelled) {
          setResource(null);
          setIsResolving(false);
        }

        return;
      }

      try {
        const id: ObjectID | null = await resolveResourceId(item, kind);

        if (!isCancelled) {
          setResource(id ? { kind, id } : null);
        }
      } catch {
        // Resolution is best-effort; the empty state covers a failure.
        if (!isCancelled) {
          setResource(null);
        }
      }

      if (!isCancelled) {
        setIsResolving(false);
      }
    };

    void resolve();

    return () => {
      isCancelled = true;
    };
  }, [item]);

  if (isLoading || isResolving) {
    return <DetailListSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!item) {
    return <ErrorMessage message="This inventory item could not be found." />;
  }

  if (
    !resource &&
    props.renderManagedDevice &&
    item.resourceType === MANAGED_DEVICE_RESOURCE_TYPE &&
    item.resourceId
  ) {
    return props.renderManagedDevice(new ObjectID(item.resourceId.toString()));
  }

  if (!resource) {
    /*
     * Two different reasons land here and they deserve different sentences:
     * a pod can never have its own incidents, whereas a service that we
     * simply failed to resolve might.
     */
    const canEverLink: boolean = Boolean(
      getLinkedResourceKindForEntityType(item.entityType),
    );

    return (
      <EmptyState
        id="inventory-linked-resource-empty-state"
        icon={IconProp.Alert}
        showSolidBackground={true}
        title={translator.translateTemplate("No {{signal}} for this item", {
          signal: translatableTerm(props.signal, { inSentence: true }),
        })}
        description={
          canEverLink
            ? translator.translateTemplate(
                item.entityType === EntityType.Service
                  ? "This item looks like a service OneUptime monitors, but no matching record was found, so there are no {{signal}} to show."
                  : "This item looks like a resource OneUptime monitors, but no matching record was found, so there are no {{signal}} to show.",
                {
                  signal: translatableTerm(props.signal, { inSentence: true }),
                },
              )
            : describeMissingLink(item.entityType, props.signal, translator)
        }
      />
    );
  }

  return props.children(resource);
};

export default InventoryLinkedResource;
