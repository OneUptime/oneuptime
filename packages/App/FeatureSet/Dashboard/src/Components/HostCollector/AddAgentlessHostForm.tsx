import AppLink from "../AppLink/AppLink";
import CopyableCommand from "../SetupGuide/CopyableCommand";
import HostCollectionOptionSwitches, {
  hasHostCollectionOptionSwitches,
} from "./HostCollectionOptionSwitches";
import HostCollectionWarningsList from "./HostCollectionWarningsList";
import { formatCompactDuration } from "../../Utils/Milliseconds";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Host from "Common/Models/DatabaseModels/Host";
import HostConnectionTest from "Common/Models/DatabaseModels/HostConnectionTest";
import HostCredentialProfile from "Common/Models/DatabaseModels/HostCredentialProfile";
import Probe from "Common/Models/DatabaseModels/Probe";
import Route from "Common/Types/API/Route";
import { formatReaderFigure } from "Common/Types/DateLanguage";
import HostCollectionErrorCode, {
  HostCollectionErrorUtil,
} from "Common/Types/HostCollection/HostCollectionErrorCode";
import HostCollectionMethod from "Common/Types/HostCollection/HostCollectionMethod";
import HostCollectionProtocol, {
  HostCollectionProtocolUtil,
} from "Common/Types/HostCollection/HostCollectionProtocol";
import HostConnectionTestStatus from "Common/Types/HostCollection/HostConnectionTestStatus";
import {
  HostCollectionOptions,
  HostCollectionSummary,
  HostPresentedIdentity,
} from "Common/Types/HostCollection/HostProbeCollection";
import IconProp from "Common/Types/Icon/IconProp";
import { NO_BREAK_SPACE } from "Common/Types/NoBreakSpaces";
import ObjectID from "Common/Types/ObjectID";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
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
import { MORE_FIELDS_SECTION_TITLE } from "Common/UI/Components/FoldedSection/FoldedSectionTitles";
import Icon from "Common/UI/Components/Icon/Icon";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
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
    title: translationKey("Linux / BSD (SSH)"),
    subtitle: translationKey(
      "Read-only CPU, memory, disks, network, processes, and systemd units over SSH (port 22). No sudo.",
    ),
    icon: IconProp.Terminal,
    setupTitle: translationKey(
      "Create a read-only Linux monitoring user (no sudo)",
    ),
    setupCommand:
      "sudo useradd -r -m -s /bin/sh oneuptime && sudo install -d -m 700 -o oneuptime -g oneuptime /home/oneuptime/.ssh && echo '<YOUR_PUBLIC_KEY>' | sudo tee /home/oneuptime/.ssh/authorized_keys >/dev/null && sudo chmod 600 /home/oneuptime/.ssh/authorized_keys && sudo chown oneuptime:oneuptime /home/oneuptime/.ssh/authorized_keys",
    setupNote: translationKey(
      "Runs only commands that read, without sudo or root. On FreeBSD and OpenBSD, create the user with adduser instead.",
    ),
  },
  {
    protocol: HostCollectionProtocol.WinRM,
    title: translationKey("Windows (WinRM / WMI)"),
    subtitle: translationKey(
      "Read-only WMI queries over HTTPS (port 5986) for CPU, RAM, disks, and Windows services.",
    ),
    icon: IconProp.ComputerDesktop,
    setupTitle: translationKey(
      "Enable WinRM HTTPS and grant read-only WMI access (PowerShell)",
    ),
    setupCommand:
      'winrm quickconfig -transport:https -quiet; Add-LocalGroupMember -Group "Remote Management Users" -Member "oneuptime"; Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"',
    setupNote: translationKey(
      "Reads WMI only and never runs PowerShell or cmd.exe. Allow the account Enable Account and Remote Enable on the WMI namespace root\\cimv2. Windows services take an account that is an administrator of the server.",
    ),
  },
  {
    protocol: HostCollectionProtocol.SNMP,
    title: translationKey("SNMP (v2c / v3)"),
    subtitle: translationKey(
      "Poll HOST-RESOURCES-MIB, UCD-SNMP-MIB, and IF-MIB for legacy OSes, NAS, and appliances.",
    ),
    icon: IconProp.Signal,
    setupTitle: translationKey("Install read-only snmpd (Debian / Ubuntu)"),
    setupCommand:
      "sudo apt-get update && sudo apt-get install -y snmpd && sudo systemctl enable --now snmpd",
    setupNote: translationKey(
      "SNMPv3 with authPriv is recommended. Allow UDP port 161 from your OneUptime Probe.",
    ),
  },
  {
    protocol: HostCollectionProtocol.Redfish,
    title: translationKey("Bare-Metal BMC (Redfish)"),
    subtitle: translationKey(
      "Out-of-band power, thermal, fan, PSU, and physical drive health for iDRAC, HPE iLO, Supermicro, XCC.",
    ),
    icon: IconProp.CPUChip,
    setupTitle: translationKey("Create a ReadOnly Redfish user on your BMC"),
    setupCommand:
      "# In Dell iDRAC, HPE iLO, Supermicro, or Lenovo XCC:\n# 1. Enable Redfish API over HTTPS (TCP 443)\n# 2. Create a local user with the ReadOnly role",
    setupNote: translationKey(
      "Monitors bare-metal hardware even when the operating system is crashed or powered off.",
    ),
  },
];

