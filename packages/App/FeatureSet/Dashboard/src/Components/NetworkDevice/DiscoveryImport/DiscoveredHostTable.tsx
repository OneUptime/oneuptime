import NetworkDeviceDiscoveryScan, {
  DiscoveredNetworkDevice,
} from "Common/Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import IconProp from "Common/Types/Icon/IconProp";
import { DeviceNameSource } from "Common/Types/NetworkDevice/DeviceNameSource";
import {
  DeviceNamingOutcome,
  DeviceNamingPreviewItem,
} from "Common/Types/NetworkDevice/DeviceNaming";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import CheckboxElement from "Common/UI/Components/Checkbox/Checkbox";
import FilterButtons, {
  FilterButtonOption,
} from "Common/UI/Components/FilterButtons/FilterButtons";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Pagination from "Common/UI/Components/Pagination/Pagination";
import InfoTooltip from "Common/UI/Components/Tooltip/InfoTooltip";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import {
  buildDeviceName,
  getDiscoveredHostFullName,
  getDiscoveredHostNameSource,
} from "Common/Utils/NetworkDiscovery/DiscoveredDeviceBuilder";
import {
  DiscoveredHostNamingExplanation,
  explainUnnamedDiscoveredHost,
} from "Common/Utils/NetworkDiscovery/DiscoveredHostNamingDiagnosis";
import { normalizeReverseDnsName } from "Common/Utils/NetworkDiscovery/ReverseDnsNameUtil";
import {
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  describeNamingProblem,
  isNamingProblem,
} from "../Naming/DeviceNamingCopy";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  DiscoveredHostFilter,
  DiscoveredHostFilterOption,
  DiscoveredHostNameFilter,
  DiscoveredHostNameFilterOption,
  DiscoveredHostQuery,
  DiscoveredHostSelectability,
  ShownDiscoveredHost,
  areAllShownHostsSelected,
  isAddingMonitorToExistingHost,
  countSelectableShownHosts,
  countSelectedDiscoveredHosts,
  getAlreadyAddedDeviceIds,
  getRegisteredDeviceIdOf,
  getDiscoveredHostFilterEmptyMessage,
  getDiscoveredHostFilterOptions,
  getDiscoveredHostNameFilterOptions,
  getDiscoveredHostVendor,
  getHostsCountedByFacet,
  getShownDiscoveredHosts,
  isDiscoveredHostQueryNarrowed,
  isPingOnlyDiscoveredHost,
  isSelectableDiscoveredHost,
  isSelectedIpAddress,
  toggleSelectionForShownHosts,
} from "../DiscoveredHostFilter";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import TableEmptyValue from "Common/UI/Components/Table/TableEmptyValue";
import { translationKey } from "Common/Types/Translator";
import DeviceMonitorsLink from "../DeviceMonitorsLink";
import {
  DeviceMonitorsByKey,
  DeviceMonitorsSummary,
  emptyDeviceMonitorsByKey,
  getMonitorsOfRow,
  loadDeviceMonitors,
} from "../DeviceMonitorsOfDevices";
import DiscoveredHostSharedAddressLine, {
  getSharedAddressDeviceIds,
} from "./DiscoveredHostSharedAddress";
import { loadDeviceNames } from "../NetworkDeviceNames";

/*
 * THE HOSTS OF A SCAN, TO CHOOSE FROM (Network > Discovery > Review Results,
 * first step).
 *
 * What each host is, in one row: the name its device will get (and, when
 * that name is its address, why nothing named it), its address and any
 * other name it goes by, its vendor and what it says about itself, whether
 * it answered SNMP or only ping, and whether it is already a device. Above
 * the rows, the ways a reviewer narrows a scan of hundreds to what they
 * want: a search that finds a host by any of its names, its address, its
 * vendor - or a whole subnet ("10.48.11.0/24") - and two facets, what the
 * host answered and whether anything named it, each with its count.
 *
 * Import brings in what is ticked AND shown. That was the rule with one
 * facet (issue #3322: "show only SNMP, press Import" must not bring the
 * ping-only hosts too), and with search and two facets it is said out loud:
 * the line above the rows counts the ticked hosts the view hides, which
 * Import leaves where they are.
 *
 * Rows are paged, fifty at a time: a scan of thousands is narrowed with the
 * search and the facets, and the page stays light however large it is.
 *
 * A host that is already a device says whether it is monitored too (issue
 * #9509): "Already monitored" and a link to its monitor - or to the
 * device's monitors - read for the page's already-added hosts, or "Already
 * added" when nothing watches it yet or that could not be read. At an
 * address more than one device has, it also says which of them it is and
 * why, or why the scan's probe cannot tell them apart (issue #9905).
 */

export const DISCOVERED_HOSTS_PER_PAGE: number = 50;

// The row's columns from md up: the box, the host, the vendor, the badges.
const HOST_GRID_WITH_VENDOR: string =
  "md:grid-cols-[1.25rem_minmax(0,2.4fr)_minmax(0,1.6fr)_minmax(0,12rem)]";
