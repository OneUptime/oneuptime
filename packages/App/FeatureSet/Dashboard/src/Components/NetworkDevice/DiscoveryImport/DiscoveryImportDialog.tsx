import NetworkDeviceDiscoveryScan, {
  DiscoveredNetworkDevice,
} from "Common/Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import Probe from "Common/Models/DatabaseModels/Probe";
import BadDataException from "Common/Types/Exception/BadDataException";
import IconProp from "Common/Types/Icon/IconProp";
import {
  DEFAULT_DISCOVERY_IMPORT_SETTINGS,
  DiscoveryImportAlerting,
  DiscoveryImportHostResult,
  DiscoveryImportSettings,
  DiscoveryImportView,
  MAX_HOSTS_PER_DISCOVERY_IMPORT,
  isDiscoveryImportActive,
} from "Common/Types/NetworkDevice/DiscoveryImport";
import OneUptimeDate from "Common/Types/Date";
import { DiscoveryScanStatus } from "Common/Utils/NetworkDiscovery/DiscoveryScanStatus";
import ScanModeUtil from "Common/Utils/NetworkDiscovery/ScanModeUtil";
import ScanNameUtil from "Common/Utils/NetworkDiscovery/ScanNameUtil";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import { getSteppedModalFooter } from "Common/UI/Components/Forms/Utils/SteppedFormFooter";
import Modal, {
  ModalSecondaryButton,
  ModalWidth,
} from "Common/UI/Components/Modal/Modal";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { scrollToTopOfScroller } from "Common/UI/Utils/ScrollToTopOfScroller";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  DiscoveredHostQuery,
  DiscoveredHostSelectability,
  getAlreadyAddedDeviceIds,
  getDiscoveredHostsToImport,
  getInitialSelection,
  isAddingMonitorToExistingHost,
  isSelectableDiscoveredHost,
} from "../DiscoveredHostFilter";
import {
  DeviceMonitorsByKey,
  emptyDeviceMonitorsByKey,
  getMonitoredDeviceIds,
  loadDeviceMonitorsForDeviceIds,
} from "../DeviceMonitorsOfDevices";
import DiscoveryScanStatusMessage from "../DiscoveryScanStatusMessage";
import { formatRelativeTime } from "../../Home/HomeRelativeTime";
import DiscoveredHostTable from "./DiscoveredHostTable";
import {
  getDiscoveryImport,
  getLatestDiscoveryImport,
  retryDiscoveryImport,
  startDiscoveryImport,
  stopDiscoveryImport,
} from "./DiscoveryImportApi";
import DiscoveryImportMonitoringStep from "./DiscoveryImportMonitoringStep";
import { resolveImportMonitorTemplateId } from "./DiscoveryImportTemplateId";
import {
  DiscoveryImportTemplateChoice,
  getDiscoveryImportBlocker,
} from "./DiscoveryImportOutcome";
import {
  DEFAULT_DISCOVERY_REVIEW_QUERY,
  DISCOVERY_REVIEW_SCAN_SELECT,
  getImportedAddresses,
  getImportedDeviceIds,
  getPickedTemplate,
  getReviewHosts,
  keepPickedTemplate,
} from "./DiscoveryImportReview";
import DiscoveryImportProgressPanel from "./DiscoveryImportProgressPanel";
import {
  DiscoveryImportProgressModel,
  getDiscoveryImportProgressModel,
} from "./DiscoveryImportProgressModel";
import {
  DiscoveryImportProjectFacts,
  loadDiscoveryImportProjectFacts,
  mergeRefreshedFacts,
} from "./DiscoveryImportProjectFacts";
import useDiscoveryImportPolling, {
  DiscoveryImportPolling,
} from "./useDiscoveryImportPolling";
import useNamingPreview, {
  NamingPreviewState,
} from "../Naming/useNamingPreview";
import NamingPreviewSummary from "../Naming/NamingPreviewSummary";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";

/*
 * IMPORTING A DISCOVERY SCAN'S HOSTS (Network > Discovery > Review Results).
 *
 * Three steps, each one question, in the order a reviewer answers them:
 *
 *   1. Choose devices - which hosts, narrowed by search, by what they
 *      answered and by whether anything named them.
 *   2. Monitoring - how often they are checked, and who hears about a
 *      problem, with the outcome spelled out before anything is created.
 *   3. Import - progress anyone can trust, the failures with their reasons,
 *      the finished summary, and a retry of only what failed.
 *
 * The import runs on the server (DiscoveryImportRunner), so the dialog can
 * be closed at any point: reopening Review Results on the scan shows the
 * import where it stands, and the scans table shows it running.
 *
 * The dialog is wide on purpose (OneUptime issue #4811's screenshot is a
 * 760-pixel column of 514 checkboxes under a paragraph of prose): the host
 * list is a table, and the monitoring step sets its choices beside the
 * account of what they add up to.
 */

export enum DiscoveryImportStep {
  Choose = "Choose",
  Monitoring = "Monitoring",
  Progress = "Progress",
}

