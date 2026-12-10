import AppLink from "../AppLink/AppLink";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Host from "Common/Models/DatabaseModels/Host";
import HostCredentialProfile from "Common/Models/DatabaseModels/HostCredentialProfile";
import Probe from "Common/Models/DatabaseModels/Probe";
import Route from "Common/Types/API/Route";
import HostCollectionMethod from "Common/Types/HostCollection/HostCollectionMethod";
import HostCollectionProtocol, {
  HostCollectionProtocolUtil,
} from "Common/Types/HostCollection/HostCollectionProtocol";
import ObjectID from "Common/Types/ObjectID";
import HostBulkCsvParser, {
  BulkHostParseError,
  BulkHostParseResult,
  MAX_BULK_IMPORT_HOSTS,
  ParsedBulkHostRow,
} from "Common/Utils/HostCollection/HostBulkCsvParser";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import FoldedSection from "Common/UI/Components/FoldedSection/FoldedSection";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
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

interface BulkImportSummary {
  created: number;
  failed: Array<{ address: string; reason: string }>;
}

const BulkAddAgentlessHostsForm: FunctionComponent<
  BulkAddAgentlessHostsFormProps
> = (props: BulkAddAgentlessHostsFormProps): ReactElement => {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  const [protocol, setProtocol] = useState<HostCollectionProtocol>(
    HostCollectionProtocol.SSH,
  );
  const [probeId, setProbeId] = useState<string>("");
  const [credentialProfileId, setCredentialProfileId] = useState<string>("");
  const [intervalMinutes, setIntervalMinutes] = useState<number>(1);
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
    const failed: Array<{ address: string; reason: string }> = [];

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
        host.collectionOptions = {
          collectProcesses: false,
          collectServices: true,
        };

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
          reason: API.getFriendlyMessage(err),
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

  return (
    <div className="space-y-4" data-testid="bulk-add-agentless-hosts-form">
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
        <div>
          <label className="block text-sm font-medium text-gray-700">
            Protocol
          </label>
          <select
            value={protocol}
            onChange={(e: React.ChangeEvent<HTMLSelectElement>) => {
              setProtocol(e.target.value as HostCollectionProtocol);
              setImportSummary(null);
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
              Manage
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
              <option value="">No {protocol} profiles yet</option>
            ) : (
              matchingProfiles.map((p: HostCredentialProfile): ReactElement => {
                return (
                  <option
                    key={p._id?.toString()}
                    value={p._id?.toString() || ""}
                  >
                    {p.name}
                  </option>
                );
              })
            )}
          </select>
        </div>
      </div>

      <div>
        <div className="flex items-center justify-between">
          <label className="block text-sm font-medium text-gray-700">
            Hosts (CSV or one IP / hostname per line, up to{" "}
            {MAX_BULK_IMPORT_HOSTS})
          </label>
          <label className="cursor-pointer text-xs font-medium text-indigo-600 hover:underline">
            Upload .csv file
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
          Optional CSV columns:{" "}
          <span className="font-mono">
            address,name,port,trusted_fingerprint
          </span>
          . Lines starting with <span className="font-mono">#</span> are
          ignored.
        </p>
      </div>

      <FoldedSection
        title="Advanced"
        summary={`Poll every ${intervalMinutes}m`}
        defaultCollapsed={true}
      >
        <div className="pt-2">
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
            className="mt-1 block w-40 rounded-md border border-gray-300 bg-white px-3 py-2 text-sm text-gray-900"
          />
        </div>
      </FoldedSection>

      {/* Live parsed preview */}
      {(parsed.rows.length > 0 || parsed.errors.length > 0) && (
        <div
          className="rounded-lg border border-gray-200 bg-gray-50 p-3 text-xs text-gray-700"
          data-testid="bulk-hosts-preview"
        >
          <div className="font-medium text-gray-900">
            Ready to import: {parsed.rows.length} host
            {parsed.rows.length === 1 ? "" : "s"}
            {parsed.duplicateCount > 0
              ? ` · ${parsed.duplicateCount} duplicate skipped`
              : ""}
            {parsed.errors.length > 0
              ? ` · ${parsed.errors.length} invalid line${parsed.errors.length === 1 ? "" : "s"}`
              : ""}
          </div>
          {parsed.errors.length > 0 && (
            <ul className="mt-2 list-disc space-y-0.5 pl-4 text-red-700">
              {parsed.errors.slice(0, 5).map((err: BulkHostParseError) => {
                return (
                  <li key={err.line}>
                    Line {err.line}: {err.reason}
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
          strongTitle={`Imported ${importSummary.created} host${importSummary.created === 1 ? "" : "s"}.`}
          title={
            importSummary.failed.length > 0
              ? `${importSummary.failed.length} failed: ${importSummary.failed
                  .slice(0, 3)
                  .map((f: { address: string; reason: string }): string => {
                    return `${f.address} (${f.reason})`;
                  })
                  .join("; ")}`
              : "Your assigned probe will begin polling shortly."
          }
        />
      )}

      <div className="flex items-center justify-end border-t border-gray-200 pt-4">
        <Button
          title={
            isImporting
              ? `Importing ${importProgress} / ${parsed.rows.length}...`
              : `Import ${parsed.rows.length || ""} Host${parsed.rows.length === 1 ? "" : "s"}`
          }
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