const HOST_GRID_WITHOUT_VENDOR: string =
  "md:grid-cols-[1.25rem_minmax(0,1fr)_minmax(0,12rem)]";

export interface DiscoveredHostTableProps {
  // The scan's hosts, normalised, with anything imported already marked.
  hosts: Array<DiscoveredNetworkDevice>;
  // The scan as the dialog last read it: what the rows are named by.
  scan: NetworkDeviceDiscoveryScan;
  // Whether the scan's probe is a global one (undefined: not known).
  isGlobalProbe: boolean | undefined;
  // The scan asked nothing about SNMP, so there is no SNMP facet.
  isIcmpOnly: boolean;
  query: DiscoveredHostQuery;
  onQueryChange: (query: DiscoveredHostQuery) => void;
  selectedIpAddresses: Record<string, boolean>;
  onSelectionChange: (
    update: (current: Record<string, boolean>) => Record<string, boolean>,
  ) => void;
  isDisabled?: boolean | undefined;
  /*
   * What the project's naming rules call each selected host (issue #6619),
   * by address, when it has rules: each row says the name it will be
   * created under, or why a rule could not name it.
   */
  namingPreview?: ReadonlyMap<string, DeviceNamingPreviewItem> | undefined;
  /*
   * Which hosts that are devices already may be picked to get a monitor
   * (issue #9544): the dialog reads every such device's monitors and hands
   * over the addresses of those that have one. Left out, none can be.
   */
  selectability?: DiscoveredHostSelectability | undefined;
  /*
   * The monitors of the devices the hosts already are, when the dialog has
   * read them all. Left out, the table reads them a page at a time itself.
   */
  deviceMonitors?: DeviceMonitorsByKey | undefined;
}

