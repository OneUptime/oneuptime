import AppLink from "../AppLink/AppLink";
import { formatCompactDuration } from "../../Utils/Milliseconds";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import HostCollectionOptionSwitches, {
  hasHostCollectionOptionSwitches,
} from "./HostCollectionOptionSwitches";
import Host from "Common/Models/DatabaseModels/Host";
import HostCredentialProfile from "Common/Models/DatabaseModels/HostCredentialProfile";
import Probe from "Common/Models/DatabaseModels/Probe";
import Route from "Common/Types/API/Route";
import HostCollectionMethod from "Common/Types/HostCollection/HostCollectionMethod";
import HostCollectionProtocol, {
  HostCollectionProtocolUtil,
} from "Common/Types/HostCollection/HostCollectionProtocol";
import { HostCollectionOptions } from "Common/Types/HostCollection/HostProbeCollection";
import ObjectID from "Common/Types/ObjectID";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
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
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import API from "Common/UI/Utils/API/API";
import { getErrorInSentenceText } from "Common/UI/Utils/ErrorInSentence";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import HostBulkCsvParser, {
  BulkHostParseError,
  BulkHostParseResult,
  MAX_BULK_IMPORT_HOSTS,
  ParsedBulkHostRow,
} from "Common/Utils/HostCollection/HostBulkCsvParser";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useId,
  useMemo,
  useState,
} from "react";

export interface BulkAddAgentlessHostsFormProps {
  onImportComplete?: ((createdCount: number) => void) | undefined;
}

const SAMPLE_CSV_PLACEHOLDER: string = `address,name,port,trusted_fingerprint
10.0.1.10,web-prod-01
10.0.1.11,web-prod-02,22
db-replica-01.internal,db-replica-01`;

interface BulkImportFailure {
  address: string;
  errorMessage: string;
}

interface BulkImportSummary {
  created: number;
  failed: Array<BulkImportFailure>;
}

const PROTOCOL_DROPDOWN_OPTIONS: Array<DropdownOption> = Object.values(
  HostCollectionProtocol,
).map((proto: HostCollectionProtocol): DropdownOption => {
  return getNamedDropdownOption(
    proto,
    HostCollectionProtocolUtil.getDisplayName(proto),
  );
});

const BulkAddAgentlessHostsForm: FunctionComponent<
  BulkAddAgentlessHostsFormProps
