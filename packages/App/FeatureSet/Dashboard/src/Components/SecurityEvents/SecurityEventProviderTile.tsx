import React, { FunctionComponent, ReactElement } from "react";
import IconProp from "Common/Types/Icon/IconProp";
import { SecurityEventConnectorDefinition } from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import Icon from "Common/UI/Components/Icon/Icon";
import Link from "Common/UI/Components/Link/Link";
import ProviderLogoImage from "Common/UI/Components/ProviderLogo/ProviderLogoImage";
import useTranslateValue from "Common/UI/Utils/Translation";
import { connectorDocsUrl } from "./SecurityEventConnectionDiagnosticsUtil";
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
 * The card keeps one calm vertical rhythm at every width: logo and optional
 * plus on top, full-width product title and category beneath so long names
 * stay on one line and never collide with the setup guide, a concise
 * translated description of what it imports, and a bottom-aligned footer
 * with how alerts arrive (scheduled polling vs pushed alerts) and the setup
 * guide link.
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
          ? "group relative flex min-w-0 flex-col rounded-xl border border-gray-200 bg-white p-4 transition-colors duration-150 ease-out hover:border-indigo-300"
          : "relative flex min-w-0 flex-col rounded-xl border border-gray-200 bg-white p-4"
      }
    >
      <div className="flex items-center justify-between gap-3">
        {/* The name is the button's words, so the logo is not read out. */}
        <ProviderLogoImage
          logo={definition.logo}
          size={36}
          isDecorative={true}
        />

        {props.canConnect && (
          <div
            aria-hidden="true"
            data-provider-plus="true"
            className="shrink-0 text-gray-400"
          >
            <Icon
              icon={IconProp.Add}
              className="h-4 w-4 group-hover:text-indigo-600"
            />
          </div>
        )}
      </div>

      <div className="mt-3 min-w-0">
        {props.canConnect ? (
          <button
            type="button"
            data-provider-tile={definition.provider}
            aria-describedby={categoryId}
            onClick={props.onConnect}
            className="block max-w-full text-left text-sm font-semibold leading-5 text-gray-900 after:absolute after:inset-0 after:rounded-xl after:content-[''] focus:outline-none focus-visible:after:ring-2 focus-visible:after:ring-indigo-500"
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
          <p className="text-sm font-semibold leading-5 text-gray-900">
            {definition.title}
          </p>
        )}

        <span
          id={categoryId}
          className="mt-0.5 block text-xs leading-5 text-gray-500"
        >
          {translateString(definition.category)}
        </span>
      </div>

      <p className="mb-3 mt-2.5 text-xs leading-5 text-gray-600">
        {translateString(definition.description)}
      </p>

      <div className="mt-auto flex flex-wrap items-center justify-between gap-2 border-t border-gray-100 pt-3 text-xs leading-5 text-gray-500">
        <span className="inline-flex items-center gap-1.5">
          <Icon
            icon={
              definition.alertsArePushed
                ? IconProp.PaperAirplane
                : IconProp.Clock
            }
            className="h-3.5 w-3.5 shrink-0 text-gray-400"
          />
          <span>
            {translateString(
              definition.alertsArePushed ? "Sends alerts" : "Scheduled polling",
            )}
          </span>
        </span>

        <Link
          to={connectorDocsUrl(definition)}
          openInNewTab={true}
          className="relative z-10 inline-flex shrink-0 items-center gap-1 rounded font-medium hover:text-indigo-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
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
    </li>
  );
};

export default SecurityEventProviderTile;