const DiscoveredHostTable: FunctionComponent<DiscoveredHostTableProps> = (
  props: DiscoveredHostTableProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [page, setPage] = useState<number>(1);

  const query: DiscoveredHostQuery = props.query;
  const hosts: Array<DiscoveredNetworkDevice> = props.hosts;

  // A new view starts on its first page.
  useEffect(() => {
    setPage(1);
  }, [query.answered, query.name, query.search, query.hideAlreadyAdded]);

  const answeredOptions: Array<FilterButtonOption> = useMemo(() => {
    return getDiscoveredHostFilterOptions(
      getHostsCountedByFacet({ hosts: hosts, query: query, facet: "answered" }),
      translator,
    ).map((option: DiscoveredHostFilterOption): FilterButtonOption => {
      return { label: option.label, value: option.value };
    });
  }, [hosts, query, translator]);

  const nameOptions: Array<FilterButtonOption> = useMemo(() => {
    return getDiscoveredHostNameFilterOptions(
      getHostsCountedByFacet({ hosts: hosts, query: query, facet: "name" }),
      translator,
    ).map((option: DiscoveredHostNameFilterOption): FilterButtonOption => {
      return { label: option.label, value: option.value };
    });
  }, [hosts, query, translator]);

  /*
   * Each row carries its position in the UNFILTERED scan, so its React key
   * does not change when the view does - see ShownDiscoveredHost.
   */
  const shownHosts: Array<ShownDiscoveredHost> = useMemo(() => {
    return getShownDiscoveredHosts({ hosts: hosts, filter: query });
  }, [hosts, query]);

  const selectableShownCount: number = countSelectableShownHosts({
    hosts: hosts,
    filter: query,
    selectability: props.selectability,
  });

  const areAllShownSelected: boolean = areAllShownHostsSelected({
    hosts: hosts,
    filter: query,
    selectedIpAddresses: props.selectedIpAddresses,
    selectability: props.selectability,
  });

  const selection: { selected: number; hiddenSelected: number } =
    countSelectedDiscoveredHosts({
      hosts: hosts,
      filter: query,
      selectedIpAddresses: props.selectedIpAddresses,
      selectability: props.selectability,
    });

  const shownSelectedCount: number =
    selection.selected - selection.hiddenSelected;

  /*
   * The vendor column, only when a host has something to put in it: a scan
   * that pinged and asked nothing else has no vendor or description for
   * any host, and a column of dashes is only width taken from the names.
   */
  const hasVendorColumn: boolean = useMemo(() => {
    return hosts.some((host: DiscoveredNetworkDevice): boolean => {
      return Boolean(getDiscoveredHostVendor(host) || host.sysDescr);
    });
  }, [hosts]);

  const alreadyAddedCount: number = hosts.filter(
    (host: DiscoveredNetworkDevice): boolean => {
      return Boolean(host.isAlreadyRegistered);
    },
  ).length;

  const pageCount: number = Math.max(
    1,
    Math.ceil(shownHosts.length / DISCOVERED_HOSTS_PER_PAGE),
  );
  const currentPage: number = Math.min(page, pageCount);
  const pageHosts: Array<ShownDiscoveredHost> = shownHosts.slice(
    (currentPage - 1) * DISCOVERED_HOSTS_PER_PAGE,
    currentPage * DISCOVERED_HOSTS_PER_PAGE,
  );

  /*
   * The monitors of the page's hosts that are already devices (issue
   * #9509), read once per page shown, and kept as pages are turned - unless
   * the dialog read every one of them already (deviceMonitors). By the
   * device each host is (issue #9677), never by its address: another site's
   * device at the same address is not this host. A read that fails leaves
   * those hosts "Already added".
   */
  const [pageMonitors, setDeviceMonitors] = useState<DeviceMonitorsByKey>(
    emptyDeviceMonitorsByKey(),
  );
  const deviceMonitors: DeviceMonitorsByKey =
    props.deviceMonitors || pageMonitors;
  const monitorsRequestRef: React.MutableRefObject<number> = useRef<number>(0);
  const alreadyAddedOnPage: string = props.deviceMonitors
    ? ""
    : getAlreadyAddedDeviceIds(
        pageHosts.map((shown: ShownDiscoveredHost): DiscoveredNetworkDevice => {
          return shown.host;
        }),
      ).join(",");

  useEffect(() => {
    if (!alreadyAddedOnPage) {
      return;
    }

    monitorsRequestRef.current += 1;
    const request: number = monitorsRequestRef.current;

    loadDeviceMonitors({ deviceIds: alreadyAddedOnPage.split(",") })
      .then((loaded: DeviceMonitorsByKey) => {
        if (request !== monitorsRequestRef.current) {
          return;
        }

        setDeviceMonitors((current: DeviceMonitorsByKey) => {
          return {
            byDeviceId: new Map([...current.byDeviceId, ...loaded.byDeviceId]),
          };
        });
      })
      .catch(() => {
        // The hosts stay "Already added", which is still true.
      });
  }, [alreadyAddedOnPage]);

  /*
   * The names of the devices the page's hosts at shared addresses name in
   * their lines (issue #9905), read once per page shown and kept as pages
   * are turned. Best effort: a device whose name is not read is not linked,
   * and its line still says why.
   */
  const [deviceNames, setDeviceNames] = useState<Map<string, string>>(
    new Map<string, string>(),
  );
  const namesRequestRef: React.MutableRefObject<number> = useRef<number>(0);
  const sharedAddressDevicesOnPage: string = getSharedAddressDeviceIds(
    pageHosts.map((shown: ShownDiscoveredHost): DiscoveredNetworkDevice => {
      return shown.host;
    }),
  )
    .filter((deviceId: string): boolean => {
      return !deviceNames.has(deviceId);
    })
    .join(",");

  useEffect(() => {
    if (!sharedAddressDevicesOnPage) {
      return;
    }

    namesRequestRef.current += 1;
    const request: number = namesRequestRef.current;

    loadDeviceNames(sharedAddressDevicesOnPage.split(","))
      .then((loaded: Map<string, string>) => {
        if (request !== namesRequestRef.current || loaded.size === 0) {
          return;
        }

        setDeviceNames((current: Map<string, string>) => {
          return new Map<string, string>([...current, ...loaded]);
        });
      })
      .catch(() => {
        // The lines say why without naming the devices.
      });
  }, [sharedAddressDevicesOnPage]);

  const isNarrowed: boolean = isDiscoveredHostQueryNarrowed(query);

  const clearFilters: () => void = (): void => {
    props.onQueryChange({
      ...query,
      answered: DiscoveredHostFilter.All,
      name: DiscoveredHostNameFilter.Any,
      search: "",
      hideAlreadyAdded: false,
    });
  };

  const toggleShown: () => void = (): void => {
    props.onSelectionChange((current: Record<string, boolean>) => {
      return toggleSelectionForShownHosts({
        hosts: hosts,
        filter: query,
        selectedIpAddresses: current,
        selectability: props.selectability,
      });
    });
  };

  return (
    <div className="space-y-3" data-testid="discovered-host-table">
      {/*
       * The search on the left, the facets on the right, each facet's name
       * above its buttons: the buttons of two facets line up however long
       * either name is, in any language, and on a phone each facet is a
       * block of its own. The search lines up with the buttons' row.
       */}
      <div className="flex flex-col gap-3 lg:flex-row lg:flex-wrap lg:items-end lg:justify-between lg:gap-x-6">
        <div className="group relative w-full lg:w-auto lg:min-w-[16rem] lg:max-w-md lg:flex-1">
          <span className="pointer-events-none absolute inset-y-0 left-3 flex items-center text-gray-400 transition-colors duration-150 group-focus-within:text-indigo-500">
            <Icon icon={IconProp.Search} className="h-4 w-4" />
          </span>
          <input
            data-unsaved-changes-ignore
            type="text"
            value={query.search || ""}
            /*
             * Says everything the box finds a host by - the subnet the
             * placeholder offers included - so the name a screen reader
             * reads holds the words on screen.
             */
            aria-label={translator.translateText(
              "Search hosts by name, address, subnet or vendor",
            )}
            data-testid="discovered-host-search"
            placeholder={translator.translateText(
              "Search by name, address or subnet",
            )}
            disabled={props.isDisabled}
            onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
              props.onQueryChange({ ...query, search: event.target.value });
            }}
            className="h-10 w-full rounded-md border border-gray-300 bg-white pl-10 pr-10 text-sm text-gray-900 placeholder-gray-400 shadow-sm transition duration-150 focus:border-indigo-500 focus:outline-none focus:ring-2 focus:ring-indigo-100"
          />
          {query.search ? (
            <button
              type="button"
              aria-label={translator.translateText("Clear search")}
              title={translator.translateText("Clear search")}
              data-testid="discovered-host-search-clear"
              onClick={() => {
                props.onQueryChange({ ...query, search: "" });
              }}
              className="absolute inset-y-0 right-0 flex items-center pr-3 text-gray-400 transition-colors hover:text-gray-600 focus:outline-none focus-visible:text-gray-600"
            >
              <Icon icon={IconProp.Close} className="h-4 w-4" />
            </button>
          ) : (
            <></>
          )}
        </div>
        <div className="flex flex-wrap items-end gap-x-6 gap-y-3">
          {/*
           * Not offered on a scan that asked nothing about SNMP: every host
           * would be in one group, and an empty "SNMP (0)" reads as a
           * credential failure on a sweep that carried no credentials.
           */}
          {!props.isIcmpOnly && (
            <div
              className="flex min-w-0 flex-col gap-1.5"
              data-testid="discovered-host-answered-facet"
            >
              {/*
               * "Responded", the word the scans table's Responded Hosts
               * column uses - not "Answered", whose translations are a
               * phone call's (Incoming Call Policy logs share that key).
               */}
              <span
                className="text-xs font-medium text-gray-500"
                aria-hidden="true"
              >
                {translator.translateText("Responded")}
              </span>
              <FilterButtons
                className="flex-wrap [&>button]:whitespace-nowrap"
                ariaLabel="Responded"
                options={answeredOptions}
                selectedValue={query.answered}
                onSelect={(value: string) => {
                  props.onQueryChange({
                    ...query,
                    answered: value as DiscoveredHostFilter,
                  });
                }}
              />
            </div>
          )}
          <div
            className="flex min-w-0 flex-col gap-1.5"
            data-testid="discovered-host-name-facet"
          >
            <span
              className="text-xs font-medium text-gray-500"
              aria-hidden="true"
            >
              {translator.translateText("Name")}
            </span>
            <FilterButtons
              className="flex-wrap [&>button]:whitespace-nowrap"
              ariaLabel="Name"
              options={nameOptions}
              selectedValue={query.name || DiscoveredHostNameFilter.Any}
              onSelect={(value: string) => {
                props.onQueryChange({
                  ...query,
                  name: value as DiscoveredHostNameFilter,
                });
              }}
            />
          </div>
        </div>
      </div>

      <div className="flex flex-col gap-2 rounded-lg border border-gray-200 bg-gray-50 px-3 py-2 sm:flex-row sm:items-center sm:justify-between">
        <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
          <CheckboxElement
            dataTestId="discovered-device-select-all"
            ariaLabel={
              areAllShownSelected
                ? translator.translateTemplate(
                    "Clear the {{count}} hosts shown",
                    { count: translator.formatNumber(selectableShownCount) },
                  )
                : translator.translateTemplate(
                    "Select the {{count}} hosts shown",
                    { count: translator.formatNumber(selectableShownCount) },
                  )
            }
            isAriaLabelTranslated={true}
            initialValue={areAllShownSelected}
            value={areAllShownSelected}
            isIndeterminate={!areAllShownSelected && shownSelectedCount > 0}
            disabled={selectableShownCount === 0 || props.isDisabled}
            onChange={() => {
              toggleShown();
            }}
          />
          <span
            className="text-sm font-medium text-gray-900"
            data-testid="discovered-host-selection-count"
            role="status"
            aria-live="polite"
          >
            {translator.translatePlural(
              {
                one: "{{count}} host selected",
                other: "{{count}} hosts selected",
              },
              shownSelectedCount,
              { count: translator.formatNumber(shownSelectedCount) },
            )}
          </span>
          {/*
           * Links in the product's link colour: in the grey of a secondary
           * link, "Select all 511" and "Clear selection" read as disabled
           * text beside the bold count.
           */}
          {selectableShownCount > 0 && !areAllShownSelected && (
            <Button
              title={translator.translateTemplate("Select all {{count}}", {
                count: translator.formatNumber(selectableShownCount),
              })}
              isTitleTranslated={true}
              dataTestId="discovered-host-select-shown"
              buttonStyle={ButtonStyleType.LINK}
              buttonSize={ButtonSize.ExtraSmall}
              className="text-sm font-medium"
              disabled={props.isDisabled}
              onClick={toggleShown}
            />
          )}
          {selection.selected > 0 && (
            <Button
              title="Clear selection"
              dataTestId="discovered-host-clear-selection"
              buttonStyle={ButtonStyleType.LINK}
              buttonSize={ButtonSize.ExtraSmall}
              className="text-sm font-medium"
              disabled={props.isDisabled}
              onClick={() => {
                props.onSelectionChange(() => {
                  return {};
                });
              }}
            />
          )}
          {selection.hiddenSelected > 0 && (
            <span
              className="text-xs text-amber-700"
              data-testid="discovered-host-hidden-selection"
            >
              {translator.translatePlural(
                {
                  one: "{{count}} selected host is hidden by the filters and will not be imported.",
                  other:
                    "{{count}} selected hosts are hidden by the filters and will not be imported.",
                },
                selection.hiddenSelected,
                {
                  count: translator.formatNumber(selection.hiddenSelected),
                },
              )}
            </span>
          )}
        </div>
        {alreadyAddedCount > 0 && (
          <div className="flex-shrink-0">
            <Toggle
              title={translator.translatePlural(
                {
                  one: "Hide {{count}} already added",
                  other: "Hide {{count}} already added",
                },
                alreadyAddedCount,
                { count: translator.formatNumber(alreadyAddedCount) },
              )}
              initialValue={Boolean(query.hideAlreadyAdded)}
              value={Boolean(query.hideAlreadyAdded)}
              dataTestId="discovered-host-hide-already-added"
              onChange={(value: boolean) => {
                props.onQueryChange({ ...query, hideAlreadyAdded: value });
              }}
            />
          </div>
        )}
      </div>

      <div className="overflow-hidden rounded-lg border border-gray-200">
        <div
          className={`gap-4 border-b border-gray-200 bg-gray-50 px-3 py-2 text-xs font-medium uppercase tracking-wide text-gray-500 max-md:hidden md:grid ${
            hasVendorColumn ? HOST_GRID_WITH_VENDOR : HOST_GRID_WITHOUT_VENDOR
          }`}
          aria-hidden="true"
        >
          <span />
          <span>{translator.translateText("Host")}</span>
          {hasVendorColumn && <span>{translator.translateText("Vendor")}</span>}
          <span className="text-right">
            {translator.translateText("Status")}
          </span>
        </div>
        {shownHosts.length === 0 ? (
          <div
            className="px-4 py-10 text-center"
            data-testid="discovered-host-empty"
          >
            <p className="text-sm text-gray-500">
              {hosts.length === 0
                ? getDiscoveredHostFilterEmptyMessage(DiscoveredHostFilter.All)
                : isNarrowed &&
                    (query.search ||
                      query.hideAlreadyAdded ||
                      (query.name &&
                        query.name !== DiscoveredHostNameFilter.Any))
                  ? translator.translateText(
                      "No host matches the search and filters.",
                    )
                  : getDiscoveredHostFilterEmptyMessage(query.answered)}
            </p>
            {hosts.length > 0 && isNarrowed && (
              <div className="mt-3 flex justify-center">
                <Button
                  title="Clear filters"
                  dataTestId="discovered-host-clear-filters"
                  buttonStyle={ButtonStyleType.LINK}
                  buttonSize={ButtonSize.ExtraSmall}
                  className="text-sm font-medium"
                  onClick={clearFilters}
                />
              </div>
            )}
          </div>
        ) : (
          <ul className="divide-y divide-gray-100" role="list">
            {pageHosts.map((shown: ShownDiscoveredHost): ReactElement => {
              return (
                <DiscoveredHostRow
                  /*
                   * Scan position, not position in the filtered list - see
                   * ShownDiscoveredHost. A key that moved with the view
                   * would remount every row on every filter click.
                   */
                  key={`${shown.host.ipAddress}-${shown.scanIndex}`}
                  entry={shown.host}
                  scan={props.scan}
                  isGlobalProbe={props.isGlobalProbe}
                  hasVendorColumn={hasVendorColumn}
                  isChecked={
                    isSelectableDiscoveredHost(
                      shown.host,
                      props.selectability,
                    ) &&
                    isSelectedIpAddress({
                      selectedIpAddresses: props.selectedIpAddresses,
                      ipAddress: shown.host.ipAddress,
                    })
                  }
                  selectability={props.selectability}
                  isDisabled={Boolean(props.isDisabled)}
                  naming={props.namingPreview?.get(shown.host.ipAddress)}
                  monitors={
                    shown.host.isAlreadyRegistered
                      ? getMonitorsOfRow({
                          monitors: deviceMonitors,
                          deviceId: getRegisteredDeviceIdOf(shown.host),
                        })
                      : undefined
                  }
                  deviceNames={deviceNames}
                  onCheckedChange={(value: boolean) => {
                    props.onSelectionChange(
                      (current: Record<string, boolean>) => {
                        return {
                          ...current,
                          [shown.host.ipAddress]: value,
                        };
                      },
                    );
                  }}
                />
              );
            })}
          </ul>
        )}
      </div>

      {shownHosts.length > DISCOVERED_HOSTS_PER_PAGE && (
        <Pagination
          currentPageNumber={currentPage}
          totalItemsCount={shownHosts.length}
          itemsOnPage={DISCOVERED_HOSTS_PER_PAGE}
          onNavigateToPage={(pageNumber: number) => {
            setPage(pageNumber);
          }}
          isLoading={false}
          isError={false}
          singularLabel="Host"
          pluralLabel="Hosts"
          isCompact={true}
          dataTestId="discovered-host-pagination"
        />
      )}
    </div>
  );
};

