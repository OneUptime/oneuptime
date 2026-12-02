import AppLink from "../AppLink/AppLink";
import { WELCOME_NEXT_STEP_COPY } from "../Home/WelcomeChecklist/WelcomeChecklistCatalog";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  ReactNode,
  useState,
} from "react";

/*
 * THE COMPLETION SUMMARY EVERY GUIDED SETUP ENDS ON: an emerald completion
 * header confirming what now works, a structured key-value summary of the
 * real records, interactive next-step cards, and a footer with the setup's
 * own actions alongside a clear way back to Home's setup checklist.
 */

export interface GuidedSetupSummaryDetailRow {
  key: string;
  label: string;
  value: ReactNode;
  dataTestId?: string | undefined;
}

export interface GuidedSetupSummaryNextLink {
  key: string;
  label: string;
  // In-app route via AppLink; mutually exclusive with href.
  to?: Route | undefined;
  // External link opened in a new tab (e.g. public status page).
  href?: string | undefined;
  dataTestId?: string | undefined;
}

export interface ComponentProps {
  // Translated completion headline.
  title: string;
  titleDataTestId?: string | undefined;
  rows: Array<GuidedSetupSummaryDetailRow>;
  // Optional extra section between summary rows and What next (e.g. StatusPage extras).
  extraSection?: ReactElement | undefined;
  // Translated heading for the next steps list.
  nextTitle: string;
  nextLinks: Array<GuidedSetupSummaryNextLink>;
  // Footer action buttons (e.g. Monitor another website).
  actions: ReactElement;
  // Route back to Home so the person can continue their onboarding checklist.
  backToSetupRoute?: Route | undefined;
}

const NEXT_LINK_CARD_CLASS_NAME: string =
  "group flex w-full items-center justify-between gap-3 rounded-xl border border-gray-200 bg-white px-3.5 py-2.5 text-start text-sm font-medium text-gray-900 transition hover:border-indigo-300 hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500";

const GuidedSetupSummaryCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [isCelebrationDismissed, setIsCelebrationDismissed] =
    useState<boolean>(false);

  return (
    <div className="overflow-hidden rounded-2xl border border-gray-200 bg-white shadow-sm">
      <div className="flex items-center gap-3.5 border-b border-gray-200 bg-emerald-50/40 px-5 py-4 sm:px-6">
        <span
          aria-hidden="true"
          className="flex h-10 w-10 flex-none items-center justify-center rounded-xl bg-emerald-50 ring-1 ring-inset ring-emerald-200"
        >
          <Icon
            icon={IconProp.CheckCircle}
            className="h-5 w-5 text-emerald-600"
          />
        </span>
        <h2
          className="min-w-0 break-words text-lg font-semibold text-gray-900"
          data-testid={props.titleDataTestId}
        >
          {props.title}
        </h2>
      </div>
      <div className="px-5 py-5 sm:px-6">
        {!isCelebrationDismissed ? (
          <div
            data-testid="guided-setup-celebration"
            role="status"
            className="ou-animate-panel-in mb-5 flex items-start justify-between gap-3 rounded-xl border border-emerald-200 bg-emerald-50/60 px-4 py-3"
          >
            <div className="flex min-w-0 items-start gap-2.5">
              <span
                aria-hidden="true"
                className="mt-0.5 flex h-6 w-6 flex-none items-center justify-center rounded-full bg-emerald-100 text-emerald-700"
              >
                <Icon icon={IconProp.Sparkles} className="h-3.5 w-3.5" />
              </span>
              <div className="min-w-0">
                <p className="text-sm font-semibold text-emerald-900">
                  {translator.translateText("Setup complete")}
                </p>
                <p className="mt-0.5 text-xs leading-5 text-emerald-800">
                  {translator.translateText(
                    "Everything you configured below is live and ready to use.",
                  )}
                </p>
              </div>
            </div>
            <button
              type="button"
              data-testid="guided-setup-celebration-dismiss"
              aria-label={translator.translateText("Dismiss") || "Dismiss"}
              onClick={() => {
                setIsCelebrationDismissed(true);
              }}
              className="flex-none rounded-md p-1 text-emerald-700 transition hover:bg-emerald-100 hover:text-emerald-900 focus:outline-none focus-visible:ring-2 focus-visible:ring-emerald-600"
            >
              <Icon icon={IconProp.Close} className="h-4 w-4" />
            </button>
          </div>
        ) : (
          <></>
        )}
        <dl className="divide-y divide-gray-100">
          {props.rows.map((row: GuidedSetupSummaryDetailRow): ReactElement => {
            return (
              <div
                key={row.key}
                className="py-3 first:pt-0 last:pb-0 sm:grid sm:grid-cols-4 sm:gap-4"
                data-testid={row.dataTestId}
              >
                <dt className="text-sm font-medium text-gray-600">
                  {row.label}
                </dt>
                <dd className="mt-1 text-sm text-gray-900 sm:col-span-3 sm:mt-0">
                  {row.value}
                </dd>
              </div>
            );
          })}
        </dl>
        {props.extraSection ? (
          <div className="mt-5 border-t border-gray-100 pt-5">
            {props.extraSection}
          </div>
        ) : (
          <></>
        )}
        {props.nextLinks.length > 0 ? (
          <div className="mt-5 border-t border-gray-100 pt-5">
            <h3 className="text-sm font-semibold text-gray-900">
              {props.nextTitle}
            </h3>
            <ul className="mt-3 grid grid-cols-1 gap-2 sm:grid-cols-2">
              {props.nextLinks.map(
                (link: GuidedSetupSummaryNextLink): ReactElement => {
                  const trailingIcon: ReactElement = (
                    /*
                     * Grey at rest, indigo on hover - on two elements so the
                     * dark theme's hovered text-gray-* rule never masks it.
                     */
                    <span
                      aria-hidden="true"
                      className="flex-none text-gray-400"
                    >
                      <Icon
                        icon={
                          link.href
                            ? IconProp.ExternalLink
                            : IconProp.ChevronRight
                        }
                        className="h-4 w-4 transition group-hover:text-indigo-500"
                      />
                    </span>
                  );

                  if (link.href) {
                    return (
                      <li key={link.key}>
                        <a
                          href={link.href}
                          target="_blank"
                          rel="noopener noreferrer"
                          className={NEXT_LINK_CARD_CLASS_NAME}
                          data-testid={link.dataTestId}
                        >
                          {link.label}
                          {trailingIcon}
                        </a>
                      </li>
                    );
                  }

                  return (
                    <li key={link.key}>
                      <AppLink
                        to={link.to!}
                        className={NEXT_LINK_CARD_CLASS_NAME}
                        dataTestId={link.dataTestId}
                      >
                        <>
                          {link.label}
                          {trailingIcon}
                        </>
                      </AppLink>
                    </li>
                  );
                },
              )}
            </ul>
          </div>
        ) : (
          <></>
        )}
      </div>
      <div className="flex flex-wrap items-center justify-between gap-3 border-t border-gray-200 bg-gray-50 px-5 py-4 sm:px-6">
        <div className="flex flex-wrap items-center gap-3">{props.actions}</div>
        {props.backToSetupRoute ? (
          <AppLink
            to={props.backToSetupRoute}
            dataTestId="guided-setup-back-to-setup"
            className="inline-flex items-center gap-1.5 text-sm font-medium text-indigo-600 underline-offset-2 hover:text-indigo-800 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
          >
            <Icon icon={IconProp.ArrowLeft} className="h-4 w-4 flex-none" />
            <span>
              {translator.translateText(WELCOME_NEXT_STEP_COPY.backToSetup) ||
                ""}
            </span>
          </AppLink>
        ) : (
          <></>
        )}
      </div>
    </div>
  );
};

export default GuidedSetupSummaryCard;
