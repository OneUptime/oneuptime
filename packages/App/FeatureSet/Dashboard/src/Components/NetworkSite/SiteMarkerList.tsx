import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import LayeredPopover from "Common/UI/Components/Tooltip/LayeredPopover";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, RefObject } from "react";
import AppLink from "../AppLink/AppLink";
import { MarkedSite } from "./SiteHealth";
import { MarkedSiteLine } from "./SiteMarkerCard";

/*
 * The sites of a marker that stands for several, opened by a press on it, to
 * go on to one of them. The Network Map page and the Network Map widget open
 * the same list.
 */

export interface ComponentProps {
  // The marker it opens from.
  anchorRef: RefObject<HTMLElement | null>;
  // Worst first (compareSiteHealth).
  sites: ReadonlyArray<MarkedSite>;
  onClose: () => void;
  /*
   * What a site does: a step down the hierarchy on the map page, a link to
   * its page on a dashboard. Without either it is its name and its status,
   * as on a public dashboard, whose viewer has no page to go to.
   */
  onSiteClick?: ((siteId: string) => void) | undefined;
  getSiteRoute?: ((siteId: string) => Route | undefined) | undefined;
}

const ROW_CLASS_NAME: string =
  "flex w-full items-center px-3 py-1.5 [@media(pointer:coarse)]:min-h-11";

const PRESSED_ROW_CLASS_NAME: string = `${ROW_CLASS_NAME} hover:bg-gray-50 focus:outline-none focus-visible:bg-gray-50 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500`;

const SiteMarkerList: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const title: string = translator.translatePlural(
    { one: "{{count}} site here", other: "{{count}} sites here" },
    props.sites.length,
  );

  const getRow: (site: MarkedSite) => ReactElement = (
    site: MarkedSite,
  ): ReactElement => {
    const line: ReactElement = <MarkedSiteLine site={site} />;

    if (props.onSiteClick) {
      return (
        <button
          type="button"
          className={PRESSED_ROW_CLASS_NAME}
          title={site.detail || undefined}
          onClick={() => {
            props.onClose();
            props.onSiteClick?.(site.id);
          }}
        >
          {line}
        </button>
      );
    }

    const route: Route | undefined = props.getSiteRoute?.(site.id);
    if (route) {
      return (
        <AppLink to={route} className={PRESSED_ROW_CLASS_NAME}>
          {line}
        </AppLink>
      );
    }

    return <div className={ROW_CLASS_NAME}>{line}</div>;
  };

  return (
    <LayeredPopover
      anchorRef={props.anchorRef}
      onClose={props.onClose}
      gap={6}
      dataTestId="site-marker-list"
    >
      <div
        role="dialog"
        aria-label={title}
        className="w-72 max-w-[calc(100vw-1rem)] rounded-lg border border-gray-200 bg-white text-start text-xs shadow-lg"
      >
        <div className="flex items-center justify-between gap-2 border-b border-gray-100 py-1.5 pe-1.5 ps-3">
          <span className="font-medium text-gray-700">{title}</span>
          <button
            type="button"
            aria-label={translator.translateText("Close site list")}
            className="flex h-6 w-6 flex-shrink-0 items-center justify-center rounded text-gray-500 hover:bg-gray-100 hover:text-gray-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 [@media(pointer:coarse)]:h-11 [@media(pointer:coarse)]:w-11"
            onClick={props.onClose}
          >
            <Icon icon={IconProp.Close} className="h-4 w-4" />
          </button>
        </div>
        <ul role="list" className="max-h-60 overflow-y-auto py-1">
          {props.sites.map((site: MarkedSite): ReactElement => {
            return <li key={site.id}>{getRow(site)}</li>;
          })}
        </ul>
      </div>
    </LayeredPopover>
  );
};

export default SiteMarkerList;
