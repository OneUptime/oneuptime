import MonitorType from "../../MonitorType";
import IconProp from "../../../Icon/IconProp";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationContext,
  MonitorRecommendationResourceType,
} from "../MonitorRecommendationTypes";
import {
  KubernetesAlertTemplate,
  getAllKubernetesAlertTemplates,
} from "../../KubernetesAlertTemplates";
import {
  KubernetesEventAlertTemplate,
  getAllKubernetesEventAlertTemplates,
} from "../../KubernetesEventAlertTemplates";
import {
  OpenShiftAlertTemplate,
  getAllOpenShiftAlertTemplates,
} from "../../OpenShiftAlertTemplates";
import { OPENSHIFT_KUBERNETES_PROVIDER } from "../../../Kubernetes/KubernetesClusterProvider";
import {
  MonitorRecommendationResourceTypeDefinition,
  normalize,
} from "./CatalogShared";

/*
 * What the recommendation catalog offers a resource of type Kubernetes
 * (MonitorRecommendationCatalog), in a module of its own so a page that
 * offers one type's alerts loads that type's templates alone
 * (MonitorRecommendationCatalogLoader, #12734).
 */

function getKubernetesRecommendations(): Array<MonitorRecommendation> {
  const metricRecommendations: Array<MonitorRecommendation> =
    getAllKubernetesAlertTemplates().map(
      (template: KubernetesAlertTemplate) => {
        return normalize({
          resourceType: MonitorRecommendationResourceType.Kubernetes,
          monitorType: MonitorType.Kubernetes,
          template: template,
          getMonitorStep: (args: MonitorRecommendationArgs) => {
            return template.getMonitorStep({
              clusterIdentifier: args.resourceIdentifier,
              onlineMonitorStatusId: args.onlineMonitorStatusId,
              offlineMonitorStatusId: args.offlineMonitorStatusId,
              defaultIncidentSeverityId: args.defaultIncidentSeverityId,
              defaultAlertSeverityId: args.defaultAlertSeverityId,
              monitorName: args.monitorName,
            });
          },
        });
      },
    );

  /*
   * A cluster's warning events are logs (KubernetesEventAlertTemplates), so
   * their alert is a Logs monitor scoped to the cluster - offered beside the
   * metric templates, last, under its own Events heading.
   */
  const eventRecommendations: Array<MonitorRecommendation> =
    getAllKubernetesEventAlertTemplates().map(
      (template: KubernetesEventAlertTemplate) => {
        return normalize({
          resourceType: MonitorRecommendationResourceType.Kubernetes,
          monitorType: MonitorType.Logs,
          template: template,
          getMonitorStep: (args: MonitorRecommendationArgs) => {
            return template.getMonitorStep({
              clusterIdentifier: args.resourceIdentifier,
              onlineMonitorStatusId: args.onlineMonitorStatusId,
              offlineMonitorStatusId: args.offlineMonitorStatusId,
              defaultIncidentSeverityId: args.defaultIncidentSeverityId,
              defaultAlertSeverityId: args.defaultAlertSeverityId,
              monitorName: args.monitorName,
            });
          },
        });
      },
    );

  return [...metricRecommendations, ...eventRecommendations];
}

/*
 * An OpenShift cluster's operators and version are logs the agent's openshift
 * preset sends (OpenShiftAlertTemplates), so their alerts are Logs monitors
 * scoped to the cluster, under their own OpenShift heading.
 */
function getOpenShiftRecommendations(): Array<MonitorRecommendation> {
  return getAllOpenShiftAlertTemplates().map(
    (template: OpenShiftAlertTemplate) => {
      return normalize({
        resourceType: MonitorRecommendationResourceType.Kubernetes,
        monitorType: MonitorType.Logs,
        template: template,
        getMonitorStep: (args: MonitorRecommendationArgs) => {
          return template.getMonitorStep({
            clusterIdentifier: args.resourceIdentifier,
            onlineMonitorStatusId: args.onlineMonitorStatusId,
            offlineMonitorStatusId: args.offlineMonitorStatusId,
            defaultIncidentSeverityId: args.defaultIncidentSeverityId,
            defaultAlertSeverityId: args.defaultAlertSeverityId,
            monitorName: args.monitorName,
          });
        },
      });
    },
  );
}

/*
 * The template that watches a node's image disk of its own (#10056): offered
 * among a cluster's recommendations only where some node has one.
 */
export const KUBERNETES_IMAGE_DISK_TEMPLATE_ID: string =
  "k8s-node-image-disk-almost-full";

/*
 * What to recommend for one cluster: the Kubernetes recommendations, and on an
 * OpenShift cluster the OpenShift ones after them. A cluster whose platform is
 * not known yet is offered the Kubernetes ones only. Node Image Disk Almost
 * Full is among them only once some node of the cluster keeps its images on
 * a disk of its own: on a node that keeps them on its root filesystem, as most
 * do, it reads that root filesystem, which High Node Disk Usage watches, and
 * both would fire for one full disk.
 */
function getKubernetesRecommendationsFor(
  context?: MonitorRecommendationContext | undefined,
): Array<MonitorRecommendation> {
  const kubernetes: Array<MonitorRecommendation> =
    context?.kubernetesHasSeparateImageDisk === true
      ? getKubernetesRecommendations()
      : getKubernetesRecommendations().filter(
          (recommendation: MonitorRecommendation): boolean => {
            return (
              recommendation.templateId !== KUBERNETES_IMAGE_DISK_TEMPLATE_ID
            );
          },
        );

  if (context?.kubernetesProvider !== OPENSHIFT_KUBERNETES_PROVIDER) {
    return kubernetes;
  }

  return [...kubernetes, ...getOpenShiftRecommendations()];
}

function getAllKubernetesRecommendations(): Array<MonitorRecommendation> {
  return [...getKubernetesRecommendations(), ...getOpenShiftRecommendations()];
}

const kubernetesRecommendations: MonitorRecommendationResourceTypeDefinition = {
  resourceType: MonitorRecommendationResourceType.Kubernetes,
  // Metric templates, and the warning events' Logs monitor.
  monitorTypes: [MonitorType.Kubernetes, MonitorType.Logs],
  resourceLabel: "Kubernetes Cluster",
  identifierFieldName: "clusterIdentifier",
  icon: IconProp.Kubernetes,
  getRecommendations: getKubernetesRecommendationsFor,
  getAllPossibleRecommendations: getAllKubernetesRecommendations,
};

export default kubernetesRecommendations;
