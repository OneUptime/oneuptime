import React, { FunctionComponent, ReactElement } from "react";
import IconProp from "Common/Types/Icon/IconProp";
import { SecurityEventConnectorDefinition } from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import ProviderLogoImage from "Common/UI/Components/ProviderLogo/ProviderLogoImage";
import useTranslateValue from "Common/UI/Utils/Translation";
import { connectorDocsUrl } from "./SecurityEventConnectionDiagnosticsUtil";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * What a screen reader reads for the tile's button and its guide link: one
 * sentence each, with the product in it. They were "Connect" and the
 * product, and the product and "Setup guide", each in English's order.
 */
export const CONNECT_PROVIDER: string = translationKey("Connect {{provider}}");
export const PROVIDER_SETUP_GUIDE: string = translationKey(
  "{{provider}} Setup guide",
);

export interface ComponentProps {
  // Prefix of the element ids, so two galleries on a page cannot collide.
  idPrefix: string;
  definition: SecurityEventConnectorDefinition;
  // False for a member who cannot create connections: the tile is static.
  canConnect: boolean;
  onConnect: () => void;
}

/*
 * One product in the Connections empty state.
 *
 * Clicking anywhere on the tile starts a connection for that product,
 * through a stretched button (its ::after covers the tile). The setup guide
 * is a separate link raised above that overlay, so the two actions are
 * siblings, never one control inside the other.
 *
 * Below lg the tile is a row: the product's logo, name over "category ·
 * Setup guide", and the plus at the end. At lg the grid has four columns,
 * too narrow for "Splunk Enterprise Security" beside a logo, so the tile
 * stands upright (logo and plus on top, the name under them at the tile's
 * full width) and every name stays on one line. The same three children are
 * placed on a grid in both, so nothing is duplicated or reordered for
 * either. Upright, the tile's rows keep their own heights at its top
 * (content-start): a row of tiles is as tall as its tallest, and a tile
 * whose name takes one line would otherwise share the spare height between
 * its rows - its name lower than its neighbours', its plus no longer level
 * with its logo.
 *
 * Colour classes are literal and limited to ones Theme.css re-colours for
 * dark mode. Every hover colour on an icon sits on the icon alone, with the
 * resting grey on its wrapper: text-gray-* and group-hover:text-indigo-* on
 * one element turn near-white on hover in the dark theme.
 */
const SecurityEventProviderTile: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString, translateTemplate } = useTranslateValue();
  const definition: SecurityEventConnectorDefinition = props.definition;
  const categoryId: string = `${props.idPrefix}-provider-${definition.provider}-category`;

  return (
    <li
      data-testid={`${props.idPrefix}-provider-${definition.provider}`}
      className={
        props.canConnect
          ? "group relative grid min-w-0 grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3 rounded-lg border border-gray-200 bg-white p-3 transition-colors duration-150 ease-out hover:border-indigo-300 lg:grid-cols-[auto_minmax(0,1fr)] lg:content-start lg:items-start lg:gap-y-3 lg:p-3.5"
          : "relative grid min-w-0 grid-cols-[auto_minmax(0,1fr)] items-center gap-x-3 rounded-lg border border-gray-200 bg-white p-3 lg:content-start lg:items-start lg:gap-y-3 lg:p-3.5"
      }
    >
      {/* The name is the button's words, so the logo is not read out. */}
      <ProviderLogoImage logo={definition.logo} size={36} isDecorative={true} />

      <div className="min-w-0 lg:col-span-2 lg:row-start-2">
        {props.canConnect ? (
          <button
            type="button"
            data-provider-tile={definition.provider}
            aria-describedby={categoryId}
            onClick={props.onConnect}
            className="block max-w-full text-left text-sm font-semibold text-gray-900 after:absolute after:inset-0 after:rounded-lg after:content-[''] focus:outline-none focus-visible:after:ring-2 focus-visible:after:ring-indigo-500"
          >
            {/*
             * What a screen reader reads is one sentence, the product where
             * the reader's language puts it ("AWS Security Hub verbinden");
             * the tile shows the product alone. A product name is a brand,
             * never translated (#8483).
             */}
            <span className="sr-only">
              {translateTemplate(CONNECT_PROVIDER, {
                provider: definition.title,
              })}
            </span>
            <span aria-hidden="true">{definition.title}</span>
          </button>
        ) : (
          <p className="text-sm font-semibold text-gray-900">
            {definition.title}
          </p>
        )}
        <div className="mt-0.5 flex flex-wrap items-center gap-x-1 text-xs leading-5 text-gray-500">
          <span id={categoryId}>{translateString(definition.category)}</span>
          {/* A dot, not a slash: "EDR / XDR" already has one. */}
          <span aria-hidden="true">
            <InlineSeparator markOnly />
          </span>
          <Link
            to={connectorDocsUrl(definition)}
            openInNewTab={true}
            className="relative z-10 inline-flex items-center gap-1 rounded font-medium hover:text-indigo-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
          >
            {/* As the button: one sentence read, the label alone shown. */}
            <span className="sr-only">
              {translateTemplate(PROVIDER_SETUP_GUIDE, {
                provider: definition.title,
              })}
            </span>
            <span aria-hidden="true">{translateString("Setup guide")}</span>
            <Icon icon={IconProp.ExternalLink} className="h-3 w-3" />
            <span className="sr-only">
              {" "}
              {translateString("(opens in a new tab)")}
            </span>
          </Link>
        </div>
      </div>

      {props.canConnect && (
        <div
          aria-hidden="true"
          className="text-gray-400 lg:col-start-2 lg:row-start-1 lg:self-center lg:justify-self-end"
        >
          <Icon
            icon={IconProp.Add}
            className="h-4 w-4 group-hover:text-indigo-600"
          />
        </div>
      )}
    </li>
  );
};

export default SecurityEventProviderTile;
