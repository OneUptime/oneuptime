import React, { FunctionComponent, ReactElement, useState } from "react";
import IconProp from "Common/Types/Icon/IconProp";
import {
  SecurityEventConnectorCatalog,
  SecurityEventConnectorCategories,
  SecurityEventConnectorCategory,
  SecurityEventConnectorDefinition,
} from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog";
import SecurityEventConnectorProvider from "Common/Types/SecurityEvent/Connectors/SecurityEventConnectorProvider";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslateValue from "Common/UI/Utils/Translation";
import useTranslator from "Common/UI/Utils/UseTranslator";
import SecurityEventProviderTile from "./SecurityEventProviderTile";

export const SECURITY_EVENT_CONNECTIONS_EMPTY_STATE_ID: string =
  "security-event-connections-empty-state";

export interface ComponentProps {
  canCreate: boolean;
  /*
   * Why Add connection is disabled: its tooltip, and written out under it
   * as well, since a tooltip never shows on a touch screen.
   */
  createDisabledReason?: string | undefined;
  /*
   * Opens the Add connection form. A provider tile passes its provider, so
   * the form opens with that provider already selected.
   */
  onAddConnection: (
    initialProvider?: SecurityEventConnectorProvider | undefined,
  ) => void;
}

export interface SecurityEventConnectionRequirement {
  id: string;
  icon: IconProp;
  title: string;
  description: string;
}

/*
 * What a connection needs before its first poll can import anything. Both
 * are things the customer has to arrange outside this page, so they are
 * stated up front rather than discovered from a failed test.
 */
export const SECURITY_EVENT_CONNECTION_REQUIREMENTS: Array<SecurityEventConnectionRequirement> =
  [
    {
      id: "credential",
      icon: IconProp.Key,
      title: "A read-only credential",
      description:
        "A service principal, API client or API token with permission to list the product's alerts, findings or log events.",
    },
    {
      id: "worker",
      icon: IconProp.ServerStack,
      title: "A running OneUptime worker",
      description:
        "Polls every connection on its schedule. Test connection checks access and worker health before you save.",
    },
  ];

/*
 * The Security Event Connections table with nothing in it.
 *
 * A short header says what a connection does, category filter pills let
 * teams narrow the catalog by SIEM, EDR / XDR, cloud security, network
 * security or identity, every product in the catalog is one card that
 * explains what it imports and starts connecting it (with its setup guide
 * raised as a sibling link), and what a connection needs sits underneath.
 *
 * It renders inside the table's ErrorMessage, which centres its content and
 * puts a "Refresh?" link below it, so the header is centred on the same
 * line as that link and only the tiles and requirements are left-aligned.
 */
