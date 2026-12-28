import GenericObject from "Common/Types/GenericObject";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import React, {
  ComponentType,
  FunctionComponent,
  lazy,
  ReactElement,
  Suspense,
} from "react";

/*
 * THE STEP FORMS THAT ARE LOADED WHEN THEY ARE DRAWN (#12633).
 *
 * MonitorStep draws the form of the monitor's type: a Kubernetes monitor's
 * cluster and resources, a Ceph monitor's pools. It imported all 27 forms
 * statically. The infrastructure monitors' forms bring their setup guides
 * (a Proxmox form's cluster onboarding and its documentation) and, with
 * the dialog that adds a cluster or a host, every type's alert templates.
 * So a monitor's Criteria page, Create, Monitor templates and a template's
 * page each downloaded every one of those forms to draw one: about 380 to
 * 545 KB more, as a browser is sent it.
 *
 * The forms below are each a file of their own now, loaded the first time
 * a step of their type is drawn. The step's card stays, with a skeleton
 * where the fields will be while they download, under a boundary of its
 * own: the rest of the form, and what was typed in it, stays as it is.
 * Changing the type in Create loads the new type's form the same way.
 *
 * The other forms stay in the page (MonitorStep imports them). A form
 * loaded on its own is a split point, and the build cuts the files pages
 * share by which split points reach each module. Each of the others cut
 * the files every page loads, or the monitors' list loads, into more
 * files. With all 27 loaded on their own, every page's first load was
 * about 9.5 KB heavier. With only these, a page is as it was, within
 * about 1 KB, but in 21 sections whose pages share modules with them
 * (Kubernetes, Hosts, Docker, Services, Databases...), which are 6 to
 * 10 KB heavier. MonitorStepFormsLoadedWhenDrawn (App/Tests/Dashboard)
 * names which forms are which.
 *
 * Each export has the name and the props of the form it stands for, so
 * MonitorStep draws them as it drew the forms. Their words come with the
 * monitors' pages that draw them: the build reads an area's lazy imports
 * as part of it (Utils/LocaleAreas.ts).
 */
function loadedWhenDrawn<P extends GenericObject>(
  load: () => Promise<{ default: ComponentType<P> }>,
): FunctionComponent<P> {
  /*
   * Read as the form's own type: React.lazy's type, a LazyExoticComponent,
   * reads its props through conditional types TypeScript cannot follow for
   * a P it does not know yet.
   */
  const Form: ComponentType<P> = lazy(load) as unknown as ComponentType<P>;

  const StepForm: FunctionComponent<P> = (props: P): ReactElement => {
    return (
      <Suspense fallback={<DetailListSkeleton fields={4} columns={1} />}>
        <Form {...props} />
      </Suspense>
    );
  };

  return StepForm;
}

export const CephMonitorStepForm: typeof import("./CephMonitor/CephMonitorStepForm").default =
  loadedWhenDrawn(() => {
    return import("./CephMonitor/CephMonitorStepForm");
  });

export const DockerMonitorStepForm: typeof import("./DockerMonitor/DockerMonitorStepForm").default =
  loadedWhenDrawn(() => {
    return import("./DockerMonitor/DockerMonitorStepForm");
  });

export const DockerSwarmMonitorStepForm: typeof import("./DockerSwarmMonitor/DockerSwarmMonitorStepForm").default =
  loadedWhenDrawn(() => {
    return import("./DockerSwarmMonitor/DockerSwarmMonitorStepForm");
  });

export const HostMonitorStepForm: typeof import("./HostMonitor/HostMonitorStepForm").default =
  loadedWhenDrawn(() => {
    return import("./HostMonitor/HostMonitorStepForm");
  });

export const IoTMonitorStepForm: typeof import("./IoTMonitor/IoTMonitorStepForm").default =
  loadedWhenDrawn(() => {
    return import("./IoTMonitor/IoTMonitorStepForm");
  });

export const KubernetesMonitorStepForm: typeof import("./KubernetesMonitor/KubernetesMonitorStepForm").default =
  loadedWhenDrawn(() => {
    return import("./KubernetesMonitor/KubernetesMonitorStepForm");
  });

export const MetricMonitorStepForm: typeof import("./MetricMonitor/MetricMonitorStepForm").default =
  loadedWhenDrawn(() => {
    return import("./MetricMonitor/MetricMonitorStepForm");
  });

export const NetworkDeviceMonitorStepForm: typeof import("./NetworkDeviceMonitor/NetworkDeviceMonitorStepForm").default =
  loadedWhenDrawn(() => {
    return import("./NetworkDeviceMonitor/NetworkDeviceMonitorStepForm");
  });

export const OpenStackMonitorStepForm: typeof import("./OpenStackMonitor/OpenStackMonitorStepForm").default =
  loadedWhenDrawn(() => {
    return import("./OpenStackMonitor/OpenStackMonitorStepForm");
  });

export const PodmanMonitorStepForm: typeof import("./PodmanMonitor/PodmanMonitorStepForm").default =
  loadedWhenDrawn(() => {
    return import("./PodmanMonitor/PodmanMonitorStepForm");
  });

export const ProxmoxMonitorStepForm: typeof import("./ProxmoxMonitor/ProxmoxMonitorStepForm").default =
  loadedWhenDrawn(() => {
    return import("./ProxmoxMonitor/ProxmoxMonitorStepForm");
  });

export const StorageArrayMonitorStepForm: typeof import("./StorageArrayMonitor/StorageArrayMonitorStepForm").default =
  loadedWhenDrawn(() => {
    return import("./StorageArrayMonitor/StorageArrayMonitorStepForm");
  });

export const VMwareMonitorStepForm: typeof import("./VMwareMonitor/VMwareMonitorStepForm").default =
  loadedWhenDrawn(() => {
    return import("./VMwareMonitor/VMwareMonitorStepForm");
  });

export const XcpNgMonitorStepForm: typeof import("./XcpNgMonitor/XcpNgMonitorStepForm").default =
  loadedWhenDrawn(() => {
    return import("./XcpNgMonitor/XcpNgMonitorStepForm");
  });
