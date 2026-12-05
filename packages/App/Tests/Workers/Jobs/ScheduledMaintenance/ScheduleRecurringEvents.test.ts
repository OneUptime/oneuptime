import CephCluster from "Common/Models/DatabaseModels/CephCluster";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import DockerSwarmCluster from "Common/Models/DatabaseModels/DockerSwarmCluster";
import Host from "Common/Models/DatabaseModels/Host";
import IoTFleet from "Common/Models/DatabaseModels/IoTFleet";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import OpenStackCloud from "Common/Models/DatabaseModels/OpenStackCloud";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import ProxmoxCluster from "Common/Models/DatabaseModels/ProxmoxCluster";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceTemplate from "Common/Models/DatabaseModels/ScheduledMaintenanceTemplate";
import Service from "Common/Models/DatabaseModels/Service";
import StorageArray from "Common/Models/DatabaseModels/StorageArray";
import VMwareVCenter from "Common/Models/DatabaseModels/VMwareVCenter";
import XcpNgPool from "Common/Models/DatabaseModels/XcpNgPool";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import Recurring from "Common/Types/Events/Recurring";
import Timezone from "Common/Types/Timezone";

/*
 * A recurring scheduled maintenance is defined once, on a template, and
 * re-materialized by this cron every time the next occurrence comes due.
 * The template can carry the full set of affected resources — monitors,
 * hosts, Kubernetes clusters, Docker hosts, Podman hosts and services —
 * but the job only ever selected and copied `monitors`. Every recurrence
 * after the first therefore silently dropped every host, cluster and
 * service the user attached, so the event no longer suppressed alerts
 * for them and no longer showed on their pages.
 *
 * These tests pin that the copy is complete: what the template names,
 * the recurrence carries.
 *
 * The job registers itself via RunCron at import time and exports
 * nothing, so the Cron util is mocked to CAPTURE the handler — the same
 * recorder the other App/Tests/Workers/Jobs suites use — and each test
 * drives one full tick.
 */

type CronHandler = (deadline?: JobDeadline) => Promise<void>;

interface CronOptions {
  schedule: string;
  runOnStartup: boolean;
  timeoutInMS?: number;
}

const mockCapturedJobs: Record<string, CronHandler> = {};
const mockCapturedOptions: Record<string, CronOptions> = {};

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
        mockCapturedOptions[jobName] = options as CronOptions;
      },
    ),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/ScheduledMaintenanceTemplateService", () => {
  return {
    __esModule: true,
    default: {
      findAllBy: jest.fn(),
      updateOneById: jest.fn(),
      getNextEventTime: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/ScheduledMaintenanceService", () => {
  return { __esModule: true, default: { create: jest.fn() } };
});

jest.mock(
  "Common/Server/Services/ScheduledMaintenanceTemplateOwnerUserService",
  () => {
    return { __esModule: true, default: { findAllBy: jest.fn() } };
  },
);

jest.mock(
  "Common/Server/Services/ScheduledMaintenanceTemplateOwnerTeamService",
  () => {
    return { __esModule: true, default: { findAllBy: jest.fn() } };
  },
);

jest.mock("Common/Server/Services/ScheduledMaintenanceOwnerUserService", () => {
  return { __esModule: true, default: { create: jest.fn() } };
});

jest.mock("Common/Server/Services/ScheduledMaintenanceOwnerTeamService", () => {
  return { __esModule: true, default: { create: jest.fn() } };
});

/*
 * OwnerRuleAssignment.createOwner skips a user owner who is not a member of
 * the project; the membership check itself is tested in Common.
 */
jest.mock("Common/Server/Services/TeamMemberService", () => {
  return {
    __esModule: true,
    default: { isUserMemberOfProject: jest.fn() },
  };
});

/*
 * The lookup services only identify which table a list is checked against;
 * the filter itself is mocked below and tested in Common.
 */
jest.mock("Common/Server/Services/MonitorService", () => {
  return { __esModule: true, default: { name: "MonitorService" } };
});

jest.mock("Common/Server/Services/LabelService", () => {
  return { __esModule: true, default: { name: "LabelService" } };
});

jest.mock("Common/Server/Services/StatusPageService", () => {
  return { __esModule: true, default: { name: "StatusPageService" } };
});

jest.mock("Common/Server/Services/HostService", () => {
  return { __esModule: true, default: { name: "HostService" } };
});

jest.mock("Common/Server/Services/KubernetesClusterService", () => {
  return { __esModule: true, default: { name: "KubernetesClusterService" } };
});

jest.mock("Common/Server/Services/DockerHostService", () => {
  return { __esModule: true, default: { name: "DockerHostService" } };
});

jest.mock("Common/Server/Services/PodmanHostService", () => {
  return { __esModule: true, default: { name: "PodmanHostService" } };
});

jest.mock("Common/Server/Services/ProxmoxClusterService", () => {
  return { __esModule: true, default: { name: "ProxmoxClusterService" } };
});

jest.mock("Common/Server/Services/OpenStackCloudService", () => {
  return { __esModule: true, default: { name: "OpenStackCloudService" } };
});

jest.mock("Common/Server/Services/VMwareVCenterService", () => {
  return { __esModule: true, default: { name: "VMwareVCenterService" } };
});

jest.mock("Common/Server/Services/XcpNgPoolService", () => {
  return { __esModule: true, default: { name: "XcpNgPoolService" } };
});

jest.mock("Common/Server/Services/CephClusterService", () => {
  return { __esModule: true, default: { name: "CephClusterService" } };
});

jest.mock("Common/Server/Services/StorageArrayService", () => {
  return { __esModule: true, default: { name: "StorageArrayService" } };
});

jest.mock("Common/Server/Services/DockerSwarmClusterService", () => {
  return { __esModule: true, default: { name: "DockerSwarmClusterService" } };
});

jest.mock("Common/Server/Services/IoTFleetService", () => {
  return { __esModule: true, default: { name: "IoTFleetService" } };
});

jest.mock("Common/Server/Services/DatabaseServerService", () => {
  return { __esModule: true, default: { name: "DatabaseServerService" } };
});

jest.mock("Common/Server/Services/CloudResourceService", () => {
  return { __esModule: true, default: { name: "CloudResourceService" } };
});

jest.mock("Common/Server/Services/NetworkSiteService", () => {
  return { __esModule: true, default: { name: "NetworkSiteService" } };
});

