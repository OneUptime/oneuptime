import React, { FunctionComponent, ReactElement } from "react";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import {
  SiteChildView,
  SiteStatusInfo,
  SiteUnitStats,
} from "./SiteHierarchyTypes";
import {
  SiteHealth,
  SiteHealthCounts,
  describeUnitsHealth,
  healthOfSites,
  healthOfUnits,
  unitHealthCounts,
} from "./SiteHealth";
import { formatUptimePercent } from "./SiteMapViewModel";
import {
  DeviceHealthCounts,
  deviceAttentionCount,
  emptyDeviceHealthCounts,
} from "Common/Utils/NetworkDevice/DeviceHealthStateUtil";
import { formatInline, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { translateRecordName } from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Color from "Common/Types/Color";

/*
 * Shared card body for one network site: name, site-type label, health
 * chip, unit rollup, device count and uptime. Rendered in two skins — the
 * plain SiteCard grid at the map page's root level, and the
 * SiteContainerGraph's React Flow node (which wraps the same body so both
 * levels speak one visual language).
 *
 * Free of router imports on purpose: navigation is injected via onClick by
 * the page, so the body stays usable anywhere (including inside React
 * Flow nodes).
 *
 * Hierarchy is deliberate: a franchise-ops user acts on HOW MANY UNITS ARE
 * DOWN first and uptime second, so the down/up count is the one prominent
 * figure, uptime is a right-aligned tabular column (percentages line up
 * across the grid), and the site/device counts stay quiet at the bottom.
 * Health is encoded in FORM as well as color — the lead figure switches
 * from "N units operational" to "N of M units offline", and the proportional
 * meter shows the split — so the card never depends on the dot's hue
 * alone. Units with no status yet are said beside it, never counted as down.
 */

const NO_STATUS_COLOR: string = "#9ca3af"; // gray-400

/*
 * Derived from the unit rollup, NOT from the status row's color: the
 * status color is arbitrary project-configured hex, while the health drives
 * Tailwind semantic classes that must stay legible in both themes.
 *
 * The rule itself lives in SiteHealth because the MAP colors its hierarchy
 * markers by exactly the same rollup. A region whose card reads "63 of 63
 * units offline" and whose marker is a calm dot is the disagreement between
 * the two halves of this page that the shared function prevents.
 */
const HEALTH_TEXT_CLASS: Record<SiteHealth, string> = {
  operational: "text-emerald-600",
  degraded: "text-amber-600",
  offline: "text-red-600",
  none: "text-gray-500",
};

// The meter's parts, from the left. What they leave has no status yet.
const METER_PARTS: Array<{ health: SiteHealth; className: string }> = [
  { health: "operational", className: "bg-emerald-500" },
  { health: "degraded", className: "bg-amber-500" },
  { health: "offline", className: "bg-red-500" },
];

/*
 * What the lead figure counts: "3" over "of 12 units offline". Healthy sites
 * count what is up, unhealthy ones what is not, so the shape of the sentence
 * changes with the state and a degraded card is told from a clean one
 * without relying on the color of either the figure or the status dot.
 */
const leadFigure: (
  counts: SiteHealthCounts,
  translator: Translator,
) => { value: number; caption: string } = (
  counts: SiteHealthCounts,
  translator: Translator,
): { value: number; caption: string } => {
  const total: number =
    counts.offline + counts.degraded + counts.operational + counts.none;

  switch (healthOfSites(counts)) {
    case "offline":
      return {
        value: counts.offline,
        caption: translator.translatePlural(
          {
            one: "of {{count}} unit offline",
            other: "of {{count}} units offline",
          },
          total,
        ),
      };
    case "degraded":
      return {
        value: counts.degraded,
        caption: translator.translatePlural(
          {
            one: "of {{count}} unit degraded",
            other: "of {{count}} units degraded",
          },
          total,
        ),
      };
    case "operational":
      return {
        value: counts.operational,
        caption: translator.translatePlural(
          { one: "unit operational", other: "units operational" },
          counts.operational,
        ),
      };
    default:
      return {
        value: counts.none,
        caption: translator.translatePlural(
          {
            one: "unit with no status yet",
            other: "units with no status yet",
          },
          counts.none,
        ),
      };
  }
};

/*
 * "3 down, 1 degraded of 128 devices" — only ever rendered when at least
 * one of the two is non-zero, so the healthy case never has to read a
 * sentence built out of zeroes. One whole sentence per combination.
 */
const describeDeviceAttention: (
  counts: DeviceHealthCounts,
  translator: Translator,
) => string = (counts: DeviceHealthCounts, translator: Translator): string => {
  const values: { down: string; degraded: string } = {
    down: translator.formatNumber(counts.down),
    degraded: translator.formatNumber(counts.degraded),
  };

  if (counts.down > 0 && counts.degraded > 0) {
    return translator.translatePlural(
      {
        one: "{{down}} down, {{degraded}} degraded of {{count}} device",
        other: "{{down}} down, {{degraded}} degraded of {{count}} devices",
      },
      counts.total,
      values,
    );
  }

  if (counts.down > 0) {
    return translator.translatePlural(
      {
        one: "{{down}} down of {{count}} device",
        other: "{{down}} down of {{count}} devices",
      },
      counts.total,
      values,
    );
  }

  return translator.translatePlural(
    {
      one: "{{degraded}} degraded of {{count}} device",
      other: "{{degraded}} degraded of {{count}} devices",
    },
    counts.total,
    values,
  );
};

export interface SiteCardBodyProps {
  site: SiteChildView;
}

export const SiteCardBody: FunctionComponent<SiteCardBodyProps> = (
  props: SiteCardBodyProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const site: SiteChildView = props.site;
  const status: SiteStatusInfo | undefined = site.currentMonitorStatus;
  /*
   * The status by its list (Common/Utils/DefaultRecordNames): the default
   * "Offline" in the reader's words, one the project named itself as written.
   */
  const statusText: string = translateRecordName(
    translator,
    StateListType.MonitorStatus,
    status?.name,
  );

  const { totalUnits, operationalUnits }: SiteUnitStats = site.unitStats;
  // A unit's own status has said it: "1 of 1 unit offline" would again.
  const hasRollup: boolean = totalUnits > 0 && !site.isUnitLevel;
  const units: SiteHealthCounts = unitHealthCounts(site.unitStats);
  const lead: { value: number; caption: string } = leadFigure(
    units,
    translator,
  );
  // What the lead figure leaves out: "1 degraded · 2 with no status yet".
  const otherUnits: string = formatInline(
    describeUnitsHealth(units, translator).slice(1),
    translator,
  );

  const deviceStats: DeviceHealthCounts =
    site.deviceStats || emptyDeviceHealthCounts();
  const devicesNeedingAttention: number = deviceAttentionCount(deviceStats);

  const hasCounts: boolean = site.childSiteCount > 0 || site.deviceCount > 0;
  const hasUptime: boolean = site.uptimePercent !== null;
  /*
   * A site with no rollup, no uptime and nothing attached has genuinely
   * nothing to report yet. It gets one calm line under the chip instead of
   * an empty stat block, so the card reads as "waiting for data" rather
   * than as a card with a hole punched in it.
   */
  const isAwaitingData: boolean = !hasRollup && !hasUptime && !hasCounts;

  return (
    <div className="flex h-full flex-col gap-2">
      <div className="min-w-0">
        <div
          title={site.name}
          className="truncate text-sm font-semibold leading-5 text-gray-900"
        >
          {site.name}
        </div>
        <div className="mt-1.5 flex items-center justify-between gap-2">
          {status ? (
            <Pill
              text={statusText}
              isUserContent={true}
              color={new Color(status.color || NO_STATUS_COLOR)}
              tooltip={statusText}
              isTooltipUserContent={true}
              className="min-w-0"
            />
          ) : (
            /*
             * Hollow ring, not a filled dot: "no data" is a different
             * shape, not merely a grayer color.
             */
            <Pill
              text="No status yet"
              tone={PillTone.Paused}
              tooltip="Nothing reporting yet"
              className="min-w-0"
            />
          )}
          {/*
           * Planned work is not suppressed in the status chip — the site
           * still reads Offline, because it IS — so this badge is the only
           * thing that tells a viewer the outage was on the calendar.
           */}
          {site.isUnderMaintenance && (
            <Pill
              text="Maintenance"
              tone={PillTone.Warning}
              tooltip="A scheduled maintenance window covers this site right now. It is excluded from the uptime percentage."
              className="flex-shrink-0"
            />
          )}
          <span className="flex-shrink-0 text-xs font-semibold uppercase leading-4 tracking-wider text-gray-500">
            {site.siteType}
          </span>
        </div>
      </div>

      {isAwaitingData ? (
        /*
         * Centered in the leftover space so an unreported site reads as a
         * deliberately quiet card, not as one missing its bottom half.
         */
        <div className="flex flex-1 items-center">
          <p className="text-xs leading-4 text-gray-500">
            {translator.translateText(
              "Nothing reporting yet: no devices or sites in it.",
            )}
          </p>
        </div>
      ) : (
        <div className="mt-auto space-y-1.5">
          <div className="flex items-end justify-between gap-2">
            <div className="min-w-0">
              {hasRollup ? (
                <React.Fragment>
                  <div
                    className={`text-lg font-semibold leading-6 tabular-nums ${HEALTH_TEXT_CLASS[healthOfUnits(units)]}`}
                  >
                    {translator.formatNumber(lead.value)}
                  </div>
                  <div className="text-xs leading-4 text-gray-500">
                    {lead.caption}
                  </div>
                </React.Fragment>
              ) : (
                /*
                 * No unit-level sites below this one: nothing to count here.
                 * "No unit rollup yet" waited for units that a company whose
                 * sites are its offices never has; the devices line below
                 * says what the site holds.
                 */
                <></>
              )}
            </div>
            <div className="flex-shrink-0 text-right">
              <div className="text-sm font-semibold leading-6 tabular-nums text-gray-900">
                {getValueOrQuietDash(formatUptimePercent(site.uptimePercent))}
              </div>
              <div className="text-xs leading-4 text-gray-500">
                {translator.translateText("30d uptime")}
              </div>
              {/*
               * The 24-hour figure sits under the 30-day one rather than
               * replacing it: a bad day moves a 30-day average by at most
               * 3.3 points, so a region can read 99% for the month while
               * today is a disaster. Hidden when there is no rollup history
               * to measure — an em dash under an em dash says nothing twice.
               */}
              {site.dailyUptimePercent !== null && (
                <div
                  className="text-xs leading-4 tabular-nums text-gray-500"
                  title={translator.translateText(
                    "Uptime over the last 24 hours",
                  )}
                >
                  {translator.translateTemplate("{{uptime}} today", {
                    uptime: formatUptimePercent(site.dailyUptimePercent),
                  })}
                </div>
              )}
            </div>
          </div>

          {hasRollup && otherUnits ? (
            <div
              className="truncate text-xs leading-4 text-gray-500"
              title={otherUnits}
              data-testid={`site-card-other-units-${site.id}`}
            >
              {otherUnits}
            </div>
          ) : (
            <></>
          )}

          {/*
           * The meter appears only when units are actually offline or
           * degraded: a healthy grid stays calm, and the bar itself becomes a
           * state signal rather than decoration on every card.
           */}
          {hasRollup && units.offline + units.degraded > 0 ? (
            <div
              className="flex h-1 w-full overflow-hidden rounded-full bg-gray-100"
              role="img"
              aria-label={translator.translatePlural(
                {
                  one: "{{operational}} of {{count}} unit operational",
                  other: "{{operational}} of {{count}} units operational",
                },
                totalUnits,
                { operational: translator.formatNumber(operationalUnits) },
              )}
            >
              {METER_PARTS.map(
                (part: {
                  health: SiteHealth;
                  className: string;
                }): ReactElement => {
                  return (
                    <div
                      key={part.health}
                      className={part.className}
                      style={{
                        width: `${(units[part.health] / totalUnits) * 100}%`,
                      }}
                    />
                  );
                },
              )}
            </div>
          ) : (
            <></>
          )}

          {hasCounts ? (
            <div className="truncate text-xs leading-4 text-gray-500">
              {site.childSiteCount > 0 ? (
                <span>
                  {translator.translatePlural(
                    { one: "{{count}} site", other: "{{count}} sites" },
                    site.childSiteCount,
                  )}{" "}
                  <InlineSeparator markOnly />{" "}
                </span>
              ) : (
                <></>
              )}
              {/*
               * Issue #3320: the device count says how MANY, and — when any
               * of them are complaining — how many of them need a look. A
               * card that prints "128 devices" over a subtree holding four
               * dark switches is the exact failure the drill-down exists to
               * fix: the number is true and useless.
               */}
              {devicesNeedingAttention > 0 ? (
                <span
                  data-testid={`site-card-device-health-${site.id}`}
                  className={`font-medium ${
                    deviceStats.down > 0 ? "text-red-600" : "text-amber-700"
                  }`}
                >
                  {describeDeviceAttention(deviceStats, translator)}
                </span>
              ) : (
                <span>
                  {translator.translatePlural(
                    { one: "{{count}} device", other: "{{count}} devices" },
                    site.deviceCount,
                  )}
                </span>
              )}
            </div>
          ) : (
            <></>
          )}
        </div>
      )}
    </div>
  );
};

export interface ComponentProps {
  site: SiteChildView;
  /** Navigate deeper — injected by the page, keeps this component router-free. */
  onClick?: ((siteId: string) => void) | undefined;
  /*
   * This is the card a filter landed the reader on (issue #3320's
   * auto-zoom, at the hierarchy level). Drawn with a ring rather than a
   * different colour: colour on this card already means health, and a
   * second meaning for it would make a highlighted healthy site look
   * broken.
   */
  isHighlighted?: boolean | undefined;
}

// The plain-div skin, used for the root-level site grid on the map page.
const SiteCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const isClickable: boolean = Boolean(props.onClick);
  return (
    <div
      data-testid={`site-card-${props.site.id}`}
      role={isClickable ? "button" : undefined}
      tabIndex={isClickable ? 0 : undefined}
      aria-label={
        isClickable
          ? /*
             * The ring says "the filter landed you here" in colour and
             * shape only. Assistive tech gets the same fact in words, or
             * the auto-jump simply does not happen for that reader.
             */
            props.isHighlighted
            ? translator.translateTemplate(
                "{{name}} — {{siteType}}, first match for the current filter, open this site",
                { name: props.site.name, siteType: props.site.siteType },
              )
            : translator.translateTemplate(
                "{{name}} — {{siteType}}, open this site",
                { name: props.site.name, siteType: props.site.siteType },
              )
          : undefined
      }
      data-highlighted={props.isHighlighted ? "true" : undefined}
      className={`rounded-xl border bg-white p-4 shadow-sm ${
        props.isHighlighted
          ? "border-indigo-400 ring-2 ring-indigo-400 ring-offset-2"
          : "border-gray-200"
      } ${
        isClickable
          ? "cursor-pointer transition hover:border-indigo-300 hover:shadow focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2"
          : ""
      }`}
      onClick={
        isClickable
          ? () => {
              props.onClick!(props.site.id);
            }
          : undefined
      }
      onKeyDown={
        isClickable
          ? (event: React.KeyboardEvent<HTMLDivElement>) => {
              if (event.key === "Enter" || event.key === " ") {
                event.preventDefault();
                props.onClick!(props.site.id);
              }
            }
          : undefined
      }
    >
      <SiteCardBody site={props.site} />
    </div>
  );
};

export default SiteCard;