export interface DiscoveredHostRowProps {
  entry: DiscoveredNetworkDevice;
  scan: NetworkDeviceDiscoveryScan;
  isGlobalProbe: boolean | undefined;
  // The table shows a vendor column (some host of the scan has a vendor).
  hasVendorColumn: boolean;
  isChecked: boolean;
  isDisabled: boolean;
  onCheckedChange: (value: boolean) => void;
  // What the naming rules call the host, when the project has rules.
  naming?: DeviceNamingPreviewItem | undefined;
  /*
   * The monitors of the device the host already is, when it has any (issue
   * #9509): the row says "Already monitored" and links to them.
   */
  monitors?: DeviceMonitorsSummary | undefined;
  /*
   * Which hosts that are devices already may be picked to get a monitor
   * (issue #9544); the table's own, so the row's box agrees with the counts.
   */
  selectability?: DiscoveredHostSelectability | undefined;
  /*
   * The names of the devices a host at a shared address names (issue
   * #9905), by id (lower case), as far as they were read.
   */
  deviceNames?: ReadonlyMap<string, string> | undefined;
}

const NO_DEVICE_NAMES: ReadonlyMap<string, string> = new Map<string, string>();

/*
 * The name the project's naming rules give a host (issue #6619), under its
 * address: "Will be named UN1216DRTPLR02", the rule's name beside it - or,
 * when a rule matched but could not name it, that it keeps the name
 * discovery found, and why. The line above it stays the name discovery
 * found, which the device keeps as its Discovered Name: the original and the
 * proposed name, side by side, as the issue asks.
 */
