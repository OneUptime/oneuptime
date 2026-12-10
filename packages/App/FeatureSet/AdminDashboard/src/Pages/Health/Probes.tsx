import AdminModelAPI from "../../Utils/ModelAPI";
import PageMap from "../../Utils/PageMap";
import RouteMap from "../../Utils/RouteMap";
import HealthPage from "./HealthPage";
import ProbeReplicas from "./ProbeReplicas";
import { RELEASE_WORDS } from "./Versions";
import GlobalProbeStatusElement from "../../Components/Probe/GlobalProbeStatus";
import GlobalProbeRecentProblems from "../../Components/Probe/GlobalProbeRecentProblems";
import Route from "Common/Types/API/Route";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import ComponentVersionsUtil, {
  ComponentRelease,
} from "Common/Types/InstallationHealth/ComponentVersions";
import ProbeImage from "Common/Types/Probe/ProbeImage";
import ProbeReportedVersionUtil from "Common/Types/Probe/ProbeReportedVersion";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import ProbeElement from "Common/UI/Components/Probe/Probe";
import FieldType from "Common/UI/Components/Types/FieldType";
import { AppVersion } from "Common/UI/Config";
import Probe from "Common/Models/DatabaseModels/Probe";
import React, { FunctionComponent, ReactElement } from "react";
import { drawsItsOwnLines } from "Common/UI/Components/Table/ColumnLineText";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";

export const GLOBAL_PROBE_VERSION_TEST_ID: string = "global-probe-version";
export const GLOBAL_PROBE_VERSION_MARK_TEST_ID: string =
  "global-probe-version-mark";

/*
 * What Admin Health > Global Probes shows in the Version column (#12026):
 * the release the running probe actually reported in Probe.reportedVersion,
 * falling back to Probe.probeVersion only when reportedVersion is empty
 * (for probes older than 17.1.0 or not yet connected).
 */
export const getGlobalProbeDisplayVersion: (probe: Probe) => string | null = (
  probe: Probe,
): string | null => {
  const reported: string | null =
    typeof probe.reportedVersion === "string" && probe.reportedVersion.trim()
      ? probe.reportedVersion.trim()
      : null;

  if (reported) {
    return ProbeReportedVersionUtil.getRelease(reported) || reported;
  }

  const fallback: string | undefined = probe.probeVersion?.toString()?.trim();

  return fallback || null;
};

/*
 * How a global probe's reported release stands against this server's
 * (#13123): only what the probe actually reported in Probe.reportedVersion
 * is compared, never the static Probe.probeVersion fallback ("1.0.0"), and
 * nothing is marked while this server runs a development, test or
 * pre-release build, or knows no release of its own.
 */
export const getGlobalProbeReleaseStatus: (
  probe: Probe,
  serverVersion?: string,
) => ComponentRelease = (
  probe: Probe,
  serverVersion: string = AppVersion,
): ComponentRelease => {
  if (!ProbeImage.isRelease(serverVersion)) {
    return ComponentRelease.Unknown;
  }

  const reported: string | null =
    typeof probe.reportedVersion === "string" && probe.reportedVersion.trim()
      ? probe.reportedVersion.trim()
      : null;

  if (!reported) {
    return ComponentRelease.Unknown;
  }

  return ComponentVersionsUtil.getRelease(serverVersion, reported);
};

export interface GlobalProbeVersionProps {
  probe: Probe;
  /*
   * The release this OneUptime runs: APP_VERSION, as env.js hands it to
   * the page ("" in development). Tests hand their own.
   */
  serverVersion?: string | undefined;
}

/*
 * A global probe's release in Health > Global Probes (#13123), marked
 * "Older release" or "Newer release" when it differs from this server's,
 * using the same translated chip as Health > Versions.
 */
export const GlobalProbeVersionElement: FunctionComponent<
  GlobalProbeVersionProps
> = (props: GlobalProbeVersionProps): ReactElement => {
  const version: string | null = getGlobalProbeDisplayVersion(props.probe);
  const release: ComponentRelease = getGlobalProbeReleaseStatus(
    props.probe,
    props.serverVersion === undefined ? AppVersion : props.serverVersion,
  );
  const isMarked: boolean =
    release === ComponentRelease.Older || release === ComponentRelease.Newer;

  if (!version) {
    return <TableEmptyValue />;
  }

  return (
    <div
      className="flex flex-wrap items-center gap-2"
      data-testid={GLOBAL_PROBE_VERSION_TEST_ID}
      data-release={release}
    >
      <span>{version}</span>
      {isMarked ? (
        <Pill
          text={
            RELEASE_WORDS[
              release as ComponentRelease.Older | ComponentRelease.Newer
            ]
          }
          tone={PillTone.Warning}
          size={PillSize.Small}
          isDotHidden={true}
          dataTestId={GLOBAL_PROBE_VERSION_MARK_TEST_ID}
        />
      ) : (
        <></>
      )}
    </div>
  );
};

const HealthProbes: FunctionComponent = (): ReactElement => {
  return (
    <HealthPage
      title="Global Probes"
      currentRoute={RouteMap[PageMap.HEALTH_PROBES] as Route}
    >
      {/* Global probes — read straight from the Probe model, no new backend needed. */}
      <ModelTable<Probe>
        modelType={Probe}
        modelAPI={AdminModelAPI}
        id="admin-health-probes-table"
        name="Health > Probes"
        isDeleteable={false}
        isEditable={false}
        isCreateable={false}
        isViewable={false}
        query={{
          projectId: new IsNull(),
          isGlobalProbe: true,
        }}
        cardProps={{
          title: "Global probes",
          description:
            "Probes that run monitoring checks for this instance, and whether they are currently reporting in.",
        }}
        noItemsMessage="No global probes have been configured."
        showRefreshButton={true}
        selectMoreFields={{
          lastAlive: true,
          probeVersion: true,
          // Whether it is behind, and how far (GlobalProbeStatus).
          checksLateSince: true,
          checksLastLateAt: true,
          checksLastLateDueAt: true,
          devicePollsLateSince: true,
          devicePollsLastLateAt: true,
          devicePollsLastLateDueAt: true,
        }}
        filters={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Text,
          },
        ]}
        columns={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Text,
            // A mark beside the name: the name reads its own way, the cell the page's.
            getLineText: drawsItsOwnLines,
            getElement: (item: Probe): ReactElement => {
              return <ProbeElement probe={item} />;
            },
          },
          {
            field: {
              lastAlive: true,
            },
            title: "Status",
            type: FieldType.Text,
            // Connected, Behind by how far - its monitors checked late (#9488) - or Disconnected.
            getElement: (item: Probe): ReactElement => {
              return <GlobalProbeStatusElement probe={item} />;
            },
          },
          {
            field: {
              reportedVersion: true,
            },
            title: "Version",
            type: FieldType.Text,
            hideOnMobile: true,
            getElement: (item: Probe): ReactElement => {
              return <GlobalProbeVersionElement probe={item} />;
            },
          },
        ]}
        userPreferencesKey="admin-health-probes-table"
      />
      {/*
       * Each probe's copies, what is wrong with each (#12791), and what
       * each reported (#12956).
       */}
      <ProbeReplicas />

      {/*
       * What went wrong on each global probe in the last 24 hours, and the
       * settings each started with (#12964), as they sent them.
       */}
      <GlobalProbeRecentProblems />
    </HealthPage>
  );
};

export default HealthProbes;