jest.mock("Common/Server/Services/ServiceService", () => {
  return { __esModule: true, default: { name: "ServiceService" } };
});

jest.mock(
  "Common/Server/Utils/Database/ProjectScopedReferenceValidator",
  () => {
    // The refusal type is the real one: createOwner recognises it.
    const actual: { ProjectScopedReferenceException: unknown } =
      jest.requireActual(
        "Common/Server/Utils/Database/ProjectScopedReferenceValidator",
      ) as { ProjectScopedReferenceException: unknown };

    return {
      __esModule: true,
      ProjectScopedReferenceException: actual.ProjectScopedReferenceException,
      default: { filterUsableInProject: jest.fn() },
    };
  },
);

import ScheduledMaintenanceService from "Common/Server/Services/ScheduledMaintenanceService";
import ScheduledMaintenanceTemplateService from "Common/Server/Services/ScheduledMaintenanceTemplateService";
import ScheduledMaintenanceTemplateOwnerUserService from "Common/Server/Services/ScheduledMaintenanceTemplateOwnerUserService";
import ScheduledMaintenanceTemplateOwnerTeamService from "Common/Server/Services/ScheduledMaintenanceTemplateOwnerTeamService";
import ScheduledMaintenanceOwnerUserService from "Common/Server/Services/ScheduledMaintenanceOwnerUserService";
import ScheduledMaintenanceOwnerTeamService from "Common/Server/Services/ScheduledMaintenanceOwnerTeamService";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import PostgresErrorTranslator from "Common/Server/Utils/Database/PostgresErrorTranslator";
import logger from "Common/Server/Utils/Logger";
import ScheduledMaintenanceOwnerUser from "Common/Models/DatabaseModels/ScheduledMaintenanceOwnerUser";
import ScheduledMaintenanceOwnerTeam from "Common/Models/DatabaseModels/ScheduledMaintenanceOwnerTeam";
import Label from "Common/Models/DatabaseModels/Label";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import LabelService from "Common/Server/Services/LabelService";
import MonitorService from "Common/Server/Services/MonitorService";
import StatusPageService from "Common/Server/Services/StatusPageService";
import HostService from "Common/Server/Services/HostService";
import KubernetesClusterService from "Common/Server/Services/KubernetesClusterService";
import DockerHostService from "Common/Server/Services/DockerHostService";
import PodmanHostService from "Common/Server/Services/PodmanHostService";
import ProxmoxClusterService from "Common/Server/Services/ProxmoxClusterService";
import OpenStackCloudService from "Common/Server/Services/OpenStackCloudService";
import VMwareVCenterService from "Common/Server/Services/VMwareVCenterService";
import XcpNgPoolService from "Common/Server/Services/XcpNgPoolService";
import CephClusterService from "Common/Server/Services/CephClusterService";
import StorageArrayService from "Common/Server/Services/StorageArrayService";
import DockerSwarmClusterService from "Common/Server/Services/DockerSwarmClusterService";
import IoTFleetService from "Common/Server/Services/IoTFleetService";
import DatabaseServerService from "Common/Server/Services/DatabaseServerService";
import CloudResourceService from "Common/Server/Services/CloudResourceService";
import NetworkSiteService from "Common/Server/Services/NetworkSiteService";
import ServiceService from "Common/Server/Services/ServiceService";
import ProjectScopedReferenceValidator, {
  ProjectScopedReferenceException,
} from "Common/Server/Utils/Database/ProjectScopedReferenceValidator";
import CreatedNotificationHold, {
  OwnersAddedBy,
} from "Common/Server/Utils/Notification/CreatedNotificationHold";
import CreateBy from "Common/Server/Types/Database/CreateBy";
import JobDeadline, {
  JOB_DEADLINE_GRACE_MS,
} from "Common/Server/Utils/JobDeadline";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import {
  RECURRING_TEMPLATES_PER_RUN,
  SCHEDULE_RECURRING_EVENTS_TIME_LIMIT_MS,
} from "../../../../FeatureSet/Workers/Jobs/ScheduledMaintenance/ScheduleRecurringEvents";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

const JOB_NAME: string = "ScheduledMaintenance:ScheduleRecurringEvents";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

function stub<T extends { _id?: string | undefined }>(
  ctor: { new (): T },
  id: string,
): T {
  const model: T = new ctor();
  model._id = id;
  return model;
}

/*
 * A template that is due now and names one resource of every type the
 * template model supports.
 */
function recurringTemplate(): ScheduledMaintenanceTemplate {
  const template: ScheduledMaintenanceTemplate =
    new ScheduledMaintenanceTemplate();

  template._id = "template-1";
  template.projectId = PROJECT_ID;
  template.title = "Quarterly database failover drill";
  template.description = "Failing over the primary.";
  template.isRecurringEvent = true;
  template.labels = [];
  template.statusPages = [];

  template.monitors = [stub(Monitor, "monitor-1")];
  template.hosts = [stub(Host, "host-1")];
  template.kubernetesClusters = [stub(KubernetesCluster, "k8s-1")];
  template.dockerHosts = [stub(DockerHost, "docker-1")];
  template.podmanHosts = [stub(PodmanHost, "podman-1")];
  template.proxmoxClusters = [stub(ProxmoxCluster, "proxmox-1")];
  template.openStackClouds = [stub(OpenStackCloud, "openstack-1")];
  template.vmwareVCenters = [stub(VMwareVCenter, "vcenter-1")];
  template.xcpNgPools = [stub(XcpNgPool, "xcpng-1")];
  template.cephClusters = [stub(CephCluster, "ceph-1")];
  template.storageArrays = [stub(StorageArray, "storage-1")];
  template.dockerSwarmClusters = [stub(DockerSwarmCluster, "swarm-1")];
  template.iotFleets = [stub(IoTFleet, "iot-1")];
  template.databaseServers = [stub(DatabaseServer, "db-1")];
  template.cloudResources = [stub(CloudResource, "cloud-1")];
  template.networkSites = [stub(NetworkSite, "site-1")];
  template.services = [stub(Service, "service-1")];

  const now: Date = OneUptimeDate.getCurrentDate();

  template.firstEventScheduledAt = OneUptimeDate.addRemoveDays(now, -30);
  template.firstEventStartsAt = OneUptimeDate.addRemoveDays(now, -30);
  template.firstEventEndsAt = OneUptimeDate.addRemoveHours(
    OneUptimeDate.addRemoveDays(now, -30),
    2,
  );
  template.scheduleNextEventAt = now;

  const recurring: Recurring = new Recurring();
  template.recurringInterval = recurring;

  return template;
}

