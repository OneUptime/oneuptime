import { InfrastructureTarget } from "./InfrastructureSetup";
import CloudAccount from "Common/Models/DatabaseModels/CloudAccount";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import Host from "Common/Models/DatabaseModels/Host";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import NotNull from "Common/Types/BaseDatabase/NotNull";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";

/*
 * Reads real infrastructure records for the Infrastructure Guided Setup
 * (#11670): loads a previously connected resource from a saved run, and lists
 * existing reporting hosts, clusters, cloud connections, or Docker hosts so a
 * project that already connected one can select it in one click.
 */

export interface InfrastructureConnectedResource {
  id: string;
  name: string;
  target: InfrastructureTarget;
}

export default class InfrastructureSetupApi {
  public static async loadResource(data: {
    target: InfrastructureTarget;
    id: string;
  }): Promise<InfrastructureConnectedResource | null> {
    const objectId: ObjectID = new ObjectID(data.id);

    switch (data.target) {
      case InfrastructureTarget.Host: {
        const host: Host | null = await ModelAPI.getItem<Host>({
          modelType: Host,
          id: objectId,
          select: { _id: true, name: true, hostIdentifier: true },
        });

        return host?._id
          ? {
              id: host._id.toString(),
              name: host.name || host.hostIdentifier || "",
              target: data.target,
            }
          : null;
      }

      case InfrastructureTarget.Kubernetes: {
        const cluster: KubernetesCluster | null =
          await ModelAPI.getItem<KubernetesCluster>({
            modelType: KubernetesCluster,
            id: objectId,
            select: { _id: true, name: true, clusterIdentifier: true },
          });

        return cluster?._id
          ? {
              id: cluster._id.toString(),
              name: cluster.name || cluster.clusterIdentifier || "",
              target: data.target,
            }
          : null;
      }

      case InfrastructureTarget.Cloud: {
        const account: CloudAccount | null =
          await ModelAPI.getItem<CloudAccount>({
            modelType: CloudAccount,
            id: objectId,
            select: { _id: true, name: true, providerAccountName: true },
          });

        return account?._id
          ? {
              id: account._id.toString(),
              name: account.name || account.providerAccountName || "",
              target: data.target,
            }
          : null;
      }

      case InfrastructureTarget.Docker: {
        const dockerHost: DockerHost | null =
          await ModelAPI.getItem<DockerHost>({
            modelType: DockerHost,
            id: objectId,
            select: { _id: true, name: true, hostIdentifier: true },
          });

        return dockerHost?._id
          ? {
              id: dockerHost._id.toString(),
              name: dockerHost.name || dockerHost.hostIdentifier || "",
              target: data.target,
            }
          : null;
      }
    }
  }

  public static async loadExistingResources(
    target: InfrastructureTarget,
  ): Promise<Array<InfrastructureConnectedResource>> {
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      return [];
    }

    switch (target) {
      case InfrastructureTarget.Host: {
        const result: ListResult<Host> = await ModelAPI.getList<Host>({
          modelType: Host,
          query: {
            projectId: projectId,
            isArchived: false,
            lastSeenAt: new NotNull(),
          },
          select: { _id: true, name: true, hostIdentifier: true },
          sort: { lastSeenAt: SortOrder.Descending },
          limit: 5,
          skip: 0,
        });

        return result.data
          .filter((item: Host): boolean => {
            return Boolean(item._id);
          })
          .map((item: Host): InfrastructureConnectedResource => {
            return {
              id: item._id!.toString(),
              name: item.name || item.hostIdentifier || "",
              target: target,
            };
          });
      }

      case InfrastructureTarget.Kubernetes: {
        const result: ListResult<KubernetesCluster> =
          await ModelAPI.getList<KubernetesCluster>({
            modelType: KubernetesCluster,
            query: {
              projectId: projectId,
              isArchived: false,
              lastSeenAt: new NotNull(),
            },
            select: { _id: true, name: true, clusterIdentifier: true },
            sort: { lastSeenAt: SortOrder.Descending },
            limit: 5,
            skip: 0,
          });

        return result.data
          .filter((item: KubernetesCluster): boolean => {
            return Boolean(item._id);
          })
          .map((item: KubernetesCluster): InfrastructureConnectedResource => {
            return {
              id: item._id!.toString(),
              name: item.name || item.clusterIdentifier || "",
              target: target,
            };
          });
      }

      case InfrastructureTarget.Cloud: {
        const result: ListResult<CloudAccount> =
          await ModelAPI.getList<CloudAccount>({
            modelType: CloudAccount,
            query: {
              projectId: projectId,
              lastSeenAt: new NotNull(),
            },
            select: { _id: true, name: true, providerAccountName: true },
            sort: { lastSeenAt: SortOrder.Descending },
            limit: 5,
            skip: 0,
          });

        return result.data
          .filter((item: CloudAccount): boolean => {
            return Boolean(item._id);
          })
          .map((item: CloudAccount): InfrastructureConnectedResource => {
            return {
              id: item._id!.toString(),
              name: item.name || item.providerAccountName || "",
              target: target,
            };
          });
      }

      case InfrastructureTarget.Docker: {
        const result: ListResult<DockerHost> =
          await ModelAPI.getList<DockerHost>({
            modelType: DockerHost,
            query: {
              projectId: projectId,
              isArchived: false,
              lastSeenAt: new NotNull(),
            },
            select: { _id: true, name: true, hostIdentifier: true },
            sort: { lastSeenAt: SortOrder.Descending },
            limit: 5,
            skip: 0,
          });

        return result.data
          .filter((item: DockerHost): boolean => {
            return Boolean(item._id);
          })
          .map((item: DockerHost): InfrastructureConnectedResource => {
            return {
              id: item._id!.toString(),
              name: item.name || item.hostIdentifier || "",
              target: target,
            };
          });
      }
    }
  }
}
