import { DiscoveredNetworkDevice } from "Common/Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import { formatReaderCount } from "Common/Types/DateLanguage";
import {
  isImportableDiscoveredHost,
  isPingOnlyDiscoveredHost as isPingOnlyDiscoveredHostForImport,
} from "Common/Utils/NetworkDiscovery/DiscoveryImportEligibility";
import { normalizeDiscoveredHosts } from "Common/Utils/NetworkDiscovery/DiscoveredHostUtil";
import {
  DiscoveredHostNaming,
  getDiscoveredHostDisplayName,
  getDiscoveredHostFullName,
  getDiscoveredHostNameSource,
} from "Common/Utils/NetworkDiscovery/DiscoveredDeviceBuilder";
import { normalizeReverseDnsName } from "Common/Utils/NetworkDiscovery/ReverseDnsNameUtil";
import ScanTargetUtil from "Common/Utils/NetworkDiscovery/ScanTargetUtil";
import SnmpVendorTemplateUtil from "Common/Types/Monitor/SnmpMonitor/SnmpVendorTemplate";
import { DeviceNameSource } from "Common/Types/NetworkDevice/DeviceNameSource";
import {
  getGlobalTranslator,
  translateTemplate,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * Normalisation moved to Common so the server-side auto-import rule engine
 * reads the jsonb through the same cleanup as this dialog. Re-exported here
 * so the page and the tests keep one import site.
 */
export { normalizeDiscoveredHosts };

/*
 * Splitting one scan's results into the two groups an operator actually
 * reviews separately: hosts that answered SNMP, and hosts that only answered
 * ping.
 *
 * The Review Discovered Devices dialog used to render every responding host in
 * one list with everything pre-checked. That is fine for a lab /24 and
 * unusable at the size real sweeps come back at — issue #3322 reports 2,890
 * ICMP-only hosts and 2,866 SNMP hosts in a single scan, mixed together, with
 * no way to import one group without scrolling the other and unchecking it by
 * hand. The two groups are also not interchangeable: an SNMP host imports
 * carrying the scan's credentials and is walked for inventory, a ping-only
 * host imports with none and is pinged by the scan's probe until somebody
 * adds some (see DiscoveryImportEligibility) — so "import the switches now,
 * deal with the endpoints later" is the normal thing to want, not an edge
 * case.
 *
 * Kept react-free and out of the page component for the usual reason: the App
 * test suite runs in a plain Node environment with no renderer, so rules left
 * inside a `.tsx` are effectively untestable — and every failure mode here
 * (a filter that shows the wrong group, a count badge that disagrees with the
 * list under it, an import that quietly includes hosts the operator filtered
 * away) renders perfectly while being wrong.
 */

export enum DiscoveredHostFilter {
  // Everything the sweep found alive — the pre-#3322 behaviour, still default.
  All = "All",
  // Answered SNMP: imports with the scan's credentials, walked for inventory.
  Snmp = "Snmp",
  // Answered ping only: imports with no credentials, pinged by the probe.
  NoSnmp = "NoSnmp",
}

/*
 * The second way a reviewer narrows a scan: by whether the host has a name
 * at all (OneUptime issue #4813). The customer asked for four overlapping
 * filters - has a hostname, has none, has a DNS name, address only - for
 * one decision: "import the hosts I can tell apart, leave the anonymous
 * ones". A host can carry a Windows name AND a DNS name, so the four
 * overlapped and still had to be read together. One facet answers the
 * decision; each row says where its name came from (its own name over SNMP
 * or NetBIOS, or its DNS name), and the search finds any of them.
 */
export enum DiscoveredHostNameFilter {
  // Every host.
  Any = "Any",
  // Named by something other than its address: SNMP, NetBIOS or DNS.
  Named = "Named",
  // Nothing named it: it imports under its address.
  AddressOnly = "AddressOnly",
}

/*
 * Everything that decides which hosts the dialog shows - and so which ticked
 * hosts Import brings in. The bare DiscoveredHostFilter every caller used to
 * pass still works: it is this query with only `answered` set.
 */
export interface DiscoveredHostQuery {
  answered: DiscoveredHostFilter;
  name?: DiscoveredHostNameFilter | undefined;
  /*
   * Text to find in a host's name, DNS name, address, vendor or
   * description - or, when it is a subnet or an octet range such as
   * 10.48.11.0/24 or 10.48.11-12.0-255, the hosts whose address is in it.
   */
  search?: string | undefined;
  // Leave out hosts that are already devices.
  hideAlreadyAdded?: boolean | undefined;
  /*
   * How the scan names its hosts, so a search matches the name the row
   * shows (a short name, when the scan asks for short names).
   */
  naming?: DiscoveredHostNaming | undefined;
}

export type DiscoveredHostFilterInput =
  | DiscoveredHostFilter
  | DiscoveredHostQuery;

export function toDiscoveredHostQuery(
  filter: DiscoveredHostFilterInput | null | undefined,
): DiscoveredHostQuery {
  if (filter && typeof filter === "object") {
    return filter;
  }

  return {
    answered: typeof filter === "string" ? filter : DiscoveredHostFilter.All,
  };
}

/*
 * True when something other than the host's address names it. The name the
 * dialog shows is the one its device gets, so a host "named" here is one
 * whose device will not be called by its IP address.
 */
export function isNamedDiscoveredHost(
  host: DiscoveredNetworkDevice | null | undefined,
): boolean {
  if (!host) {
    return false;
  }

  const source: DeviceNameSource | undefined =
    getDiscoveredHostNameSource(host);

  return Boolean(source && source !== DeviceNameSource.Address);
}

export function matchesDiscoveredHostNameFilter(data: {
  host: DiscoveredNetworkDevice;
  name: DiscoveredHostNameFilter | null | undefined;
}): boolean {
  if (data.name === DiscoveredHostNameFilter.Named) {
    return isNamedDiscoveredHost(data.host);
  }

  if (data.name === DiscoveredHostNameFilter.AddressOnly) {
    return !isNamedDiscoveredHost(data.host);
  }

  return true;
}

/*
 * Who makes a host, as the vendor templates tell it from its sysObjectID and
 * sysDescr (a UniFi access point that answers with Net-SNMP's arc is
 * Ubiquiti's) - the same answer the device's own page gives once it is
 * imported. Undefined for a host that answered ping only, or a vendor the
 * catalog does not name.
 */
export function getDiscoveredHostVendor(
  host: DiscoveredNetworkDevice | null | undefined,
): string | undefined {
  const sysObjectId: string =
    typeof host?.sysObjectId === "string" ? host.sysObjectId.trim() : "";

  if (!sysObjectId) {
    return undefined;
  }

  return SnmpVendorTemplateUtil.getVendorName({
    sysObjectId: sysObjectId,
    sysDescr: typeof host?.sysDescr === "string" ? host.sysDescr : undefined,
  });
}

/*
 * Everything a search can find a host by, lower-cased and joined: the name
 * its row shows, the full name that was shortened, its DNS name, its
 * address, its vendor and its description. Worked out once per host by the
 * dialog, so typing in the search box never re-runs the naming rules over a
 * whole scan per keystroke.
 */
const SEARCH_TEXT_CACHE: WeakMap<
  DiscoveredNetworkDevice,
  { short?: string | undefined; full?: string | undefined }
> = new WeakMap();

export function getDiscoveredHostSearchText(
  host: DiscoveredNetworkDevice,
  naming?: DiscoveredHostNaming | undefined,
): string {
  /*
   * Cached per host object and naming choice: the dialog's hosts are read
   * once per review, and a scan of thousands is searched on every keystroke.
   */
  const isShort: boolean = naming?.useShortDeviceNames === true;
  const cached: { short?: string | undefined; full?: string | undefined } =
    (host && typeof host === "object" && SEARCH_TEXT_CACHE.get(host)) || {};
  const cachedText: string | undefined = isShort ? cached.short : cached.full;

  if (cachedText !== undefined) {
    return cachedText;
  }

  const text: string = buildDiscoveredHostSearchText(host, naming);

  if (host && typeof host === "object") {
    SEARCH_TEXT_CACHE.set(
      host,
      isShort ? { ...cached, short: text } : { ...cached, full: text },
    );
  }

  return text;
}

function buildDiscoveredHostSearchText(
  host: DiscoveredNetworkDevice,
  naming?: DiscoveredHostNaming | undefined,
): string {
  const parts: Array<string> = [
    String(host.ipAddress ?? ""),
    getDiscoveredHostDisplayName(host, naming || {}),
    getDiscoveredHostFullName(host),
    normalizeReverseDnsName(host.dnsHostname) || "",
    getDiscoveredHostVendor(host) || "",
    typeof host.sysDescr === "string" ? host.sysDescr : "",
  ];

  return parts.join("\n").toLowerCase();
}

/*
 * The search as a range of addresses, when it reads as one: a subnet in
 * CIDR notation or an octet range, the two notations a scan target takes.
 * A bare address does not - "10.48.11.3" is someone part-way through typing
 * 10.48.11.31, and must keep matching it - and neither does a hostname with
 * dashes in it, which never parses as a target.
 */
export function readSearchAsAddressRange(search: string): string | null {
  const text: string = search.trim();

  if (!text || !(text.includes("/") || text.includes("-"))) {
    return null;
  }

  return ScanTargetUtil.isValid(text) ? text : null;
}

export function matchesDiscoveredHostSearch(data: {
  host: DiscoveredNetworkDevice;
  search: string | null | undefined;
  naming?: DiscoveredHostNaming | undefined;
  // The host's search text, when the caller worked it out already.
  searchText?: string | undefined;
}): boolean {
  const search: string = (data.search || "").trim();

  if (!search) {
    return true;
  }

  const range: string | null = readSearchAsAddressRange(search);

  if (range) {
    return ScanTargetUtil.contains(range, String(data.host.ipAddress ?? ""));
  }

  const haystack: string =
    data.searchText ?? getDiscoveredHostSearchText(data.host, data.naming);

  return haystack.includes(search.toLowerCase());
}

/** Group sizes for the filter badges. */
export interface DiscoveredHostCounts {
  all: number;
  snmp: number;
  noSnmp: number;
}

/** One button in the dialog's filter row. */
export interface DiscoveredHostFilterOption {
  // Already carries the group size, e.g. "SNMP (2,866)".
  label: string;
  value: DiscoveredHostFilter;
  count: number;
}

/**
 * True when the host answered ping but not SNMP — the "No SNMP" badge group.
 *
 * Phrased through the shared import predicate rather than by reading
 * `snmpReachable` again so the filter can never disagree with the import: the
 * group a host is shown under and the credentials it is imported with are the
 * same decision, made once. (It used to compare the imported monitoring
 * method; every host imports as a Probe device now, so the method no longer
 * tells the two groups apart and the predicate is the seam instead.)
 */
export function isPingOnlyDiscoveredHost(
  host: DiscoveredNetworkDevice,
): boolean {
  return isPingOnlyDiscoveredHostForImport(host);
}

export function matchesDiscoveredHostFilter(data: {
  host: DiscoveredNetworkDevice;
  filter: DiscoveredHostFilterInput;
  // The host's search text, when the caller worked it out already.
  searchText?: string | undefined;
}): boolean {
  const query: DiscoveredHostQuery = toDiscoveredHostQuery(data.filter);

  if (query.hideAlreadyAdded && data.host?.isAlreadyRegistered) {
    return false;
  }

  if (!matchesDiscoveredHostNameFilter({ host: data.host, name: query.name })) {
    return false;
  }

  if (
    !matchesDiscoveredHostSearch({
      host: data.host,
      search: query.search,
      naming: query.naming,
      searchText: data.searchText,
    })
  ) {
    return false;
  }

  return matchesDiscoveredHostAnswered({
    host: data.host,
    answered: query.answered,
  });
}

// The SNMP / No SNMP facet on its own: whether the host answered SNMP.
export function matchesDiscoveredHostAnswered(data: {
  host: DiscoveredNetworkDevice;
  answered: DiscoveredHostFilter;
}): boolean {
  const isPingOnly: boolean = isPingOnlyDiscoveredHost(data.host);

  if (data.answered === DiscoveredHostFilter.NoSnmp) {
    return isPingOnly;
  }

  if (data.answered === DiscoveredHostFilter.Snmp) {
    return !isPingOnly;
  }

  /*
   * All, and anything unrecognised. The page casts into the enum
   * (`value as DiscoveredHostFilter`), so nothing at runtime rejects a value
   * outside the three — a persisted preference or a URL parameter is one
   * change away from supplying one. Falling through to "show everything" is
   * the only safe default: the label and empty-message helpers already fall
   * through to the All wording, so any other fall-through would produce a
   * dialog headed "All" that had silently hidden a whole group, which is the
   * exact confusion #3322 was filed about.
   */
  return true;
}

/**
 * True when this address carries a tick of its own.
 *
 * `hasOwnProperty` rather than a bare index, because the address is a
 * probe-supplied string used verbatim as an object key: a host reporting its
 * address as "constructor" or "toString" finds a truthy function on
 * `Object.prototype` and imports itself without anyone ever ticking it. A host
 * whose address spells "__proto__" cannot be ticked at all — assigning that
 * key on an object literal runs the prototype setter and stores nothing — so
 * it now stays out of the import instead of walking into it.
 */
export function isSelectedIpAddress(data: {
  selectedIpAddresses: Record<string, boolean>;
  ipAddress: string;
}): boolean {
  return (
    Object.prototype.hasOwnProperty.call(
      data.selectedIpAddresses,
      data.ipAddress,
    ) && Boolean(data.selectedIpAddresses[data.ipAddress])
  );
}

/**
 * The hosts the dialog should render, in scan order.
 *
 * Order is preserved deliberately: the probe reports hosts in address order,
 * and re-sorting would move rows under the operator's cursor every time the
 * filter changed.
 */
export function filterDiscoveredHosts(data: {
  hosts: Array<DiscoveredNetworkDevice>;
  filter: DiscoveredHostFilterInput;
}): Array<DiscoveredNetworkDevice> {
  return data.hosts.filter((host: DiscoveredNetworkDevice) => {
    return matchesDiscoveredHostFilter({ host: host, filter: data.filter });
  });
}

/**
 * A host paired with where it sits in the UNFILTERED scan.
 *
 * The dialog keys its rows by address plus position. Taking that position from
 * the filtered array moves it every time the filter changes, which changes the
 * key, which makes React unmount and remount the row — and `CheckboxElement`
 * seeds its checked state from `initialValue` and only reconciles `value` in a
 * passive effect, so a remounted row paints UNCHECKED for a frame. On a
 * thousands-of-hosts scan the whole selection appears to blank out and snap
 * back on every filter click, in a dialog whose entire job is deciding what is
 * ticked. Scan position does not move when the filter changes, so it is what
 * the key has to be built from.
 */
export interface ShownDiscoveredHost {
  host: DiscoveredNetworkDevice;
  /** Index in the unfiltered scan — stable across filter changes. */
  scanIndex: number;
}

/**
 * The rows to render, each carrying its stable identity.
 *
 * Same order and same membership as `filterDiscoveredHosts`; this is that
 * function plus the position the caller needs for a React key.
 */
export function getShownDiscoveredHosts(data: {
  hosts: Array<DiscoveredNetworkDevice>;
  filter: DiscoveredHostFilterInput;
}): Array<ShownDiscoveredHost> {
  const shown: Array<ShownDiscoveredHost> = [];

  data.hosts.forEach((host: DiscoveredNetworkDevice, scanIndex: number) => {
    if (matchesDiscoveredHostFilter({ host: host, filter: data.filter })) {
      shown.push({ host: host, scanIndex: scanIndex });
    }
  });

  return shown;
}

/**
 * Group sizes, computed from the UNFILTERED list.
 *
 * Same reasoning as the recommendations tiles: the badges are what the
 * operator clicks to change the filter, so deriving them from the filtered
 * list would make every badge except the active one read zero.
 *
 * Already-registered hosts are counted. The badge answers "how big is this
 * group", which is how the number is checked against the probe's own ICMP/SNMP
 * tallies; excluding rows for a reason the badge cannot show would just make
 * the two disagree.
 */
export function countDiscoveredHosts(
  hosts: Array<DiscoveredNetworkDevice>,
): DiscoveredHostCounts {
  const counts: DiscoveredHostCounts = {
    all: hosts.length,
    snmp: 0,
    noSnmp: 0,
  };

  for (const host of hosts) {
    if (isPingOnlyDiscoveredHost(host)) {
      counts.noSnmp = counts.noSnmp + 1;
    } else {
      counts.snmp = counts.snmp + 1;
    }
  }

  return counts;
}

/*
 * The hosts a facet's buttons count: every host the REST of the view lets
 * through - the other facet, the search, the already-added switch - so a
 * button says how many hosts pressing it would show. A facet never narrows
 * its own counts, which is what keeps every button but the pressed one from
 * reading zero (the reason the counts were taken off the whole scan when
 * the dialog had one facet and no search).
 */
export function getHostsCountedByFacet(data: {
  hosts: Array<DiscoveredNetworkDevice>;
  query: DiscoveredHostQuery;
  facet: "answered" | "name";
}): Array<DiscoveredNetworkDevice> {
  const query: DiscoveredHostQuery =
    data.facet === "answered"
      ? { ...data.query, answered: DiscoveredHostFilter.All }
      : { ...data.query, name: DiscoveredHostNameFilter.Any };

  return filterDiscoveredHosts({ hosts: data.hosts, filter: query });
}

export interface DiscoveredHostNameCounts {
  all: number;
  named: number;
  addressOnly: number;
}

export function countDiscoveredHostsByName(
  hosts: Array<DiscoveredNetworkDevice>,
): DiscoveredHostNameCounts {
  const counts: DiscoveredHostNameCounts = {
    all: hosts.length,
    named: 0,
    addressOnly: 0,
  };

  for (const host of hosts) {
    if (isNamedDiscoveredHost(host)) {
      counts.named = counts.named + 1;
    } else {
      counts.addressOnly = counts.addressOnly + 1;
    }
  }

  return counts;
}

// The name facet's buttons, in English: looked up where they are drawn.
export function getDiscoveredHostNameFilterLabel(
  filter: DiscoveredHostNameFilter,
): string {
  if (filter === DiscoveredHostNameFilter.Named) {
    return translationKey("Named");
  }

  if (filter === DiscoveredHostNameFilter.AddressOnly) {
    return translationKey("Address only");
  }

  return translationKey("All");
}

export interface DiscoveredHostNameFilterOption {
  label: string;
  value: DiscoveredHostNameFilter;
  count: number;
}

export function getDiscoveredHostNameFilterOptions(
  hosts: Array<DiscoveredNetworkDevice>,
  translator: Translator = getGlobalTranslator(),
): Array<DiscoveredHostNameFilterOption> {
  const counts: DiscoveredHostNameCounts = countDiscoveredHostsByName(hosts);

  const countByFilter: Record<DiscoveredHostNameFilter, number> = {
    [DiscoveredHostNameFilter.Any]: counts.all,
    [DiscoveredHostNameFilter.Named]: counts.named,
    [DiscoveredHostNameFilter.AddressOnly]: counts.addressOnly,
  };

  return [
    DiscoveredHostNameFilter.Any,
    DiscoveredHostNameFilter.Named,
    DiscoveredHostNameFilter.AddressOnly,
  ].map((filter: DiscoveredHostNameFilter) => {
    const count: number = countByFilter[filter];

    return {
      label: `${translator.translateTerm(
        getDiscoveredHostNameFilterLabel(filter),
      )} (${formatReaderCount(count)})`,
      value: filter,
      count: count,
    };
  });
}

/*
 * Whether the view narrows the scan at all beyond the SNMP / No SNMP facet -
 * the case where an empty list is the reader's filters, not the scan, and
 * the dialog offers to clear them.
 */
export function isDiscoveredHostQueryNarrowed(
  query: DiscoveredHostQuery,
): boolean {
  return Boolean(
    (query.search || "").trim() ||
      (query.name && query.name !== DiscoveredHostNameFilter.Any) ||
      query.hideAlreadyAdded ||
      query.answered !== DiscoveredHostFilter.All,
  );
}

/*
 * How many hosts are ticked across the whole scan, shown or not, and how
 * many of those the view hides: "514 selected - 34 hidden by your filters
 * will not be imported" is how a reviewer learns that Import brings in what
 * they can see.
 */
export function countSelectedDiscoveredHosts(data: {
  hosts: Array<DiscoveredNetworkDevice>;
  filter: DiscoveredHostFilterInput;
  selectedIpAddresses: Record<string, boolean>;
  selectability?: DiscoveredHostSelectability | undefined;
}): { selected: number; hiddenSelected: number } {
  const selected: number = getDiscoveredHostsToImport({
    hosts: data.hosts,
    filter: DiscoveredHostFilter.All,
    selectedIpAddresses: data.selectedIpAddresses,
    selectability: data.selectability,
  }).length;

  const shownSelected: number = getDiscoveredHostsToImport({
    hosts: data.hosts,
    filter: data.filter,
    selectedIpAddresses: data.selectedIpAddresses,
    selectability: data.selectability,
  }).length;

  return {
    selected: selected,
    hiddenSelected: Math.max(0, selected - shownSelected),
  };
}

/**
 * How a group is named in prose — and, critically, on the row badge.
 *
 * "No SNMP" is the exact wording already on the per-row pill, so the filter
 * button and the thing it filters for read as the same word rather than as two
 * near-synonyms the operator has to connect.
 */
export function getDiscoveredHostFilterLabel(
  filter: DiscoveredHostFilter,
): string {
  /*
   * English, and declared as translation keys: the filter row looks each
   * one up in the reader's language where it renders it (see
   * getDiscoveredHostFilterOptions).
   */
  if (filter === DiscoveredHostFilter.Snmp) {
    return translationKey("SNMP");
  }

  if (filter === DiscoveredHostFilter.NoSnmp) {
    return translationKey("No SNMP");
  }

  return translationKey("All");
}

/**
 * What to say when a group has nothing in it.
 *
 * A separate function rather than `No ${getDiscoveredHostFilterLabel(f)} hosts`
 * because that label is a noun phrase built for a button — and for the No SNMP
 * group it already starts with "No", so the sentence frame's own "No " collided
 * with it and the dialog read "No No SNMP hosts in this scan." A group of zero
 * is one click away on any all-SNMP sweep, so that sentence is not a rare path.
 *
 * The two group messages are phrased positively for the same reason: "every
 * host answered SNMP" tells the operator what the sweep found, where "no
 * ping-only hosts" only tells them what it did not.
 */
export function getDiscoveredHostFilterEmptyMessage(
  filter: DiscoveredHostFilter,
): string {
  if (filter === DiscoveredHostFilter.Snmp) {
    return translateTemplate("No host in this scan answered SNMP.");
  }

  if (filter === DiscoveredHostFilter.NoSnmp) {
    return translateTemplate("Every host in this scan answered SNMP.");
  }

  return translateTemplate("This scan did not find any responding hosts.");
}

/**
 * The filter row, counts included.
 *
 * The count is in the label rather than in a badge because a group of zero has
 * to render its zero: "SNMP (0)" is the answer to "did this sweep find any
 * switches at all", and a badge that hides zeroes would leave that button
 * looking identical to one with results behind it.
 *
 * Thousands separators for the reason #3322 exists — at four digits, 2866 and
 * 2,866 are not equally easy to check against the probe's own tally.
 *
 * The group's name is looked up in the reader's language under its own label
 * — the key the row's "No SNMP" pill is looked up under — so the button and
 * the pill it filters to read alike in every language, not only in English.
 * FilterButtons cannot do that lookup itself: it looks up the whole label,
 * and no locale has a key for "No SNMP (2,890)". The page hands in the
 * translator it renders the pill with; the default is the global one, which
 * answers in English where no translation is set up.
 */
export function getDiscoveredHostFilterOptions(
  hosts: Array<DiscoveredNetworkDevice>,
  translator: Translator = getGlobalTranslator(),
): Array<DiscoveredHostFilterOption> {
  const counts: DiscoveredHostCounts = countDiscoveredHosts(hosts);

  const countByFilter: Record<DiscoveredHostFilter, number> = {
    [DiscoveredHostFilter.All]: counts.all,
    [DiscoveredHostFilter.Snmp]: counts.snmp,
    [DiscoveredHostFilter.NoSnmp]: counts.noSnmp,
  };

  return [
    DiscoveredHostFilter.All,
    DiscoveredHostFilter.Snmp,
    DiscoveredHostFilter.NoSnmp,
  ].map((filter: DiscoveredHostFilter) => {
    const count: number = countByFilter[filter];

    return {
      label: `${translator.translateTerm(
        getDiscoveredHostFilterLabel(filter),
      )} (${formatReaderCount(count)})`,
      value: filter,
      count: count,
    };
  });
}

/*
 * Whether a host that is already a device can be picked, and which of them
 * (OneUptime issue #9544). Review Results lets a device that was added with
 * no monitor ("Status only") be picked again, to give it one: the import
 * finds the device at its address and makes the template's monitor for it,
 * under the same duplicate rule as every other path. A device that already
 * has a monitor ("Already monitored") is never offered.
 *
 * By the device the host is, never by its address (issue #9677): two sites
 * can each have a 10.0.0.5, and another site's device having a monitor says
 * nothing of this one's. A host whose device the server could not name -
 * the devices at its address cannot be told apart from the scan's probe -
 * is never offered: whose monitor it would get is not known.
 *
 * Left out, a host that is already a device cannot be picked - as before -
 * so a caller that knows nothing of the devices' monitors offers none of
 * them.
 */
export interface DiscoveredHostSelectability {
  /*
   * The devices (by id, lower-cased) that have a monitor, once they are
   * read. Unset while they are not known: no device is offered until then.
   * Empty when the read failed: every device is offered, and the server's
   * duplicate rule still keeps each to one monitor of a kind.
   */
  monitoredDeviceIds?: ReadonlySet<string> | undefined;
}

/**
 * True when this row's checkbox can be ticked at all.
 *
 * A host with no address cannot be imported (the address is the device's
 * hostname AND the selection key). One already registered has nothing left
 * to import - unless the selectability says its device has no monitor, and
 * it is picked to get one (issue #9544).
 */
export function isSelectableDiscoveredHost(
  host: DiscoveredNetworkDevice | null | undefined,
  selectability?: DiscoveredHostSelectability | undefined,
): boolean {
  if (!host) {
    return false;
  }

  /*
   * Trimmed, so a whitespace-only address is refused the same way an empty
   * one is. normalizeDiscoveredHosts already trims, but this predicate is
   * exported and called on raw rows too, and "selectable" disagreeing with
   * itself depending on which list you came through is the class of bug the
   * whole module is arranged to avoid.
   */
  const address: string = String(host.ipAddress ?? "").trim();

  if (!address || !isImportableDiscoveredHost(host)) {
    return false;
  }

  if (!host.isAlreadyRegistered) {
    return true;
  }

  const deviceId: string = getRegisteredDeviceIdOf(host);
  const monitoredDeviceIds: ReadonlySet<string> | undefined =
    selectability?.monitoredDeviceIds;

  return (
    Boolean(deviceId) &&
    Boolean(monitoredDeviceIds) &&
    !monitoredDeviceIds!.has(deviceId)
  );
}

/*
 * The device a host already is, as the server named it (lower-cased), or
 * empty: not a device, or one of devices its scan's probe cannot tell apart.
 */
export function getRegisteredDeviceIdOf(
  host: DiscoveredNetworkDevice | null | undefined,
): string {
  if (!host?.isAlreadyRegistered) {
    return "";
  }

  const deviceId: unknown = host.registeredDeviceId;

  return typeof deviceId === "string" ? deviceId.trim().toLowerCase() : "";
}

/*
 * True when the host is picked to get a monitor rather than be imported: a
 * device already, with none (issue #9544).
 */
export function isAddingMonitorToExistingHost(
  host: DiscoveredNetworkDevice | null | undefined,
  selectability?: DiscoveredHostSelectability | undefined,
): boolean {
  return Boolean(
    host?.isAlreadyRegistered &&
      isSelectableDiscoveredHost(host, selectability),
  );
}

/*
 * The devices the scan's hosts already are, each once and in order: the ones
 * whose monitors are read to know which of them can be picked to get one
 * (issue #9544). By the device each host is (issue #9677): two sites' devices
 * at one address are two devices, with monitors of their own.
 */
export function getAlreadyAddedDeviceIds(
  hosts: Array<DiscoveredNetworkDevice>,
): Array<string> {
  const deviceIds: Set<string> = new Set();

  for (const host of hosts) {
    const deviceId: string = getRegisteredDeviceIdOf(host);

    if (deviceId) {
      deviceIds.add(deviceId);
    }
  }

  return Array.from(deviceIds).sort();
}

/**
 * The scan's hosts with the ones imported during this sitting flipped to
 * already-registered.
 *
 * The server refreshes `isAlreadyRegistered` when a review opens. Imports
 * made after that read are overlaid here so another batch in the same dialog
 * cannot create a second Network Device for the same address.
 *
 * That was survivable when one press imported everything and closed the
 * dialog. Importing group by group is now the intended flow (#3322), which
 * means coming back to a list that still contains what you just imported is
 * the normal case rather than the odd one, so the page overlays what it knows.
 *
 * Returns copies; the scan's own array is left alone so nothing depends on
 * mutation order.
 *
 * With the device the import created or found for each host (issue #9677),
 * the host names it too, unless the scan already did: its monitors are read
 * by that device, and a device that got none can be picked to get one.
 */
export function markDiscoveredHostsAsRegistered(data: {
  hosts: Array<DiscoveredNetworkDevice>;
  importedIpAddresses: Set<string>;
  importedDeviceIds?: ReadonlyMap<string, string> | undefined;
}): Array<DiscoveredNetworkDevice> {
  if (data.importedIpAddresses.size === 0) {
    return data.hosts;
  }

  return data.hosts.map((host: DiscoveredNetworkDevice) => {
    /*
     * Stringified: object keys are strings, so a numeric address is recorded
     * as "10" on the way in and would never match `has(10)` on the way out —
     * leaving an imported host looking importable for ever.
     */
    const address: string = String(host?.ipAddress ?? "");

    if (!data.importedIpAddresses.has(address)) {
      return host;
    }

    const deviceId: string | undefined =
      host.registeredDeviceId || data.importedDeviceIds?.get(address);

    return {
      ...host,
      isAlreadyRegistered: true,
      ...(deviceId ? { registeredDeviceId: deviceId } : {}),
    };
  });
}

/*
 * Where the page remembers what it has imported, keyed by scan.
 *
 * Keyed rather than a bare set for two reasons, both of which are real:
 *
 *   - An import of 2,866 hosts is thousands of sequential creates and runs for
 *     minutes. Nothing stops the operator closing the dialog and opening a
 *     different scan meanwhile, and a bare set written when that run finally
 *     lands would mark the OTHER scan's same-addressed hosts "Already added" —
 *     disabled, unticked, silently skipped by Import.
 *   - A successful refresh replaces only that scan's record with current
 *     inventory state. Until then the record preserves what we know was
 *     imported, including imports that finish during the refresh.
 *
 * A plain Record of arrays rather than a Map of Sets so the value stays
 * JSON-shaped: it is React state, it gets compared and asserted on, and
 * neither of those is pleasant with nested Maps.
 */
export type ImportedIpAddressesByScanId = Record<string, Array<string>>;

/** What has been imported for one scan, ready for the overlay. */
export function getImportedIpAddressesForScan(data: {
  importedByScanId: ImportedIpAddressesByScanId;
  scanId: string | null | undefined;
}): Set<string> {
  if (!data.scanId) {
    return new Set<string>();
  }

  /*
   * hasOwnProperty for the same reason the selection lookup uses it: a bare
   * index into a plain object finds inherited members, and `new Set(fn)` on
   * an inherited function throws rather than falling back to the `|| []`.
   */
  if (
    !Object.prototype.hasOwnProperty.call(data.importedByScanId, data.scanId)
  ) {
    return new Set<string>();
  }

  return new Set<string>(data.importedByScanId[data.scanId] || []);
}

/**
 * The store with more addresses recorded against one scan.
 *
 * Additive and duplicate-free, so two imports in one sitting accumulate rather
 * than the second replacing the first.
 */
export function withImportedIpAddresses(data: {
  importedByScanId: ImportedIpAddressesByScanId;
  scanId: string | null | undefined;
  ipAddresses: Array<string>;
}): ImportedIpAddressesByScanId {
  if (!data.scanId || data.ipAddresses.length === 0) {
    return data.importedByScanId;
  }

  const merged: Set<string> = new Set<string>([
    ...getImportedIpAddressesForScan({
      importedByScanId: data.importedByScanId,
      scanId: data.scanId,
    }),
    ...data.ipAddresses,
  ]);

  return {
    ...data.importedByScanId,
    [data.scanId]: Array.from(merged),
  };
}

/**
 * The dialog's opening selection: every selectable host, pre-checked.
 *
 * Computed over the whole scan rather than the active filter because the
 * dialog always opens on `All` — and because a filter is a view, not a
 * selection: switching to SNMP and back must not lose the ticks.
 */
export function getInitialSelection(
  hosts: Array<DiscoveredNetworkDevice>,
): Record<string, boolean> {
  const selection: Record<string, boolean> = {};

  for (const host of hosts) {
    if (isSelectableDiscoveredHost(host)) {
      selection[host.ipAddress] = true;
    }
  }

  return selection;
}

/**
 * Exactly what pressing Import imports: selected AND currently shown.
 *
 * Scoping the import to the active filter is the whole point of #3322. The
 * alternative — importing everything ticked, including hosts the filter has
 * hidden — would make "filter to SNMP, press Next, import" quietly create
 * the 2,890 ping-only devices the operator just filtered away, which is the
 * exact outcome the issue is asking to avoid. Nothing is lost by it either:
 * ticks on hidden hosts survive in state and come back with the filter, and
 * the count under the list and on the Import button is computed from this
 * same list, so the number always matches what the press will do.
 *
 * Duplicate addresses collapse to one device. A single checkbox is keyed by
 * address and governs every row carrying it, so importing each row would
 * create N devices from one tick. `discoveredDevices` is jsonb written from
 * the probe's payload, so duplicates are a thing the page has to survive
 * rather than a thing it can assume away.
 */
export function getDiscoveredHostsToImport(data: {
  hosts: Array<DiscoveredNetworkDevice>;
  filter: DiscoveredHostFilterInput;
  selectedIpAddresses: Record<string, boolean>;
  // Which hosts that are devices already may be picked (issue #9544).
  selectability?: DiscoveredHostSelectability | undefined;
}): Array<DiscoveredNetworkDevice> {
  const seenIpAddresses: Set<string> = new Set<string>();

  return filterDiscoveredHosts({
    hosts: data.hosts,
    filter: data.filter,
  }).filter((host: DiscoveredNetworkDevice) => {
    if (!isSelectableDiscoveredHost(host, data.selectability)) {
      return false;
    }

    if (
      !isSelectedIpAddress({
        selectedIpAddresses: data.selectedIpAddresses,
        ipAddress: host.ipAddress,
      })
    ) {
      return false;
    }

    if (seenIpAddresses.has(host.ipAddress)) {
      return false;
    }

    seenIpAddresses.add(host.ipAddress);

    return true;
  });
}

/**
 * How many hosts the active filter offers a checkbox for.
 *
 * Deduplicated for the same reason as the import list: one address is one
 * checkbox, so counting it twice would make "Select all" claim to tick more
 * boxes than exist.
 */
export function countSelectableShownHosts(data: {
  hosts: Array<DiscoveredNetworkDevice>;
  filter: DiscoveredHostFilterInput;
  selectability?: DiscoveredHostSelectability | undefined;
}): number {
  const seenIpAddresses: Set<string> = new Set<string>();

  for (const host of filterDiscoveredHosts({
    hosts: data.hosts,
    filter: data.filter,
  })) {
    if (isSelectableDiscoveredHost(host, data.selectability)) {
      seenIpAddresses.add(host.ipAddress);
    }
  }

  return seenIpAddresses.size;
}

/**
 * True when every tickable host in the current view is already ticked.
 *
 * False for an empty view rather than vacuously true, so the bulk control
 * reads "Select all" (and stays disabled) on a group with nothing to select,
 * instead of offering to clear a selection that does not exist.
 */
export function areAllShownHostsSelected(data: {
  hosts: Array<DiscoveredNetworkDevice>;
  filter: DiscoveredHostFilterInput;
  selectedIpAddresses: Record<string, boolean>;
  selectability?: DiscoveredHostSelectability | undefined;
}): boolean {
  const selectableCount: number = countSelectableShownHosts({
    hosts: data.hosts,
    filter: data.filter,
    selectability: data.selectability,
  });

  if (selectableCount === 0) {
    return false;
  }

  return (
    getDiscoveredHostsToImport({
      hosts: data.hosts,
      filter: data.filter,
      selectedIpAddresses: data.selectedIpAddresses,
      selectability: data.selectability,
    }).length === selectableCount
  );
}

/**
 * Selection after ticking (or clearing) every tickable host in the current
 * view — the bulk control next to the filter.
 *
 * Scoped to the view and additive across views, following
 * `RecommendationFilterUtil.toggleSelectionForGroup`: selecting all while the
 * SNMP filter is active must not disturb ticks on ping-only hosts, because the
 * operator's next move is usually to switch filters and import the other group
 * too. Only a fully-selected view toggles off.
 *
 * This is what replaces "scroll 2,890 rows and uncheck them one at a time".
 */
export function toggleSelectionForShownHosts(data: {
  hosts: Array<DiscoveredNetworkDevice>;
  filter: DiscoveredHostFilterInput;
  selectedIpAddresses: Record<string, boolean>;
  selectability?: DiscoveredHostSelectability | undefined;
}): Record<string, boolean> {
  const shouldClear: boolean = areAllShownHostsSelected(data);

  const selection: Record<string, boolean> = { ...data.selectedIpAddresses };

  for (const host of filterDiscoveredHosts({
    hosts: data.hosts,
    filter: data.filter,
  })) {
    if (!isSelectableDiscoveredHost(host, data.selectability)) {
      continue;
    }

    selection[host.ipAddress] = !shouldClear;
  }

  return selection;
}