const TEST_POLL_INTERVAL_MS: number = 1500;
const TEST_POLL_MAX_ATTEMPTS: number = 30;

export function formatBytesGiB(
  bytes: number | undefined,
  language?: string | undefined,
): string {
  if (!bytes || bytes <= 0) {
    return "";
  }

  const figure: string = formatReaderFigure(bytes / (1024 * 1024 * 1024), {
    decimals: 1,
    language,
  });

  return `${figure}${NO_BREAK_SPACE}GiB`;
}

const AddAgentlessHostForm: FunctionComponent<AddAgentlessHostFormProps> = (
  props: AddAgentlessHostFormProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const probeInputId: string = useId();
  const profileInputId: string = useId();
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
  const [collectionOptions, setCollectionOptions] =
    useState<HostCollectionOptions>({
      collectProcesses: false,
      collectServices: true,
    });
  const [trustedFingerprint, setTrustedFingerprint] = useState<string>("");

  const [probes, setProbes] = useState<Array<Probe>>([]);
  const [profiles, setProfiles] = useState<Array<HostCredentialProfile>>([]);
  const [isLoadingOptions, setIsLoadingOptions] = useState<boolean>(true);

  const [isTesting, setIsTesting] = useState<boolean>(false);
  const [testResult, setTestResult] = useState<HostConnectionTest | null>(null);
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [formError, setFormError] = useState<string>("");
  /*
   * The host that is called what this machine calls itself: the same
   * machine, or another one of the same name. Only the person knows which.
   */
  const [namesake, setNamesake] = useState<{
    host: Host;
    canUseAddress: boolean;
  } | null>(null);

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
    /*
     * The project by its id: getCurrentProjectId() makes a new ObjectID on
     * every render, and with it here the lists this sets drew the form
     * again and asked for them again, without end.
     */
  }, [projectId?.toString()]);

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
    setNamesake(null);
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

      const createdTest: HostConnectionTest = (
        await ModelAPI.create<HostConnectionTest>({
          model: testModel,
          modelType: HostConnectionTest,
        })
      ).data as HostConnectionTest;

      const createdId: ObjectID | null = createdTest.id;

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
                startedAt: true,
                completedAt: true,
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

  const handleSaveHost: (options?: {
    isFiledUnderAddress: boolean;
  }) => Promise<void> = async (options?: {
    isFiledUnderAddress: boolean;
  }): Promise<void> => {
    setFormError("");
    setNamesake(null);
    const trimmedAddress: string = address.trim();
    // What a collector on the machine would call it too.
    const machineName: string = options?.isFiledUnderAddress
      ? ""
      : (testResult?.summary?.hostname || "").trim();
    const typedName: string = name.trim();
    const hostIdentifier: string = (
      machineName ||
      (options?.isFiledUnderAddress ? "" : typedName) ||
      trimmedAddress
    ).toLowerCase();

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
      const namesakes: ListResult<Host> = await ModelAPI.getList<Host>({
        modelType: Host,
        query: { projectId: projectId, hostIdentifier: hostIdentifier },
        select: { _id: true, name: true },
        limit: 1,
        skip: 0,
        sort: {},
      });

      if (namesakes.data[0]) {
        setNamesake({
          host: namesakes.data[0],
          canUseAddress: hostIdentifier !== trimmedAddress.toLowerCase(),
        });
        setIsSaving(false);
        return;
      }

      const host: Host = new Host();
      host.projectId = projectId;
      host.name = typedName || machineName || trimmedAddress;
      host.hostIdentifier = hostIdentifier;
      host.collectionMethod = HostCollectionMethod.Probe;
      host.collectionProtocol = protocol;
      host.collectionAddress = trimmedAddress;
      host.collectionPort = port;
      host.collectionUseTls = useTls;
      host.collectionProbeId = new ObjectID(probeId);
      host.hostCredentialProfileId = new ObjectID(credentialProfileId);
      host.collectionIntervalInMinutes = intervalMinutes;
      host.collectionOptions = collectionOptions;

      if (trustedFingerprint.trim()) {
        host.trustedIdentityFingerprint = trustedFingerprint.trim();
      }

      const createdHost: Host = (
        await ModelAPI.create<Host>({
          model: host,
          modelType: Host,
        })
      ).data as Host;

      setIsSaving(false);
      props.onHostCreated?.(createdHost);
    } catch (err) {
      setFormError(API.getFriendlyMessage(err));
      setIsSaving(false);
    }
  };

  const probeOptions: Array<DropdownOption> = useMemo(() => {
    return probes.map((p: Probe): DropdownOption => {
      const id: string = p._id?.toString() || "";
      return getNamedDropdownOption(id, p.name || id);
    });
  }, [probes]);

  const profileOptions: Array<DropdownOption> = useMemo(() => {
    return matchingProfiles.map(
      (profile: HostCredentialProfile): DropdownOption => {
        const id: string = profile._id?.toString() || "";
        const label: string = profile.username
          ? `${profile.name || id} (${profile.username})`
          : profile.name || id;
        return getNamedDropdownOption(id, label);
      },
    );
  }, [matchingProfiles]);

  const noProbesText: string = translator.translateTemplate(
    "No project probes found",
  );
  const noProfilesText: string = translator.translateTemplate(
    "No {{protocol}} credential profiles yet",
    { protocol },
  );

  const pollIntervalText: string = formatCompactDuration(translator, {
    minutes: intervalMinutes,
  });
  const moreFieldsSummary: string =
    HostCollectionProtocolUtil.supportsIdentityPinning(protocol) &&
    trustedFingerprint
      ? translator.translateTemplate(
          "Port {{port}}, poll every {{interval}}, fingerprint pinned",
          {
            port: String(port),
            interval: pollIntervalText,
          },
        )
      : translator.translateTemplate("Port {{port}}, poll every {{interval}}", {
          port: String(port),
          interval: pollIntervalText,
        });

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
          {translator.translateText("Choose protocol")}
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
                    {translator.translateText(card.title)}
                  </div>
                  <div className="mt-0.5 text-xs text-gray-600">
                    {translator.translateText(card.subtitle)}
                  </div>
                </div>
              </button>
            );
          })}
        </div>
        <p className="mt-2 text-xs text-gray-500">
          <TranslatedSentence
            template="Prefer cloud or hypervisor discovery without per-host credentials? Connect AWS / Azure / GCP under {{cloudAccounts}} or VMware / OpenStack under Infrastructure."
            slots={{
              cloudAccounts: (
                <AppLink
                  to={RouteUtil.populateRouteParams(
                    RouteMap[PageMap.CLOUD_ACCOUNTS] as Route,
                  )}
                  className="font-medium text-indigo-600 hover:underline"
                >
                  {translator.translateTemplate("Cloud Accounts")}
                </AppLink>
              ),
            }}
          />
        </p>
      </div>

      {/* Step 2: Essential connection fields */}
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
        <div>
          <label className="block text-sm font-medium text-gray-700">
            {translator.translateText("Host Address (IP or DNS)")}
          </label>
          <input
            type="text"
            value={address}
            onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
              setAddress(e.target.value);
              // What the last test read is another machine's.
              setTestResult(null);
              setNamesake(null);
            }}
            placeholder={translator.translateText(
              "10.0.1.25 or web-01.internal",
            )}
            className="mt-1 block w-full rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900"
          />
        </div>

        <div>
          <label className="block text-sm font-medium text-gray-700">
            {translator.translateText("Display Name (Optional)")}
          </label>
          <input
            type="text"
            value={name}
            onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
              setName(e.target.value);
            }}
            placeholder={translator.translateText("Production Web 01")}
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
              dataTestId="agentless-probe-dropdown"
              options={probeOptions}
              value={findDropdownOption(probeOptions, probeId)}
              isLoading={isLoadingOptions}
              disabled={isLoadingOptions}
              isClearable={false}
              placeholder={
                probes.length === 0
                  ? noProbesText
                  : translator.translateText("Select a probe")
              }
              isPlaceholderTranslated={true}
              noOptionsMessage={(): string => {
                return noProbesText;
              }}
              onChange={(
                next: DropdownValue | Array<DropdownValue> | null,
              ): void => {
                setProbeId(readPickedDropdownValue(next) || "");
              }}
            />
          </div>
          <p className="mt-1 text-xs text-gray-500">
            {translator.translateText(
              "Must be able to reach this host over your network.",
            )}
          </p>
        </div>

        <div>
          <div className="flex items-center justify-between">
            <label
              htmlFor={profileInputId}
              className="block text-sm font-medium text-gray-700"
            >
              {translator.translateText("Credential Profile")}
            </label>
            <AppLink
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.HOST_CREDENTIAL_PROFILES] as Route,
              )}
              className="text-xs font-medium text-indigo-600 hover:underline"
            >
              {translator.translateTemplate("Manage profiles")}
            </AppLink>
          </div>
          <div className="mt-1">
            <Dropdown
              inputId={profileInputId}
              dataTestId="agentless-profile-dropdown"
              options={profileOptions}
              value={findDropdownOption(profileOptions, credentialProfileId)}
              isLoading={isLoadingOptions}
              disabled={isLoadingOptions}
              isClearable={false}
              placeholder={
                matchingProfiles.length === 0
                  ? noProfilesText
                  : translator.translateText("Select a profile")
              }
              isPlaceholderTranslated={true}
              noOptionsMessage={(): string => {
                return noProfilesText;
              }}
              onChange={(
                next: DropdownValue | Array<DropdownValue> | null,
              ): void => {
                setCredentialProfileId(readPickedDropdownValue(next) || "");
              }}
            />
          </div>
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
          <p className="text-xs text-gray-600">
            {translator.translateText(selectedCard.setupNote)}
          </p>
        </div>
      </FoldedSection>

      {/* More fields (folded by default to avoid decision paralysis) */}
      <FoldedSection
        title={MORE_FIELDS_SECTION_TITLE}
        summary={moreFieldsSummary}
        defaultCollapsed={true}
      >
        <div className="grid grid-cols-1 gap-4 pt-2 sm:grid-cols-2">
          <div>
            <label className="block text-sm font-medium text-gray-700">
              {translator.translateText("Port")}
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
              {translator.translateText("Poll Interval (minutes)")}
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
            <p className="mt-1 text-xs text-gray-500">
              {translator.translateText(
                "From 1 to 60 minutes. The less often it is read, the later you hear that it stopped: once two readings in a row are missing.",
              )}
            </p>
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

          {hasHostCollectionOptionSwitches(protocol) && (
            <div className="sm:col-span-2">
              <HostCollectionOptionSwitches
                protocol={protocol}
                options={collectionOptions}
                onChange={setCollectionOptions}
              />
            </div>
          )}

          {HostCollectionProtocolUtil.supportsIdentityPinning(protocol) && (
            <div className="sm:col-span-2">
              <label className="block text-sm font-medium text-gray-700">
                {translator.translateText(
                  "Trusted SHA-256 Fingerprint (Optional — or trust during Test Connection)",
                )}
              </label>
              <input
                type="text"
                value={trustedFingerprint}
                onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
                  setTrustedFingerprint(e.target.value);
                }}
                placeholder={translator.translateText(
                  "SHA256:... or AB:CD:EF:...",
                )}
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
            {translator.translateText(
              "Verify host identity before sending credentials",
            )}
          </div>
          <p className="mt-1 text-xs text-gray-700">
            {testResult?.errorMessage ||
              translator.translateText(
                "Confirm this fingerprint matches your host before trusting it.",
              )}
          </p>
          <div className="mt-2 rounded border border-gray-200 bg-white p-2 font-mono text-xs text-gray-800">
            <div>
              {translator.translateTemplate("Fingerprint: {{value}}", {
                value:
                  presentedIdentity.sshFingerprint ||
                  presentedIdentity.fingerprint256,
              })}
            </div>
            {presentedIdentity.keyType && (
              <div>
                {translator.translateTemplate("Key Type: {{value}}", {
                  value: presentedIdentity.keyType,
                })}
              </div>
            )}
            {presentedIdentity.subject && (
              <div>
                {translator.translateTemplate("Subject: {{value}}", {
                  value: presentedIdentity.subject,
                })}
              </div>
            )}
            {presentedIdentity.issuer && (
              <div>
                {translator.translateTemplate("Issuer: {{value}}", {
                  value: presentedIdentity.issuer,
                })}
              </div>
            )}
            {presentedIdentity.validTo && (
              <div>
                {translator.translateTemplate("Valid Until: {{value}}", {
                  value: presentedIdentity.validTo,
                })}
              </div>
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
              {translator.translateText("Connection succeeded")}
            </div>
            {summary && (
              <div className="mt-1 flex flex-wrap gap-x-4 gap-y-1 text-xs text-gray-700">
                {summary.hostname && (
                  <span>
                    {translator.translateTemplate("Host: {{value}}", {
                      value: summary.hostname,
                    })}
                  </span>
                )}
                {summary.osDescription && (
                  <span>
                    {translator.translateTemplate("OS: {{value}}", {
                      value: summary.osDescription,
                    })}
                  </span>
                )}
                {summary.cpuCores && (
                  <span>
                    {translator.translateTemplate("CPUs: {{value}}", {
                      value: translator.formatNumber(summary.cpuCores),
                    })}
                  </span>
                )}
                {summary.totalMemoryBytes && (
                  <span>
                    {translator.translateTemplate("RAM: {{value}}", {
                      value: formatBytesGiB(
                        summary.totalMemoryBytes,
                        translator.language,
                      ),
                    })}
                  </span>
                )}
                {summary.manufacturer && (
                  <span>
                    {translator.translateTemplate("Hardware: {{value}}", {
                      value: [summary.manufacturer, summary.model]
                        .filter(Boolean)
                        .join(" "),
                    })}
                  </span>
                )}
              </div>
            )}
          </div>
        )}

      {testResult?.status === HostConnectionTestStatus.Succeeded && (
        <HostCollectionWarningsList
          title="Not everything could be read:"
          summary={summary}
          options={collectionOptions}
          className="rounded-lg border border-amber-200 bg-amber-50 p-4"
        />
      )}

      {namesake?.host.id && (
        <div
          className="rounded-lg border border-amber-200 bg-amber-50 p-4"
          data-testid="agentless-namesake"
        >
          <p className="text-sm text-gray-900">
            <TranslatedSentence
              template="OneUptime has the host {{host}} already. If it is this machine, switch it to a probe on its Settings page instead of adding it again."
              slots={{
                host: (
                  <AppLink
                    to={RouteUtil.populateRouteParams(
                      RouteMap[PageMap.HOST_VIEW_SETTINGS] as Route,
                      { modelId: namesake.host.id },
                    )}
                    className="font-medium text-indigo-600 hover:underline"
                  >
                    {namesake.host.name || ""}
                  </AppLink>
                ),
              }}
            />
          </p>
          {namesake.canUseAddress && (
            <>
              <p className="mt-2 text-sm text-gray-700">
                {translator.translateText(
                  "If another machine has the same name, add this one under its address.",
                )}
              </p>
              <div className="mt-3">
                <Button
                  title={translator.translateTemplate("Add as {{address}}", {
                    address: address.trim(),
                  })}
                  isTitleTranslated={true}
                  buttonStyle={ButtonStyleType.NORMAL}
                  buttonSize={ButtonSize.Small}
                  isLoading={isSaving}
                  onClick={() => {
                    handleSaveHost({ isFiledUnderAddress: true }).catch(
                      () => {},
                    );
                  }}
                />
              </div>
            </>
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
