import React, { FunctionComponent, ReactElement } from "react";
import { formatInline, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { describeSiteContents } from "./SiteContents";
import {
  MARKER_SITES_NAMED,
  MarkedSite,
  SITE_HEALTH_COLORS,
  SiteHealth,
  countHealthOfSites,
  describeSitesHealth,
} from "./SiteHealth";

/*
 * What a marker of the map says under the pointer and on the keyboard's
 * focus: a site, how it is and what makes that up, or how many sites there
 * are, how they are and which, the ones that need a look first. The Network
 * Map page and the Network Map widget show the same card, the widget without
 * the devices and monitors, which it does not read; nothing in it is pressed.
 */

const HealthDot: FunctionComponent<{ health: SiteHealth }> = (props: {
  health: SiteHealth;
}): ReactElement => {
  return (
    <span
      aria-hidden="true"
      className="h-2 w-2 flex-shrink-0 rounded-full"
      style={{ backgroundColor: SITE_HEALTH_COLORS[props.health] }}
    />
  );
};

/*
 * One of the sites of a marker, in the card and in the list a press opens
 * (SiteMarkerList). Its name wraps rather than being cut off, which a phone
 * could not show the rest of. The name reads in its own direction (<bdi>),
 * its line in the card's: "Chicago" stays beside its dot in a Persian card,
 * where a direction on the line would take it to the far side.
 */
export const MarkedSiteLine: FunctionComponent<{ site: MarkedSite }> = (props: {
  site: MarkedSite;
}): ReactElement => {
  return (
    <span className="flex w-full min-w-0 items-baseline gap-2">
      <HealthDot health={props.site.health} />
      <span className="min-w-0 flex-1 break-words text-start text-gray-900">
        <bdi>{props.site.name}</bdi>
      </span>
      <span className="max-w-[45%] break-words text-end text-gray-500">
        {props.site.status}
      </span>
    </span>
  );
};

export interface ComponentProps {
  // Worst first (compareSiteHealth).
  sites: ReadonlyArray<MarkedSite>;
}

const SiteMarkerCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [site]: ReadonlyArray<MarkedSite> = props.sites;

  if (site && props.sites.length === 1) {
    const contents: Array<string> = site.contents
      ? describeSiteContents(site.contents, translator)
      : [];

    return (
      <div className="max-w-[16rem] p-1 text-start text-xs">
        <p className="break-words font-semibold text-gray-900">
          <bdi>{site.name}</bdi>
        </p>
        <p className="mt-1 flex items-baseline gap-1.5 text-gray-700">
          <HealthDot health={site.health} />
          <span className="min-w-0 break-words">{site.status}</span>
        </p>
        {contents.length > 0 ? (
          <p className="mt-0.5 break-words text-gray-700">
            {formatInline(contents, translator)}
          </p>
        ) : (
          <></>
        )}
        {site.detail ? (
          <p className="mt-0.5 break-words text-gray-500">
            <bdi>{site.detail}</bdi>
          </p>
        ) : (
          <></>
        )}
      </div>
    );
  }

  const others: number = props.sites.length - MARKER_SITES_NAMED;

  return (
    <div className="w-60 p-1 text-start text-xs">
      <p className="font-semibold text-gray-900">
        {translator.translatePlural(
          { one: "{{count}} site", other: "{{count}} sites" },
          props.sites.length,
        )}
      </p>
      {/* With every site under it, the counts would only repeat them. */}
      {others > 0 ? (
        <p className="mt-0.5 text-gray-500">
          {formatInline(
            describeSitesHealth(countHealthOfSites(props.sites), translator),
            translator,
          )}
        </p>
      ) : (
        <></>
      )}
      <ul role="list" className="mt-1.5 space-y-1">
        {props.sites
          .slice(0, MARKER_SITES_NAMED)
          .map((member: MarkedSite): ReactElement => {
            return (
              <li key={member.id}>
                <MarkedSiteLine site={member} />
              </li>
            );
          })}
      </ul>
      {others > 0 ? (
        <p className="mt-1 text-gray-500">
          {translator.translateTemplate("+{{count}} more", {
            count: translator.formatNumber(others),
          })}
        </p>
      ) : (
        <></>
      )}
    </div>
  );
};

export default SiteMarkerCard;
