import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import { OPENSHIFT_KUBERNETES_PROVIDER } from "Common/Types/Kubernetes/KubernetesClusterProvider";
import {
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import { translateTemplate } from "Common/UI/Utils/TranslateTemplate";
import ObjectID from "Common/Types/ObjectID";
import { hasKubernetesClusterSeparateImageDisk } from "../../../Pages/Kubernetes/Utils/KubernetesImageDisk";
import {
  RecommendationResourceDefinition,
  joinCloudRecommendationNotes,
} from "./RecommendationResourceShared";
import { defineRecommendationResource } from "./RecommendationResourceReach";

/*
 * How the Dashboard reads a resource of type Kubernetes for its recommendations
 * (RecommendationResourceRegistry), in a module of its own so a part that
 * counts one resource's recommendations loads this type's alone
 * (RecommendationResourceRegistryLoader, #12734).
 */

const kubernetesRecommendationResource: RecommendationResourceDefinition =
  defineRecommendationResource({
    resourceType: MonitorRecommendationResourceType.Kubernetes,
    modelType: KubernetesCluster,
    identifierFieldName: "clusterIdentifier",
    displayNameFieldName: "name",
    /*
     * An OpenShift cluster is offered OpenShift's alerts too: ingest writes
     * `provider` from the cluster's telemetry, and every other cluster is
     * offered what it always was.
     */
    contextFieldNames: ["provider"],
    readContext: (model: BaseModel): MonitorRecommendationContext => {
      const provider: unknown = (model as unknown as Record<string, unknown>)[
        "provider"
      ];

      return {
        kubernetesProvider: typeof provider === "string" ? provider : null,
      };
    },
    /*
     * Node Image Disk Almost Full is offered only where some node keeps its
     * container images on a disk of its own (#10056), which only the
     * cluster's nodes know: ingest keeps that disk's reading on the node's
     * row, and on no other. A read that fails leaves it withheld, as it is on
     * a cluster with no such node.
     */
    loadContext: async (data: {
      model: BaseModel;
      context: MonitorRecommendationContext;
    }): Promise<MonitorRecommendationContext> => {
      return {
        ...data.context,
        kubernetesHasSeparateImageDisk:
          await hasKubernetesClusterSeparateImageDisk(
            data.model.id as ObjectID,
          ),
      };
    },
    /*
     * Said only where the cluster changed the list, by the catalog's own
     * tests: an OpenShift cluster's operator and update alerts, and the image
     * disk alert of a cluster with a node that has one. Every other cluster
     * is offered what every cluster is, which needs no note.
     */
    describeContext: (
      context: MonitorRecommendationContext,
    ): string | undefined => {
      const notes: Array<string> = [];

      if (context.kubernetesProvider === OPENSHIFT_KUBERNETES_PROVIDER) {
        notes.push(
          translateTemplate(
            "This cluster runs OpenShift, so the recommendations below include alerts on its cluster operators and its cluster updates.",
          ),
        );
      }

      if (context.kubernetesHasSeparateImageDisk === true) {
        notes.push(
          translateTemplate(
            "At least one node of this cluster keeps its container images on a disk of its own, so the recommendations below include an alert on that disk.",
          ),
        );
      }

      return joinCloudRecommendationNotes(notes);
    },
  });

export default kubernetesRecommendationResource;
