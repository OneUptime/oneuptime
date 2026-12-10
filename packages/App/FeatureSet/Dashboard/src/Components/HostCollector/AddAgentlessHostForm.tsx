import AppLink from "../AppLink/AppLink";
import CopyableCommand from "../SetupGuide/CopyableCommand";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Host from "Common/Models/DatabaseModels/Host";
import HostConnectionTest from "Common/Models/DatabaseModels/HostConnectionTest";
import HostCredentialProfile from "Common/Models/DatabaseModels/HostCredentialProfile";
import Probe from "Common/Models/DatabaseModels/Probe";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import HostCollectionErrorCode, {
  HostCollectionErrorUtil,
} from "Common/Types/HostCollection/HostCollectionErrorCode";
import HostCollectionMethod from "Common/Types/HostCollection/HostCollectionMethod";
import HostCollectionProtocol, {
  HostCollectionProtocolUtil,
} from "Common/Types/HostCollection/HostCollectionProtocol";
import HostConnectionTestStatus from "Common/Types/HostCollection/HostConnectionTestStatus";
import {
  HostCollectionSummary,
  HostPresentedIdentity,
} from "Common/Types/HostCollection/HostProbeCollection";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import FoldedSection from "Common/UI/Components/FoldedSection/FoldedSection";
import Icon from "Common/UI/Components/Icon/Icon";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";

export interface AddAgentlessHostFormProps {
  onHostCreated?: ((host: Host) => void) | undefined;
}

interface ProtocolCardInfo {
  protocol: HostCollectionProtocol;
  title: string;
  subtitle: string;
  icon: IconProp;
  setupTitle: string;
  setupCommand: string;
  setupNote: string;
}

const PROTOCOL_CARDS: Array<ProtocolCardInfo> = [
  {
    protocol: HostCollectionProtocol.SSH,
    title: "Linux / BSD (SSH)",
    subtitle:
      "Read-only /proc, disks, top processes, and systemd units over SSH (port 22). No sudo.",
    icon: IconProp.Terminal,
    setupTitle: "Create a read-only Linux monitoring user (no sudo)",
    setupCommand:
      "sudo useradd -r -m -s /bin/sh oneuptime && sudo install -d -m 700 -o oneuptime -g oneuptime /home/oneuptime/.ssh && echo '<YOUR_PUBLIC_KEY>' | sudo tee /home/oneuptime/.ssh/authorized_keys >/dev/null && sudo chmod 600 /home/oneuptime/.ssh/authorized_keys && sudo chown oneuptime:oneuptime /home/oneuptime/.ssh/authorized_keys",
    setupNote:
      "OneUptime reads /proc, df, and systemctl list-units only — no sudo or root privileges required.",
  },
  {
    protocol: HostCollectionProtocol.WinRM,
    title: "Windows (WinRM / WMI)",
    subtitle:
      "Read-only WMI queries over HTTPS (port 5986) for CPU, RAM, disks, and Windows services.",
    icon: IconProp.ComputerDesktop,
    setupTitle:
      "Enable WinRM HTTPS and grant read-only WMI access (PowerShell)",
    setupCommand:
      'winrm quickconfig -transport:https -quiet; Add-LocalGroupMember -Group "WinRMRemoteWMIUsers__" -Member "oneuptime"; Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"',
    setupNote:
      "Uses read-only WS-Man WQL queries (never runs PowerShell or cmd.exe). Grant Read + Remote Enable on WMI root\\cimv2.",
  },
  {
    protocol: HostCollectionProtocol.SNMP,
    title: "SNMP (v2c / v3)",
    subtitle:
      "Poll HOST-RESOURCES-MIB, UCD-SNMP-MIB, and IF-MIB for legacy OSes, NAS, and appliances.",
    icon: IconProp.Signal,
    setupTitle: "Install read-only snmpd (Debian / Ubuntu)",
    setupCommand:
      "sudo apt-get update && sudo apt-get install -y snmpd && sudo systemctl enable --now snmpd",
    setupNote:
      "SNMPv3 with authPriv is recommended. Allow UDP port 161 from your OneUptime Probe.",
  },
  {
    protocol: HostCollectionProtocol.Redfish,
    title: "Bare-Metal BMC (Redfish)",
    subtitle:
      "Out-of-band power, thermal, fan, PSU, and physical drive health for iDRAC, HPE iLO, Supermicro, XCC.",
    icon: IconProp.CpuChip,
    setupTitle: "Create a ReadOnly Redfish user on your BMC",
    setupCommand:
      "# In Dell iDRAC, HPE iLO, Supermicro, or Lenovo XCC:\n# 1. Enable Redfish API over HTTPS (TCP 443)\n# 2. Create a local user with the ReadOnly role",
    setupNote:
      "Monitors bare-metal hardware even when the operating system is crashed or powered off.",
  },
];

