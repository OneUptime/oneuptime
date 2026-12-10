import AppLink from "../AppLink/AppLink";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Host from "Common/Models/DatabaseModels/Host";
import HostCredentialProfile from "Common/Models/DatabaseModels/HostCredentialProfile";
import Probe from "Common/Models/DatabaseModels/Probe";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import HostCollectionErrorCode, {
  HostCollectionErrorUtil,
} from "Common/Types/HostCollection/HostCollectionErrorCode";
import HostCollectionMethod from "Common/Types/HostCollection/HostCollectionMethod";
import HostCollectionProtocol, {
  HostCollectionProtocolUtil,
} from "Common/Types/HostCollection/HostCollectionProtocol";
import HostCollectionStatus from "Common/Types/HostCollection/HostCollectionStatus";
import { HostPresentedIdentity } from "Common/Types/HostCollection/HostProbeCollection";
import { RETRY_PROBE_COLLECTION_ROUTE } from "Common/Types/HostCollector/HostCollectorRoutes";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import FoldedSection from "Common/UI/Components/FoldedSection/FoldedSection";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useState,
} from "react";

export interface HostProbeCollectionCardProps {
  hostId: ObjectID;
  onChanged?: (() => void) | undefined;
}

export async function retryHostProbeCollection(
  hostId: ObjectID,
): Promise<void> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse = await API.post(
    {
      url: URL.fromString(APP_API_URL.toString()).addRoute(
        `/host/${hostId.toString()}/${RETRY_PROBE_COLLECTION_ROUTE}`,
      ),
      data: {},
      headers: {
        ...ModelAPI.getCommonHeaders(),
      },
    },
  );

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }
}

export function getProbeStatusPillClassName(
  status: HostCollectionStatus | undefined,
): string {
  switch (status) {
    case HostCollectionStatus.Succeeded:
      return "inline-flex items-center rounded-full border border-green-200 bg-green-50 px-2 py-0.5 text-xs font-medium text-green-700";
    case HostCollectionStatus.Pending:
      return "inline-flex items-center rounded-full border border-indigo-200 bg-indigo-50 px-2 py-0.5 text-xs font-medium text-indigo-700";
    case HostCollectionStatus.AuthFailed:
    case HostCollectionStatus.UntrustedIdentity:
    case HostCollectionStatus.Failed:
      return "inline-flex items-center rounded-full border border-red-200 bg-red-50 px-2 py-0.5 text-xs font-medium text-red-700";
    default:
      return "inline-flex items-center rounded-full border border-gray-200 bg-gray-50 px-2 py-0.5 text-xs font-medium text-gray-700";
  }
}

export function getProbeStatusLabel(
  status: HostCollectionStatus | undefined,
): string {
  switch (status) {
    case HostCollectionStatus.Succeeded:
      return "Collecting";
    case HostCollectionStatus.Pending:
      return "Pending";
    case HostCollectionStatus.AuthFailed:
      return "Paused (Auth failed)";
    case HostCollectionStatus.UntrustedIdentity:
      return "Paused (Untrusted identity)";
    case HostCollectionStatus.Failed:
      return "Failed";
    case HostCollectionStatus.Paused:
      return "Paused";
    default:
      return "Pending";
  }
}

const HostProbeCollectionCard: FunctionComponent<
  HostProbeCollectionCardProps
