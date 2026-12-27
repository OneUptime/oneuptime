import AppLink from "../AppLink/AppLink";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import HostCollectionOptionSwitches, {
  hasHostCollectionOptionSwitches,
} from "./HostCollectionOptionSwitches";
import HostCollectionWarningsList from "./HostCollectionWarningsList";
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
import {
  HostCollectionOptions,
  HostPresentedIdentity,
} from "Common/Types/HostCollection/HostProbeCollection";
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
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";
import Dropdown, {
  DropdownOption,
  DropdownValue,
} from "Common/UI/Components/Dropdown/Dropdown";
import {
  findDropdownOption,
  getNamedDropdownOption,
  readPickedDropdownValue,
} from "Common/UI/Components/Dropdown/DropdownChoices";
import FoldedSection from "Common/UI/Components/FoldedSection/FoldedSection";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate, {
  ModelAction,
  PermissionGateResult,
} from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useState,
} from "react";

export interface HostProbeCollectionCardProps {
  hostId: ObjectID;
  onChanged?: (() => void) | undefined;
}

const PROTOCOL_DROPDOWN_OPTIONS: Array<DropdownOption> = Object.values(
  HostCollectionProtocol,
).map((proto: HostCollectionProtocol): DropdownOption => {
  return getNamedDropdownOption(
    proto,
    HostCollectionProtocolUtil.getDisplayName(proto),
  );
});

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

export function getProbeStatusPillTone(
  status: HostCollectionStatus | undefined,
): PillTone {
  switch (status) {
    case HostCollectionStatus.Succeeded:
      return PillTone.Success;
    case HostCollectionStatus.Pending:
      return PillTone.Info;
    case HostCollectionStatus.AuthFailed:
    case HostCollectionStatus.UntrustedIdentity:
    case HostCollectionStatus.Failed:
      return PillTone.Danger;
    case HostCollectionStatus.Paused:
      return PillTone.Paused;
    default:
      return PillTone.Neutral;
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
      return translationKey("Collecting");
    case HostCollectionStatus.Pending:
      return translationKey("Pending");
    case HostCollectionStatus.AuthFailed:
      return translationKey("Paused (Auth failed)");
    case HostCollectionStatus.UntrustedIdentity:
      return translationKey("Paused (Untrusted identity)");
    case HostCollectionStatus.Failed:
      return translationKey("Failed");
    case HostCollectionStatus.Paused:
      return translationKey("Paused");
    default:
      return translationKey("Pending");
  }
}

const HostProbeCollectionCard: FunctionComponent<
  HostProbeCollectionCardProps