const SecurityEventConnectionsEmptyState: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  const translator: Translator = useTranslator();
  const [selectedCategory, setSelectedCategory] =
    useState<SecurityEventConnectorCategory | null>(null);

  const providersHeadingId: string = `${SECURITY_EVENT_CONNECTIONS_EMPTY_STATE_ID}-providers-heading`;
  const requirementsHeadingId: string = `${SECURITY_EVENT_CONNECTIONS_EMPTY_STATE_ID}-requirements-heading`;

  const visibleCatalog: Array<SecurityEventConnectorDefinition> =
    selectedCategory
      ? SecurityEventConnectorCatalog.filter(
          (definition: SecurityEventConnectorDefinition): boolean => {
            return definition.category === selectedCategory;
          },
        )
      : SecurityEventConnectorCatalog;

  const countForCategory: (
    category: SecurityEventConnectorCategory,
  ) => number = (category: SecurityEventConnectorCategory): number => {
    return SecurityEventConnectorCatalog.filter(
      (definition: SecurityEventConnectorDefinition): boolean => {
        return definition.category === category;
      },
    ).length;
  };

  return (
    <div
      id={SECURITY_EVENT_CONNECTIONS_EMPTY_STATE_ID}
      className="mx-auto w-full max-w-5xl py-2 text-left sm:px-4 lg:px-2"
    >
      <div className="flex flex-col items-center text-center">
        <div
          aria-hidden="true"
          className="flex h-11 w-11 items-center justify-center rounded-xl bg-indigo-50 text-indigo-600 ring-1 ring-inset ring-indigo-200"
        >
          <Icon icon={IconProp.Link} className="h-5 w-5" />
        </div>
        <h3 className="mt-4 text-base font-semibold text-gray-900">
          {translateString("No security event connections yet")}
        </h3>
        <p
          data-testid={`${SECURITY_EVENT_CONNECTIONS_EMPTY_STATE_ID}-description`}
          className="mt-1.5 max-w-xl text-sm leading-6 text-gray-500"
        >
          {translateString(
            "Connect a SIEM, EDR / XDR, cloud security, network security or identity product, and OneUptime imports each new alert, finding or log event as a security event.",
          )}
        </p>
        <div className="mt-5">
          <Button
            title="Add connection"
            icon={IconProp.Add}
            buttonStyle={ButtonStyleType.PRIMARY}
            disabled={!props.canCreate}
            tooltip={props.canCreate ? undefined : props.createDisabledReason}
            dataTestId={`${SECURITY_EVENT_CONNECTIONS_EMPTY_STATE_ID}-add-connection`}
            onClick={() => {
              props.onAddConnection();
            }}
          />
        </div>
        {!props.canCreate && props.createDisabledReason && (
          <div
            data-testid={`${SECURITY_EVENT_CONNECTIONS_EMPTY_STATE_ID}-disabled-reason`}
            className="mt-3 flex max-w-md items-start gap-1.5 text-left text-xs leading-5 text-gray-500"
          >
            <Icon
              icon={IconProp.Lock}
              className="mt-0.5 h-3.5 w-3.5 shrink-0"
            />
            {/* The gate's own sentence, already in the API's wording. */}
            <span className="min-w-0">{props.createDisabledReason}</span>
          </div>
        )}
      </div>

      <section
        id={`${SECURITY_EVENT_CONNECTIONS_EMPTY_STATE_ID}-providers`}
        aria-labelledby={providersHeadingId}
        className="mt-8"
      >
        <h4
          id={providersHeadingId}
          className="text-sm font-semibold text-gray-900"
        >
          {translateString(
            props.canCreate
              ? "Pick a product to connect"
              : "Supported products",
          )}
        </h4>

        <div
          role="group"
          aria-label={translateString("Filter by category")}
          data-testid={`${SECURITY_EVENT_CONNECTIONS_EMPTY_STATE_ID}-category-filters`}
          className="mt-2.5 flex flex-wrap items-center gap-1.5"
        >
          <button
            type="button"
            aria-pressed={selectedCategory === null}
            data-testid={`${SECURITY_EVENT_CONNECTIONS_EMPTY_STATE_ID}-category-all`}
            onClick={() => {
              setSelectedCategory(null);
            }}
            className={
              selectedCategory === null
                ? "inline-flex items-center gap-1.5 rounded-full border border-indigo-200 bg-indigo-50 px-3 py-1 text-xs font-medium text-indigo-700 transition-colors duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                : "inline-flex items-center gap-1.5 rounded-full border border-gray-200 bg-white px-3 py-1 text-xs font-medium text-gray-600 transition-colors duration-150 hover:border-gray-300 hover:bg-gray-50 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            }
          >
            <span>{translateString("All")}</span>
            <span
              className={
                selectedCategory === null ? "text-indigo-600" : "text-gray-500"
              }
            >
              {translator.formatNumber(SecurityEventConnectorCatalog.length)}
            </span>
          </button>

          {SecurityEventConnectorCategories.map(
            (category: SecurityEventConnectorCategory): ReactElement => {
              const count: number = countForCategory(category);
              const isSelected: boolean = selectedCategory === category;
              const slug: string = category
                .toLowerCase()
                .replace(/[^a-z0-9]+/g, "-");

              return (
                <button
                  key={category}
                  type="button"
                  aria-pressed={isSelected}
                  data-testid={`${SECURITY_EVENT_CONNECTIONS_EMPTY_STATE_ID}-category-${slug}`}
                  onClick={() => {
                    setSelectedCategory(isSelected ? null : category);
                  }}
                  className={
                    isSelected
                      ? "inline-flex items-center gap-1.5 rounded-full border border-indigo-200 bg-indigo-50 px-3 py-1 text-xs font-medium text-indigo-700 transition-colors duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                      : "inline-flex items-center gap-1.5 rounded-full border border-gray-200 bg-white px-3 py-1 text-xs font-medium text-gray-600 transition-colors duration-150 hover:border-gray-300 hover:bg-gray-50 hover:text-gray-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                  }
                >
                  <span>{translateString(category)}</span>
                  <span
                    className={isSelected ? "text-indigo-600" : "text-gray-500"}
                  >
                    {translator.formatNumber(count)}
                  </span>
                </button>
              );
            },
          )}
        </div>

        {/*
         * Columns from the card's own width, not the viewport's: beside the
         * Security Events side menu the card is narrower than the page, by a
         * different amount at each size. Each column is at least a third of
         * the row (less two 0.875rem gaps, so at most three columns) and at
         * least 15.5rem wide so product titles stay on one line and each
         * card has room for its description and footer.
         */}
        <ul
          role="list"
          aria-labelledby={providersHeadingId}
          className="mt-4 grid grid-cols-[repeat(auto-fill,minmax(min(100%,max(15.5rem,calc((100%_-_1.75rem)/3))),1fr))] gap-3.5"
        >
          {visibleCatalog.map(
            (definition: SecurityEventConnectorDefinition): ReactElement => {
              return (
                <SecurityEventProviderTile
                  key={definition.provider}
                  idPrefix={SECURITY_EVENT_CONNECTIONS_EMPTY_STATE_ID}
                  definition={definition}
                  canConnect={props.canCreate}
                  onConnect={() => {
                    props.onAddConnection(definition.provider);
                  }}
                />
              );
            },
          )}
        </ul>
      </section>

      <section
        id={`${SECURITY_EVENT_CONNECTIONS_EMPTY_STATE_ID}-requirements`}
        aria-labelledby={requirementsHeadingId}
        className="mt-8 border-t border-gray-100 pt-6"
      >
        <h4
          id={requirementsHeadingId}
          className="text-sm font-semibold text-gray-900"
        >
          {translateString("What you'll need")}
        </h4>
        {/*
         * Two side by side only where each has 18rem, from the card's own
         * width as the tiles above: beside the side menu at a 768 window
         * the card is about 370px wide, and a window-keyed md:grid-cols-2
         * squeezed each sentence to a word or two a line there.
         */}
        <ul
          role="list"
          aria-labelledby={requirementsHeadingId}
          className="mt-3 grid grid-cols-[repeat(auto-fit,minmax(min(100%,18rem),1fr))] gap-x-8 gap-y-4"
        >
          {SECURITY_EVENT_CONNECTION_REQUIREMENTS.map(
            (requirement: SecurityEventConnectionRequirement): ReactElement => {
              return (
                <li
                  key={requirement.id}
                  data-testid={`${SECURITY_EVENT_CONNECTIONS_EMPTY_STATE_ID}-requirement-${requirement.id}`}
                  className="flex gap-3"
                >
                  <div
                    aria-hidden="true"
                    className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-gray-50 text-gray-500 ring-1 ring-inset ring-gray-200"
                  >
                    <Icon icon={requirement.icon} className="h-4 w-4" />
                  </div>
                  <div className="min-w-0 text-sm leading-6">
                    <div className="font-medium text-gray-900">
                      {translateString(requirement.title)}
                    </div>
                    <div className="text-gray-500">
                      {translateString(requirement.description)}
                    </div>
                  </div>
                </li>
              );
            },
          )}
        </ul>
      </section>
    </div>
  );
};

export default SecurityEventConnectionsEmptyState;