const TEST_POLL_INTERVAL_MS: number = 1500;
const TEST_POLL_MAX_ATTEMPTS: number = 30;

function formatBytesGiB(bytes: number | undefined): string {
  if (!bytes || bytes <= 0) {
    return "";
  }

  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GiB`;
}

const AddAgentlessHostForm: FunctionComponent<AddAgentlessHostFormProps> = (
  props: AddAgentlessHostFormProps,
): ReactElement => {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  const [protocol, setProtocol] = useState<HostCollectionProtocol>(
    HostCollectionProtocol.SSH,
  );
  const [name, setName] = useState<string>("");
  const [address, setAddress] = useState<string>("");
  const [port, setPort] = useState<number>(
    HostCollectionProtocolUtil.getDefaultPort({
      protocol: HostCollectionProtocol.SSH,
    }),
  );
  const [useTls, setUseTls] = useState<boolean>(
    HostCollectionProtocolUtil.getDefaultUseTls(HostCollectionProtocol.SSH),
  );
  const [probeId, setProbeId] = useState<string>("");
  const [credentialProfileId, setCredentialProfileId] = useState<string>("");
  const [intervalMinutes, setIntervalMinutes] = useState<number>(1);
  const [collectProcesses, setCollectProcesses] = useState<boolean>(false);
  const [collectServices, setCollectServices] = useState<boolean>(true);
  const [trustedFingerprint, setTrustedFingerprint] = useState<string>("");

  const [probes, setProbes] = useState<Array<Probe>>([]);
  const [profiles, setProfiles] = useState<Array<HostCredentialProfile>>([]);
  const [isLoadingOptions, setIsLoadingOptions] = useState<boolean>(true);

  const [isTesting, setIsTesting] = useState<boolean>(false);
  const [testResult, setTestResult] = useState<HostConnectionTest | null>(null);
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [formError, setFormError] = useState<string>("");

  const pollTimerRef: React.MutableRefObject<ReturnType<
    typeof setTimeout
  > | null> = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    return () => {
      if (pollTimerRef.current) {
        clearTimeout(pollTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    if (!projectId) {
      return;
    }

    let isActive: boolean = true;
    setIsLoadingOptions(true);

    Promise.all([
      ModelAPI.getList<Probe>({
        modelType: Probe,
        query: { projectId },
        limit: 100,
        skip: 0,
        select: {
          _id: true,
          name: true,
          isGlobalProbe: true,
        },
        sort: {},
      }),
      ModelAPI.getList<HostCredentialProfile>({
        modelType: HostCredentialProfile,
        query: { projectId },
        limit: 200,
        skip: 0,
        select: {
          _id: true,
          name: true,
          protocol: true,
          authMethod: true,
          username: true,
        },
        sort: {},
      }),
    ])
      .then(
        ([probeRes, profileRes]: [
          ListResult<Probe>,
          ListResult<HostCredentialProfile>,
        ]) => {
          if (!isActive) {
            return;
          }

          setProbes(probeRes.data);
          setProfiles(profileRes.data);

          if (probeRes.data.length > 0 && !probeId) {
            setProbeId(probeRes.data[0]!._id?.toString() || "");
          }

          setIsLoadingOptions(false);
        },
      )
      .catch((err: unknown) => {
        if (!isActive) {
          return;
        }

        setFormError(API.getFriendlyMessage(err));
        setIsLoadingOptions(false);
      });

    return () => {
      isActive = false;
    };
  }, [projectId]);

  const matchingProfiles: Array<HostCredentialProfile> = useMemo(() => {
    return profiles.filter((p: HostCredentialProfile): boolean => {
      return p.protocol === protocol;
    });
  }, [profiles, protocol]);

  useEffect(() => {
    if (
      matchingProfiles.length > 0 &&
      !matchingProfiles.some((p: HostCredentialProfile): boolean => {
        return p._id?.toString() === credentialProfileId;
      })
    ) {
      setCredentialProfileId(matchingProfiles[0]!._id?.toString() || "");
    } else if (matchingProfiles.length === 0) {
      setCredentialProfileId("");
    }
  }, [matchingProfiles, credentialProfileId]);

  const selectedCard: ProtocolCardInfo =
    PROTOCOL_CARDS.find((c: ProtocolCardInfo): boolean => {
      return c.protocol === protocol;
    }) || PROTOCOL_CARDS[0]!;

  const handleSelectProtocol: (nextProtocol: HostCollectionProtocol) => void = (
    nextProtocol: HostCollectionProtocol,
  ): void => {
    const nextTls: boolean =
      HostCollectionProtocolUtil.getDefaultUseTls(nextProtocol);
    setProtocol(nextProtocol);
    setUseTls(nextTls);
    setPort(
      HostCollectionProtocolUtil.getDefaultPort({
        protocol: nextProtocol,
        useTls: nextTls,
      }),
    );
    setTestResult(null);
    setTrustedFingerprint("");
    setFormError("");
  };

  const runConnectionTest: (
    overrideFingerprint?: string | undefined,
  ) => Promise<void> = async (
    overrideFingerprint?: string | undefined,
  ): Promise<void> => {
    setFormError("");
    const trimmedAddress: string = address.trim();

    if (!trimmedAddress) {
      setFormError("Enter the host's IP address or DNS hostname first.");
      return;
    }

    if (!probeId) {
      setFormError("Select a probe that can reach this host.");
      return;
    }

    if (!credentialProfileId) {
      setFormError(
        "Select a credential profile (or create one under Hosts > Configuration > Credential Profiles).",
      );
      return;
    }

    if (!projectId) {
      return;
    }

    setIsTesting(true);
    setTestResult(null);

    try {
      const testModel: HostConnectionTest = new HostConnectionTest();
      testModel.projectId = projectId;
      testModel.probeId = new ObjectID(probeId);
      testModel.hostCredentialProfileId = new ObjectID(credentialProfileId);
      testModel.protocol = protocol;
      testModel.address = trimmedAddress;
      testModel.port = port;
      testModel.useTls = useTls;

      const fp: string = (overrideFingerprint ?? trustedFingerprint).trim();

      if (fp) {
        testModel.trustedIdentityFingerprint = fp;
      }

      const created: HTTPResponse<HostConnectionTest> =
        await ModelAPI.create<HostConnectionTest>({
          model: testModel,
          modelType: HostConnectionTest,
        });

      const createdId: ObjectID | null = created.data.id;

      if (!createdId) {
        setIsTesting(false);
        setFormError("Could not start connection test.");
        return;
      }

      let attempts: number = 0;

      const poll: () => Promise<void> = async (): Promise<void> => {
        attempts += 1;

        try {
          const item: HostConnectionTest | null =
            await ModelAPI.getItem<HostConnectionTest>({
              modelType: HostConnectionTest,
              id: createdId,
              select: {
                _id: true,
                status: true,
                errorCode: true,
                errorMessage: true,
                summary: true,
                presentedIdentity: true,
                durationInMs: true,
              },
            });

          if (
            item &&
            item.status !== HostConnectionTestStatus.Pending &&
            item.status !== HostConnectionTestStatus.Running
          ) {
            setTestResult(item);
            setIsTesting(false);
            return;
          }

          if (attempts >= TEST_POLL_MAX_ATTEMPTS) {
            setFormError(
              "The connection test timed out waiting for the probe to respond. Make sure your probe is online and updated.",
            );
            setIsTesting(false);
            return;
          }

          pollTimerRef.current = setTimeout(() => {
            poll().catch(() => {});
          }, TEST_POLL_INTERVAL_MS);
        } catch (err) {
          setFormError(API.getFriendlyMessage(err));
          setIsTesting(false);
        }
      };

      pollTimerRef.current = setTimeout(() => {
        poll().catch(() => {});
      }, TEST_POLL_INTERVAL_MS);
    } catch (err) {
      setFormError(API.getFriendlyMessage(err));
      setIsTesting(false);
    }
  };

  const handleSaveHost: () => Promise<void> = async (): Promise<void> => {
    setFormError("");
    const trimmedAddress: string = address.trim();
    const displayName: string = (
      name.trim() ||
      testResult?.summary?.hostname ||
      trimmedAddress
    ).trim();

    if (!trimmedAddress) {
      setFormError("Host address is required.");
      return;
    }

    if (!probeId) {
      setFormError("Select a probe to poll this host.");
      return;
    }

    if (!credentialProfileId) {
      setFormError("Select a credential profile.");
      return;
    }

    if (!projectId) {
      return;
    }

    setIsSaving(true);

    try {
      const host: Host = new Host();
      host.projectId = projectId;
      host.name = displayName;
      host.hostIdentifier = (
        testResult?.summary?.hostname ||
        name.trim() ||
        trimmedAddress
      ).toLowerCase();
      host.collectionMethod = HostCollectionMethod.Probe;
      host.collectionProtocol = protocol;
      host.collectionAddress = trimmedAddress;
      host.collectionPort = port;
      host.collectionUseTls = useTls;
      host.collectionProbeId = new ObjectID(probeId);
      host.hostCredentialProfileId = new ObjectID(credentialProfileId);
      host.collectionIntervalInMinutes = intervalMinutes;
      host.collectionOptions = {
        collectProcesses,
        collectServices,
      };

      if (trustedFingerprint.trim()) {
        host.trustedIdentityFingerprint = trustedFingerprint.trim();
      }

      const created: HTTPResponse<Host> = await ModelAPI.create<Host>({
        model: host,
        modelType: Host,
      });

      setIsSaving(false);
      props.onHostCreated?.(created.data);
    } catch (err) {
      setFormError(API.getFriendlyMessage(err));
      setIsSaving(false);
    }
  };

  const presentedIdentity: HostPresentedIdentity | undefined =
    testResult?.presentedIdentity;
  const isIdentityFailure: boolean = Boolean(
    testResult &&
      testResult.status === HostConnectionTestStatus.Failed &&
      HostCollectionErrorUtil.isIdentityError(
        testResult.errorCode as HostCollectionErrorCode | undefined,
      ) &&
      presentedIdentity?.fingerprint256,
  );
  const summary: HostCollectionSummary | undefined = testResult?.summary;

  return (
    <div className="space-y-5" data-testid="add-agentless-host-form">
      {/* Step 1: Protocol selector */}
      <div>
        <div className="mb-2 text-sm font-medium text-gray-900">
          Choose protocol
        </div>
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          {PROTOCOL_CARDS.map((card: ProtocolCardInfo): ReactElement => {
            const isSelected: boolean = card.protocol === protocol;

            return (
              <button
                key={card.protocol}
                type="button"
                onClick={() => {
                  handleSelectProtocol(card.protocol);
                }}
                className={
                  isSelected
                    ? "flex items-start gap-3 rounded-lg border-2 border-indigo-500 bg-indigo-50 p-3 text-left"
                    : "flex items-start gap-3 rounded-lg border border-gray-200 bg-white p-3 text-left hover:border-gray-300 hover:bg-gray-50"
                }
              >
                <Icon
                  icon={card.icon}
                  className={
                    isSelected
                      ? "mt-0.5 h-5 w-5 shrink-0 text-indigo-600"
                      : "mt-0.5 h-5 w-5 shrink-0 text-gray-500"
                  }
                />
                <div className="min-w-0">
                  <div className="text-sm font-medium text-gray-900">
                    {card.title}
                  </div>
                  <div className="mt-0.5 text-xs text-gray-600">
                    {card.subtitle}
                  </div>
                </div>
              </button>
            );
          })}
        </div>
        <p className="mt-2 text-xs text-gray-500">
          Prefer cloud or hypervisor discovery without per-host credentials?
          Connect AWS / Azure / GCP under{" "}
          <AppLink
            to={RouteUtil.populateRouteParams(
              RouteMap[PageMap.CLOUD_ACCOUNTS] as Route,
            )}
            className="font-medium text-indigo-600 hover:underline"
          >
            Cloud Accounts
          </AppLink>{" "}
          or VMware / OpenStack under Infrastructure.
        </p>
      </div>

      {/* Step 2: Essential connection fields */}
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
        <div>
          <label className="block text-sm font-medium text-gray-700">
            Host Address (IP or DNS)
          </label>
          <input
            type="text"
            value={address}
            onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
              setAddress(e.target.value);
            }}
            placeholder="10.0.1.25 or web-01.internal"
            className="mt-1 block w-full rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900"
          />
        </div>

        <div>
          <label className="block text-sm font-medium text-gray-700">
            Display Name (Optional)
          </label>
          <input
            type="text"
            value={name}
            onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
              setName(e.target.value);
            }}
            placeholder="Production Web 01"
            className="mt-1 block w-full rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900"
          />
        </div>

        <div>
          <label className="block text-sm font-medium text-gray-700">
            Probe
          </label>
          <select
            value={probeId}
            disabled={isLoadingOptions}
            onChange={(e: React.ChangeEvent<HTMLSelectElement>) => {
              setProbeId(e.target.value);
            }}
            className="mt-1 block w-full rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900"
          >
            {probes.length === 0 ? (
              <option value="">No project probes found</option>
            ) : (
              probes.map((p: Probe): ReactElement => {
                return (
                  <option
                    key={p._id?.toString()}
                    value={p._id?.toString() || ""}
                  >
                    {p.name || p._id?.toString()}
                  </option>
                );
              })
            )}
          </select>
          <p className="mt-1 text-xs text-gray-500">
            Must be able to reach this host over your network.
          </p>
        </div>

        <div>
          <div className="flex items-center justify-between">
            <label className="block text-sm font-medium text-gray-700">
              Credential Profile
            </label>
            <AppLink
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.HOST_CREDENTIAL_PROFILES] as Route,
              )}
              className="text-xs font-medium text-indigo-600 hover:underline"
            >
              Manage profiles
            </AppLink>
          </div>
          <select
            value={credentialProfileId}
            disabled={isLoadingOptions}
            onChange={(e: React.ChangeEvent<HTMLSelectElement>) => {
              setCredentialProfileId(e.target.value);
            }}
            className="mt-1 block w-full rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900"
          >
            {matchingProfiles.length === 0 ? (
              <option value="">No {protocol} credential profiles yet</option>
            ) : (
              matchingProfiles.map(
                (profile: HostCredentialProfile): ReactElement => {
                  return (
                    <option
                      key={profile._id?.toString()}
                      value={profile._id?.toString() || ""}
                    >
                      {profile.name}
                      {profile.username ? ` (${profile.username})` : ""}
                    </option>
                  );
                },
              )
            )}
          </select>
        </div>
      </div>

      {/* Least-privilege copy-paste setup helper (folded by default) */}
      <FoldedSection
        title={selectedCard.setupTitle}
        summary={selectedCard.setupNote}
        defaultCollapsed={true}
      >
        <div className="space-y-2 pt-2">
          <CopyableCommand command={selectedCard.setupCommand} />
          <p className="text-xs text-gray-600">{selectedCard.setupNote}</p>
        </div>
      </FoldedSection>

      {/* Advanced settings (folded by default to avoid decision paralysis) */}
      <FoldedSection
        title="Advanced"
        summary={`Port ${port}, poll every ${intervalMinutes}m${
          HostCollectionProtocolUtil.supportsIdentityPinning(protocol) &&
          trustedFingerprint
            ? ", fingerprint pinned"
            : ""
        }`}
        defaultCollapsed={true}
      >
        <div className="grid grid-cols-1 gap-4 pt-2 sm:grid-cols-2">
          <div>
            <label className="block text-sm font-medium text-gray-700">
              Port
            </label>
            <input
              type="number"
              min={1}
              max={65535}
              value={port}
              onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
                setPort(Number(e.target.value) || port);
              }}
              className="mt-1 block w-full rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900"
            />
          </div>

          <div>
            <label className="block text-sm font-medium text-gray-700">
              Poll Interval (minutes)
            </label>
            <input
              type="number"
              min={1}
              max={60}
              value={intervalMinutes}
              onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
                setIntervalMinutes(
                  Math.min(60, Math.max(1, Number(e.target.value) || 1)),
                );
              }}
              className="mt-1 block w-full rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900"
            />
          </div>

          {(protocol === HostCollectionProtocol.WinRM ||
            protocol === HostCollectionProtocol.Redfish) && (
            <div className="sm:col-span-2">
              <Toggle
                title="Use HTTPS / TLS (Recommended)"
                description="Encrypt credentials and metrics in transit and verify or pin the server certificate."
                value={useTls}
                onChange={(val: boolean) => {
                  setUseTls(val);
                  if (protocol === HostCollectionProtocol.WinRM) {
                    setPort(val ? 5986 : 5985);
                  }
                }}
              />
            </div>
          )}

          {(protocol === HostCollectionProtocol.SSH ||
            protocol === HostCollectionProtocol.WinRM) && (
            <div className="space-y-3 sm:col-span-2">
              <Toggle
                title="Collect service states"
                description={
                  protocol === HostCollectionProtocol.SSH
                    ? "Read systemd service unit states (active, failed, inactive)."
                    : "Read Windows service states and startup modes."
                }
                value={collectServices}
                onChange={setCollectServices}
              />
              <Toggle
                title="Collect top processes"
                description="Read top CPU/memory processes on each poll."
                value={collectProcesses}
                onChange={setCollectProcesses}
              />
            </div>
          )}

          {HostCollectionProtocolUtil.supportsIdentityPinning(protocol) && (
            <div className="sm:col-span-2">
              <label className="block text-sm font-medium text-gray-700">
                Trusted SHA-256 Fingerprint (Optional — or trust during Test
                Connection)
              </label>
              <input
                type="text"
                value={trustedFingerprint}
                onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
                  setTrustedFingerprint(e.target.value);
                }}
                placeholder="SHA256:... or AB:CD:EF:..."
                className="mt-1 block w-full rounded-md border border-gray-300 bg-white px-3 py-2 font-mono text-xs text-gray-900"
              />
            </div>
          )}
        </div>
      </FoldedSection>

      {/* Error or live connection test feedback */}
      {formError && <Alert type={AlertType.DANGER} title={formError} />}

      {isIdentityFailure && presentedIdentity && (
        <div
          className="rounded-lg border border-amber-200 bg-amber-50 p-4"
          data-testid="agentless-tofu-card"
        >
          <div className="text-sm font-medium text-gray-900">
            Verify host identity before sending credentials
          </div>
          <p className="mt-1 text-xs text-gray-700">
            {testResult?.errorMessage ||
              "Confirm this fingerprint matches your host before trusting it."}
          </p>
          <div className="mt-2 rounded border border-gray-200 bg-white p-2 font-mono text-xs text-gray-800">
            <div>
              Fingerprint:{" "}
              {presentedIdentity.sshFingerprint ||
                presentedIdentity.fingerprint256}
            </div>
            {presentedIdentity.keyType && (
              <div>Key Type: {presentedIdentity.keyType}</div>
            )}
            {presentedIdentity.subject && (
              <div>Subject: {presentedIdentity.subject}</div>
            )}
            {presentedIdentity.issuer && (
              <div>Issuer: {presentedIdentity.issuer}</div>
            )}
            {presentedIdentity.validTo && (
              <div>Valid Until: {presentedIdentity.validTo}</div>
            )}
          </div>
          <div className="mt-3">
            <Button
              title="Trust this fingerprint & re-test"
              buttonStyle={ButtonStyleType.PRIMARY}
              buttonSize={ButtonSize.Small}
              isLoading={isTesting}
              onClick={() => {
                const pinned: string = presentedIdentity.fingerprint256;
                setTrustedFingerprint(pinned);
                runConnectionTest(pinned).catch(() => {});
              }}
            />
          </div>
        </div>
      )}

      {testResult &&
        testResult.status === HostConnectionTestStatus.Failed &&
        !isIdentityFailure && (
          <Alert
            type={AlertType.DANGER}
            strongTitle="Connection test failed."
            title={testResult.errorMessage || "Could not connect to host."}
          />
        )}

      {testResult &&
        testResult.status === HostConnectionTestStatus.Succeeded && (
          <div
            className="rounded-lg border border-green-200 bg-green-50 p-4"
            data-testid="agentless-test-success"
          >
            <div className="text-sm font-medium text-green-700">
              Connection succeeded
              {testResult.durationInMs ? ` (${testResult.durationInMs}ms)` : ""}
            </div>
            {summary && (
              <div className="mt-1 flex flex-wrap gap-x-4 gap-y-1 text-xs text-gray-700">
                {summary.hostname && <span>Host: {summary.hostname}</span>}
                {summary.osDescription && (
                  <span>OS: {summary.osDescription}</span>
                )}
                {summary.cpuCores && <span>CPUs: {summary.cpuCores}</span>}
                {summary.totalMemoryBytes && (
                  <span>RAM: {formatBytesGiB(summary.totalMemoryBytes)}</span>
                )}
                {summary.manufacturer && (
                  <span>
                    Hardware: {summary.manufacturer} {summary.model || ""}
                  </span>
                )}
              </div>
            )}
          </div>
        )}

      {/* Actions */}
      <div className="flex flex-wrap items-center justify-end gap-2 border-t border-gray-200 pt-4">
        <Button
          title={isTesting ? "Testing connection..." : "Test Connection"}
          buttonStyle={ButtonStyleType.OUTLINE}
          isLoading={isTesting}
          disabled={isSaving}
          onClick={() => {
            runConnectionTest().catch(() => {});
          }}
        />
        <Button
          title="Save & Start Monitoring"
          buttonStyle={ButtonStyleType.PRIMARY}
          isLoading={isSaving}
          disabled={isTesting}
          onClick={() => {
            handleSaveHost().catch(() => {});
          }}
        />
      </div>
    </div>
  );
};

export default AddAgentlessHostForm;