export const DiscoveredHostNamingLine: FunctionComponent<{
  naming?: DeviceNamingPreviewItem | undefined;
  ipAddress: string;
}> = (props: {
  naming?: DeviceNamingPreviewItem | undefined;
  ipAddress: string;
}): ReactElement => {
  const translator: Translator = useTranslator();
  const naming: DeviceNamingPreviewItem | undefined = props.naming;

  if (!naming) {
    return <></>;
  }

  if (naming.outcome === DeviceNamingOutcome.Named && naming.name) {
    return (
      <div
        className="mt-0.5 flex min-w-0 items-center gap-1.5 text-sm"
        data-testid={`discovered-host-rule-name-${props.ipAddress}`}
      >
        <Icon
          icon={IconProp.Pencil}
          className="h-3.5 w-3.5 flex-shrink-0 text-indigo-500"
        />
        <span className="flex-shrink-0 text-gray-500">
          {translator.translateText("Will be named")}
        </span>
        <span
          dir="ltr"
          className="truncate font-mono font-medium text-indigo-700"
          title={naming.name}
        >
          {naming.name}
        </span>
        {naming.ruleName && (
          <span className="max-sm:hidden flex-shrink-0 truncate text-xs text-gray-500 sm:inline">
            <InlineSeparator />
            {naming.ruleName}
          </span>
        )}
      </div>
    );
  }

  if (isNamingProblem(naming)) {
    return (
      <div
        className="mt-0.5 flex min-w-0 items-start gap-1.5 text-xs text-amber-700"
        data-testid={`discovered-host-rule-problem-${props.ipAddress}`}
      >
        <Icon
          icon={IconProp.Alert}
          className="mt-px h-3.5 w-3.5 flex-shrink-0"
        />
        <span>
          {translator.translateText("Keeps the name discovery found.")}{" "}
          {describeNamingProblem(naming, translator)}
        </span>
      </div>
    );
  }

  return <></>;
};