function idsOn(
  relation: Array<{ _id?: string | undefined }> | undefined,
): Array<string> {
  return (relation || []).map((item: { _id?: string | undefined }): string => {
    return String(item._id);
  });
}

describe("ScheduledMaintenance:ScheduleRecurringEvents", () => {
  let created: Array<ScheduledMaintenance> = [];

  beforeEach(() => {
    jest.clearAllMocks();
    created = [];

    (
      ScheduledMaintenanceTemplateService.findAllBy as jest.Mock
    ).mockResolvedValue([recurringTemplate()] as never);

    (
      ScheduledMaintenanceTemplateService.updateOneById as jest.Mock
    ).mockResolvedValue(undefined as never);

    (
      ScheduledMaintenanceTemplateService.getNextEventTime as jest.Mock
    ).mockReturnValue(
      OneUptimeDate.addRemoveDays(OneUptimeDate.getCurrentDate(), 1),
    );

    (ScheduledMaintenanceService.create as jest.Mock).mockImplementation(
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
      async (args: any): Promise<ScheduledMaintenance> => {
        const model: ScheduledMaintenance = args.data as ScheduledMaintenance;
        model._id = `sm-${created.length + 1}`;
        created.push(model);
        return model;
      },
    );

    (
      ScheduledMaintenanceTemplateOwnerUserService.findAllBy as jest.Mock
    ).mockResolvedValue([] as never);

    (
      ScheduledMaintenanceTemplateOwnerTeamService.findAllBy as jest.Mock
    ).mockResolvedValue([] as never);

    // Every record belongs to the template's project unless a test says not.
    (
      ProjectScopedReferenceValidator.filterUsableInProject as jest.Mock
    ).mockImplementation((async (data: { ids: Array<string> }) => {
      return { usableIds: data.ids, droppedIds: [] };
    }) as never);

    // Every template owner is still a project member unless a test says not.
    (TeamMemberService.isUserMemberOfProject as jest.Mock).mockResolvedValue(
      true as never,
    );
  });

  test("carries every affected resource from the template onto the recurrence", async () => {
    await mockCapturedJobs[JOB_NAME]!();

    expect(created).toHaveLength(1);

    const event: ScheduledMaintenance = created[0]!;

    expect(idsOn(event.monitors)).toEqual(["monitor-1"]);
    expect(idsOn(event.hosts)).toEqual(["host-1"]);
    expect(idsOn(event.kubernetesClusters)).toEqual(["k8s-1"]);
    expect(idsOn(event.dockerHosts)).toEqual(["docker-1"]);
    expect(idsOn(event.podmanHosts)).toEqual(["podman-1"]);
    expect(idsOn(event.proxmoxClusters)).toEqual(["proxmox-1"]);
    expect(idsOn(event.openStackClouds)).toEqual(["openstack-1"]);
    expect(idsOn(event.vmwareVCenters)).toEqual(["vcenter-1"]);
    expect(idsOn(event.xcpNgPools)).toEqual(["xcpng-1"]);
    expect(idsOn(event.cephClusters)).toEqual(["ceph-1"]);
    expect(idsOn(event.storageArrays)).toEqual(["storage-1"]);
    expect(idsOn(event.dockerSwarmClusters)).toEqual(["swarm-1"]);
    expect(idsOn(event.iotFleets)).toEqual(["iot-1"]);
    expect(idsOn(event.databaseServers)).toEqual(["db-1"]);
    expect(idsOn(event.cloudResources)).toEqual(["cloud-1"]);
    expect(idsOn(event.networkSites)).toEqual(["site-1"]);
    expect(idsOn(event.services)).toEqual(["service-1"]);
  });

  test("selects every affected-resource relation it copies", async () => {
    /*
     * The copy is only as good as the select: an unselected relation
     * arrives undefined and the assignment silently writes nothing.
     * This is the half of the bug that was invisible at the call site.
     */
    await mockCapturedJobs[JOB_NAME]!();

    /*
     * The job swallows every per-template error into logger.error, so
     * without this the assertions below would still pass if the whole
     * body threw before creating anything.
     */
    expect(created).toHaveLength(1);

    const findAllByArgs: {
      select: Record<string, boolean>;
      // eslint-disable-next-line @typescript-eslint/no-explicit-any
    } = (ScheduledMaintenanceTemplateService.findAllBy as jest.Mock).mock
      .calls[0]![0] as { select: Record<string, boolean> };

    for (const relation of [
      "monitors",
      "hosts",
      "kubernetesClusters",
      "dockerHosts",
      "podmanHosts",
      "proxmoxClusters",
      "openStackClouds",
      "vmwareVCenters",
      "xcpNgPools",
      "cephClusters",
      "storageArrays",
      "dockerSwarmClusters",
      "iotFleets",
      "databaseServers",
      "cloudResources",
      "networkSites",
      "services",
    ]) {
      expect(findAllByArgs.select[relation]).toBe(true);
    }
  });

  /*
   * A template whose Recurring Event switch is off is never read, whatever
   * next time it may hold, so it creates no event - which is why
   * ScheduledMaintenanceTemplateService clears that time and the templates
   * list says No for such a template.
   */
  test("reads only templates whose Recurring Event switch is on and whose next time has come", async () => {
    const before: number = Date.now();

    await mockCapturedJobs[JOB_NAME]!();

    const findAllByArgs: {
      query: Record<string, unknown>;
    } = (ScheduledMaintenanceTemplateService.findAllBy as jest.Mock).mock
      .calls[0]![0] as { query: Record<string, unknown> };

    expect(Object.keys(findAllByArgs.query).sort()).toEqual([
      "isRecurringEvent",
      "scheduleNextEventAt",
    ]);
    expect(findAllByArgs.query["isRecurringEvent"]).toBe(true);

    const due: {
      getSql: (alias: string) => string;
      objectLiteralParameters?: Record<string, unknown>;
    } = findAllByArgs.query["scheduleNextEventAt"] as {
      getSql: (alias: string) => string;
      objectLiteralParameters?: Record<string, unknown>;
    };
    const parameters: Array<unknown> = Object.values(
      due.objectLiteralParameters || {},
    );

    // At or before now: a time still to come is not due yet.
    expect(due.getSql("c").startsWith("(c <= :")).toBe(true);
    expect(parameters).toHaveLength(1);
    expect(parameters[0]).toBeInstanceOf(Date);
    expect((parameters[0] as Date).getTime()).toBeGreaterThanOrEqual(before);
    expect((parameters[0] as Date).getTime()).toBeLessThanOrEqual(Date.now());
  });

  test("copies an empty resource set without inventing one", async () => {
    const template: ScheduledMaintenanceTemplate = recurringTemplate();
    template.hosts = [];
    template.services = [];

    (
      ScheduledMaintenanceTemplateService.findAllBy as jest.Mock
    ).mockResolvedValue([template] as never);

    await mockCapturedJobs[JOB_NAME]!();

    expect(idsOn(created[0]!.hosts)).toEqual([]);
    expect(idsOn(created[0]!.services)).toEqual([]);
    expect(idsOn(created[0]!.monitors)).toEqual(["monitor-1"]);
  });

  describe("references the template's project cannot use", () => {
    /*
     * ScheduledMaintenanceService refuses another project's monitor, label,
     * status page or affected resource. Templates did not always have those
     * lists checked, so an old one can still hold such an id — and a refused
     * create here would skip the event on every recurrence, because
     * scheduleNextEventAt has already moved on.
     */
    function templateWithLists(): ScheduledMaintenanceTemplate {
      const template: ScheduledMaintenanceTemplate = recurringTemplate();
      template.monitors = [
        stub(Monitor, "monitor-1"),
        stub(Monitor, "foreign-monitor"),
      ];
      template.hosts = [stub(Host, "host-1"), stub(Host, "foreign-host")];
      template.kubernetesClusters = [
        stub(KubernetesCluster, "k8s-1"),
        stub(KubernetesCluster, "foreign-k8s"),
      ];
      template.dockerHosts = [
        stub(DockerHost, "docker-1"),
        stub(DockerHost, "foreign-docker"),
      ];
      template.podmanHosts = [
        stub(PodmanHost, "podman-1"),
        stub(PodmanHost, "foreign-podman"),
      ];
      template.services = [
        stub(Service, "service-1"),
        stub(Service, "foreign-service"),
      ];
      template.labels = [stub(Label, "label-1"), stub(Label, "foreign-label")];
      template.statusPages = [
        stub(StatusPage, "status-page-1"),
        stub(StatusPage, "foreign-status-page"),
      ];
      return template;
    }

    beforeEach(() => {
      (
        ScheduledMaintenanceTemplateService.findAllBy as jest.Mock
      ).mockResolvedValue([templateWithLists()] as never);

      (
        ProjectScopedReferenceValidator.filterUsableInProject as jest.Mock
      ).mockImplementation((async (data: { ids: Array<string> }) => {
        return {
          usableIds: data.ids.filter((id: string) => {
            return !id.startsWith("foreign-");
          }),
          droppedIds: data.ids.filter((id: string) => {
            return id.startsWith("foreign-");
          }),
        };
      }) as never);
    });

    test("creates the event with only the records the project can use", async () => {
      await mockCapturedJobs[JOB_NAME]!();

      expect(created).toHaveLength(1);
      expect(idsOn(created[0]!.monitors)).toEqual(["monitor-1"]);
      expect(idsOn(created[0]!.hosts)).toEqual(["host-1"]);
      expect(idsOn(created[0]!.kubernetesClusters)).toEqual(["k8s-1"]);
      expect(idsOn(created[0]!.dockerHosts)).toEqual(["docker-1"]);
      expect(idsOn(created[0]!.podmanHosts)).toEqual(["podman-1"]);
      expect(idsOn(created[0]!.services)).toEqual(["service-1"]);
      expect(idsOn(created[0]!.labels)).toEqual(["label-1"]);
      expect(idsOn(created[0]!.statusPages)).toEqual(["status-page-1"]);
    });

    test("checks each list against its own model and the template's project", async () => {
      await mockCapturedJobs[JOB_NAME]!();

      const calls: Array<{
        projectId: ObjectID;
        ids: Array<string>;
        service: unknown;
      }> = (
        ProjectScopedReferenceValidator.filterUsableInProject as jest.Mock
      ).mock.calls.map((call: Array<unknown>) => {
        return call[0] as {
          projectId: ObjectID;
          ids: Array<string>;
          service: unknown;
        };
      });

      expect(
        calls.map((call: { ids: Array<string>; service: unknown }) => {
          return { ids: call.ids, service: call.service };
        }),
      ).toEqual([
        { ids: ["monitor-1", "foreign-monitor"], service: MonitorService },
        { ids: ["host-1", "foreign-host"], service: HostService },
        {
          ids: ["k8s-1", "foreign-k8s"],
          service: KubernetesClusterService,
        },
        { ids: ["docker-1", "foreign-docker"], service: DockerHostService },
        { ids: ["podman-1", "foreign-podman"], service: PodmanHostService },
        { ids: ["proxmox-1"], service: ProxmoxClusterService },
        { ids: ["openstack-1"], service: OpenStackCloudService },
        { ids: ["vcenter-1"], service: VMwareVCenterService },
        { ids: ["xcpng-1"], service: XcpNgPoolService },
        { ids: ["ceph-1"], service: CephClusterService },
        { ids: ["storage-1"], service: StorageArrayService },
        { ids: ["swarm-1"], service: DockerSwarmClusterService },
        { ids: ["iot-1"], service: IoTFleetService },
        { ids: ["db-1"], service: DatabaseServerService },
        { ids: ["cloud-1"], service: CloudResourceService },
        { ids: ["site-1"], service: NetworkSiteService },
        { ids: ["service-1", "foreign-service"], service: ServiceService },
        {
          ids: ["status-page-1", "foreign-status-page"],
          service: StatusPageService,
        },
        { ids: ["label-1", "foreign-label"], service: LabelService },
      ]);

      for (const call of calls) {
        expect(call.projectId).toBe(PROJECT_ID);
      }
    });

    test("logs what it dropped", async () => {
      await mockCapturedJobs[JOB_NAME]!();

      const logged: string = JSON.stringify(
        (logger.error as jest.Mock).mock.calls,
      );

      expect(logged).toContain("monitor foreign-monitor");
      expect(logged).toContain("host foreign-host");
      expect(logged).toContain("Kubernetes cluster foreign-k8s");
      expect(logged).toContain("Docker host foreign-docker");
      expect(logged).toContain("Podman host foreign-podman");
      expect(logged).toContain("service foreign-service");
      expect(logged).toContain("label foreign-label");
      expect(logged).toContain("status page foreign-status-page");
    });

    test("an unusable id costs the event nothing else", async () => {
      // The event is still created, not skipped, and nothing is logged as a failure of the job.
      await mockCapturedJobs[JOB_NAME]!();

      expect(ScheduledMaintenanceService.create).toHaveBeenCalledTimes(1);
      expect(
        JSON.stringify((logger.error as jest.Mock).mock.calls),
      ).not.toContain("Error creating event for template");
    });

    test("does not look up an empty list", async () => {
      const template: ScheduledMaintenanceTemplate = recurringTemplate();
      template.labels = [];
      template.statusPages = [];

      (
        ScheduledMaintenanceTemplateService.findAllBy as jest.Mock
      ).mockResolvedValue([template] as never);

      await mockCapturedJobs[JOB_NAME]!();

      const services: Array<unknown> = (
        ProjectScopedReferenceValidator.filterUsableInProject as jest.Mock
      ).mock.calls.map((call: Array<unknown>) => {
        return (call[0] as { service: unknown }).service;
      });

      expect(services).not.toContain(LabelService);
      expect(services).not.toContain(StatusPageService);
      expect(idsOn(created[0]!.labels)).toEqual([]);
      expect(idsOn(created[0]!.statusPages)).toEqual([]);
    });
  });

  describe("owners (issue #3394)", () => {
    const USER_A: ObjectID = new ObjectID(
      "0000000e-0000-4000-8000-00000000000a",
    );
    const USER_B: ObjectID = new ObjectID(
      "0000000e-0000-4000-8000-00000000000b",
    );
    const TEAM_A: ObjectID = new ObjectID(
      "0000000b-0000-4000-8000-00000000000a",
    );

    beforeEach(() => {
      (
        ScheduledMaintenanceTemplateOwnerUserService.findAllBy as jest.Mock
      ).mockResolvedValue([{ userId: USER_A }, { userId: USER_B }] as never);
      (
        ScheduledMaintenanceTemplateOwnerTeamService.findAllBy as jest.Mock
      ).mockResolvedValue([{ teamId: TEAM_A }] as never);
      (
        ScheduledMaintenanceOwnerTeamService.create as jest.Mock
      ).mockResolvedValue({} as never);
    });

    function userIdsWritten(): Array<string> {
      return (
        ScheduledMaintenanceOwnerUserService.create as jest.Mock
      ).mock.calls.map((call: Array<unknown>): string => {
        return String(
          (call[0] as { data: ScheduledMaintenanceOwnerUser }).data.userId,
        );
      });
    }

    test("copies the template's owners onto the new event", async () => {
      (
        ScheduledMaintenanceOwnerUserService.create as jest.Mock
      ).mockResolvedValue({} as never);

      await mockCapturedJobs[JOB_NAME]!();

      expect(userIdsWritten()).toEqual([USER_A.toString(), USER_B.toString()]);

      const teamRow: ScheduledMaintenanceOwnerTeam = (
        (ScheduledMaintenanceOwnerTeamService.create as jest.Mock).mock
          .calls[0]![0] as { data: ScheduledMaintenanceOwnerTeam }
      ).data;
      expect(String(teamRow.teamId)).toBe(TEAM_A.toString());
      expect(String(teamRow.scheduledMaintenanceId)).toBe("sm-1");
    });

    test("an owner the event already has does not cost it the remaining owners", async () => {
      /*
       * Creating the event runs its owner rules, which can add one of the
       * template's owners first. Owner rows are unique now, so copying that
       * owner is refused - and must not abort the copy of everyone after.
       */
      (
        ScheduledMaintenanceOwnerUserService.create as jest.Mock
      ).mockImplementation((async (args: {
        data: ScheduledMaintenanceOwnerUser;
      }) => {
        if (String(args.data.userId) === USER_A.toString()) {
          throw PostgresErrorTranslator.createUniqueViolationException(
            "This user is already an owner of this maintenance event.",
          );
        }
        return args.data;
      }) as never);

      await mockCapturedJobs[JOB_NAME]!();

      expect(userIdsWritten()).toEqual([USER_A.toString(), USER_B.toString()]);
      expect(ScheduledMaintenanceOwnerTeamService.create).toHaveBeenCalledTimes(
        1,
      );
      expect(logger.error).not.toHaveBeenCalled();
    });

    test("a template owner who has left the project is not copied onto the new event", async () => {
      /*
       * The template's owner list is saved configuration and can still name
       * a user removed from the project since. The recurrence must not make
       * them an owner of new work - and must still copy everyone else.
       */
      (
        ScheduledMaintenanceOwnerUserService.create as jest.Mock
      ).mockResolvedValue({} as never);
      (TeamMemberService.isUserMemberOfProject as jest.Mock).mockImplementation(
        (async (data: { userId: ObjectID }) => {
          return data.userId.toString() !== USER_A.toString();
        }) as never,
      );

      await mockCapturedJobs[JOB_NAME]!();

      expect(userIdsWritten()).toEqual([USER_B.toString()]);
      expect(ScheduledMaintenanceOwnerTeamService.create).toHaveBeenCalledTimes(
        1,
      );
      expect(logger.error).not.toHaveBeenCalled();

      const checked: Array<{ projectId: ObjectID; userId: ObjectID }> = (
        TeamMemberService.isUserMemberOfProject as jest.Mock
      ).mock.calls.map((call: Array<unknown>) => {
        return call[0] as { projectId: ObjectID; userId: ObjectID };
      });

      expect(
        checked.map((call: { projectId: ObjectID; userId: ObjectID }) => {
          return {
            projectId: call.projectId.toString(),
            userId: call.userId.toString(),
          };
        }),
      ).toEqual([
        { projectId: PROJECT_ID.toString(), userId: USER_A.toString() },
        { projectId: PROJECT_ID.toString(), userId: USER_B.toString() },
      ]);
    });

    test("a template team the owner service refuses as not the project's is skipped, and the people are still copied", async () => {
      /*
       * A template saved before its owner lists were checked can still name
       * another project's team. The event's owner service refuses that row
       * (ProjectReferencesService), and createOwner treats it as not added:
       * nothing is reported and the rest of the owners are copied.
       */
      (
        ScheduledMaintenanceOwnerUserService.create as jest.Mock
      ).mockResolvedValue({} as never);
      (
        ScheduledMaintenanceOwnerTeamService.create as jest.Mock
      ).mockRejectedValue(
        new ProjectScopedReferenceException(
          `This scheduled maintenance team owner references records that are not in this project: Team "${TEAM_A.toString()}". Please pick values from this project and try again.`,
        ) as never,
      );

      await mockCapturedJobs[JOB_NAME]!();

      expect(ScheduledMaintenanceOwnerTeamService.create).toHaveBeenCalledTimes(
        1,
      );
      expect(userIdsWritten()).toEqual([USER_A.toString(), USER_B.toString()]);
      expect(logger.error).not.toHaveBeenCalled();
    });

    test("any other owner failure is still reported", async () => {
      (
        ScheduledMaintenanceOwnerUserService.create as jest.Mock
      ).mockRejectedValue(new Error("connection reset") as never);

      await mockCapturedJobs[JOB_NAME]!();

      expect(logger.error).toHaveBeenCalled();
    });

    /*
     * The template's owners are written once the event's create has
     * returned, while its create chain - set off by the create - goes on to
     * match its notification rules. A rule "Scheduled Maintenance Owner is
     * any of Platform" read the event before Platform was copied onto it,
     * and missed "Scheduled Maintenance Created". The chain waits a moment
     * for owners a create's caller says it adds (WorkspaceRuleOwnersOnCreate),
     * as for a grouping rule's Episode Owners: the job now says so.
     */
    describe("its notification rules wait for the template's owners (#11223)", () => {
      // What each step saw: whether the template's owners were still to come.
      let seen: Array<string>;
      let createdWith: CreateBy<ScheduledMaintenance> | null;

      function isAddingOwners(
        createBy: CreateBy<ScheduledMaintenance>,
      ): boolean {
        return CreatedNotificationHold.isAddingOwners(
          createBy as unknown as CreateBy<ScheduledMaintenance>,
          [OwnersAddedBy.Caller],
        );
      }

      beforeEach(() => {
        seen = [];
        createdWith = null;

        (ScheduledMaintenanceService.create as jest.Mock).mockImplementation(
          // eslint-disable-next-line @typescript-eslint/no-explicit-any
          async (args: any): Promise<ScheduledMaintenance> => {
            createdWith = args as CreateBy<ScheduledMaintenance>;
            seen.push(`create: ${isAddingOwners(createdWith)}`);

            const model: ScheduledMaintenance =
              args.data as ScheduledMaintenance;
            model._id = `sm-${created.length + 1}`;
            created.push(model);
            return model;
          },
        );

        (
          ScheduledMaintenanceOwnerUserService.create as jest.Mock
        ).mockImplementation(ownerWritten("user") as never);
        (
          ScheduledMaintenanceOwnerTeamService.create as jest.Mock
        ).mockImplementation(ownerWritten("team") as never);
      });

      // An owner row written: whether the template's owners were still to come.
      function ownerWritten(
        kind: string,
      ): (args: { data: unknown }) => Promise<unknown> {
        return async (args: { data: unknown }): Promise<unknown> => {
          seen.push(`${kind}: ${isAddingOwners(createdWith!)}`);
          return args.data;
        };
      }

      test("REGRESSION (#11223): the create says they come right after it, and they are in once the last of them is written", async () => {
        await mockCapturedJobs[JOB_NAME]!();

        expect(seen).toEqual([
          "create: true",
          "user: true",
          "user: true",
          "team: true",
        ]);
        expect(createdWith).not.toBeNull();
        expect(isAddingOwners(createdWith!)).toBe(false);
        expect(logger.error).not.toHaveBeenCalled();
      });

      test("the wait is told the owners are in when they are, well before it would give up", async () => {
        const wait: { heard: Promise<boolean> | null } = { heard: null };

        (ScheduledMaintenanceService.create as jest.Mock).mockImplementation(
          // eslint-disable-next-line @typescript-eslint/no-explicit-any
          async (args: any): Promise<ScheduledMaintenance> => {
            createdWith = args as CreateBy<ScheduledMaintenance>;
            // The event's create chain starts waiting as the create runs.
            wait.heard = CreatedNotificationHold.whenOwnersAreIn(
              createdWith as unknown as CreateBy<ScheduledMaintenance>,
              [OwnersAddedBy.Caller],
              60_000,
            );
            const model: ScheduledMaintenance =
              args.data as ScheduledMaintenance;
            model._id = "sm-1";
            return model;
          },
        );

        await mockCapturedJobs[JOB_NAME]!();

        expect(wait.heard).not.toBeNull();
        await expect(wait.heard!).resolves.toBe(true);
      });

      test("a template without owners says nothing: the event's rules wait for nobody", async () => {
        (
          ScheduledMaintenanceTemplateOwnerUserService.findAllBy as jest.Mock
        ).mockResolvedValue([] as never);
        (
          ScheduledMaintenanceTemplateOwnerTeamService.findAllBy as jest.Mock
        ).mockResolvedValue([] as never);

        await mockCapturedJobs[JOB_NAME]!();

        expect(seen).toEqual(["create: false"]);
      });

      test("an owner that cannot be written still lets the wait go", async () => {
        (
          ScheduledMaintenanceOwnerUserService.create as jest.Mock
        ).mockRejectedValue(new Error("connection reset") as never);

        await mockCapturedJobs[JOB_NAME]!();

        expect(createdWith).not.toBeNull();
        expect(isAddingOwners(createdWith!)).toBe(false);
        expect(logger.error).toHaveBeenCalled();
      });

      test("a create that fails still lets the wait go", async () => {
        (ScheduledMaintenanceService.create as jest.Mock).mockImplementation(
          // eslint-disable-next-line @typescript-eslint/no-explicit-any
          async (args: any): Promise<ScheduledMaintenance> => {
            createdWith = args as CreateBy<ScheduledMaintenance>;
            seen.push(`create: ${isAddingOwners(createdWith)}`);
            throw new Error("the database went away");
          },
        );

        await mockCapturedJobs[JOB_NAME]!();

        expect(seen).toEqual(["create: true"]);
        expect(isAddingOwners(createdWith!)).toBe(false);
        expect(
          ScheduledMaintenanceOwnerUserService.create,
        ).not.toHaveBeenCalled();
      });
    });
  });

  /*
   * Every event is the template's first one moved on whole intervals of the
   * template's own clock (MaintenanceTemplateSchedule, #10037): its
   * creation, its start and its end. The job used to move the next time on
   * by fixed milliseconds and start and end each event fixed minutes after
   * it was created, so a daily 02:00 window in Los Angeles started at 01:00
   * there all winter.
   */
  describe("on the template's own clock (#10037)", () => {
    const LOS_ANGELES: string = "America/Los_Angeles";

    /*
     * Created at 21:00 the evening before a 02:00 to 04:00 window, every
     * day, typed in Los Angeles on 1 July (PDT, UTC-7).
     */
    function dailyInLosAngeles(
      dueAt: Date,
      timezone: string | undefined,
    ): ScheduledMaintenanceTemplate {
      const template: ScheduledMaintenanceTemplate = recurringTemplate();

      // 2026-07-01 21:00, 2026-07-02 02:00 and 04:00 PDT.
      template.firstEventScheduledAt = new Date("2026-07-02T04:00:00.000Z");
      template.firstEventStartsAt = new Date("2026-07-02T09:00:00.000Z");
      template.firstEventEndsAt = new Date("2026-07-02T11:00:00.000Z");
      template.scheduleNextEventAt = dueAt;
      template.recurringInterval = Recurring.fromJSON({
        _type: "Recurring",
        value: {
          intervalType: "Day",
          intervalCount: { _type: "PositiveNumber", value: 1 },
        },
      });

      if (timezone) {
        template.timezone = timezone as Timezone;
      }

      return template;
    }

    async function runAt(
      now: Date,
      template: ScheduledMaintenanceTemplate,
    ): Promise<void> {
      /*
       * Only Date is faked: the sinon backend jest 28 uses cannot hijack the
       * read-only `performance` global on current Node.
       */
      jest.useFakeTimers({
        doNotFake: [
          "performance",
          "hrtime",
          "nextTick",
          "queueMicrotask",
          "setImmediate",
          "clearImmediate",
          "setInterval",
          "clearInterval",
          "setTimeout",
          "clearTimeout",
        ],
      });
      jest.setSystemTime(now);

      (
        ScheduledMaintenanceTemplateService.findAllBy as jest.Mock
      ).mockResolvedValue([template] as never);

      try {
        await mockCapturedJobs[JOB_NAME]!();
      } finally {
        jest.useRealTimers();
      }
    }

    function nextTimeWritten(): Date | undefined {
      const call: Array<unknown> | undefined = (
        ScheduledMaintenanceTemplateService.updateOneById as jest.Mock
      ).mock.calls[0];

      return (call?.[0] as { data: { scheduleNextEventAt?: Date } })?.data
        .scheduleNextEventAt;
    }

    test("reads the template's time zone with its schedule", async () => {
      await mockCapturedJobs[JOB_NAME]!();

      const findAllByArgs: {
        select: Record<string, boolean>;
      } = (ScheduledMaintenanceTemplateService.findAllBy as jest.Mock).mock
        .calls[0]![0] as { select: Record<string, boolean> };

      for (const column of [
        "timezone",
        "firstEventScheduledAt",
        "firstEventStartsAt",
        "firstEventEndsAt",
        "recurringInterval",
        "scheduleNextEventAt",
      ]) {
        expect([column, findAllByArgs.select[column]]).toEqual([column, true]);
      }
    });

    // On PST (UTC-8) from 1 November: 21:00 is 05:00 UTC, 02:00 is 10:00 UTC.
    test("in Los Angeles, the event created on 1 November starts at 02:00 PST on the 2nd, and the next is created at 21:00 on the 2nd", async () => {
      const dueAt: Date = new Date("2026-11-02T05:00:00.000Z");

      await runAt(
        new Date(dueAt.getTime() + 20 * 1000),
        dailyInLosAngeles(dueAt, LOS_ANGELES),
      );

      expect(created).toHaveLength(1);
      expect(created[0]!.createdAt?.toISOString()).toBe(
        "2026-11-02T05:00:00.000Z",
      );
      expect(created[0]!.startsAt?.toISOString()).toBe(
        "2026-11-02T10:00:00.000Z",
      );
      expect(created[0]!.endsAt?.toISOString()).toBe(
        "2026-11-02T12:00:00.000Z",
      );
      expect(nextTimeWritten()?.toISOString()).toBe("2026-11-03T05:00:00.000Z");
    });

    /*
     * Created on Saturday 31 October, the evening before the clocks go back,
     * for 02:00 on the Sunday: the event starts at 02:00 PST - six hours
     * after it was created, where the old fixed five hours said 01:00.
     */
    test("an event created the evening before the clocks change still starts at 02:00 on the new clock", async () => {
      // 21:00 PDT on 31 October.
      const dueAt: Date = new Date("2026-11-01T04:00:00.000Z");

      await runAt(
        new Date(dueAt.getTime() + 20 * 1000),
        dailyInLosAngeles(dueAt, LOS_ANGELES),
      );

      // 02:00 PST on 1 November.
      expect(created[0]!.startsAt?.toISOString()).toBe(
        "2026-11-01T10:00:00.000Z",
      );
      expect(
        created[0]!.startsAt!.getTime() - created[0]!.createdAt!.getTime(),
      ).toBe(6 * 60 * 60 * 1000);
    });

    test("a template saved before it had a time zone steps 24 hours a day, on UTC, as it did", async () => {
      // 04:00 UTC: 21:00 PDT in July, 20:00 PST in November.
      const dueAt: Date = new Date("2026-11-02T04:00:00.000Z");

      await runAt(
        new Date(dueAt.getTime() + 20 * 1000),
        dailyInLosAngeles(dueAt, "UTC"),
      );

      expect(created[0]!.startsAt!.toISOString()).toBe(
        "2026-11-02T09:00:00.000Z",
      );
      expect(nextTimeWritten()?.toISOString()).toBe("2026-11-03T04:00:00.000Z");
    });

    /*
     * A monthly template's next time as the old steps of 30.4375 days put it,
     * 31 January 10:30 for a window on the 1st: the calendar's event, on 1
     * February, is still to come. Nothing is created now, and the next time
     * moves to 1 February.
     */
    test("a time the old steps held before its event's day creates nothing yet, and moves to that day", async () => {
      const template: ScheduledMaintenanceTemplate = recurringTemplate();

      template.firstEventScheduledAt = new Date("2026-01-01T00:00:00.000Z");
      template.firstEventStartsAt = new Date("2026-01-01T02:00:00.000Z");
      template.firstEventEndsAt = new Date("2026-01-01T04:00:00.000Z");
      template.scheduleNextEventAt = new Date("2026-01-31T10:30:00.000Z");
      template.timezone = "UTC" as Timezone;
      template.recurringInterval = Recurring.fromJSON({
        _type: "Recurring",
        value: {
          intervalType: "Month",
          intervalCount: { _type: "PositiveNumber", value: 1 },
        },
      });

      await runAt(new Date("2026-01-31T10:30:20.000Z"), template);

      expect(created).toHaveLength(0);
      expect(nextTimeWritten()?.toISOString()).toBe("2026-02-01T00:00:00.000Z");
      expect(logger.error).not.toHaveBeenCalled();
    });

    test("a recurring template without a complete schedule creates nothing, says why, and is left as it is", async () => {
      const template: ScheduledMaintenanceTemplate = recurringTemplate();
      delete template.firstEventStartsAt;

      (
        ScheduledMaintenanceTemplateService.findAllBy as jest.Mock
      ).mockResolvedValue([template] as never);

      await mockCapturedJobs[JOB_NAME]!();

      expect(created).toHaveLength(0);
      expect(
        ScheduledMaintenanceTemplateService.updateOneById,
      ).not.toHaveBeenCalled();
      expect(String((logger.error as jest.Mock).mock.calls[0]?.[0])).toContain(
        "without a complete schedule",
      );
    });
  });

  /*
   * The run stops at its deadline (#12154). It used to read every due
   * template, with every resource each names, and had the 5-minute default
   * limit and no deadline: a longer run was failed while it went on, beside
   * the next runs, one a minute. Now it reads the longest due first, a
   * bounded page, and starts no template once its deadline has passed:
   * those still due are the next run's.
   */
  describe("stops at its deadline (#12154)", () => {
    function dueTemplates(count: number): Array<ScheduledMaintenanceTemplate> {
      return Array.from(
        { length: count },
        (_value: unknown, index: number): ScheduledMaintenanceTemplate => {
          const template: ScheduledMaintenanceTemplate = recurringTemplate();
          template._id = `template-${index + 1}`;
          return template;
        },
      );
    }

    test("has a time limit that ends, its grace included, before the next run starts", () => {
      expect(mockCapturedOptions[JOB_NAME]).toEqual({
        schedule: EVERY_MINUTE,
        runOnStartup: false,
        timeoutInMS: SCHEDULE_RECURRING_EVENTS_TIME_LIMIT_MS,
      });
      expect(
        SCHEDULE_RECURRING_EVENTS_TIME_LIMIT_MS + JOB_DEADLINE_GRACE_MS,
      ).toBeLessThan(60 * 1000);
    });

    test("reads the due templates the longest due first, a bounded page of them", async () => {
      await mockCapturedJobs[JOB_NAME]!(JobDeadline.none());

      const read: {
        sort?: unknown;
        limit?: number;
        query: { isRecurringEvent?: boolean };
      } = (ScheduledMaintenanceTemplateService.findAllBy as jest.Mock).mock
        .calls[0]![0] as {
        sort?: unknown;
        limit?: number;
        query: { isRecurringEvent?: boolean };
      };

      expect(read.query.isRecurringEvent).toBe(true);
      expect(read.sort).toEqual({ scheduleNextEventAt: SortOrder.Ascending });
      expect(read.limit).toBe(RECURRING_TEMPLATES_PER_RUN);
    });

    test("starts no template once its deadline has passed", async () => {
      (
        ScheduledMaintenanceTemplateService.findAllBy as jest.Mock
      ).mockResolvedValue(dueTemplates(3) as never);
      const deadline: JobDeadline = new JobDeadline();
      deadline.end();

      await mockCapturedJobs[JOB_NAME]!(deadline);

      expect(created).toHaveLength(0);
      expect(
        ScheduledMaintenanceTemplateService.updateOneById,
      ).not.toHaveBeenCalled();
      expect(logger.warn).toHaveBeenCalledWith(
        `${JOB_NAME}: started 0 of 3 due template(s) before its deadline passed; its next run carries on with the rest.`,
      );
    });

    test("finishes the template in flight as the deadline passes, and starts no other", async () => {
      (
        ScheduledMaintenanceTemplateService.findAllBy as jest.Mock
      ).mockResolvedValue(dueTemplates(3) as never);
      const deadline: JobDeadline = new JobDeadline();

      (ScheduledMaintenanceService.create as jest.Mock).mockImplementation(
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        async (args: any): Promise<ScheduledMaintenance> => {
          deadline.end();
          const model: ScheduledMaintenance = args.data as ScheduledMaintenance;
          model._id = `sm-${created.length + 1}`;
          created.push(model);
          return model;
        },
      );

      await mockCapturedJobs[JOB_NAME]!(deadline);

      // The first template's event was made, and its next time moved on.
      expect(created).toHaveLength(1);
      expect(
        ScheduledMaintenanceTemplateService.updateOneById,
      ).toHaveBeenCalledTimes(1);
      expect(
        (
          (ScheduledMaintenanceTemplateService.updateOneById as jest.Mock).mock
            .calls[0]![0] as { id: ObjectID }
        ).id.toString(),
      ).toBe("template-1");
      expect(logger.warn).toHaveBeenCalledWith(
        `${JOB_NAME}: started 1 of 3 due template(s) before its deadline passed; its next run carries on with the rest.`,
      );
    });

    test("with no deadline, every due template read makes its event", async () => {
      (
        ScheduledMaintenanceTemplateService.findAllBy as jest.Mock
      ).mockResolvedValue(dueTemplates(3) as never);

      await mockCapturedJobs[JOB_NAME]!();

      expect(created).toHaveLength(3);
    });
  });
});
