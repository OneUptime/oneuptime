import React, { FunctionComponent, ReactElement } from "react";
import FacetHelpButton from "Common/UI/Components/TelemetryViewer/components/FacetHelpButton";
import { FacetHelpEntry } from "Common/UI/Components/TelemetryViewer/FacetHelp";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  SITE_HEALTH_COLORS,
  SITE_HEALTH_LEGEND,
  SITE_HEALTH_LEGEND_DESCRIPTION,
  SiteHealthLegendEntry,
  SiteMarkerKind,
} from "./SiteHealth";

/*
 * What the colors of a network map say, under the map: the Network Map page
 * and the Network Map widget draw this one legend. The four names are the
 * key; the (i) after them says when a marker that stands for several sites
 * takes each color, which its name alone does not (#22003).
 */

const LEGEND_TITLE: string = translationKey("Marker colors");

export interface ComponentProps {
  // What the markers of this map stand for (SiteHealth).
  markers: SiteMarkerKind;
  // The size of its words, by where it is drawn.
  className: string;
}

const SiteHealthLegend: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const help: ReactElement = (
    <FacetHelpButton
      title={LEGEND_TITLE}
      placement="top"
      help={{
        description: SITE_HEALTH_LEGEND_DESCRIPTION[props.markers],
        entries: SITE_HEALTH_LEGEND.map(
          (entry: SiteHealthLegendEntry): FacetHelpEntry => {
            return {
              value: entry.health,
              label: translator.translateText(entry.label) || entry.label,
              description: entry.meaning[props.markers],
            };
          },
        ),
      }}
    />
  );

  return (
    <ul
      role="list"
      className={`flex flex-wrap items-center gap-x-3 gap-y-1 ${props.className}`}
      aria-label={translator.translateText(LEGEND_TITLE)}
      data-testid="site-health-legend"
    >
      {SITE_HEALTH_LEGEND.map(
        (entry: SiteHealthLegendEntry, index: number): ReactElement => {
          return (
            <li key={entry.health} className="flex items-center gap-1.5">
              <span
                aria-hidden="true"
                className="h-2.5 w-2.5 flex-shrink-0 rounded-full"
                style={{ backgroundColor: SITE_HEALTH_COLORS[entry.health] }}
              />
              {translator.translateText(entry.label)}
              {/* In the last name's item, so it never wraps to a line alone. */}
              {index === SITE_HEALTH_LEGEND.length - 1 ? help : <></>}
            </li>
          );
        },
      )}
    </ul>
  );
};

export default SiteHealthLegend;