> = (props: HostProbeCollectionCardProps): ReactElement => {
  const translator: Translator = useTranslator();
  const protocolInputId: string = useId();
  const probeInputId: string = useId();
  const profileInputId: string = useId();
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
  const [host, setHost] = useState<Host | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [isBusy, setIsBusy] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  const [successMsg, setSuccessMsg] = useState<string>("");
  // The switches as they were just set, until they are saved.
  const [pickedOptions, setPickedOptions] =
    useState<HostCollectionOptions | null>(null);
  const [areOptionsSaved, setAreOptionsSaved] = useState<boolean>(false);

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
          collectionOptions: true,
          collectionSummary: true,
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
    if (
      !projectId ||
      !host ||
      host.collectionMethod === HostCollectionMethod.Probe
    ) {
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
    /*
     * The project by its id: getCurrentProjectId() makes a new ObjectID on
     * every render, and with it here the lists this sets drew the card
     * again and asked for them again, without end.
     */
  }, [projectId?.toString(), host, switchProbeId]);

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

  const saveOptions: (options: HostCollectionOptions) => Promise<void> = async (
    options: HostCollectionOptions,
  ): Promise<void> => {
    setError("");
    setSuccessMsg("");
    setAreOptionsSaved(false);
    setPickedOptions(options);

    try {
      await ModelAPI.updateById<Host>({
        modelType: Host,
        id: props.hostId,
        data: { collectionOptions: options as JSONObject },
      });
      await loadHost();
      setAreOptionsSaved(true);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    } finally {
      setPickedOptions(null);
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

  const probeOptions: Array<DropdownOption> = useMemo(() => {
    return probes.map((p: Probe): DropdownOption => {
      const id: string = p._id?.toString() || "";
      return getNamedDropdownOption(id, p.name || id);
    });
  }, [probes]);

  const matchingProfileOptions: Array<DropdownOption> = useMemo(() => {
    return profiles
      .filter((p: HostCredentialProfile): boolean => {
        return p.protocol === switchProtocol;
      })
      .map((p: HostCredentialProfile): DropdownOption => {
        const id: string = p._id?.toString() || "";
        return getNamedDropdownOption(id, p.name || id);
      });
  }, [profiles, switchProtocol]);

  if (isLoading || !host) {
    return <></>;
  }

  const isProbeHost: boolean =
    host.collectionMethod === HostCollectionMethod.Probe;

  if (!isProbeHost) {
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
                <label
                  htmlFor={protocolInputId}
                  className="block text-sm font-medium text-gray-700"
                >
                  {translator.translateText("Protocol")}
                </label>
                <div className="mt-1">
                  <Dropdown
                    inputId={protocolInputId}
                    dataTestId="switch-probe-protocol-dropdown"
                    options={PROTOCOL_DROPDOWN_OPTIONS}
                    value={findDropdownOption(
                      PROTOCOL_DROPDOWN_OPTIONS,
                      switchProtocol,
                    )}
                    isClearable={false}
                    onChange={(
                      next: DropdownValue | Array<DropdownValue> | null,
                    ): void => {
                      const picked: string | null =
                        readPickedDropdownValue(next);
                      if (
                        picked &&
                        HostCollectionProtocolUtil.isValid(picked)
                      ) {
                        setSwitchProtocol(picked);
                        setSwitchProfileId("");
                      }
                    }}
                  />
                </div>
              </div>

              <div>
                <label className="block text-sm font-medium text-gray-700">
                  {translator.translateText("Host Address (IP or DNS)")}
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
                <label
                  htmlFor={probeInputId}
                  className="block text-sm font-medium text-gray-700"
                >
                  {translator.translateText("Probe")}
                </label>
                <div className="mt-1">
                  <Dropdown
                    inputId={probeInputId}
                    dataTestId="switch-probe-probe-dropdown"
                    options={probeOptions}
                    value={findDropdownOption(probeOptions, switchProbeId)}
                    isClearable={false}
                    placeholder={translator.translateText("Select a probe")}
                    isPlaceholderTranslated={true}
                    onChange={(
                      next: DropdownValue | Array<DropdownValue> | null,
                    ): void => {
                      setSwitchProbeId(readPickedDropdownValue(next) || "");
                    }}
                  />
                </div>
              </div>

              <div>
                <label
                  htmlFor={profileInputId}
                  className="block text-sm font-medium text-gray-700"
                >
                  {translator.translateText("Credential Profile")}
                </label>
                <div className="mt-1">
                  <Dropdown
                    inputId={profileInputId}
                    dataTestId="switch-probe-profile-dropdown"
                    options={matchingProfileOptions}
                    value={findDropdownOption(
                      matchingProfileOptions,
                      switchProfileId,
                    )}
                    isClearable={false}
                    placeholder={translator.translateText("Select a profile")}
                    isPlaceholderTranslated={true}
                    onChange={(
                      next: DropdownValue | Array<DropdownValue> | null,
                    ): void => {
                      setSwitchProfileId(readPickedDropdownValue(next) || "");
                    }}
                  />
                </div>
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
  const pollIntervalMinutes: number = host.collectionIntervalInMinutes || 1;
  const options: HostCollectionOptions =
    pickedOptions || host.collectionOptions || {};
  const editGate: PermissionGateResult = PermissionGate.check(
    new Host(),
    ModelAction.Update,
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
              <div className="text-xs font-medium text-gray-500">
                {translator.translateText("Status")}
              </div>
              <div className="mt-1">
                <Pill
                  text={getProbeStatusLabel(host.collectionStatus)}
                  tone={getProbeStatusPillTone(host.collectionStatus)}
                />
              </div>
            </div>

            <div>
              <div className="text-xs font-medium text-gray-500">
                {translator.translateText("Protocol & Target")}
              </div>
              <div className="mt-1 text-sm text-gray-900">
                {host.collectionProtocol ? (
                  HostCollectionProtocolUtil.getDisplayName(
                    host.collectionProtocol,
                  )
                ) : (
                  <EmptyValue />
                )}{" "}
                <span className="font-mono text-xs text-gray-600">
                  {host.collectionAddress}:{host.collectionPort}
                </span>
              </div>
            </div>

            <div>
              <div className="text-xs font-medium text-gray-500">
                {translator.translateText("Assigned Probe")}
              </div>
              <div className="mt-1 text-sm text-gray-900">
                {host.collectionProbe?.name || <EmptyValue />}
              </div>
            </div>

            <div>
              <div className="text-xs font-medium text-gray-500">
                {translator.translateText("Credential Profile")}
              </div>
              <div className="mt-1 text-sm text-gray-900">
                <AppLink
                  to={RouteUtil.populateRouteParams(
                    RouteMap[PageMap.HOST_CREDENTIAL_PROFILES] as Route,
                  )}
                  className="text-indigo-600 hover:underline"
                >
                  {host.hostCredentialProfile?.name ||
                    translator.translateTemplate("Manage profiles")}
                </AppLink>
              </div>
            </div>

            <div>
              <div className="text-xs font-medium text-gray-500">
                {translator.translateText("Poll Interval")}
              </div>
              <div className="mt-1 text-sm text-gray-900">
                {translator.translatePlural(
                  {
                    one: "Every {{count}} minute",
                    other: "Every {{count}} minutes",
                  },
                  pollIntervalMinutes,
                )}
              </div>
            </div>

            <div>
              <div className="text-xs font-medium text-gray-500">
                {translator.translateText("Last Collected")}
              </div>
              <div className="mt-1 text-sm text-gray-900">
                {host.lastCollectionAt
                  ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
                      host.lastCollectionAt,
                    )
                  : translator.translateText("Never")}
              </div>
            </div>
          </div>

          {host.collectionErrorMessage && (
            <div className="rounded-lg border border-red-200 bg-red-50 p-4">
              <div className="text-sm font-medium text-red-700">
                {host.collectionErrorCode
                  ? translator.translateTemplate(
                      "Collection error ({{code}})",
                      {
                        code: host.collectionErrorCode,
                      },
                    )
                  : translator.translateText("Collection error")}
              </div>
              <p className="mt-1 text-xs text-red-700">
                {host.collectionErrorMessage}
              </p>

              {isIdentityError && presentedIdentity && (
                <div className="mt-3 space-y-2 rounded border border-gray-200 bg-white p-3">
                  <div className="font-mono text-xs text-gray-800">
                    {translator.translateTemplate(
                      "Presented fingerprint: {{value}}",
                      {
                        value:
                          presentedIdentity.sshFingerprint ||
                          presentedIdentity.fingerprint256,
                      },
                    )}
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

          {!host.collectionErrorMessage && (
            <HostCollectionWarningsList
              title="Left out of the last collection:"
              summary={host.collectionSummary}
              options={options}
            />
          )}

          {hasHostCollectionOptionSwitches(host.collectionProtocol) && (
            <div className="border-t border-gray-200 pt-4">
              <HostCollectionOptionSwitches
                protocol={host.collectionProtocol}
                options={options}
                isDisabled={Boolean(pickedOptions) || !editGate.isAllowed}
                disabledReason={editGate.disabledReason}
                onChange={(next: HostCollectionOptions): void => {
                  saveOptions(next).catch(() => {});
                }}
              />
              {/* Always there, so that a screen reader hears "Saved". */}
              <div role="status" className="mt-2 pl-14 text-sm">
                {areOptionsSaved && (
                  <span className="inline-flex items-center gap-1 text-emerald-700">
                    <Icon icon={IconProp.Check} className="h-4 w-4" />
                    {translator.translateText("Saved")}
                  </span>
                )}
              </div>
            </div>
          )}
        </div>
      </Card>
    </div>
  );
};

export default HostProbeCollectionCard;
