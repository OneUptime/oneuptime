/*
 * What each number on the network site pages means, in plain words: the site
 * Overview hero, the Status Timeline tab, the Child Sites and Devices tabs,
 * the Sites list with its summary strip, and the site cards on the Network
 * Map. Shown in the (i) tooltip beside a tile, column or section title.
 *
 * Each text describes what the page actually computes:
 *
 *   - a site's health is rolled up from the devices and the monitors at the
 *     site AND at every site beneath it, while the hero's Devices, Monitors
 *     and Endpoints tiles count only what is assigned to the site itself;
 *   - uptime counts any non-operational status (Degraded as well as
 *     Offline) as down, subtracts scheduled maintenance from both sides of
 *     the fraction, and counts time before the site's first rollup as up -
 *     the daily strip is the one place that leaves those days blank;
 *   - a Network Map card's "units down" is every unit-level site below
 *     that is NOT operational, so a unit with no data yet counts as down
 *     there, while the Sites strip files the same unit under No Data.
 *
 * Change the fetch, change the words.
 */

import { translationKey } from "Common/UI/Utils/TranslateTemplate";

export type NetworkSiteMetric =
  | "health"
  | "uptime24h"
  | "uptime30d"
  | "devices"
  | "monitors"
  | "childSites"
  | "endpoints"
  | "uptimeWindow"
  | "dailyUptime"
  | "childSiteStatus"
  | "totalSites"
  | "unhealthySites"
  | "sitesWithoutData"
  | "unassignedDevices"
  | "siteStatus"
  | "siteDeviceStatus"
  | "siteCards";

export const NETWORK_SITE_METRIC_DESCRIPTIONS: Record<
  NetworkSiteMetric,
  string
> = {
  // Site Overview hero (Components/NetworkSite/SiteStatusHero.tsx).
  health: translationKey(
    "This site's overall status, rolled up from the devices and monitors here and at every site beneath it: the worst status by default, or a share-down rule set in Settings. Maintenance on this site does not hide its own outage.",
  ),
  uptime24h: translationKey(
    "Share of the last 24 hours this site spent outside a non-operational status such as Degraded or Offline. Scheduled maintenance is left out, and time before the site's first health rollup counts as up.",
  ),
  uptime30d: translationKey(
    "Share of the last 30 days this site spent outside a non-operational status, with scheduled maintenance left out. One full day of outage lowers it by only about 3.3 points; time before the first rollup counts as up.",
  ),
  devices: translationKey(
    "Devices assigned directly to this site, not counting those in child sites. Up and down use each device's most recent check; devices still pending are in neither.",
  ),
  monitors: translationKey(
    "Monitors assigned directly to this site, not counting those in child sites. A network device's own monitor is left out, as its device is counted already. One in maintenance or with monitoring off is only in the total.",
  ),
  childSites: translationKey(
    "Sites directly beneath this one in the hierarchy, one level down. Their own child sites are not counted here.",
  ),
  endpoints: translationKey(
    "Hosts such as PCs, phones and printers that devices assigned to this site found in their address tables (ARP and MAC forwarding tables). Every host still on the Discovered Devices list is counted, including ones not seen recently.",
  ),

  // Status Timeline tab (Pages/NetworkSite/View/StatusTimeline.tsx).
  uptimeWindow: translationKey(
    "Share of the period in the title this site spent outside a non-operational status such as Degraded or Offline, leaving out scheduled maintenance on the site or its parents. Time before the first rollup counts as up; red means below 99%.",
  ),
  dailyUptime: translationKey(
    "Green is 99.9% uptime or better, amber 95% or better and red below that. A pale amber bar was entirely scheduled maintenance, and a hollow outline is a day before the site's first health rollup.",
  ),

  // Child Sites tab (Pages/NetworkSite/View/ChildSites.tsx).
  childSiteStatus: translationKey(
    "Each child site's health, rolled up from the devices and monitors at that site and at every site beneath it. No Data means nothing below it has reported yet.",
  ),

  // Sites list summary strip (SiteSummaryTiles.ts).
  totalSites: translationKey(
    "Every network site in the project at every level of the hierarchy, from regions down to single units. Selecting this tile clears the filters on the list below.",
  ),
  unhealthySites: translationKey(
    "Sites whose health, rolled up from the devices and monitors at and beneath them, is non-operational, such as Degraded or Offline. Counts the whole project, whatever filters are set below.",
  ),
  sitesWithoutData: translationKey(
    "Sites with no health status yet because no device or monitor at or beneath them has reported, including sites whose last status was deleted. They are not counted as unhealthy.",
  ),
  unassignedDevices: translationKey(
    "Devices in the project that are not assigned to any site, so they count toward no site's health. Selecting this tile opens them on the device list.",
  ),

  // Sites list Status column (Pages/NetworkSite/Sites.tsx).
  siteStatus: translationKey(
    "Each site's health, rolled up from the devices and monitors at that site and every site beneath it, leaving out child sites under maintenance: the worst status unless its Settings set a share-down rule. No Data means nothing below it has reported yet.",
  ),

  // Devices tab Status column (Pages/NetworkSite/View/Devices.tsx).
  siteDeviceStatus: translationKey(
    "Whether each device answered its most recent check, the probe's ping or SNMP walk. A monitor-backed device is Down only when its bound monitor reports it offline and Up otherwise, and Pending means no result yet.",
  ),

  // Network Map site cards (SiteCard.tsx), under Pages/NetworkSite/NetworkMap.tsx.
  siteCards: translationKey(
    "Units are unit-level sites such as stores; one with no status yet does not count as offline. Uptime covers 30 days and 'today' the last 24 hours, maintenance left out. Devices and monitors span every site below.",
  ),
};