> = (props: BulkAddAgentlessHostsFormProps): ReactElement => {
  const translator: Translator = useTranslator();
  const protocolInputId: string = useId();
  const probeInputId: string = useId();
  const profileInputId: string = useId();
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  const [protocol, setProtocol] = useState<HostCollectionProtocol>(
    HostCollectionProtocol.SSH,
  );
  const [probeId, setProbeId] = useState<string>("");
  const [credentialProfileId, setCredentialProfileId] = useState<string>("");
  const [intervalMinutes, setIntervalMinutes] = useState<number>(1);
  const [options, setOptions] = useState<HostCollectionOptions>({
    collectProcesses: false,
    collectServices: true,
  });
  const [rawInput, setRawInput] = useState<string>("");

  const [probes, setProbes] = useState<Array<Probe>>([]);
  const [profiles, setProfiles] = useState<Array<HostCredentialProfile>>([]);
  const [isLoadingOptions, setIsLoadingOptions] = useState<boolean>(true);
  const [isImporting, setIsImporting] = useState<boolean>(false);
  const [importProgress, setImportProgress] = useState<number>(0);
  const [importSummary, setImportSummary] = useState<BulkImportSummary | null>(
    null,
  );
  const [formError, setFormError] = useState<string>("");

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

  const useTls: boolean = HostCollectionProtocolUtil.getDefaultUseTls(protocol);
  const parsed: BulkHostParseResult = useMemo(() => {
    return HostBulkCsvParser.parse({
      input: rawInput,
      protocol,
      useTls,
    });
  }, [rawInput, protocol, useTls]);

  const handleFileUpload: (e: React.ChangeEvent<HTMLInputElement>) => void = (
    e: React.ChangeEvent<HTMLInputElement>,
  ): void => {
    const file: File | undefined = e.target.files?.[0];

    if (!file) {
      return;
    }

    const reader: FileReader = new FileReader();
    reader.onload = (): void => {
      if (typeof reader.result === "string") {
        setRawInput(reader.result);
        setImportSummary(null);
      }
    };
    reader.readAsText(file);
  };

  const handleBulkImport: () => Promise<void> = async (): Promise<void> => {
    setFormError("");
    setImportSummary(null);

    if (!projectId) {
      return;
    }

    if (!probeId) {
      setFormError("Select a probe to poll these hosts.");
      return;
    }

    if (!credentialProfileId) {
      setFormError("Select a credential profile matching the protocol.");
      return;
    }

    if (parsed.rows.length === 0) {
      setFormError("Add at least one valid host address before importing.");
      return;
    }

    setIsImporting(true);
    setImportProgress(0);

    let createdCount: number = 0;
    const failed: Array<BulkImportFailure> = [];

    for (let i: number = 0; i < parsed.rows.length; i++) {
      const row: ParsedBulkHostRow = parsed.rows[i]!;

      try {
        const host: Host = new Host();
        host.projectId = projectId;
        host.name = row.name;
        host.hostIdentifier = row.hostIdentifier;
        host.collectionMethod = HostCollectionMethod.Probe;
        host.collectionProtocol = protocol;
        host.collectionAddress = row.address;
        host.collectionPort = row.port;
        host.collectionUseTls = useTls;
        host.collectionProbeId = new ObjectID(probeId);
        host.hostCredentialProfileId = new ObjectID(credentialProfileId);
        host.collectionIntervalInMinutes = intervalMinutes;
        host.collectionOptions = options;

        if (row.trustedIdentityFingerprint) {
          host.trustedIdentityFingerprint = row.trustedIdentityFingerprint;
        }

        await ModelAPI.create<Host>({
          model: host,
          modelType: Host,
        });
        createdCount += 1;
      } catch (err) {
        failed.push({
          address: row.address,
          errorMessage: API.getFriendlyMessage(err),
        });
      }

      setImportProgress(i + 1);
    }

    setIsImporting(false);
    setImportSummary({ created: createdCount, failed });

    if (createdCount > 0) {
      props.onImportComplete?.(createdCount);
    }
  };

  const probeOptions: Array<DropdownOption> = useMemo(() => {
    return probes.map((p: Probe): DropdownOption => {
      const id: string = p._id?.toString() || "";
      return getNamedDropdownOption(id, p.name || id);
    });
  }, [probes]);

  const profileOptions: Array<DropdownOption> = useMemo(() => {
    return matchingProfiles.map((p: HostCredentialProfile): DropdownOption => {
      const id: string = p._id?.toString() || "";
      return getNamedDropdownOption(id, p.name || id);
    });
  }, [matchingProfiles]);

  const noProbesText: string = translator.translateTemplate(
    "No project probes found",
  );
  const noProfilesText: string = translator.translateTemplate(
    "No {{protocol}} profiles yet",
    { protocol },
  );

  const pollIntervalText: string = formatCompactDuration(translator, {
    minutes: intervalMinutes,
  });

  const importButtonTitle: string = isImporting
    ? translator.translateTemplate("Importing {{completed}} / {{total}}...", {
        completed: translator.formatNumber(importProgress),
        total: translator.formatNumber(parsed.rows.length),
      })
    : parsed.rows.length > 0
      ? translator.translatePlural(
          {
            one: "Import {{count}} Host",
            other: "Import {{count}} Hosts",
          },
          parsed.rows.length,
        )
      : translator.translateTemplate("Import Hosts");

  const importSummaryTitle: string = importSummary
    ? importSummary.failed.length > 0
      ? translator.translateTemplate("{{count}} failed: {{details}}", {
          count: translator.formatNumber(importSummary.failed.length),
          details: importSummary.failed
            .slice(0, 3)
            .map((failure: BulkImportFailure): string => {
              const message: string = getErrorInSentenceText({
                message: failure.errorMessage,
                translator,
              });
              return `${failure.address} (${message})`;
            })
            .join("; "),
        })
      : translator.translateTemplate(
          "Your assigned probe will begin polling shortly.",
        )
    : "";

  return (
    <div className="space-y-4" data-testid="bulk-add-agentless-hosts-form">
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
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
              dataTestId="bulk-agentless-protocol-dropdown"
              options={PROTOCOL_DROPDOWN_OPTIONS}
              value={findDropdownOption(PROTOCOL_DROPDOWN_OPTIONS, protocol)}
              isClearable={false}
              onChange={(
                next: DropdownValue | Array<DropdownValue> | null,
              ): void => {
                const picked: string | null = readPickedDropdownValue(next);
                if (picked && HostCollectionProtocolUtil.isValid(picked)) {
                  setProtocol(picked);
                  setImportSummary(null);
                }
              }}
            />
          </div>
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
              dataTestId="bulk-agentless-probe-dropdown"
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
              {translator.translateTemplate("Manage")}
            </AppLink>
          </div>
          <div className="mt-1">
            <Dropdown
              inputId={profileInputId}
              dataTestId="bulk-agentless-profile-dropdown"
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

      <div>
        <div className="flex items-center justify-between">
          <label className="block text-sm font-medium text-gray-700">
            {translator.translateTemplate(
              "Hosts (CSV or one IP / hostname per line, up to {{max}})",
              {
                max: translator.formatNumber(MAX_BULK_IMPORT_HOSTS),
              },
            )}
          </label>
          <label className="cursor-pointer text-xs font-medium text-indigo-600 hover:underline">
            {translator.translateText("Upload .csv file")}
            <input
              type="file"
              accept=".csv,.txt"
              onChange={handleFileUpload}
              className="hidden"
            />
          </label>
        </div>
        <textarea
          rows={6}
          value={rawInput}
          onChange={(e: React.ChangeEvent<HTMLTextAreaElement>) => {
            setRawInput(e.target.value);
            setImportSummary(null);
          }}
          placeholder={SAMPLE_CSV_PLACEHOLDER}
          className="mt-1 block w-full rounded-md border border-gray-300 bg-white px-3 py-2 font-mono text-xs text-gray-900"
          data-testid="bulk-hosts-textarea"
        />
        <p className="mt-1 text-xs text-gray-500">
          <TranslatedSentence
            template="Optional CSV columns: {{columns}}. Lines starting with {{comment}} are ignored."
            slots={{
              columns: (
                <code className="font-mono">
                  address,name,port,trusted_fingerprint
                </code>
              ),
              comment: <code className="font-mono">#</code>,
            }}
          />
        </p>
      </div>

      <FoldedSection
        title={MORE_FIELDS_SECTION_TITLE}
        summary={translator.translateTemplate("Poll every {{interval}}", {
          interval: pollIntervalText,
        })}
        defaultCollapsed={true}
      >
        <div className="pt-2">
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
            className="mt-1 block w-40 rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900"
          />
          <p className="mt-1 text-xs text-gray-500">
            {translator.translateText(
              "From 1 to 60 minutes. The less often it is read, the later you hear that it stopped: once two readings in a row are missing.",
            )}
          </p>
          {hasHostCollectionOptionSwitches(protocol) && (
            <div className="mt-4">
              <HostCollectionOptionSwitches
                protocol={protocol}
                options={options}
                onChange={setOptions}
              />
            </div>
          )}
        </div>
      </FoldedSection>

      {/* Live parsed preview */}
      {(parsed.rows.length > 0 || parsed.errors.length > 0) && (
        <div
          className="rounded-lg border border-gray-200 bg-gray-50 p-3 text-xs text-gray-700"
          data-testid="bulk-hosts-preview"
        >
          <div className="font-medium text-gray-900">
            {translator.translatePlural(
              {
                one: "Ready to import: {{count}} host",
                other: "Ready to import: {{count}} hosts",
              },
              parsed.rows.length,
            )}
            {parsed.duplicateCount > 0 ? (
              <>
                <InlineSeparator />
                {translator.translatePlural(
                  {
                    one: "{{count}} duplicate skipped",
                    other: "{{count}} duplicates skipped",
                  },
                  parsed.duplicateCount,
                )}
              </>
            ) : null}
            {parsed.errors.length > 0 ? (
              <>
                <InlineSeparator />
                {translator.translatePlural(
                  {
                    one: "{{count}} invalid line",
                    other: "{{count}} invalid lines",
                  },
                  parsed.errors.length,
                )}
              </>
            ) : null}
          </div>
          {parsed.errors.length > 0 && (
            <ul className="mt-2 list-disc space-y-0.5 pl-4 text-red-700">
              {parsed.errors
                .slice(0, 5)
                .map((parseError: BulkHostParseError) => {
                  return (
                    <li key={parseError.line}>
                      {translator.translateTemplate(
                        "Line {{line}}: {{reason}}",
                        {
                          line: translator.formatNumber(parseError.line),
                          reason: parseError.reason,
                        },
                      )}
                    </li>
                  );
                })}
            </ul>
          )}
        </div>
      )}

      {formError && <Alert type={AlertType.DANGER} title={formError} />}

      {importSummary && (
        <Alert
          type={
            importSummary.failed.length === 0
              ? AlertType.SUCCESS
              : AlertType.WARNING
          }
          strongTitle={translator.translatePlural(
            {
              one: "Imported {{count}} host.",
              other: "Imported {{count}} hosts.",
            },
            importSummary.created,
          )}
          title={importSummaryTitle}
        />
      )}

      <div className="flex items-center justify-end border-t border-gray-200 pt-4">
        <Button
          title={importButtonTitle}
          isTitleTranslated={true}
          buttonStyle={ButtonStyleType.PRIMARY}
          isLoading={isImporting}
          disabled={parsed.rows.length === 0 || isImporting}
          onClick={() => {
            handleBulkImport().catch(() => {});
          }}
        />
      </div>
    </div>
  );
};

export default BulkAddAgentlessHostsForm;