export interface DiscoveryImportDialogProps {
  // The scan row the dialog was opened from; it is read again, fresh.
  scan: NetworkDeviceDiscoveryScan;
  // The project's probes, to tell whether the scan's probe is a global one.
  probes: Array<Probe>;
  onClose: () => void;
  // An import was started, finished or retried: refresh what shows imports.
  onImportsChanged: () => void;
  // Open on this import's progress rather than on the choice of hosts.
  importId?: string | undefined;
}

/*
 * The dialog's body scrolls on its own. A new step starts at its top: the
 * host list of step one can be scrolled a long way down, and the monitoring
 * step used to open where it had been - on a phone, half way down its
 * choices, with its first question out of sight. (Shared since issue #5762:
 * a whole list's next page starts at its top too.)
 */
export { scrollToTopOfScroller };

const StepIndicator: FunctionComponent<{
  step: DiscoveryImportStep;
}> = (props: { step: DiscoveryImportStep }): ReactElement => {
  const translator: Translator = useTranslator();
  const steps: Array<{ step: DiscoveryImportStep; title: string }> = [
    { step: DiscoveryImportStep.Choose, title: "Choose devices" },
    { step: DiscoveryImportStep.Monitoring, title: "Monitoring" },
    { step: DiscoveryImportStep.Progress, title: "Import" },
  ];
  const currentIndex: number = steps.findIndex(
    (item: { step: DiscoveryImportStep }): boolean => {
      return item.step === props.step;
    },
  );

  return (
    <nav
      aria-label={translator.translateText("Import steps")}
      data-testid="discovery-import-steps"
    >
      {/*
       * A phone has no room for three steps on a line: it says which step
       * this is, and the line of steps starts at sm. Each is hidden (display
       * none) where the other shows, so a screen reader hears exactly one.
       */}
      <p
        className="text-sm sm:hidden"
        data-testid="discovery-import-step-phone"
      >
        <span className="font-semibold text-indigo-700">
          {translator.translateText(steps[currentIndex]?.title || "")}
        </span>
        <span className="text-gray-500">
          <InlineSeparator />
          {translator.translateTemplate("Step {{step}} of {{count}}", {
            step: translator.formatNumber(currentIndex + 1),
            count: translator.formatNumber(steps.length),
          })}
        </span>
      </p>
      <ol className="items-center gap-x-2 gap-y-1 text-sm max-sm:hidden sm:flex sm:flex-wrap">
        {steps.map(
          (
            item: { step: DiscoveryImportStep; title: string },
            index: number,
          ): ReactElement => {
            const isCurrent: boolean = index === currentIndex;
            const isDone: boolean = index < currentIndex;

            return (
              <li key={item.step} className="flex items-center gap-2">
                {index > 0 && (
                  <span
                    aria-hidden="true"
                    className="h-px w-6 bg-gray-300 sm:w-10"
                  />
                )}
                <span
                  aria-current={isCurrent ? "step" : undefined}
                  className={`flex items-center gap-2 ${
                    isCurrent
                      ? "font-semibold text-indigo-700"
                      : isDone
                        ? "text-gray-700"
                        : "text-gray-500"
                  }`}
                >
                  <span
                    aria-hidden="true"
                    className={`flex h-6 w-6 items-center justify-center rounded-full text-xs font-semibold ${
                      isCurrent
                        ? "bg-indigo-600 text-white"
                        : isDone
                          ? "bg-indigo-100 text-indigo-700"
                          : "bg-gray-100 text-gray-500"
                    }`}
                  >
                    {isDone ? (
                      <Icon icon={IconProp.Check} className="h-3.5 w-3.5" />
                    ) : (
                      index + 1
                    )}
                  </span>
                  {translator.translateText(item.title)}
                </span>
              </li>
            );
          },
        )}
      </ol>
    </nav>
  );
};