/*
 * One host. Everything the row says about a host's names comes from the
 * shared naming rules the import builds the device with, so the name beside
 * the checkbox is the name the device gets, character for character.
 */
export const DiscoveredHostRow: FunctionComponent<DiscoveredHostRowProps> = (
  props: DiscoveredHostRowProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const entry: DiscoveredNetworkDevice = props.entry;
  const scanToReview: NetworkDeviceDiscoveryScan = props.scan;
  /*
   * Ping-only hosts (snmpReachable === false) import too, with no
   * credentials and pinged by the scan's probe, rather than carrying
   * credentials they never answered to. They are badged so the reviewer
   * knows what they are agreeing to.
   */
  const isPingOnly: boolean = isPingOnlyDiscoveredHost(entry);
  /*
   * The SAME predicate every count, the select-all box and the import use,
   * so a row never offers a box no count agrees exists.
   */
  const isSelectable: boolean = isSelectableDiscoveredHost(
    entry,
    props.selectability,
  );
  const isChecked: boolean = isSelectable && props.isChecked;
  /*
   * A device already, with no monitor: its box picks it to get one (issue
   * #9544), not to be imported again.
   */
  const isAddingMonitor: boolean = isAddingMonitorToExistingHost(
    entry,
    props.selectability,
  );
  const vendor: string | undefined = getDiscoveredHostVendor(entry);
  /*
   * Why this host is listed by its address, when it is - or undefined when it
   * has a name (OneUptime issue #3916). ALL of the wording lives in Common,
   * where every sentence is unit-tested, and nothing the scanned host chose
   * is ever put into it.
   *
   * Computed HERE, before the name line, and not among the naming
   * statements that follow: those are lifted out of this file and executed
   * on their own by the App suite's DiscoveryReviewHostname tests, with only
   * the builders they use injected.
   */
  const unnamedHostExplanation: DiscoveredHostNamingExplanation | undefined =
    explainUnnamedDiscoveredHost({
      host: entry,
      scan: scanToReview,
      isGlobalProbe: props.isGlobalProbe,
      translator: translator,
    });
  /*
   * `buildDeviceName`, not the unclamped display name: this row shows the
   * name the device will ACTUALLY be created with, character for character -
   * under the scan's own naming choice, the one the import is handed, so a
   * scan set to short names shows "core-sw-01" here and creates "core-sw-01"
   * (issue #3678).
   */
  const displayName: string = buildDeviceName(entry, scanToReview);
  /*
   * What the name line would read with nothing cut off it: the winning name
   * before the short-name option and before the 80-character clamp. When the
   * two differ the line above has lost something the reviewer may need to
   * tell hosts apart, so it goes on the second line in full.
   */
  const fullName: string = getDiscoveredHostFullName(entry);
  /*
   * Re-normalised rather than read raw: this is the one place the
   * attacker-chosen bytes of a PTR record would be rendered verbatim if the
   * normalisation upstream ever stopped happening.
   */
  const normalizedDnsHostname: string | undefined = normalizeReverseDnsName(
    entry.dnsHostname,
  );
  /*
   * The two extra names, each printed at most once and never when it IS the
   * name line. A sysName and PTR record that disagree both appear, whatever
   * the scan's naming choice: shortening the name line must not be what
   * hides a stale reverse zone.
   */
  const secondaryFullName: string | undefined =
    fullName !== displayName ? fullName : undefined;
  const secondaryDnsHostname: string | undefined =
    normalizedDnsHostname &&
    normalizedDnsHostname !== displayName &&
    normalizedDnsHostname !== secondaryFullName
      ? normalizedDnsHostname
      : undefined;
  /*
   * Whether the name line is a NetBIOS name (issues #3677, #4518), asked of
   * the naming rule itself so the hint can never disagree with the name.
   */
  const isNamedByNetbios: boolean =
    getDiscoveredHostNameSource(entry) === DeviceNameSource.NetbiosName;
  return (
    <li
      className={`flex flex-col gap-2 px-3 py-3 md:grid md:items-start md:gap-4 ${
        props.hasVendorColumn ? HOST_GRID_WITH_VENDOR : HOST_GRID_WITHOUT_VENDOR
      } ${entry.isAlreadyRegistered ? "bg-gray-50/60" : ""}`}
      data-testid={`discovered-host-row-${entry.ipAddress}`}
    >
      <div className="flex min-w-0 items-start gap-3 md:contents">
        <div className="pt-0.5">
          <CheckboxElement
            dataTestId={`discovered-device-checkbox-${entry.ipAddress}`}
            /*
             * initialValue as well as value: CheckboxElement seeds its own
             * state from initialValue and only reconciles value in a passive
             * effect, so without this a row mounts unticked and corrects
             * itself a frame later.
             */
            initialValue={isChecked}
            value={isChecked}
            disabled={!isSelectable || props.isDisabled}
            ariaLabel={translator.translateTemplate(
              isAddingMonitor
                ? "Add a monitor to {{name}} ({{address}})"
                : "Import {{name}} ({{address}})",
              {
                name: displayName,
                address: entry.ipAddress || translatableTerm("no address"),
              },
            )}
            isAriaLabelTranslated={true}
            /*
             * In English, marked so the extractor finds them: the checkbox
             * draws its hover text in the reader's language.
             */
            hoverText={
              isAddingMonitor
                ? translationKey(
                    "Already added, with no monitor. Select it to give it one.",
                  )
                : entry.isAlreadyRegistered
                  ? translationKey("Already added as a Network Device.")
                  : entry.ipAddress
                    ? undefined
                    : translationKey(
                        "This host reported no address, so it cannot be imported.",
                      )
            }
            onChange={(value: boolean) => {
              props.onCheckedChange(value);
            }}
          />
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-1.5">
            <div
              className={`truncate text-sm font-medium ${
                entry.isAlreadyRegistered ? "text-gray-500" : "text-gray-900"
              }`}
              title={displayName}
            >
              {displayName}
            </div>
            {unnamedHostExplanation && (
              <Fragment>
                <span className="flex-shrink-0 text-xs text-gray-500">
                  {unnamedHostExplanation.label}
                </span>
                <InfoTooltip
                  label={translator.translateTemplate(
                    "why {{address}} has no name",
                    { address: entry.ipAddress },
                  )}
                  text={unnamedHostExplanation.text}
                  dataTestId={`discovered-device-unnamed-${entry.ipAddress}`}
                />
              </Fragment>
            )}
          </div>
          <div className="truncate text-sm text-gray-500">
            {entry.ipAddress}
            {isNamedByNetbios && (
              <span
                className="text-gray-500"
                title={translator.translateText(
                  "The Windows computer name this host reported for itself over NetBIOS. A host's own name is used ahead of its reverse-DNS name.",
                )}
              >
                <InlineSeparator />
                {translator.translateText("NetBIOS name")}
              </span>
            )}
            {secondaryFullName && (
              <span className="text-gray-500">
                <InlineSeparator />
                {secondaryFullName}
              </span>
            )}
            {secondaryDnsHostname && (
              <span className="text-gray-500">
                <InlineSeparator />
                {secondaryDnsHostname}
              </span>
            )}
          </div>
          <DiscoveredHostNamingLine
            naming={props.naming}
            ipAddress={entry.ipAddress}
          />
          {/*
           * At an address more than one device has: which of them the host
           * is and why, or why the scan's probe cannot tell (issue #9905).
           */}
          <DiscoveredHostSharedAddressLine
            host={entry}
            deviceNames={props.deviceNames || NO_DEVICE_NAMES}
          />
        </div>
      </div>
      {props.hasVendorColumn && (
        /*
         * On a phone the vendor and the badges sit under the name, indented
         * to start where the name starts: the box's column (28px) and the
         * gap after it (12px).
         */
        <div className="min-w-0 pl-10 md:pl-0">
          {vendor ? (
            <div
              className="truncate text-sm text-gray-700"
              data-testid={`discovered-host-vendor-${entry.ipAddress}`}
            >
              {vendor}
            </div>
          ) : (
            <></>
          )}
          {entry.sysDescr ? (
            /*
             * Under the vendor, the small print; with no vendor to put it
             * under, the description is the cell's one line, and reads as
             * one rather than as a faint footnote to nothing.
             */
            <div
              className={`truncate ${
                vendor ? "text-xs text-gray-500" : "text-sm text-gray-600"
              }`}
              title={entry.sysDescr}
            >
              {entry.sysDescr}
            </div>
          ) : !vendor ? (
            <div className="max-md:hidden md:block">
              <TableEmptyValue />
            </div>
          ) : (
            <></>
          )}
        </div>
      )}
      <div className="flex flex-wrap items-center gap-2 pl-10 md:justify-end md:pl-0">
        {isPingOnly ? (
          <Pill
            text="No SNMP"
            tone={PillTone.Neutral}
            tooltip="Responds to ping only. Imports as a device pinged by the scan's probe, with no SNMP credentials — add them later for interfaces and inventory."
            className="flex-shrink-0"
          />
        ) : (
          <></>
        )}
        {entry.isAlreadyRegistered &&
          (props.monitors ? (
            /*
             * Monitored already: said, with the way to its monitor, so
             * nobody looks for another way to give it a second one.
             */
            <Fragment>
              <Pill
                text="Already monitored"
                tone={PillTone.Success}
                className="flex-shrink-0"
                dataTestId={`discovered-host-monitored-${entry.ipAddress}`}
              />
              <DeviceMonitorsLink
                summary={props.monitors}
                className="max-w-[12rem] text-xs"
                dataTestId={`discovered-host-monitor-link-${entry.ipAddress}`}
              />
            </Fragment>
          ) : (
            <Fragment>
              <Pill
                text="Already added"
                tone={PillTone.Neutral}
                className="flex-shrink-0"
              />
              {/*
               * Picked to get a monitor (issue #9544): said where the
               * row's state is, so the tick reads as what it does.
               */}
              {isAddingMonitor && isChecked && (
                <Pill
                  text="Gets a monitor"
                  tone={PillTone.Info}
                  className="flex-shrink-0"
                  dataTestId={`discovered-host-gets-monitor-${entry.ipAddress}`}
                />
              )}
            </Fragment>
          ))}
      </div>
    </li>
  );
};

export default DiscoveredHostTable;
