import Route from "Common/Types/API/Route";
import {
  AdminProjectInvoice,
  InvoiceBilledFor,
} from "Common/Types/Billing/AdminProjectInvoice";
import IconProp from "Common/Types/Icon/IconProp";
import {
  formatInvoiceAmount,
  formatInvoiceAmountsTotal,
} from "Common/Utils/Billing/InvoiceAmount";
import Icon from "Common/UI/Components/Icon/Icon";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import Link from "Common/UI/Components/Link/Link";
import InlineValueSkeleton from "Common/UI/Components/Skeleton/InlineValueSkeleton";
import TableDate from "Common/UI/Components/Table/TableDate";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";

/*
 * How many open invoices the Extend Trial dialog lists inline before folding
 * the rest into a link to the Invoices page, so the dialog stays scannable.
 */
export const MAX_DISPLAYED_OPEN_INVOICES: number = 5;

export type OpenInvoicesLoadState =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "loaded"; invoices: Array<AdminProjectInvoice> }
  | { status: "error" };

export interface ExtendTrialOpenInvoicesSectionProps {
  state: OpenInvoicesLoadState;
  invoicesRoute: Route;
  voidOpenInvoices: boolean;
  onVoidOpenInvoicesChange: (value: boolean) => void;
  onNavigateToInvoices?: (() => void) | undefined;
  formatCount: (value: number) => string;
}

/*
 * Shown inside Admin Dashboard > Projects > (project) > Subscription > Extend
 * Trial (#11861). Extending a trial waives usage accrued in the current period,
 * but invoices raised BEFORE the extension stay open and the payment provider
 * keeps retrying them.
 *
 * When a project has open invoices, this lists them with a direct link to the
 * Invoices page and an explicit opt-in switch (off by default, since voiding
 * waives real money owed and cannot be undone) to void them as part of the
 * extension. When there are none, it renders nothing so the dialog stays clean.
 */
const ExtendTrialOpenInvoicesSection: FunctionComponent<
  ExtendTrialOpenInvoicesSectionProps