const DiscoveryImportDialog: FunctionComponent<DiscoveryImportDialogProps> = (
  props: DiscoveryImportDialogProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [scan, setScan] = useState<NetworkDeviceDiscoveryScan | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [loadError, setLoadError] = useState<string>("");
  const [step, setStep] = useState<DiscoveryImportStep>(
    DiscoveryImportStep.Choose,
  );
  const [selection, setSelection] = useState<Record<string, boolean>>({});
  const [query, setQuery] = useState<DiscoveredHostQuery>(
    DEFAULT_DISCOVERY_REVIEW_QUERY,
  );
  const [settings, setSettings] = useState<DiscoveryImportSettings>({
    ...DEFAULT_DISCOVERY_IMPORT_SETTINGS,
  });
  const [facts, setFacts] = useState<DiscoveryImportProjectFacts | null>(null);
  const [isLoadingFacts, setIsLoadingFacts] = useState<boolean>(false);
  const [factsError, setFactsError] = useState<string>("");
  const [isActing, setIsActing] = useState<boolean>(false);
  const [actionError, setActionError] = useState<string>("");
  const [importId, setImportId] = useState<string | null>(
    props.importId || null,
  );
  const [lastImport, setLastImport] = useState<DiscoveryImportView | null>(
    null,
  );
  const [importedAddresses, setImportedAddresses] = useState<Set<string>>(
    new Set<string>(),
  );
  // The device an import of this sitting created or found for each host.
  const [importedDeviceIds, setImportedDeviceIds] = useState<
    Map<string, string>
  >(new Map<string, string>());
  const [allResults, setAllResults] =
    useState<Array<DiscoveryImportHostResult> | null>(null);
  const [isLoadingAllResults, setIsLoadingAllResults] =
    useState<boolean>(false);
  const [allResultsError, setAllResultsError] = useState<string>("");
  const [now, setNow] = useState<number>(Date.now());
  // Bumped by "Try again" after the scan could not be read, to read it again.
  const [openAttempt, setOpenAttempt] = useState<number>(0);
  /*
   * The monitors of the devices the scan's hosts already are (issue #9544):
   * null until read. They decide which of those hosts can be picked to get
   * a monitor - one with none - and say Already monitored on the rest.
   */
  const [deviceMonitors, setDeviceMonitors] =
    useState<DeviceMonitorsByKey | null>(null);
  // Bumped when an import finishes: the devices it gave monitors have them now.
  const [monitorsReadAttempt, setMonitorsReadAttempt] = useState<number>(0);
  const openRequestRef: React.MutableRefObject<number> = useRef<number>(0);
  const contentRef: React.MutableRefObject<HTMLDivElement | null> =
    useRef<HTMLDivElement | null>(null);
  const shownStepRef: React.MutableRefObject<DiscoveryImportStep> =
    useRef<DiscoveryImportStep>(step);

  const scanId: string = props.scan._id?.toString() || "";

  /*
   * Read the scan as it is now, and seed the selection from it: every host
   * that can be imported, ticked. Called on open and after an import
   * finishes, so hosts it imported read "Already added".
   */
  const readScan: (options: {
    reseedSelection: boolean;
  }) => Promise<NetworkDeviceDiscoveryScan | null> = useCallback(
    async (options: {
      reseedSelection: boolean;
    }): Promise<NetworkDeviceDiscoveryScan | null> => {
      if (!props.scan.id) {
        throw new BadDataException("This discovery scan could not be found.");
      }

      const fresh: NetworkDeviceDiscoveryScan | null =
        await ModelAPI.getItem<NetworkDeviceDiscoveryScan>({
          modelType: NetworkDeviceDiscoveryScan,
          id: props.scan.id,
          select: DISCOVERY_REVIEW_SCAN_SELECT as never,
        });

      if (!fresh) {
        throw new BadDataException("This discovery scan could not be found.");
      }

      setScan(fresh);

      if (options.reseedSelection) {
        setSelection(
          getInitialSelection(
            getReviewHosts({
              scan: fresh,
              importedAddresses: new Set<string>(),
            }),
          ),
        );
      }

      return fresh;
    },
    [props.scan.id],
  );

  useEffect(() => {
    openRequestRef.current += 1;
    const request: number = openRequestRef.current;

    setIsLoading(true);
    setLoadError("");

    const open: () => Promise<void> = async (): Promise<void> => {
      try {
        const [, latest]: [
          NetworkDeviceDiscoveryScan | null,
          DiscoveryImportView | null,
        ] = await Promise.all([
          readScan({ reseedSelection: true }),
          props.importId || !scanId
            ? Promise.resolve<DiscoveryImportView | null>(null)
            : getLatestDiscoveryImport(scanId).catch(
                (): DiscoveryImportView | null => {
                  // The scan can be reviewed without its import history.
                  return null;
                },
              ),
        ]);

        if (request !== openRequestRef.current) {
          return;
        }

        if (props.importId) {
          setStep(DiscoveryImportStep.Progress);
        } else if (latest && isDiscoveryImportActive(latest.status)) {
          setImportId(latest.id);
          setStep(DiscoveryImportStep.Progress);
        } else {
          setLastImport(latest);
        }
      } catch (err) {
        if (request === openRequestRef.current) {
          setLoadError(API.getFriendlyMessage(err));
        }
      } finally {
        if (request === openRequestRef.current) {
          setIsLoading(false);
        }
      }
    };

    void open();
  }, [scanId, openAttempt]);

  /*
   * A new step opens at its top, with the keyboard's focus on it: the
   * button that was pressed (Next, Import, Back) is gone or means something
   * else now, and a screen reader starts reading the new step.
   */
  useEffect(() => {
    if (shownStepRef.current === step) {
      return;
    }

    shownStepRef.current = step;
    scrollToTopOfScroller(contentRef.current);
    contentRef.current?.focus({ preventScroll: true });
  }, [step]);

  // The clock the "waiting" state is told apart by, while an import is active.
  useEffect(() => {
    const timer: ReturnType<typeof setInterval> = setInterval(() => {
      setNow(Date.now());
    }, 5000);

    return () => {
      clearInterval(timer);
    };
  }, []);

  /*
   * An import finished: the hosts it put in the inventory read "Already
   * added" at once - from every host's result, since the view lists only
   * the ones that need a look - and the scan is read again, which marks
   * them from the inventory itself.
   */
  const onFinished: (view: DiscoveryImportView) => void = useCallback(
    (view: DiscoveryImportView): void => {
      const markImported: (
        results: ReadonlyArray<DiscoveryImportHostResult> | undefined,
      ) => void = (
        results: ReadonlyArray<DiscoveryImportHostResult> | undefined,
      ): void => {
        const addresses: Array<string> = getImportedAddresses(results);

        if (addresses.length === 0) {
          return;
        }

        setImportedAddresses((current: Set<string>) => {
          return new Set<string>([...current, ...addresses]);
        });

        // The device each one is (issue #9677): its monitors are read by it.
        const deviceIds: Map<string, string> = getImportedDeviceIds(results);

        if (deviceIds.size > 0) {
          setImportedDeviceIds((current: Map<string, string>) => {
            return new Map<string, string>([...current, ...deviceIds]);
          });
        }
      };

      markImported(view.results);
      props.onImportsChanged();

      // The devices it gave a monitor are Already monitored now.
      setMonitorsReadAttempt((attempt: number) => {
        return attempt + 1;
      });

      getDiscoveryImport(view.id, { allResults: true })
        .then((full: DiscoveryImportView) => {
          markImported(full.results);
        })
        .catch(() => {
          // The scan read below marks them as well.
        });

      readScan({ reseedSelection: false }).catch(() => {
        // The marked addresses above keep the list right until the next open.
      });
    },
    [props.onImportsChanged, readScan],
  );

  const polling: DiscoveryImportPolling = useDiscoveryImportPolling({
    importId: step === DiscoveryImportStep.Progress ? importId : null,
    onFinished: onFinished,
  });

  const hosts: Array<DiscoveredNetworkDevice> = useMemo(() => {
    return getReviewHosts({
      scan: scan,
      importedAddresses: importedAddresses,
      importedDeviceIds: importedDeviceIds,
    });
  }, [scan, importedAddresses, importedDeviceIds]);

  const naming: { useShortDeviceNames?: boolean | null | undefined } = {
    useShortDeviceNames: scan?.useShortDeviceNames,
  };

  const fullQuery: DiscoveredHostQuery = useMemo(() => {
    return { ...query, naming: naming };
  }, [query, scan?.useShortDeviceNames]);

  /*
   * The monitors of every host that is a device already (issue #9544), read
   * when the scan is, and again after an import: which of them can be picked
   * to get a monitor, and which say Already monitored. By the device each
   * host is, which the server names from the scan's probe (issue #9677):
   * another site's device at the same address, and its monitors, are not
   * this host's. A read that fails offers every one of them - the server's
   * duplicate rule still keeps each device to one monitor of a kind.
   */
  const alreadyAddedDeviceIds: string = useMemo(() => {
    return getAlreadyAddedDeviceIds(hosts).join(",");
  }, [hosts]);

  const monitorsRequestRef: React.MutableRefObject<number> = useRef<number>(0);

  useEffect(() => {
    monitorsRequestRef.current += 1;
    const request: number = monitorsRequestRef.current;

    if (!alreadyAddedDeviceIds) {
      setDeviceMonitors(emptyDeviceMonitorsByKey());
      return;
    }

    loadDeviceMonitorsForDeviceIds(alreadyAddedDeviceIds.split(","))
      .then((loaded: DeviceMonitorsByKey) => {
        if (request === monitorsRequestRef.current) {
          setDeviceMonitors(loaded);
        }
      })
      .catch(() => {
        if (request === monitorsRequestRef.current) {
          setDeviceMonitors(emptyDeviceMonitorsByKey());
        }
      });
  }, [alreadyAddedDeviceIds, monitorsReadAttempt]);

  const selectability: DiscoveredHostSelectability = useMemo(() => {
    return deviceMonitors
      ? { monitoredDeviceIds: getMonitoredDeviceIds(deviceMonitors) }
      : {};
  }, [deviceMonitors]);

  const hostsToImport: Array<DiscoveredNetworkDevice> = useMemo(() => {
    return getDiscoveredHostsToImport({
      hosts: hosts,
      filter: fullQuery,
      selectedIpAddresses: selection,
      selectability: selectability,
    });
  }, [hosts, fullQuery, selection, selectability]);

  /*
   * What is picked, told apart: hosts the import brings in, and devices
   * already added that it gives a monitor (issue #9544).
   */
  const newHosts: Array<DiscoveredNetworkDevice> = hostsToImport.filter(
    (host: DiscoveredNetworkDevice): boolean => {
      return !isAddingMonitorToExistingHost(host, selectability);
    },
  );
  const existingHosts: Array<DiscoveredNetworkDevice> = hostsToImport.filter(
    (host: DiscoveredNetworkDevice): boolean => {
      return isAddingMonitorToExistingHost(host, selectability);
    },
  );

  /*
   * What the project's naming rules call each host the import would create
   * (issue #6619), read again as the selection changes - the numbers a
   * pattern's {nn} gives depend on which hosts are imported together. A
   * device already added is not created, so it is not named again.
   */
  const namingPreview: NamingPreviewState = useNamingPreview({
    isActive:
      step === DiscoveryImportStep.Choose && Boolean(scan) && !isLoading,
    scanId: scanId,
    ipAddresses: newHosts.map((host: DiscoveredNetworkDevice): string => {
      return host.ipAddress;
    }),
  });

  const isIcmpOnly: boolean = ScanModeUtil.isIcmpOnly(scan);
  const probeId: string = scan?.probeId?.toString() || "";
  const probe: Probe | undefined = probeId
    ? props.probes.find((item: Probe): boolean => {
        return item.id?.toString() === probeId;
      })
    : undefined;

  const pickedTemplate: DiscoveryImportTemplateChoice | null =
    getPickedTemplate({
      settings: settings,
      templates: facts?.templates || [],
    });

  const blocker: string | null = getDiscoveryImportBlocker({
    hostCount: newHosts.length,
    existingDeviceCount: existingHosts.length,
    settings: settings,
    template: pickedTemplate,
  });

  const loadFacts: () => Promise<void> = async (): Promise<void> => {
    if (facts || isLoadingFacts) {
      return;
    }

    setIsLoadingFacts(true);
    setFactsError("");

    try {
      const loaded: DiscoveryImportProjectFacts =
        await loadDiscoveryImportProjectFacts();

      setFacts(loaded);

      // The recommended template, picked up front for whoever turns monitors on.
      setSettings((current: DiscoveryImportSettings) => {
        return keepPickedTemplate({
          settings: current,
          templates: loaded.templates,
        });
      });
    } catch (err) {
      setFactsError(API.getFriendlyMessage(err));
    } finally {
      setIsLoadingFacts(false);
    }
  };

  const goToMonitoring: () => void = (): void => {
    setActionError("");
    setStep(DiscoveryImportStep.Monitoring);
    void loadFacts();
  };

  /*
   * The project's templates, read again each time the reader comes back to
   * this window while choosing how the devices are monitored: "Manage
   * templates" opens the templates in a new tab, and a template made there
   * belongs in the list at once, without closing the dialog and losing the
   * choices made in it (OneUptime issue #5145). Quietly: a read that fails
   * keeps the list the step has, and nothing is read while an import is
   * being started or before the step's first read is in.
   */
  const factsRef: React.MutableRefObject<DiscoveryImportProjectFacts | null> =
    useRef<DiscoveryImportProjectFacts | null>(null);
  factsRef.current = isLoadingFacts ? null : facts;
  const isActingRef: React.MutableRefObject<boolean> = useRef<boolean>(false);
  isActingRef.current = isActing;
  const factsRefreshRef: React.MutableRefObject<number> = useRef<number>(0);

  useEffect(() => {
    if (step !== DiscoveryImportStep.Monitoring) {
      return;
    }

    const onWindowFocus: () => void = (): void => {
      if (!factsRef.current || isActingRef.current) {
        return;
      }

      factsRefreshRef.current += 1;
      const request: number = factsRefreshRef.current;

      loadDiscoveryImportProjectFacts()
        .then((loaded: DiscoveryImportProjectFacts) => {
          const current: DiscoveryImportProjectFacts | null = factsRef.current;

          if (
            request !== factsRefreshRef.current ||
            isActingRef.current ||
            shownStepRef.current !== DiscoveryImportStep.Monitoring ||
            !current
          ) {
            return;
          }

          const merged: DiscoveryImportProjectFacts | null =
            mergeRefreshedFacts({ current: current, loaded: loaded });

          if (!merged) {
            return;
          }

          setFacts(merged);
          setSettings((settingsNow: DiscoveryImportSettings) => {
            return keepPickedTemplate({
              settings: settingsNow,
              templates: merged.templates,
            });
          });
        })
        .catch(() => {
          // The list the step already has stands.
        });
    };

    window.addEventListener("focus", onWindowFocus);

    return () => {
      // A read still on its way is not applied to another step.
      factsRefreshRef.current += 1;
      window.removeEventListener("focus", onWindowFocus);
    };
  }, [step]);

  const startImport: () => Promise<void> = async (): Promise<void> => {
    if (blocker || isActing || !scanId) {
      return;
    }

    setIsActing(true);
    setActionError("");

    try {
      const monitorTemplateId: string | undefined =
        await resolveImportMonitorTemplateId({
          settings: settings,
          pickedTemplate: pickedTemplate,
          seedIds: facts?.seedIds,
        });

      /*
       * A device already added is in the import only to be given a monitor
       * (issue #9544): with none asked for, there is nothing to do for it.
       */
      const hostsSent: Array<DiscoveredNetworkDevice> =
        settings.alerting === DiscoveryImportAlerting.MonitorTemplate
          ? hostsToImport
          : newHosts;

      const started: DiscoveryImportView = await startDiscoveryImport({
        scanId: scanId,
        ipAddresses: hostsSent.map((host: DiscoveredNetworkDevice): string => {
          return host.ipAddress;
        }),
        settings: {
          pollingIntervalInMinutes: settings.pollingIntervalInMinutes,
          applyVendorTemplates: settings.applyVendorTemplates,
          alerting: settings.alerting,
          ...(monitorTemplateId
            ? { monitorTemplateId: monitorTemplateId }
            : {}),
        },
      });

      polling.setView(started);
      setImportId(started.id);
      setAllResults(null);
      setStep(DiscoveryImportStep.Progress);
      props.onImportsChanged();
    } catch (err) {
      setActionError(API.getFriendlyMessage(err));
    } finally {
      setIsActing(false);
    }
  };

  const stopImport: () => Promise<void> = async (): Promise<void> => {
    if (!importId || isActing) {
      return;
    }

    setIsActing(true);
    setActionError("");

    try {
      polling.setView(await stopDiscoveryImport(importId));
      void polling.refresh();
    } catch (err) {
      setActionError(API.getFriendlyMessage(err));
    } finally {
      setIsActing(false);
    }
  };

  const retryImport: () => Promise<void> = async (): Promise<void> => {
    if (!importId || isActing) {
      return;
    }

    setIsActing(true);
    setActionError("");

    try {
      const retried: DiscoveryImportView = await retryDiscoveryImport(importId);

      polling.setView(retried);
      setImportId(retried.id);
      setAllResults(null);
      setAllResultsError("");
      props.onImportsChanged();
    } catch (err) {
      setActionError(API.getFriendlyMessage(err));
    } finally {
      setIsActing(false);
    }
  };

  const showAllResults: () => Promise<void> = async (): Promise<void> => {
    if (!importId) {
      return;
    }

    setIsLoadingAllResults(true);
    setAllResultsError("");

    try {
      const full: DiscoveryImportView = await getDiscoveryImport(importId, {
        allResults: true,
      });

      setAllResults(full.results || []);
    } catch (err) {
      setAllResultsError(API.getFriendlyMessage(err));
    } finally {
      setIsLoadingAllResults(false);
    }
  };

  const importMore: () => void = (): void => {
    setActionError("");
    setAllResults(null);
    setImportId(null);
    polling.setView(null);
    setQuery(DEFAULT_DISCOVERY_REVIEW_QUERY);
    setSelection(getInitialSelection(hosts));
    setStep(DiscoveryImportStep.Choose);
  };

  const viewLastImport: () => void = (): void => {
    if (!lastImport) {
      return;
    }

    setImportId(lastImport.id);
    polling.setView(lastImport);
    setAllResults(null);
    setStep(DiscoveryImportStep.Progress);
  };

  /*
   * The dialog's description is the scan it imports from, on every step:
   * one line, so the steps keep the room (on a phone it was seven lines
   * of prose above the list). What each kind of host imports as is said
   * where the reader decides it - the monitoring step's "What this import
   * does" - and on each ping-only row's No SNMP pill.
   */
  const scanLabel: string =
    ScanNameUtil.getScanLabel(scan || props.scan) ||
    (translator.translateText("this scan") as string);

  const progressView: DiscoveryImportView | null = polling.view;
  const progressModel: DiscoveryImportProgressModel | null = progressView
    ? getDiscoveryImportProgressModel(progressView, now)
    : null;

  /*
   * Whether the scan still has a host to import - or a device already added
   * that has no monitor (issue #9544) - for "Import more devices".
   */
  const hasImportableHostsLeft: boolean = hosts.some(
    (host: DiscoveredNetworkDevice): boolean => {
      return isSelectableDiscoveredHost(host, selectability);
    },
  );

  /*
   * The footer, per step. Fixed words go to the Modal in English - it looks
   * its own button texts up in the reader's language - and the ones with a
   * count are looked up here. The primary colour is for what commits: the
   * import, a retry, and Done once nothing is left to do. Next commits
   * nothing, so it is plain, like every stepped form's (SteppedFormFooter).
   */
  let secondaryButton: ModalSecondaryButton | undefined = undefined;
  let submitButtonText: string | undefined = undefined;
  let onSubmit: (() => void) | undefined = undefined;
  let closeButtonText: string = translationKey("Cancel");
  let closeButtonStyleType: ButtonStyleType | undefined = undefined;
  let isSubmitDisabled: boolean = false;
  let leftFooterElement: ReactElement | undefined = undefined;

  /*
   * The scan could not be read, so there is nothing to choose from: no
   * steps, no count of hosts, and one way forward - read it again.
   */
  const couldNotOpen: boolean = Boolean(loadError) && !scan && !isLoading;

  if (couldNotOpen) {
    closeButtonText = translationKey("Close");
    submitButtonText = translationKey("Try again");
    onSubmit = () => {
      setOpenAttempt((attempt: number) => {
        return attempt + 1;
      });
    };
  } else if (step === DiscoveryImportStep.Choose) {
    const isNextDisabled: boolean =
      isLoading ||
      hostsToImport.length === 0 ||
      hostsToImport.length > MAX_HOSTS_PER_DISCOVERY_IMPORT;

    secondaryButton = getSteppedModalFooter({
      hasSteps: true,
      isOnLastStep: false,
      onAction: undefined,
      onNext: goToMonitoring,
      nextButtonDataTestId: "discovery-import-next",
      isNextButtonDisabled: isNextDisabled,
    }).secondaryButton;

    // Not while the scan is read: "0 hosts will be imported" is not true yet.
    if (scan && !isLoading) {
      leftFooterElement = (
        <p
          className={`text-sm ${
            hostsToImport.length > MAX_HOSTS_PER_DISCOVERY_IMPORT
              ? "font-medium text-amber-700"
              : "text-gray-600"
          }`}
          data-testid="discovery-import-choose-summary"
        >
          {hostsToImport.length > MAX_HOSTS_PER_DISCOVERY_IMPORT ? (
            translator.translateTemplate(
              "One import brings in up to {{max}} hosts: narrow the selection, then import the rest after.",
              {
                max: translator.formatNumber(MAX_HOSTS_PER_DISCOVERY_IMPORT),
              },
            )
          ) : (
            <>
              {/*
               * The hosts imported, then - set apart - the devices already
               * added that get a monitor (issue #9544). With only those,
               * the line says only what happens to them.
               */}
              {(newHosts.length > 0 || existingHosts.length === 0) &&
                translator.translatePlural(
                  {
                    one: "{{count}} host will be imported",
                    other: "{{count}} hosts will be imported",
                  },
                  newHosts.length,
                  { count: translator.formatNumber(newHosts.length) },
                )}
              {newHosts.length > 0 && existingHosts.length > 0 && (
                <InlineSeparator />
              )}
              {existingHosts.length > 0 &&
                translator.translatePlural(
                  {
                    one: "{{count}} device already added gets a monitor",
                    other: "{{count}} devices already added get a monitor",
                  },
                  existingHosts.length,
                  { count: translator.formatNumber(existingHosts.length) },
                )}
            </>
          )}
        </p>
      );
    }
  } else if (step === DiscoveryImportStep.Monitoring) {
    secondaryButton = {
      title: translationKey("Back"),
      dataTestId: "discovery-import-back",
      onClick: () => {
        setActionError("");
        setStep(DiscoveryImportStep.Choose);
      },
    };
    /*
     * What the press does: imports the new hosts - or, when every host
     * picked is a device already, gives those devices their monitors
     * (issue #9544).
     */
    submitButtonText =
      newHosts.length > 0 || existingHosts.length === 0
        ? translator.translatePlural(
            {
              one: "Import {{count}} device",
              other: "Import {{count}} devices",
            },
            newHosts.length,
            { count: translator.formatNumber(newHosts.length) },
          )
        : translator.translatePlural(
            {
              one: "Add {{count}} monitor",
              other: "Add {{count}} monitors",
            },
            existingHosts.length,
            { count: translator.formatNumber(existingHosts.length) },
          );
    onSubmit = () => {
      void startImport();
    };
    isSubmitDisabled = Boolean(blocker) || isLoadingFacts;
  } else if (progressModel) {
    closeButtonText = translationKey("Close");

    if (progressModel.isActive) {
      if (!progressView?.isStopRequested) {
        secondaryButton = {
          title: translationKey("Stop import"),
          dataTestId: "discovery-import-stop",
          disabled: isActing,
          onClick: () => {
            void stopImport();
          },
        };
      }
    } else {
      if (progressModel.retryableCount > 0) {
        submitButtonText = translator.translatePlural(
          {
            one: "Retry {{count}} host",
            other: "Retry {{count}} hosts",
          },
          progressModel.retryableCount,
          { count: translator.formatNumber(progressModel.retryableCount) },
        );
        onSubmit = () => {
          void retryImport();
        };
      } else {
        // Nothing left to do: closing is the way forward, said once.
        closeButtonText = translationKey("Done");
        closeButtonStyleType = ButtonStyleType.PRIMARY;
      }

      /*
       * Away from the way forward, on the left: going back to the hosts is
       * a fresh start, not the next step of this import.
       */
      if (hasImportableHostsLeft) {
        leftFooterElement = (
          <Button
            title="Import more devices"
            dataTestId="discovery-import-more"
            buttonStyle={ButtonStyleType.NORMAL}
            onClick={importMore}
          />
        );
      }
    }
  }

  const isScanPartial: boolean =
    scan?.status === DiscoveryScanStatus.InProgress ||
    scan?.status === DiscoveryScanStatus.Failed;

  return (
    <Modal
      title="Import Discovered Devices"
      description={scanLabel}
      modalWidth={ModalWidth.Large}
      isBodyLoading={isLoading}
      isLoading={isActing && step !== DiscoveryImportStep.Progress}
      error={actionError || loadError || undefined}
      onClose={props.onClose}
      closeButtonText={closeButtonText}
      disableCloseOnBackdropClick={step !== DiscoveryImportStep.Choose}
      {...(secondaryButton ? { secondaryButton: secondaryButton } : {})}
      {...(submitButtonText ? { submitButtonText: submitButtonText } : {})}
      {...(onSubmit ? { onSubmit: onSubmit } : {})}
      {...(leftFooterElement ? { leftFooterElement: leftFooterElement } : {})}
      disableSubmitButton={isSubmitDisabled}
      submitButtonStyleType={ButtonStyleType.PRIMARY}
      {...(closeButtonStyleType !== undefined
        ? { closeButtonStyleType: closeButtonStyleType }
        : {})}
    >
      <div
        className="space-y-5 focus:outline-none"
        data-testid="discovery-import-dialog"
        ref={contentRef}
        tabIndex={-1}
      >
        {!couldNotOpen && <StepIndicator step={step} />}

        {step === DiscoveryImportStep.Choose && scan && (
          <div className="space-y-4">
            {isScanPartial && (
              <Alert
                type={AlertType.INFO}
                strongTitle={
                  scan.status === DiscoveryScanStatus.InProgress
                    ? "This scan is still running"
                    : "These are partial results"
                }
                title={
                  scan.status === DiscoveryScanStatus.InProgress
                    ? "You can import the hosts found so far. This list is a snapshot: open Review Results again to see the hosts found since."
                    : "The scan stopped before it finished, but the hosts it already found can be imported."
                }
              />
            )}
            {lastImport && (
              <div
                className="flex items-start gap-3 rounded-lg border border-gray-200 bg-white px-4 py-3 sm:items-center"
                data-testid="discovery-import-last"
              >
                <Icon
                  icon={IconProp.Clock}
                  className="mt-0.5 h-4 w-4 flex-shrink-0 text-gray-400 sm:mt-0"
                />
                <div className="flex min-w-0 flex-1 flex-col gap-1 sm:flex-row sm:items-center sm:justify-between sm:gap-4">
                  <p className="text-sm text-gray-700">
                    {translator.translateTemplate(
                      "Last import from this scan, {{time}}: {{imported}} imported, {{failed}} failed.",
                      {
                        /*
                         * In the reader's language ("vor 5 Minuten"), from
                         * the browser's own words for it - not moment's
                         * fromNow, which is English on every page.
                         */
                        time: formatRelativeTime({
                          date: OneUptimeDate.fromString(
                            lastImport.completedAt || lastImport.createdAt,
                          ),
                          now: new Date(now),
                          language: translator.language,
                        }),
                        imported: translator.formatNumber(
                          lastImport.progress.devicesCreated,
                        ),
                        failed: translator.formatNumber(
                          lastImport.progress.devicesFailed +
                            lastImport.progress.devicesNotReached +
                            lastImport.progress.monitorsFailed,
                        ),
                      },
                    )}
                  </p>
                  <button
                    type="button"
                    className="self-start whitespace-nowrap text-sm font-medium text-indigo-600 hover:text-indigo-700 focus:outline-none focus-visible:underline sm:self-auto"
                    data-testid="discovery-import-view-last"
                    onClick={viewLastImport}
                  >
                    {translator.translateText("View results")}
                  </button>
                </div>
              </div>
            )}
            {scan.statusMessage && (
              <DiscoveryScanStatusMessage
                message={scan.statusMessage}
                scanLabel={scanLabel}
              />
            )}
            <NamingPreviewSummary
              preview={namingPreview.preview}
              hostCount={hostsToImport.length}
            />
            <DiscoveredHostTable
              hosts={hosts}
              scan={scan}
              isGlobalProbe={probe?.isGlobalProbe}
              isIcmpOnly={isIcmpOnly}
              query={fullQuery}
              onQueryChange={(next: DiscoveredHostQuery) => {
                setQuery({
                  answered: next.answered,
                  name: next.name,
                  search: next.search,
                  hideAlreadyAdded: next.hideAlreadyAdded,
                });
              }}
              selectedIpAddresses={selection}
              onSelectionChange={(
                update: (
                  current: Record<string, boolean>,
                ) => Record<string, boolean>,
              ) => {
                setSelection(update);
              }}
              namingPreview={namingPreview.byKey}
              selectability={selectability}
              {...(deviceMonitors ? { deviceMonitors: deviceMonitors } : {})}
            />
          </div>
        )}

        {step === DiscoveryImportStep.Monitoring && (
          <DiscoveryImportMonitoringStep
            hosts={newHosts}
            existingHosts={existingHosts}
            probeName={probe?.name || undefined}
            settings={settings}
            onSettingsChange={setSettings}
            facts={facts}
            isLoadingFacts={isLoadingFacts}
            factsError={factsError || undefined}
            template={pickedTemplate}
            isDisabled={isActing}
          />
        )}

        {step === DiscoveryImportStep.Progress && (
          <>
            {polling.error && (
              <Alert
                type={AlertType.WARNING}
                title={
                  <ErrorSentence
                    template="Showing the last progress received. Retrying: {{error}}"
                    error={polling.error}
                  />
                }
                dataTestId="discovery-import-poll-error"
              />
            )}
            {progressView ? (
              <DiscoveryImportProgressPanel
                view={progressView}
                allResults={allResults}
                isLoadingAllResults={isLoadingAllResults}
                allResultsError={allResultsError || undefined}
                onShowAllResults={() => {
                  void showAllResults();
                }}
                now={now}
              />
            ) : (
              <p className="py-6 text-center text-sm text-gray-500">
                {translator.translateText("Reading the import…")}
              </p>
            )}
          </>
        )}
      </div>
    </Modal>
  );
};

export default DiscoveryImportDialog;
