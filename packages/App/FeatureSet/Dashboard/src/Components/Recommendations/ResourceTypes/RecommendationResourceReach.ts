import CephCluster from "Common/Models/DatabaseModels/CephCluster";
import CloudApp from "Common/Models/DatabaseModels/CloudApp";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import DataPipeline from "Common/Models/DatabaseModels/DataPipeline";
import DataStore from "Common/Models/DatabaseModels/DataStore";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import DeviceManagementConnection from "Common/Models/DatabaseModels/DeviceManagementConnection";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import DockerSwarmCluster from "Common/Models/DatabaseModels/DockerSwarmCluster";
import Host from "Common/Models/DatabaseModels/Host";
import IoTFleet from "Common/Models/DatabaseModels/IoTFleet";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import MessageQueue from "Common/Models/DatabaseModels/MessageQueue";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import OpenStackCloud from "Common/Models/DatabaseModels/OpenStackCloud";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import ProxmoxCluster from "Common/Models/DatabaseModels/ProxmoxCluster";
import RumApplication from "Common/Models/DatabaseModels/RumApplication";
import ServerlessFunction from "Common/Models/DatabaseModels/ServerlessFunction";
import Service from "Common/Models/DatabaseModels/Service";
import StorageArray from "Common/Models/DatabaseModels/StorageArray";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { RecommendationResourceDefinition } from "./RecommendationResourceShared";

/*
 * EVERY RESOURCE TYPE'S MODULE DECLARES ITS ENTRY WITH THIS (#12734).
 *
 * The entry is returned as written. What declaring it here does is keep
 * the files every page loads first whole.
 *
 * Each type's module (<Type>RecommendationResource.ts) is loaded on its own
 * (RecommendationResourceRegistryLoader), so the build makes each a file of
 * its own, and divides the code those files share with the page into files
 * by which of them import it. Left to its own imports, one type's module
 * reached its own model, another the model API, and the build cut the files
 * a project's home loads first into four more: 5.5 KB more to send, on
 * every page. Through this module, every type's module reaches the same
 * code, which a page that loads one has loaded already: the model API, the
 * Monitor model with every model it relates, and the model each type is read
 * from (MODULES_EVERY_RESOURCE_TYPE_REACHES). So the build has little left
 * to divide: 0.2 KB, in one more file. Common/Scripts/first-load-budgets.js
 * holds the pages to it.
 */
export function defineRecommendationResource(
  definition: RecommendationResourceDefinition,
): RecommendationResourceDefinition {
  return definition;
}

// What every type's module reaches through this module (defineRecommendationResource).
export const MODULES_EVERY_RESOURCE_TYPE_REACHES: ReadonlyArray<unknown> = [
  ModelAPI,
  Monitor,
  CephCluster,
  CloudApp,
  CloudResource,
  DataPipeline,
  DataStore,
  DatabaseServer,
  DeviceManagementConnection,
  DockerHost,
  DockerSwarmCluster,
  Host,
  IoTFleet,
  KubernetesCluster,
  MessageQueue,
  OpenStackCloud,
  PodmanHost,
  ProxmoxCluster,
  RumApplication,
  ServerlessFunction,
  Service,
  StorageArray,
  VMwareVCenter,
  XcpNgPool,
];