> = (props: HostProbeCollectionCardProps): ReactElement => {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
  const [host, setHost] = useState<Host | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [isBusy, setIsBusy] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  const [successMsg, setSuccessMsg] = useState<string>("");

  // Switch Collector -> Probe state
  const [probes, setProbes] = useState<Array<Probe>>([]);
  const [profiles, setProfiles] = useState<Array<HostCredentialProfile>>([]);
  const [switchProtocol, setSwitchProtocol] = useState<HostCollectionProtocol>(
    HostCollectionProtocol.SSH,
  );
  const [switchAddress, setSwitchAddress] = useState<string>("");
  const [switchProbeId, setSwitchProbeId] = useState<string>("");
  const [switchProfileId, setSwitchProfileId] = useState<string>("");

  const loadHost: () => Promise<void> = useCallback(async (): Promise<void> => {
    try {
      const item: Host | null = await ModelAPI.getItem<Host>({
        modelType: Host,
        id: props.hostId,
        select: {
          _id: true,
          name: true,
          hostIdentifier: true,
          hostIpAddresses: true,
          collectionMethod: true,
          collectionProtocol: true,
          collectionAddress: true,
          collectionPort: true,
          collectionUseTls: true,
          collectionIntervalInMinutes: true,
          collectionStatus: true,
          collectionErrorCode: true,
          collectionErrorMessage: true,
          trustedIdentityFingerprint: true,
          presentedIdentity: true,
          lastCollectionAt: true,
          collectionProbe: {
            _id: true,
            name: true,
          },
          hostCredentialProfile: {
            _id: true,
            name: true,
            username: true,
          },
        },
      });

      setHost(item);
      if (item && !switchAddress) {
        const firstIp: string =
          (item.hostIpAddresses || "").split(",")[0]?.trim() || "";
        setSwitchAddress(firstIp || item.hostIdentifier || "");
      }
      setIsLoading(false);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
    }
  }, [props.hostId, switchAddress]);

  useEffect(() => {
    loadHost().catch(() => {});
  }, [loadHost]);

  useEffect(() => {
    if (!projectId || host?.collectionMethod === HostCollectionMethod.Probe) {
      return;
    }

    Promise.all([
      ModelAPI.getList<Probe>({
        modelType: Probe,
        query: { projectId },
        limit: 100,
        skip: 0,
        select: { _id: true, name: true },
        sort: {},
      }),
      ModelAPI.getList<HostCredentialProfile>({
        modelType: HostCredentialProfile,
        query: { projectId },
        limit: 200,
        skip: 0,
        select: { _id: true, name: true, protocol: true, username: true },
        sort: {},
      }),
    ])
      .then(
        ([probeRes, profileRes]: [
          ListResult<Probe>,
          ListResult<HostCredentialProfile>,
        ]) => {
          setProbes(probeRes.data);
          setProfiles(profileRes.data);
          if (probeRes.data.length > 0 && !switchProbeId) {
            setSwitchProbeId(probeRes.data[0]!._id?.toString() || "");
          }
        },
      )
      .catch(() => {});
  }, [projectId, host?.collectionMethod, switchProbeId]);

  const handleRetry: () => Promise<void> = async (): Promise<void> => {
    setError("");
    setSuccessMsg("");
    setIsBusy(true);

    try {
      await retryHostProbeCollection(props.hostId);
      setSuccessMsg(
        "Collection scheduled — the assigned probe will poll shortly.",
      );
      await loadHost();
      props.onChanged?.();
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setIsBusy(false);
    }
  };

  const handleTrustPresentedIdentity: (
    identity: HostPresentedIdentity,
  ) => Promise<void> = async (
    identity: HostPresentedIdentity,
  ): Promise<void> => {
    setError("");
    setSuccessMsg("");
    setIsBusy(true);

    try {
      await ModelAPI.updateById<Host>({
        modelType: Host,
        id: props.hostId,
        data: {
          trustedIdentityFingerprint: identity.fingerprint256,
        },
      });
      await retryHostProbeCollection(props.hostId);
      setSuccessMsg("New fingerprint trusted and collection resumed.");
      await loadHost();
      props.onChanged?.();
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setIsBusy(false);
    }
  };

  const handleSwitchToCollector: () => Promise<void> =
    async (): Promise<void> => {
      setError("");
      setSuccessMsg("");
      setIsBusy(true);

      try {
        await ModelAPI.updateById<Host>({
          modelType: Host,
          id: props.hostId,
          data: {
            collectionMethod: HostCollectionMethod.Collector,
          },
        });
        setSuccessMsg(
          "Switched to OpenTelemetry Collector mode. Install the collector on this host to continue receiving metrics, logs, and profiles under the same host record.",
        );
        await loadHost();
        props.onChanged?.();
      } catch (err) {
        setError(API.getFriendlyMessage(err));
      } finally {
        setIsBusy(false);
      }
    };

  const handleSwitchToProbe: () => Promise<void> = async (): Promise<void> => {
    setError("");
    setSuccessMsg("");

    if (!switchAddress.trim() || !switchProbeId || !switchProfileId) {
      setError(
        "Enter the host address and select both a probe and a credential profile.",
      );
      return;
    }

    setIsBusy(true);

    try {
      const useTls: boolean =
        HostCollectionProtocolUtil.getDefaultUseTls(switchProtocol);
      const port: number = HostCollectionProtocolUtil.getDefaultPort({
        protocol: switchProtocol,
        useTls,
      });

      await ModelAPI.updateById<Host>({
        modelType: Host,
        id: props.hostId,
        data: {
          collectionMethod: HostCollectionMethod.Probe,
          collectionProtocol: switchProtocol,
          collectionAddress: switchAddress.trim(),
          collectionPort: port,
          collectionUseTls: useTls,
          collectionProbeId: new ObjectID(switchProbeId),
          hostCredentialProfileId: new ObjectID(switchProfileId),
          collectionIntervalInMinutes: 1,
        },
      });
      setSuccessMsg("Switched to agentless (probe) monitoring.");
      await loadHost();
      props.onChanged?.();
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setIsBusy(false);
    }
  };

  if (isLoading || !host) {
    return <></>;
  }

  const isProbeHost: boolean =
    host.collectionMethod === HostCollectionMethod.Probe;

  if (!isProbeHost) {
    const matchingProfiles: Array<HostCredentialProfile> = profiles.filter(
      (p: HostCredentialProfile): boolean => {
        return p.protocol === switchProtocol;
      },
    );

    return (
      <div className="mt-6">
        <FoldedSection
          title="Switch to Agentless (Probe) Monitoring"
          icon={IconProp.Server}
          summary="Collect host metrics remotely from a OneUptime Probe (SSH, WinRM, SNMP, or Redfish) instead of running the OpenTelemetry Collector."
          defaultCollapsed={true}
          isElevated={true}
        >
          <div className="space-y-4 pt-2">
            {error && <Alert type={AlertType.DANGER} title={error} />}
            {successMsg && (
              <Alert type={AlertType.SUCCESS} title={successMsg} />
            )}

            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
              <div>
                <label className="block text-sm font-medium text-gray-700">
                  Protocol
                </label>
                <select
                  value={switchProtocol}
                  onChange={(e: React.ChangeEvent<HTMLSelectElement>) => {
                    setSwitchProtocol(e.target.value as HostCollectionProtocol);
                    setSwitchProfileId("");
                  }}
                  className="mt-1 block w-full rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900"
                >
                  {Object.values(HostCollectionProtocol).map(
                    (proto: HostCollectionProtocol): ReactElement => {
                      return (
                        <option key={proto} value={proto}>
                          {HostCollectionProtocolUtil.getDisplayName(proto)}
                        </option>
                      );
                    },
                  )}
                </select>
              </div>

              <div>
                <label className="block text-sm font-medium text-gray-700">
                  Host Address (IP or DNS)
                </label>
                <input
                  type="text"
                  value={switchAddress}
                  onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
                    setSwitchAddress(e.target.value);
                  }}
                  className="mt-1 block w-full rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900"
                />
              </div>

              <div>
                <label className="block text-sm font-medium text-gray-700">
                  Probe
                </label>
                <select
                  value={switchProbeId}
                  onChange={(e: React.ChangeEvent<HTMLSelectElement>) => {
                    setSwitchProbeId(e.target.value);
                  }}
                  className="mt-1 block w-full rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900"
                >
                  {probes.map((p: Probe): ReactElement => {
                    return (
                      <option
                        key={p._id?.toString()}
                        value={p._id?.toString() || ""}
                      >
                        {p.name || p._id?.toString()}
                      </option>
                    );
                  })}
                </select>
              </div>

              <div>
                <label className="block text-sm font-medium text-gray-700">
                  Credential Profile
                </label>
                <select
                  value={switchProfileId}
                  onChange={(e: React.ChangeEvent<HTMLSelectElement>) => {
                    setSwitchProfileId(e.target.value);
                  }}
                  className="mt-1 block w-full rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900"
                >
                  <option value="">Select a profile...</option>
                  {matchingProfiles.map(
                    (p: HostCredentialProfile): ReactElement => {
                      return (
                        <option
                          key={p._id?.toString()}
                          value={p._id?.toString() || ""}
                        >
                          {p.name}
                        </option>
                      );
                    },
                  )}
                </select>
              </div>
            </div>

            <div className="flex justify-end">
              <Button
                title="Switch to Agentless (Probe)"
                buttonStyle={ButtonStyleType.OUTLINE}
                isLoading={isBusy}
                onClick={() => {
                  handleSwitchToProbe().catch(() => {});
                }}
              />
            </div>
          </div>
        </FoldedSection>
      </div>
    );
  }

  const presentedIdentity: HostPresentedIdentity | undefined =
    host.presentedIdentity;
  const isIdentityError: boolean = Boolean(
    HostCollectionErrorUtil.isIdentityError(
      host.collectionErrorCode as HostCollectionErrorCode | undefined,
    ) && presentedIdentity?.fingerprint256,
  );

  return (
    <div className="mb-6" data-testid="host-probe-collection-card">
      <Card
        title="Agentless Data Collection (Probe)"
        description="This host is monitored remotely by a OneUptime Probe — no agent is installed on the host."
        buttons={[
          {
            title: "Try Again",
            icon: IconProp.Refresh,
            buttonStyle: ButtonStyleType.OUTLINE,
            isLoading: isBusy,
            onClick: () => {
              handleRetry().catch(() => {});
            },
          },
          {
            title: "Switch to Collector",
            icon: IconProp.Server,
            buttonStyle: ButtonStyleType.NORMAL,
            isLoading: isBusy,
            onClick: () => {
              handleSwitchToCollector().catch(() => {});
            },
          },
        ]}
      >
        <div className="space-y-4">
          {error && <Alert type={AlertType.DANGER} title={error} />}
          {successMsg && <Alert type={AlertType.SUCCESS} title={successMsg} />}

          <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
            <div>
              <div className="text-xs font-medium text-gray-500">Status</div>
              <div className="mt-1">
                <span
                  className={getProbeStatusPillClassName(host.collectionStatus)}
                >
                  {getProbeStatusLabel(host.collectionStatus)}
                </span>
              </div>
            </div>

            <div>
              <div className="text-xs font-medium text-gray-500">
                Protocol & Target
              </div>
              <div className="mt-1 text-sm text-gray-900">
                {host.collectionProtocol
                  ? HostCollectionProtocolUtil.getDisplayName(
                      host.collectionProtocol,
                    )
                  : "-"}{" "}
                <span className="font-mono text-xs text-gray-600">
                  {host.collectionAddress}:{host.collectionPort}
                </span>
              </div>
            </div>

            <div>
              <div className="text-xs font-medium text-gray-500">
                Assigned Probe
              </div>
              <div className="mt-1 text-sm text-gray-900">
                {host.collectionProbe?.name || "-"}
              </div>
            </div>

            <div>
              <div className="text-xs font-medium text-gray-500">
                Credential Profile
              </div>
              <div className="mt-1 text-sm text-gray-900">
                <AppLink
                  to={RouteUtil.populateRouteParams(
                    RouteMap[PageMap.HOST_CREDENTIAL_PROFILES] as Route,
                  )}
                  className="text-indigo-600 hover:underline"
                >
                  {host.hostCredentialProfile?.name || "Manage profiles"}
                </AppLink>
              </div>
            </div>

            <div>
              <div className="text-xs font-medium text-gray-500">
                Poll Interval
              </div>
              <div className="mt-1 text-sm text-gray-900">
                Every {host.collectionIntervalInMinutes || 1} min
              </div>
            </div>

            <div>
              <div className="text-xs font-medium text-gray-500">
                Last Collected
              </div>
              <div className="mt-1 text-sm text-gray-900">
                {host.lastCollectionAt
                  ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                      host.lastCollectionAt,
                    )
                  : "Never"}
              </div>
            </div>
          </div>

          {host.collectionErrorMessage && (
            <div className="rounded-lg border border-red-200 bg-red-50 p-4">
              <div className="text-sm font-medium text-red-700">
                Collection error
                {host.collectionErrorCode
                  ? ` (${host.collectionErrorCode})`
                  : ""}
              </div>
              <p className="mt-1 text-xs text-red-700">
                {host.collectionErrorMessage}
              </p>

              {isIdentityError && presentedIdentity && (
                <div className="mt-3 space-y-2 rounded border border-gray-200 bg-white p-3">
                  <div className="font-mono text-xs text-gray-800">
                    Presented fingerprint:{" "}
                    {presentedIdentity.sshFingerprint ||
                      presentedIdentity.fingerprint256}
                  </div>
                  <Button
                    title="Trust new fingerprint & retry"
                    buttonStyle={ButtonStyleType.PRIMARY}
                    buttonSize={ButtonSize.Small}
                    isLoading={isBusy}
                    onClick={() => {
                      handleTrustPresentedIdentity(presentedIdentity).catch(
                        () => {},
                      );
                    }}
                  />
                </div>
              )}
            </div>
          )}
        </div>
      </Card>
    </div>
  );
};

export default HostProbeCollectionCard;