> = (props: ExtendTrialOpenInvoicesSectionProps): ReactElement => {
  const { t } = useTranslation();

  if (props.state.status === "idle") {
    return <></>;
  }

  if (props.state.status === "loading") {
    return (
      <div
        className="flex items-center gap-2.5 rounded-lg border border-gray-200 bg-gray-50 px-3.5 py-2.5"
        data-testid="extend-trial-open-invoices-loading"
      >
        <InlineValueSkeleton widthClassName="w-24" />
        <span className="text-xs text-gray-500">
          {t("pages.projectSubscription.checkingOpenInvoices")}
        </span>
      </div>
    );
  }

  if (props.state.status === "error") {
    return (
      <div
        className="rounded-lg border border-amber-200 bg-amber-50/70 p-4"
        role="status"
        data-testid="extend-trial-open-invoices-error"
      >
        <div className="flex items-start gap-3">
          <div
            className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md bg-amber-100 text-amber-700"
            aria-hidden="true"
          >
            <Icon icon={IconProp.Alert} className="h-4 w-4" />
          </div>
          <div className="min-w-0 flex-1 space-y-1.5 text-xs leading-5 text-amber-900">
            <p>{t("pages.projectSubscription.openInvoicesLoadError")}</p>
            <div>
              <Link
                to={props.invoicesRoute}
                onClick={props.onNavigateToInvoices}
                className="font-medium text-amber-900 underline hover:no-underline"
                dataTestId="extend-trial-invoices-link"
              >
                {t("pages.projectSubscription.viewInvoicesLink")}
              </Link>
            </div>
          </div>
        </div>
      </div>
    );
  }

  const openInvoices: Array<AdminProjectInvoice> = props.state.invoices;

  if (openInvoices.length === 0) {
    return <></>;
  }

  const totalFormatted: string = formatInvoiceAmountsTotal(openInvoices);
  const displayedInvoices: Array<AdminProjectInvoice> = openInvoices.slice(
    0,
    MAX_DISPLAYED_OPEN_INVOICES,
  );
  const remainingCount: number = openInvoices.length - displayedInvoices.length;

  const heading: string = totalFormatted
    ? openInvoices.length === 1
      ? t("pages.projectSubscription.openInvoicesHeadingOne", {
          total: totalFormatted,
        })
      : t("pages.projectSubscription.openInvoicesHeadingOther", {
          count: props.formatCount(openInvoices.length),
          total: totalFormatted,
        })
    : openInvoices.length === 1
      ? t("pages.projectSubscription.openInvoicesHeadingNoTotalOne")
      : t("pages.projectSubscription.openInvoicesHeadingNoTotalOther", {
          count: props.formatCount(openInvoices.length),
        });

  return (
    <div
      className="rounded-lg border border-amber-200 bg-amber-50/70 p-4"
      data-testid="extend-trial-open-invoices-panel"
    >
      <div className="flex items-start gap-3">
        <div
          className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md bg-amber-100 text-amber-700"
          aria-hidden="true"
        >
          <Icon icon={IconProp.Alert} className="h-4 w-4" />
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-baseline justify-between gap-2">
            <h4
              className="text-sm font-semibold text-amber-900"
              data-testid="extend-trial-open-invoices-heading"
            >
              {heading}
            </h4>
            <Link
              to={props.invoicesRoute}
              onClick={props.onNavigateToInvoices}
              className="text-xs font-medium text-amber-900 underline hover:no-underline"
              dataTestId="extend-trial-invoices-link"
            >
              {t("pages.projectSubscription.viewInvoicesLink")}
            </Link>
          </div>

          <p className="mt-1 text-xs leading-5 text-amber-900">
            {t("pages.projectSubscription.openInvoicesNotice")}
          </p>

          <ul
            className="mt-3 divide-y divide-amber-200/70 overflow-hidden rounded-md border border-amber-200 bg-white"
            data-testid="extend-trial-open-invoices-list"
          >
            {displayedInvoices.map(
              (invoice: AdminProjectInvoice): ReactElement => {
                const billedForLabel: string =
                  invoice.billedFor === InvoiceBilledFor.Plan
                    ? t("pages.projectInvoices.billedForPlan")
                    : invoice.billedFor === InvoiceBilledFor.Usage
                      ? t("pages.projectInvoices.billedForUsage")
                      : "";

                return (
                  <li
                    key={invoice.id}
                    className="flex items-center justify-between gap-3 px-3 py-2"
                    data-testid={`extend-trial-open-invoice-row-${invoice.id}`}
                  >
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-xs font-medium text-gray-900">
                        {invoice.invoiceNumber || invoice.id}
                      </div>
                      <div className="flex flex-wrap items-center gap-x-1.5 text-xs text-gray-500">
                        <TableDate
                          value={invoice.invoiceDate}
                          onlyShowDate={true}
                        />
                        {billedForLabel ? (
                          <>
                            <span aria-hidden="true">
                              <InlineSeparator markOnly />
                            </span>
                            <span>{billedForLabel}</span>
                          </>
                        ) : (
                          <></>
                        )}
                      </div>
                    </div>
                    <span className="shrink-0 text-xs font-medium tabular-nums text-gray-900">
                      {formatInvoiceAmount({
                        amount: invoice.amount,
                        currencyCode: invoice.currencyCode,
                      })}
                    </span>
                  </li>
                );
              },
            )}
            {remainingCount > 0 ? (
              <li
                className="bg-amber-50/50 px-3 py-2 text-xs text-amber-900"
                data-testid="extend-trial-open-invoices-more"
              >
                <Link
                  to={props.invoicesRoute}
                  onClick={props.onNavigateToInvoices}
                  className="font-medium text-amber-900 underline hover:no-underline"
                >
                  {t("pages.projectSubscription.openInvoicesMoreCount", {
                    count: props.formatCount(remainingCount),
                  })}
                </Link>
              </li>
            ) : (
              <></>
            )}
          </ul>

          <div className="mt-3.5 border-t border-amber-200/70 pt-3.5">
            <Toggle
              value={props.voidOpenInvoices}
              onChange={props.onVoidOpenInvoicesChange}
              title={
                openInvoices.length === 1
                  ? t("pages.projectSubscription.voidOpenInvoiceToggleTitleOne")
                  : t(
                      "pages.projectSubscription.voidOpenInvoiceToggleTitleOther",
                      {
                        count: props.formatCount(openInvoices.length),
                      },
                    )
              }
              description={t(
                "pages.projectSubscription.voidOpenInvoiceToggleDescription",
              )}
              dataTestId="extend-trial-void-open-invoices-toggle"
            />
          </div>
        </div>
      </div>
    </div>
  );
};

export default ExtendTrialOpenInvoicesSection;
